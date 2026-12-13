use std::borrow::Borrow;
use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::de::DeserializeOwned;
use sonoro_common::sqlite::SqliteError;

use crate::tables::ai_state_machine_config::AiStateMachineConfig;
use crate::tables::base_property::BaseProperty;
use crate::tables::buff::Buff;
use crate::tables::condition::Condition;
use crate::tables::condition_group::ConditionGroup;
use crate::tables::drop_group::DropGroup;
use crate::tables::drop_package::DropPackage;
use crate::tables::flow::Flow;
use crate::tables::level_entity_config::LevelEntityConfig;
use crate::tables::model_config_preload::ModelConfigPreload;
use crate::tables::passive_skill::PassiveSkill;
use crate::tables::template_config::TemplateConfig;
use crate::tables::trail_phantom_prop::TrailPhantomProp;

pub const DEFAULT_ASSETS_DB_PATH: &str = "assets/assets.db";

#[derive(Debug, Clone, Copy)]
pub struct SunSpiritRow {
    pub entity_id: i64,
    pub map_id: i32,
    pub area_id: i32,
}

#[derive(Debug, Clone)]
pub struct PlotHandbookStep {
    pub step_idx: i32,
    pub tid_tip: String,
    pub flow_list: String,
    pub flow_id: i32,
    pub state_id: i32,
}

#[derive(Debug, Clone)]
pub struct LevelEntityIndexRow {
    pub idx: u32,
    pub entity_id: i64,
    pub map_id: i32,
    pub cell_x: i32,
    pub cell_y: i32,
    pub spawnable: bool,
    pub area_id: i32,
    pub in_sleep: bool,
    pub is_hidden: bool,
    pub blueprint_type: String,
    pub is_client_flag: bool,
    pub pc_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntityOwnerRef {
    Quest(i32),
    LevelPlay(i32),
    Entity { level_id: i32, entity_id: i64 },
}

#[derive(Debug, Clone, Default)]
pub struct LpTemplateIndex {
    pub pure_skels: HashMap<i32, Vec<(i32, i32, String, String)>>,
    pub pure_sets: HashMap<i32, HashSet<(i32, i32, String, String)>>,
    pub inv: HashMap<(i32, i32, String, String), Vec<i32>>,
}

/// 4-bucket rotating cache storing `Arc<V>` values so evicted handles stay valid for existing callers.
pub struct RingCache<K: Eq + Hash + Clone, V> {
    bucket_cap: usize,
    buckets: [Vec<K>; 4],
    cur_bucket: usize,
    map: HashMap<K, Arc<V>>,
}

impl<K: Eq + Hash + Clone, V> RingCache<K, V> {
    pub fn new(bucket_cap: usize) -> Self {
        Self {
            bucket_cap: bucket_cap.max(1),
            buckets: [Vec::new(), Vec::new(), Vec::new(), Vec::new()],
            cur_bucket: 0,
            map: HashMap::new(),
        }
    }

    pub fn get(&self, key: &K) -> Option<Arc<V>> {
        self.map.get(key).cloned()
    }

    pub fn get_borrowed<Q>(&self, key: &Q) -> Option<Arc<V>>
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        self.map.get(key).cloned()
    }

    pub fn insert(&mut self, key: K, val: V) -> Arc<V> {
        let arc = Arc::new(val);
        if self.buckets[self.cur_bucket].len() >= self.bucket_cap {
            self.cur_bucket = (self.cur_bucket + 1) & 3;
            let evicted = std::mem::take(&mut self.buckets[self.cur_bucket]);
            for old_key in evicted {
                self.map.remove(&old_key);
            }
        }
        self.buckets[self.cur_bucket].push(key.clone());
        self.map.insert(key, Arc::clone(&arc));
        arc
    }
}

struct DbInner {
    conn: Connection,
    buff_cache: RingCache<i64, Buff>,
    le_idx_cache: RingCache<u32, LevelEntityConfig>,
    tpl_id_cache: RingCache<i32, TemplateConfig>,
    tpl_bp_cache: RingCache<String, TemplateConfig>,
    damage_cache: RingCache<i64, crate::tables::damage::Damage>,
    base_prop_cache: RingCache<i32, BaseProperty>,
    trail_phantom_cache: RingCache<i32, TrailPhantomProp>,
    model_preload_cache: RingCache<i32, ModelConfigPreload>,
    cond_cache: RingCache<i32, Condition>,
    cond_grp_cache: RingCache<i32, ConditionGroup>,
    passive_cache: RingCache<i64, PassiveSkill>,
    drop_pkg_cache: RingCache<i32, DropPackage>,
    drop_grp_cache: RingCache<i32, DropGroup>,
    flow_cache: RingCache<String, Flow>,
    ai_fsm_cache: RingCache<String, AiStateMachineConfig>,
    miss_int: HashMap<(&'static str, i64), ()>,
    miss_str: HashMap<&'static str, HashSet<String>>,
    owner_node_counts: HashMap<i32, Vec<(i32, usize)>>,
    subset_twin_cache: HashMap<(i32, i32), Option<i32>>,
    recall_twins: Option<(HashMap<i32, Vec<i32>>, HashMap<i32, Vec<i32>>)>,
    lp_template_index: Option<Arc<LpTemplateIndex>>,
    entity_owners_fallback: Option<HashMap<(i32, i64), Vec<EntityOwnerRef>>>,
    child_entity_owners_fallback: Option<HashMap<(i32, i64), Vec<(i32, i64)>>>,
}

pub struct AssetsDb {
    db_dir: Option<PathBuf>,
    inner: Mutex<DbInner>,
}

impl AssetsDb {
    /// Returns `true` if `db_path` exists and matches a sibling `assets.version.json` fast stamp.
    fn is_prebuilt_version_fresh(db_path: &Path) -> bool {
        let Ok(meta) = std::fs::metadata(db_path) else {
            return false;
        };
        if !meta.is_file() || meta.len() < 4096 {
            return false;
        }
        let version_path = db_path.with_file_name("assets.version.json");
        let Ok(raw) = std::fs::read_to_string(version_path) else {
            return false;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return false;
        };
        if v.get("size").and_then(|s| s.as_u64()) != Some(meta.len()) {
            return false;
        }
        let Some(expected_mtime_ns) = v.get("mtime_ns").and_then(|m| m.as_u64()) else {
            return false;
        };
        let Ok(modified) = meta.modified() else {
            return false;
        };
        let Ok(dur) = modified.duration_since(std::time::UNIX_EPOCH) else {
            return false;
        };
        dur.as_nanos() == u128::from(expected_mtime_ns)
    }

    pub fn ensure_built(db_path: &Path) -> Result<(), String> {
        if Self::is_prebuilt_version_fresh(db_path) {
            return Ok(());
        }
        let script = Path::new("scripts/build_assets_db.py");
        if script.exists() {
            let status = Command::new("python3")
                .args([script.to_string_lossy().as_ref(), "--if-stale"])
                .status();
            if let Ok(st) = status
                && !st.success()
                && !db_path.exists()
            {
                return Err(format!("build_assets_db.py exited with {st}"));
            }
        }
        if db_path.exists() {
            Ok(())
        } else {
            Err(format!("missing assets database at {}", db_path.display()))
        }
    }

    pub fn open_default() -> Result<Arc<Self>, SqliteError> {
        let db_path = Path::new(DEFAULT_ASSETS_DB_PATH);
        let _ = Self::ensure_built(db_path);
        Self::open(db_path)
    }

    pub fn open(db_path: impl AsRef<Path>) -> Result<Arc<Self>, SqliteError> {
        let db_path = db_path.as_ref();
        let db_dir = db_path.parent().map(|p| {
            if p.as_os_str().is_empty() {
                PathBuf::from(".")
            } else {
                p.to_path_buf()
            }
        });
        let conn = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.execute_batch(
            "PRAGMA cache_size=-65536; PRAGMA temp_store=MEMORY; PRAGMA mmap_size=268435456;",
        )?;
        Ok(Arc::new(Self {
            db_dir,
            inner: Mutex::new(DbInner {
                conn,
                buff_cache: RingCache::new(4096),
                le_idx_cache: RingCache::new(16384),
                tpl_id_cache: RingCache::new(2048),
                tpl_bp_cache: RingCache::new(2048),
                damage_cache: RingCache::new(4096),
                base_prop_cache: RingCache::new(1024),
                trail_phantom_cache: RingCache::new(512),
                model_preload_cache: RingCache::new(1024),
                cond_cache: RingCache::new(4096),
                cond_grp_cache: RingCache::new(2048),
                passive_cache: RingCache::new(2048),
                drop_pkg_cache: RingCache::new(1024),
                drop_grp_cache: RingCache::new(1024),
                flow_cache: RingCache::new(1024),
                ai_fsm_cache: RingCache::new(512),
                miss_int: HashMap::new(),
                miss_str: HashMap::new(),
                owner_node_counts: HashMap::new(),
                subset_twin_cache: HashMap::new(),
                recall_twins: None,
                lp_template_index: None,
                entity_owners_fallback: None,
                child_entity_owners_fallback: None,
            }),
        }))
    }

    /// Directory containing this `assets.db` (if known), used for sibling override files.
    pub fn db_dir(&self) -> Option<&Path> {
        self.db_dir.as_deref()
    }

    pub fn get_level_entity_by_idx(&self, idx: u32) -> Option<Arc<LevelEntityConfig>> {
        let mut guard = self.inner.lock().ok()?;
        if let Some(hit) = guard.le_idx_cache.get(&idx) {
            return Some(hit);
        }
        if guard.miss_int.contains_key(&("le_idx", i64::from(idx))) {
            return None;
        }
        let json: Option<String> = guard
            .conn
            .prepare_cached("SELECT data FROM level_entities WHERE idx = ?1")
            .ok()?
            .query_row(params![idx], |row| row.get(0))
            .optional()
            .ok()?;
        let Some(json) = json else {
            guard.miss_int.insert(("le_idx", i64::from(idx)), ());
            return None;
        };
        let parsed: LevelEntityConfig = serde_json::from_str(&json).ok()?;
        Some(guard.le_idx_cache.insert(idx, parsed))
    }

    pub fn get_buff(&self, id: i64) -> Option<Arc<Buff>> {
        let mut guard = self.inner.lock().ok()?;
        if let Some(hit) = guard.buff_cache.get(&id) {
            return Some(hit);
        }
        if guard.miss_int.contains_key(&("Buff", id)) {
            return None;
        }
        let json: Option<String> = guard
            .conn
            .prepare_cached("SELECT data FROM buffs WHERE id = ?1")
            .ok()?
            .query_row(params![id], |row| row.get(0))
            .optional()
            .ok()?;
        let Some(json) = json else {
            guard.miss_int.insert(("Buff", id), ());
            return None;
        };
        let parsed: Buff = serde_json::from_str(&json).ok()?;
        Some(guard.buff_cache.insert(id, parsed))
    }

    pub fn get_auto_buff_candidates(&self, role_id: i32) -> Result<Vec<Buff>, SqliteError> {
        let prefix = role_id;
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stmt = guard.conn.prepare_cached(
            "SELECT data FROM buffs WHERE id_prefix = ?1 AND is_infinite = 1 ORDER BY id",
        )?;
        let mut rows = stmt.query(params![prefix])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let json: String = row.get(0)?;
            if let Ok(b) = serde_json::from_str::<Buff>(&json) {
                out.push(b);
            }
        }
        Ok(out)
    }

    pub fn get_template_by_id(&self, id: i32) -> Option<Arc<TemplateConfig>> {
        let mut guard = self.inner.lock().ok()?;
        if let Some(hit) = guard.tpl_id_cache.get(&id) {
            return Some(hit);
        }
        if guard.miss_int.contains_key(&("TemplateId", i64::from(id))) {
            return None;
        }
        let json: Option<String> = guard
            .conn
            .prepare_cached("SELECT data FROM template_configs WHERE id = ?1")
            .ok()?
            .query_row(params![id], |row| row.get(0))
            .optional()
            .ok()?;
        let Some(json) = json else {
            guard.miss_int.insert(("TemplateId", i64::from(id)), ());
            return None;
        };
        let parsed: TemplateConfig = serde_json::from_str(&json).ok()?;
        Some(guard.tpl_id_cache.insert(id, parsed))
    }

    pub fn find_template_by_blueprint(&self, bp: &str) -> Option<Arc<TemplateConfig>> {
        let mut guard = self.inner.lock().ok()?;
        if let Some(hit) = guard.tpl_bp_cache.get_borrowed(bp) {
            return Some(hit);
        }
        if guard
            .miss_str
            .get("TemplateBp")
            .is_some_and(|set| set.contains(bp))
        {
            return None;
        }
        let json: Option<String> = guard
            .conn
            .prepare_cached("SELECT data FROM template_configs WHERE blueprint_type = ?1 LIMIT 1")
            .ok()?
            .query_row(params![bp], |row| row.get(0))
            .optional()
            .ok()?;
        let Some(json) = json else {
            guard
                .miss_str
                .entry("TemplateBp")
                .or_default()
                .insert(bp.to_string());
            return None;
        };
        let parsed: TemplateConfig = serde_json::from_str(&json).ok()?;
        Some(guard.tpl_bp_cache.insert(bp.to_string(), parsed))
    }

    pub fn query_passenger_blueprint_types(&self) -> Result<Vec<String>, SqliteError> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stmt = guard
            .conn
            .prepare_cached("SELECT blueprint_type FROM template_configs WHERE is_passenger = 1")?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(row.get(0)?);
        }
        Ok(out)
    }

    pub fn query_skill_ids_by_actor_blueprint(
        &self,
        bp: &str,
    ) -> Result<Vec<i32>, SqliteError> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stmt = guard.conn.prepare_cached(
            "SELECT skill_id FROM entity_skill_preload WHERE actor_blueprint = ?1 ORDER BY idx",
        )?;
        let mut rows = stmt.query(params![bp])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let sid: i32 = row.get(0)?;
            if sid > 0 {
                out.push(sid);
            }
        }
        Ok(out)
    }

    pub fn query_skill_ids_by_role_prefix(&self, role_id: i32) -> Result<Vec<i32>, SqliteError> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stmt = guard.conn.prepare_cached(
            "SELECT skill_id FROM entity_skill_preload WHERE skill_prefix = ?1 ORDER BY idx",
        )?;
        let mut rows = stmt.query(params![role_id])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let sid: i32 = row.get(0)?;
            if sid > 0 {
                out.push(sid);
            }
        }
        Ok(out)
    }

    pub fn query_entity_ids_by_area_explore(
        &self,
        area_id: i32,
        exp_degree: i32,
    ) -> Result<Vec<i32>, SqliteError> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut out = Vec::new();
        if area_id != 0 {
            let mut stmt = guard.conn.prepare_cached(
                "SELECT entity_id FROM level_entities WHERE area_id = ?1 AND exploratory_degree = ?2 ORDER BY entity_id",
            )?;
            let mut rows = stmt.query(params![area_id, exp_degree])?;
            while let Some(row) = rows.next()? {
                let eid: i64 = row.get(0)?;
                if eid > 0 && eid <= i64::from(i32::MAX) {
                    out.push(eid as i32);
                }
            }
        } else {
            let mut stmt = guard.conn.prepare_cached(
                "SELECT entity_id FROM level_entities WHERE exploratory_degree = ?1 ORDER BY entity_id",
            )?;
            let mut rows = stmt.query(params![exp_degree])?;
            while let Some(row) = rows.next()? {
                let eid: i64 = row.get(0)?;
                if eid > 0 && eid <= i64::from(i32::MAX) {
                    out.push(eid as i32);
                }
            }
        }
        Ok(out)
    }

    pub fn query_entity_ids_by_map_blueprint(
        &self,
        map_id: i32,
        bp: &str,
    ) -> Result<Vec<i32>, SqliteError> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stmt = guard.conn.prepare_cached(
            "SELECT entity_id FROM level_entities WHERE map_id = ?1 AND blueprint_type = ?2 ORDER BY entity_id",
        )?;
        let mut rows = stmt.query(params![map_id, bp])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let eid: i64 = row.get(0)?;
            if eid > 0 && eid <= i64::from(i32::MAX) {
                out.push(eid as i32);
            }
        }
        Ok(out)
    }

    pub fn query_explore_detect_candidates(
        &self,
        map_id: i32,
        caskets: bool,
    ) -> Result<Vec<(i32, [f32; 3])>, SqliteError> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let sql = if caskets {
            "SELECT entity_id, \
             COALESCE(CAST(json_extract(data, '$.Transform[0].X') AS REAL), 0.0), \
             COALESCE(CAST(json_extract(data, '$.Transform[0].Y') AS REAL), 0.0), \
             COALESCE(CAST(json_extract(data, '$.Transform[0].Z') AS REAL), 0.0) \
             FROM level_entities WHERE map_id = ?1 \
             AND blueprint_type NOT LIKE '%Teleport%' \
             AND (blueprint_type = 'Gameplay7' OR blueprint_type LIKE '%SoundBox%' \
                  OR COALESCE(json_extract(data, '$.Name'), '') LIKE '%声匣%')"
        } else {
            "SELECT entity_id, \
             COALESCE(CAST(json_extract(data, '$.Transform[0].X') AS REAL), 0.0), \
             COALESCE(CAST(json_extract(data, '$.Transform[0].Y') AS REAL), 0.0), \
             COALESCE(CAST(json_extract(data, '$.Transform[0].Z') AS REAL), 0.0) \
             FROM level_entities WHERE map_id = ?1 \
             AND (blueprint_type LIKE '%Treasure%' OR data LIKE '%TreasureBoxComponent%' \
                  OR blueprint_type IN (SELECT DISTINCT blueprint_type FROM template_configs WHERE data LIKE '%TreasureBoxComponent%'))"
        };
        let mut stmt = guard.conn.prepare_cached(sql)?;
        let mut rows = stmt.query(params![map_id])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let eid: i64 = row.get(0)?;
            if eid <= 0 || eid > i64::from(i32::MAX) {
                continue;
            }
            let x = (row.get::<_, f64>(1)? / 100.0) as f32;
            let y = (row.get::<_, f64>(2)? / 100.0) as f32;
            let z = (row.get::<_, f64>(3)? / 100.0) as f32;
            out.push((eid as i32, [x, y, z]));
        }
        Ok(out)
    }

    pub fn query_sun_spirit_entities(&self) -> Result<Vec<SunSpiritRow>, SqliteError> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stmt = guard.conn.prepare_cached(
            "SELECT entity_id, map_id, area_id FROM level_entities WHERE is_sun_spirit = 1",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(SunSpiritRow {
                entity_id: row.get(0)?,
                map_id: row.get(1)?,
                area_id: row.get(2)?,
            });
        }
        Ok(out)
    }

    pub fn query_world_controller_entities(
        &self,
        map_id: i32,
    ) -> Result<Vec<Arc<LevelEntityConfig>>, SqliteError> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut tpl_stmt = guard.conn.prepare_cached(
            "SELECT blueprint_type, data FROM template_configs",
        )?;
        let mut tpl_rows = tpl_stmt.query([])?;
        let mut tpl_bps = std::collections::HashSet::new();
        while let Some(row) = tpl_rows.next()? {
            let bp: String = row.get(0)?;
            let data: String = row.get(1)?;
            if !bp.is_empty()
                && (data.contains("RefreshGroupComponent")
                    || data.contains("EntityBatchRefreshComponent")
                    || data.contains("DynamicSpawnMonsterComponent")
                    || data.contains("DynamicSpawnMonsterPointComponent")
                    || data.contains("TimeScheduleComponent"))
            {
                tpl_bps.insert(bp);
            }
        }
        drop(tpl_rows);

        let mut stmt = guard.conn.prepare_cached(
            "SELECT blueprint_type, data FROM level_entities WHERE map_id = ?1",
        )?;
        let mut rows = stmt.query(params![map_id])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let bp: String = row.get(0)?;
            let raw: String = row.get(1)?;
            let matched = tpl_bps.contains(&bp)
                || raw.contains("\"RefreshGroupComponent\"")
                || raw.contains("\"EntityBatchRefreshComponent\"")
                || raw.contains("\"DynamicSpawnMonsterComponent\"")
                || raw.contains("\"DynamicSpawnMonsterPointComponent\"")
                || raw.contains("\"TimeScheduleComponent\"");
            if matched
                && let Ok(parsed) = serde_json::from_str::<LevelEntityConfig>(&raw)
            {
                out.push(Arc::new(parsed));
            }
        }
        Ok(out)
    }

    pub fn query_level_entity_index_rows(&self) -> Result<Vec<LevelEntityIndexRow>, SqliteError> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stmt = guard.conn.prepare_cached(
            "SELECT idx, entity_id, map_id, cell_x, cell_y, \
             CASE WHEN cell_x IS NULL OR cell_y IS NULL THEN CAST(json_extract(data, '$.Transform[0].X') AS REAL) ELSE NULL END, \
             CASE WHEN cell_x IS NULL OR cell_y IS NULL THEN CAST(json_extract(data, '$.Transform[0].Y') AS REAL) ELSE NULL END, \
             spawnable, area_id, in_sleep, is_hidden, blueprint_type, \
             COALESCE(json_extract(data, '$.ComponentsData.BaseInfoComponent.IsClientEntityFlag'), 0), \
             COALESCE(json_extract(data, '$.ComponentsData.EntityVisibleComponent.TargetPlatform'), 0) == 1 \
             FROM level_entities ORDER BY idx",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::with_capacity(220_000);
        while let Some(row) = rows.next()? {
            let raw_x: Option<f64> = row.get(5)?;
            let raw_y: Option<f64> = row.get(6)?;
            let cell_x = row
                .get::<_, Option<i32>>(3)?
                .unwrap_or_else(|| raw_x.map_or(0, |x| (x / 500_000.0).floor() as i32));
            let cell_y = row
                .get::<_, Option<i32>>(4)?
                .unwrap_or_else(|| raw_y.map_or(0, |y| (y / 500_000.0).floor() as i32));
            out.push(LevelEntityIndexRow {
                idx: row.get::<_, u32>(0)?,
                entity_id: row.get(1)?,
                map_id: row.get(2)?,
                cell_x,
                cell_y,
                spawnable: row.get::<_, i32>(7)? != 0,
                area_id: row.get(8)?,
                in_sleep: row.get::<_, i32>(9)? != 0,
                is_hidden: row.get::<_, i32>(10)? != 0,
                blueprint_type: row.get::<_, String>(11)?,
                is_client_flag: row.get::<_, i32>(12)? != 0,
                pc_only: row.get::<_, i32>(13)? != 0,
            });
        }
        Ok(out)
    }

    /// Queries `(map_id, entity_id)` pairs that have `ConditionListenerComponent` (directly or via
    /// template) and extracts world `[x, y, z]` positions for `wanted_pos_entity_ids` in a single
    /// startup scan so runtime trigger/move paths avoid per-step SQLite reads and full JSON parses.
    pub fn query_entity_listener_and_positions(
        &self,
        wanted_pos_entity_ids: &HashSet<i64>,
    ) -> Result<(Vec<(i32, i64)>, Vec<(i32, i64)>, HashMap<(i32, i64), [f32; 3]>), SqliteError> {
        #[allow(non_snake_case)]
        #[derive(serde::Deserialize)]
        struct TransformOnly {
            #[serde(default)]
            Transform: Vec<crate::tables::level_entity_config::Vector>,
        }

        #[inline]
        fn has_tag_or_battle_listener_cond(raw: &str) -> bool {
            raw.contains("\"CheckGameplayTag\"")
                || raw.contains("\"SelfTagCheck\"")
                || raw.contains("\"TargetTagCheck\"")
                || raw.contains("\"CheckCreatureTag\"")
                || raw.contains("\"DetectCombatState")
                || raw.contains("\"WaitBattleCondition\"")
                || raw.contains("\"CheckTargetBattleAttribute\"")
                || raw.contains("\"HasBuff\"")
                || raw.contains("\"CheckEntityHasBuff\"")
                || raw.contains("\"CheckEntityHasSceneItemAttributeTag\"")
                || raw.contains("\"CheckEntityState\"")
                || raw.contains("\"CompareEntityState\"")
                || raw.contains("\"CompareEntitySelfState\"")
        }

        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut tpl_stmt = guard.conn.prepare_cached(
            "SELECT blueprint_type, data FROM template_configs",
        )?;
        let mut tpl_rows = tpl_stmt.query([])?;
        let mut tpl_cl_bps = HashSet::new();
        let mut tpl_cl_tag_bps = HashSet::new();
        while let Some(row) = tpl_rows.next()? {
            let bp: String = row.get(0)?;
            let raw: String = row.get(1)?;
            if !bp.is_empty() && raw.contains("\"ConditionListenerComponent\"") {
                if has_tag_or_battle_listener_cond(&raw) {
                    tpl_cl_tag_bps.insert(bp.clone());
                }
                tpl_cl_bps.insert(bp);
            }
        }
        drop(tpl_rows);

        let mut listeners = Vec::new();
        let mut tag_listeners = Vec::new();
        let mut positions: HashMap<(i32, i64), [f32; 3]> =
            HashMap::with_capacity(wanted_pos_entity_ids.len());
        let mut stmt = guard.conn.prepare_cached(
            "SELECT map_id, entity_id, blueprint_type, data FROM level_entities",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let map_id: i32 = row.get(0)?;
            let entity_id: i64 = row.get(1)?;
            let bp: String = row.get(2)?;
            let raw: String = row.get(3)?;
            if raw.contains("\"ConditionListenerComponent\"")
                || (!bp.is_empty() && tpl_cl_bps.contains(&bp))
            {
                listeners.push((map_id, entity_id));
                if has_tag_or_battle_listener_cond(&raw)
                    || (!bp.is_empty() && tpl_cl_tag_bps.contains(&bp))
                {
                    tag_listeners.push((map_id, entity_id));
                }
            }
            if wanted_pos_entity_ids.contains(&entity_id)
                && let Ok(parsed) = serde_json::from_str::<TransformOnly>(&raw)
                && let Some(v) = parsed.Transform.first()
            {
                let x = v.X / 100.0;
                let y = v.Y / 100.0;
                let z = v.Z / 100.0;
                if x.is_finite() && y.is_finite() && z.is_finite() {
                    positions.entry((map_id, entity_id)).or_insert([x, y, z]);
                }
            }
        }
        Ok((listeners, tag_listeners, positions))
    }

    fn query_kv_int<T: DeserializeOwned>(
        cache: &mut RingCache<i32, T>,
        conn: &Connection,
        miss_int: &mut HashMap<(&'static str, i64), ()>,
        tbl: &'static str,
        key: i32,
    ) -> Option<Arc<T>> {
        if let Some(hit) = cache.get(&key) {
            return Some(hit);
        }
        if miss_int.contains_key(&(tbl, i64::from(key))) {
            return None;
        }
        let json: Option<String> = conn
            .prepare_cached("SELECT data FROM kv_int WHERE tbl = ?1 AND key_id = ?2")
            .ok()?
            .query_row(params![tbl, key], |row| row.get(0))
            .optional()
            .ok()?;
        let Some(json) = json else {
            miss_int.insert((tbl, i64::from(key)), ());
            return None;
        };
        let parsed: T = serde_json::from_str(&json).ok()?;
        Some(cache.insert(key, parsed))
    }

    fn query_kv_i64<T: DeserializeOwned>(
        cache: &mut RingCache<i64, T>,
        conn: &Connection,
        miss_int: &mut HashMap<(&'static str, i64), ()>,
        tbl: &'static str,
        key: i64,
    ) -> Option<Arc<T>> {
        if let Some(hit) = cache.get(&key) {
            return Some(hit);
        }
        if miss_int.contains_key(&(tbl, key)) {
            return None;
        }
        let json: Option<String> = conn
            .prepare_cached("SELECT data FROM kv_int WHERE tbl = ?1 AND key_id = ?2")
            .ok()?
            .query_row(params![tbl, key], |row| row.get(0))
            .optional()
            .ok()?;
        let Some(json) = json else {
            miss_int.insert((tbl, key), ());
            return None;
        };
        let parsed: T = serde_json::from_str(&json).ok()?;
        Some(cache.insert(key, parsed))
    }

    fn query_kv_str<T: DeserializeOwned>(
        cache: &mut RingCache<String, T>,
        conn: &Connection,
        miss_str: &mut HashMap<&'static str, HashSet<String>>,
        tbl: &'static str,
        key: &str,
    ) -> Option<Arc<T>> {
        if let Some(hit) = cache.get_borrowed(key) {
            return Some(hit);
        }
        if miss_str.get(tbl).is_some_and(|set| set.contains(key)) {
            return None;
        }
        let json: Option<String> = conn
            .prepare_cached("SELECT data FROM kv_str WHERE tbl = ?1 AND key_str = ?2")
            .ok()?
            .query_row(params![tbl, key], |row| row.get(0))
            .optional()
            .ok()?;
        let Some(json) = json else {
            miss_str
                .entry(tbl)
                .or_default()
                .insert(key.to_string());
            return None;
        };
        let parsed: T = serde_json::from_str(&json).ok()?;
        Some(cache.insert(key.to_string(), parsed))
    }

    pub fn get_damage(&self, id: i64) -> Option<Arc<crate::tables::damage::Damage>> {
        let mut g = self.inner.lock().ok()?;
        let g = &mut *g;
        Self::query_kv_i64(&mut g.damage_cache, &g.conn, &mut g.miss_int, "Damage", id)
    }

    pub fn get_base_property(&self, id: i32) -> Option<Arc<BaseProperty>> {
        let mut g = self.inner.lock().ok()?;
        let g = &mut *g;
        Self::query_kv_int(
            &mut g.base_prop_cache,
            &g.conn,
            &mut g.miss_int,
            "BaseProperty",
            id,
        )
    }

    pub fn get_trail_phantom_prop(&self, id: i32) -> Option<Arc<TrailPhantomProp>> {
        let mut g = self.inner.lock().ok()?;
        let g = &mut *g;
        Self::query_kv_int(
            &mut g.trail_phantom_cache,
            &g.conn,
            &mut g.miss_int,
            "TrailPhantomProp",
            id,
        )
    }

    pub fn get_model_config_preload(&self, id: i32) -> Option<Arc<ModelConfigPreload>> {
        let mut g = self.inner.lock().ok()?;
        let g = &mut *g;
        Self::query_kv_int(
            &mut g.model_preload_cache,
            &g.conn,
            &mut g.miss_int,
            "ModelConfigPreload",
            id,
        )
    }

    pub fn get_condition(&self, id: i32) -> Option<Arc<Condition>> {
        let mut g = self.inner.lock().ok()?;
        let g = &mut *g;
        Self::query_kv_int(
            &mut g.cond_cache,
            &g.conn,
            &mut g.miss_int,
            "Condition",
            id,
        )
    }

    pub fn get_condition_group(&self, id: i32) -> Option<Arc<ConditionGroup>> {
        let mut g = self.inner.lock().ok()?;
        let g = &mut *g;
        Self::query_kv_int(
            &mut g.cond_grp_cache,
            &g.conn,
            &mut g.miss_int,
            "ConditionGroup",
            id,
        )
    }

    pub fn get_passive_skill(&self, id: i64) -> Option<Arc<PassiveSkill>> {
        let mut g = self.inner.lock().ok()?;
        let g = &mut *g;
        Self::query_kv_i64(
            &mut g.passive_cache,
            &g.conn,
            &mut g.miss_int,
            "PassiveSkill",
            id,
        )
    }

    pub fn get_drop_package(&self, id: i32) -> Option<Arc<DropPackage>> {
        let mut g = self.inner.lock().ok()?;
        let g = &mut *g;
        Self::query_kv_int(
            &mut g.drop_pkg_cache,
            &g.conn,
            &mut g.miss_int,
            "DropPackage",
            id,
        )
    }

    pub fn get_drop_group(&self, id: i32) -> Option<Arc<DropGroup>> {
        let mut g = self.inner.lock().ok()?;
        let g = &mut *g;
        Self::query_kv_int(
            &mut g.drop_grp_cache,
            &g.conn,
            &mut g.miss_int,
            "DropGroup",
            id,
        )
    }

    pub fn get_flow(&self, id: &str) -> Option<Arc<Flow>> {
        let mut g = self.inner.lock().ok()?;
        let g = &mut *g;
        Self::query_kv_str(&mut g.flow_cache, &g.conn, &mut g.miss_str, "Flow", id)
    }

    pub fn get_ai_state_machine_config(&self, id: &str) -> Option<Arc<AiStateMachineConfig>> {
        let mut g = self.inner.lock().ok()?;
        let g = &mut *g;
        Self::query_kv_str(
            &mut g.ai_fsm_cache,
            &g.conn,
            &mut g.miss_str,
            "AiStateMachineConfig",
            id,
        )
    }

    pub fn read_raw_file(&self, name: &str) -> Option<String> {
        let guard = self.inner.lock().ok()?;
        guard
            .conn
            .prepare_cached("SELECT data FROM raw_files WHERE name = ?1")
            .ok()?
            .query_row(params![name], |row| row.get(0))
            .optional()
            .ok()?
    }

    pub fn read_kv_table_rows(&self, tbl: &str) -> Option<Vec<String>> {
        let guard = self.inner.lock().ok()?;
        let mut out = Vec::new();
        if let Ok(mut stmt) = guard
            .conn
            .prepare_cached("SELECT data FROM kv_int WHERE tbl = ?1")
            && let Ok(mut rows) = stmt.query(params![tbl])
        {
            while let Ok(Some(row)) = rows.next() {
                if let Ok(raw) = row.get::<_, String>(0) {
                    out.push(raw);
                }
            }
        }
        if !out.is_empty() {
            return Some(out);
        }
        if let Ok(mut stmt) = guard
            .conn
            .prepare_cached("SELECT data FROM kv_str WHERE tbl = ?1")
            && let Ok(mut rows) = stmt.query(params![tbl])
        {
            while let Ok(Some(row)) = rows.next() {
                if let Ok(raw) = row.get::<_, String>(0) {
                    out.push(raw);
                }
            }
        }
        (!out.is_empty()).then_some(out)
    }

    pub fn query_node_tree_owners(&self, kind: i32) -> Result<Vec<i32>, SqliteError> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stmt = guard
            .conn
            .prepare_cached("SELECT DISTINCT owner_id FROM node_trees WHERE kind = ?1")?;
        let mut rows = stmt.query(params![kind])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(row.get(0)?);
        }
        Ok(out)
    }

    pub fn has_node_tree_owner(&self, kind: i32, owner_id: i32) -> bool {
        let Ok(guard) = self.inner.lock() else {
            return false;
        };
        let Ok(mut stmt) = guard
            .conn
            .prepare_cached("SELECT 1 FROM node_trees WHERE kind = ?1 AND owner_id = ?2 LIMIT 1")
        else {
            return false;
        };
        stmt.query_row(params![kind, owner_id], |_| Ok(()))
            .optional()
            .ok()
            .flatten()
            .is_some()
    }

    pub fn query_node_tree_data_slices(
        &self,
        kind: i32,
        owner_id: i32,
    ) -> Result<Vec<String>, SqliteError> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stmt = guard.conn.prepare_cached(
            "SELECT data FROM node_trees WHERE kind = ?1 AND owner_id = ?2 ORDER BY seq",
        )?;
        let mut rows = stmt.query(params![kind, owner_id])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(row.get(0)?);
        }
        Ok(out)
    }

    pub fn query_node_tree_pure_twin(
        &self,
        kind: i32,
        owner_id: i32,
    ) -> Result<Option<i32>, SqliteError> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stmt = match guard.conn.prepare_cached(
            "SELECT pure_owner_id FROM node_tree_twins WHERE kind = ?1 AND broken_owner_id = ?2",
        ) {
            Ok(s) => s,
            Err(e) if is_missing_table_err(&e) => return Ok(None),
            Err(e) => return Err(SqliteError::from(e)),
        };
        stmt.query_row(params![kind, owner_id], |row| row.get(0))
            .optional()
            .map_err(SqliteError::from)
    }

    pub fn query_node_tree_twin_order(
        &self,
        kind: i32,
        pure_owner_id: i32,
    ) -> Result<Vec<(i32, i32)>, SqliteError> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stmt = match guard.conn.prepare_cached(
            "SELECT CAST(json_extract(data, '$.Id') AS INTEGER), \
             COALESCE(CAST(json_extract(data, '$.ParentNodeId') AS INTEGER), 0) \
             FROM node_trees WHERE kind = ?1 AND owner_id = ?2 ORDER BY seq",
        ) {
            Ok(s) => s,
            Err(e) if is_missing_table_err(&e) => return Ok(Vec::new()),
            Err(e) => return Err(SqliteError::from(e)),
        };
        let mut rows = stmt.query(params![kind, pure_owner_id])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            if let Some(id) = row.get::<_, Option<i32>>(0)? {
                let parent_id: i32 = row.get(1)?;
                out.push((id, parent_id));
            }
        }
        Ok(out)
    }

    /// Queries `(id, parent_id, node_type)` tuples in authored `seq` order without parsing full node JSON.
    pub fn query_node_tree_skeleton(
        &self,
        kind: i32,
        owner_id: i32,
    ) -> Result<Vec<(i32, i32, String)>, SqliteError> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stmt = match guard.conn.prepare_cached(
            "SELECT CAST(json_extract(data, '$.Id') AS INTEGER), \
             COALESCE(CAST(json_extract(data, '$.ParentNodeId') AS INTEGER), 0), \
             COALESCE(CAST(json_extract(data, '$.Type') AS TEXT), '') \
             FROM node_trees WHERE kind = ?1 AND owner_id = ?2 ORDER BY seq",
        ) {
            Ok(s) => s,
            Err(e) if is_missing_table_err(&e) => return Ok(Vec::new()),
            Err(e) => return Err(SqliteError::from(e)),
        };
        let mut rows = stmt.query(params![kind, owner_id])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            if let Some(id) = row.get::<_, Option<i32>>(0)? {
                let parent_id: i32 = row.get(1)?;
                let node_type: String = row.get(2)?;
                out.push((id, parent_id, node_type));
            }
        }
        Ok(out)
    }

    /// Returns cached `(owner_id, node_count)` pairs for `kind` using an index scan on `node_trees`.
    pub fn query_node_tree_owner_counts(&self, kind: i32) -> Result<Vec<(i32, usize)>, SqliteError> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(cached) = guard.owner_node_counts.get(&kind) {
            return Ok(cached.clone());
        }
        let mut out = Vec::new();
        {
            let mut stmt = match guard.conn.prepare_cached(
                "SELECT owner_id, COUNT(*) FROM node_trees WHERE kind = ?1 GROUP BY owner_id",
            ) {
                Ok(s) => s,
                Err(e) if is_missing_table_err(&e) => return Ok(Vec::new()),
                Err(e) => return Err(SqliteError::from(e)),
            };
            let mut rows = stmt.query(params![kind])?;
            while let Some(row) = rows.next()? {
                let owner_id: i32 = row.get(0)?;
                let cnt_i64: i64 = row.get(1)?;
                out.push((owner_id, usize::try_from(cnt_i64.max(0)).unwrap_or(0)));
            }
        }
        guard.owner_node_counts.insert(kind, out.clone());
        Ok(out)
    }

    pub fn get_cached_subset_pure_twin(&self, kind: i32, owner_id: i32) -> Option<Option<i32>> {
        let guard = self.inner.lock().ok()?;
        guard.subset_twin_cache.get(&(kind, owner_id)).copied()
    }

    pub fn set_cached_subset_pure_twin(&self, kind: i32, owner_id: i32, pure_id: Option<i32>) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.subset_twin_cache.insert((kind, owner_id), pure_id);
        }
    }

    pub fn query_plot_handbook_steps(
        &self,
        quest_id: i32,
    ) -> Result<Vec<PlotHandbookStep>, SqliteError> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stmt = match guard.conn.prepare_cached(
            "SELECT step_idx, tid_tip, flow_list, flow_id, state_id \
             FROM plot_handbook_steps WHERE quest_id = ?1 ORDER BY step_idx",
        ) {
            Ok(s) => s,
            Err(e) if is_missing_table_err(&e) => return Ok(Vec::new()),
            Err(e) => return Err(SqliteError::from(e)),
        };
        let mut rows = stmt.query(params![quest_id])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(PlotHandbookStep {
                step_idx: row.get(0)?,
                tid_tip: row.get(1)?,
                flow_list: row.get(2)?,
                flow_id: row.get(3)?,
                state_id: row.get(4)?,
            });
        }
        Ok(out)
    }

    pub fn query_flow_state_json(&self, state_key: &str) -> Result<Option<String>, SqliteError> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stmt = guard
            .conn
            .prepare_cached("SELECT data FROM kv_str WHERE tbl = 'FlowState' AND key_str = ?1")?;
        stmt.query_row(params![state_key], |row| row.get(0))
            .optional()
            .map_err(SqliteError::from)
    }

    /// Returns the authored `States` ID list for a `Flow` entry (`"{FlowListName}_{FlowId}"`).
    pub fn query_flow_states_order(&self, flow_key: &str) -> Result<Option<Vec<i32>>, SqliteError> {
        #[derive(serde::Deserialize)]
        struct FlowStatesOnly {
            #[serde(default, rename = "States")]
            states: Option<Vec<i32>>,
        }

        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stmt = guard
            .conn
            .prepare_cached("SELECT data FROM kv_str WHERE tbl = 'Flow' AND key_str = ?1")?;
        let Some(raw) = stmt
            .query_row(params![flow_key], |row| row.get::<_, String>(0))
            .optional()
            .map_err(SqliteError::from)?
        else {
            return Ok(None);
        };
        let Ok(parsed) = serde_json::from_str::<FlowStatesOnly>(&raw) else {
            return Ok(None);
        };
        Ok(parsed.states)
    }

    /// Queries the world position `[x, y, z]` (in cm) for the first `level_entities` row matching `entity_id`.
    pub fn query_level_entity_pos(&self, entity_id: i64) -> Result<Option<[f32; 3]>, SqliteError> {
        #[derive(serde::Deserialize)]
        struct TransformVec {
            #[serde(default, rename = "X")]
            x: f64,
            #[serde(default, rename = "Y")]
            y: f64,
            #[serde(default, rename = "Z")]
            z: f64,
        }
        #[derive(serde::Deserialize)]
        struct EntityTransformOnly {
            #[serde(default, rename = "Transform")]
            transform: Vec<TransformVec>,
        }

        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stmt = guard
            .conn
            .prepare_cached("SELECT data FROM level_entities WHERE entity_id = ?1 LIMIT 1")?;
        let Some(raw) = stmt
            .query_row(params![entity_id], |row| row.get::<_, String>(0))
            .optional()
            .map_err(SqliteError::from)?
        else {
            return Ok(None);
        };
        let Ok(parsed) = serde_json::from_str::<EntityTransformOnly>(&raw) else {
            return Ok(None);
        };
        let Some(pos) = parsed.transform.first() else {
            return Ok(None);
        };
        let x = pos.x as f32 / 100.0;
        let y = pos.y as f32 / 100.0;
        let z = pos.z as f32 / 100.0;
        if x.is_finite() && y.is_finite() && z.is_finite() {
            Ok(Some([x, y, z]))
        } else {
            Ok(None)
        }
    }

    /// Queries all `(map_id, [x, y, z])` world positions (in cm) matching `entity_id`.
    pub fn query_level_entity_positions(
        &self,
        entity_id: i64,
    ) -> Result<Vec<(i32, [f32; 3])>, SqliteError> {
        #[derive(serde::Deserialize)]
        struct TransformVec {
            #[serde(default, rename = "X")]
            x: f64,
            #[serde(default, rename = "Y")]
            y: f64,
            #[serde(default, rename = "Z")]
            z: f64,
        }
        #[derive(serde::Deserialize)]
        struct EntityTransformOnly {
            #[serde(default, rename = "Transform")]
            transform: Vec<TransformVec>,
        }

        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stmt = guard
            .conn
            .prepare_cached("SELECT map_id, data FROM level_entities WHERE entity_id = ?1")?;
        let mut rows = stmt.query(params![entity_id]).map_err(SqliteError::from)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(SqliteError::from)? {
            let map_id: i32 = row.get(0).map_err(SqliteError::from)?;
            let raw: String = row.get(1).map_err(SqliteError::from)?;
            let Ok(parsed) = serde_json::from_str::<EntityTransformOnly>(&raw) else {
                continue;
            };
            let Some(pos) = parsed.transform.first() else {
                continue;
            };
            let x = pos.x as f32 / 100.0;
            let y = pos.y as f32 / 100.0;
            let z = pos.z as f32 / 100.0;
            if x.is_finite() && y.is_finite() && z.is_finite() {
                out.push((map_id, [x, y, z]));
            }
        }
        Ok(out)
    }

    /// Queries follow-up actions triggered when `entity_id` reaches `state` via
    /// `LevelSequenceFrameEventComponent` (`ForwardSections`) or `ConditionListenerComponent`.
    pub fn query_level_entity_state_trigger_actions(
        &self,
        entity_id: i64,
        state: &str,
    ) -> Result<Vec<serde_json::Value>, SqliteError> {
        self.query_level_entity_state_trigger_actions_in_map(None, entity_id, state)
    }

    /// Queries follow-up actions triggered when `entity_id` (optionally scoped to `map_id`) reaches `state` via
    /// `LevelSequenceFrameEventComponent` (`ForwardSections`) or `ConditionListenerComponent`, including template inheritance.
    pub fn query_level_entity_state_trigger_actions_in_map(
        &self,
        map_id: Option<i32>,
        entity_id: i64,
        state: &str,
    ) -> Result<Vec<serde_json::Value>, SqliteError> {
        let raw_rows: Vec<(String, Option<String>)> = {
            let guard = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut collected = Vec::new();
            if let Some(mid) = map_id {
                let mut stmt = guard.conn.prepare_cached(
                    "SELECT le.data, (SELECT tc.data FROM template_configs tc WHERE tc.blueprint_type = le.blueprint_type LIMIT 1) \
                     FROM level_entities le WHERE le.map_id = ?1 AND le.entity_id = ?2",
                )?;
                let mut rows = stmt.query(params![mid, entity_id]).map_err(SqliteError::from)?;
                while let Some(row) = rows.next().map_err(SqliteError::from)? {
                    collected.push((
                        row.get::<_, String>(0).map_err(SqliteError::from)?,
                        row.get::<_, Option<String>>(1).map_err(SqliteError::from)?,
                    ));
                }
            } else {
                let mut stmt = guard.conn.prepare_cached(
                    "SELECT le.data, (SELECT tc.data FROM template_configs tc WHERE tc.blueprint_type = le.blueprint_type LIMIT 1) \
                     FROM level_entities le WHERE le.entity_id = ?1",
                )?;
                let mut rows = stmt.query(params![entity_id]).map_err(SqliteError::from)?;
                while let Some(row) = rows.next().map_err(SqliteError::from)? {
                    collected.push((
                        row.get::<_, String>(0).map_err(SqliteError::from)?,
                        row.get::<_, Option<String>>(1).map_err(SqliteError::from)?,
                    ));
                }
            }
            collected
        };
        let has_trigger = |s: &str| {
            s.contains("LevelSequenceFrameEventComponent") || s.contains("ConditionListenerComponent")
        };
        let mut out = Vec::new();
        for (raw, tpl_raw) in raw_rows {
            if !has_trigger(&raw) && !tpl_raw.as_deref().is_some_and(has_trigger) {
                continue;
            }
            let entity_val = serde_json::from_str::<serde_json::Value>(&raw).ok();
            let tpl_val = tpl_raw
                .as_deref()
                .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok());
            let entity_comps = entity_val
                .as_ref()
                .and_then(|v| v.get("ComponentsData"))
                .and_then(|v| v.as_object());
            let tpl_comps = tpl_val
                .as_ref()
                .and_then(|v| v.get("ComponentsData"))
                .and_then(|v| v.as_object());
            if entity_comps.is_none() && tpl_comps.is_none() {
                continue;
            }
            if let Some(ls) = entity_comps
                .and_then(|c| c.get("LevelSequenceFrameEventComponent"))
                .or_else(|| tpl_comps.and_then(|c| c.get("LevelSequenceFrameEventComponent")))
                .and_then(|v| v.as_object())
                && let Some(secs) = ls.get("ForwardSections").and_then(|v| v.as_array())
            {
                let target_frame = secs.iter().find_map(|s| {
                    let sobj = s.as_object()?;
                    (sobj.get("Type").and_then(|v| v.as_str()) == Some("Mark")
                        && sobj.get("State").and_then(|v| v.as_str()) == Some(state))
                    .then(|| sobj.get("FrameId").and_then(|v| v.as_i64()))
                    .flatten()
                });
                if let Some(target_frame) = target_frame {
                    let init_state = entity_comps
                        .and_then(|c| c.get("EntityStateComponent"))
                        .or_else(|| tpl_comps.and_then(|c| c.get("EntityStateComponent")))
                        .and_then(|v| v.as_object())
                        .and_then(|o| o.get("State"))
                        .and_then(|v| v.as_str());
                    let init_frame = init_state
                        .and_then(|st| {
                            secs.iter().find_map(|s| {
                                let sobj = s.as_object()?;
                                (sobj.get("Type").and_then(|v| v.as_str()) == Some("Mark")
                                    && sobj.get("State").and_then(|v| v.as_str()) == Some(st))
                                .then(|| sobj.get("FrameId").and_then(|v| v.as_i64()))
                                .flatten()
                            })
                        })
                        .unwrap_or(i64::MIN);
                    if target_frame > init_frame {
                        let mut events: Vec<(i64, Vec<serde_json::Value>)> = secs
                            .iter()
                            .filter_map(|s| {
                                let sobj = s.as_object()?;
                                if sobj.get("Type").and_then(|v| v.as_str()) != Some("EventMark") {
                                    return None;
                                }
                                let fid = sobj.get("FrameId").and_then(|v| v.as_i64())?;
                                if fid <= init_frame || fid > target_frame {
                                    return None;
                                }
                                let acts = sobj
                                    .get("ActionList")
                                    .and_then(|v| v.as_array())
                                    .cloned()?;
                                (!acts.is_empty()).then_some((fid, acts))
                            })
                            .collect();
                        events.sort_by_key(|(fid, _)| *fid);
                        for (_, acts) in events {
                            out.extend(acts);
                        }
                    }
                }
            }
            if let Some(cl) = entity_comps
                .and_then(|c| c.get("ConditionListenerComponent"))
                .or_else(|| tpl_comps.and_then(|c| c.get("ConditionListenerComponent")))
                .and_then(|v| v.as_object())
                && let Some(listeners) = cl.get("Listeners").and_then(|v| v.as_array())
            {
                for l in listeners {
                    let Some(lobj) = l.as_object() else {
                        continue;
                    };
                    let matched = lobj
                        .get("Condition")
                        .and_then(|v| v.as_object())
                        .and_then(|c| c.get("Conditions"))
                        .and_then(|v| v.as_array())
                        .is_some_and(|arr| {
                            arr.iter().any(|item| {
                                let Some(iobj) = item.as_object() else {
                                    return false;
                                };
                                iobj.get("Type").and_then(|v| v.as_str())
                                    == Some("CompareEntitySelfState")
                                    && iobj
                                        .get("Compare")
                                        .and_then(|v| v.as_str())
                                        .is_none_or(|c| c == "Eq")
                                    && iobj.get("State").and_then(|v| v.as_str()) == Some(state)
                            })
                        });
                    if matched
                        && let Some(acts) = lobj.get("Actions").and_then(|v| v.as_array())
                    {
                        out.extend(acts.iter().cloned());
                    }
                }
            }
        }
        Ok(out)
    }

    /// Queries positive `HookEntityId` targets referenced by `TriggerHookPointSkill` actions
    /// inside an entity's `ComponentsData` (e.g. QTE trigger entities that drive slash hooks).
    pub fn query_level_entity_qte_hook_targets(
        &self,
        entity_id: i64,
    ) -> Result<Vec<i32>, SqliteError> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stmt = guard
            .conn
            .prepare_cached("SELECT data FROM level_entities WHERE entity_id = ?1")?;
        let mut rows = stmt.query(params![entity_id]).map_err(SqliteError::from)?;
        let mut out = Vec::new();
        fn collect_hook_targets(val: &serde_json::Value, out: &mut Vec<i32>) {
            match val {
                serde_json::Value::Object(obj) => {
                    if obj.get("Type").and_then(|v| v.as_str()) == Some("TriggerHookPointSkill")
                        && let Some(hid) = obj
                            .get("HookEntityId")
                            .and_then(|v| v.as_i64())
                            .and_then(|v| i32::try_from(v).ok())
                            .filter(|&v| v > 0)
                        && !out.contains(&hid)
                    {
                        out.push(hid);
                    }
                    for v in obj.values() {
                        collect_hook_targets(v, out);
                    }
                }
                serde_json::Value::Array(arr) => {
                    for v in arr {
                        collect_hook_targets(v, out);
                    }
                }
                _ => {}
            }
        }
        while let Some(row) = rows.next().map_err(SqliteError::from)? {
            let raw: String = row.get(0).map_err(SqliteError::from)?;
            if !raw.contains("TriggerHookPointSkill") {
                continue;
            }
            let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
                continue;
            };
            if let Some(comps) = val.get("ComponentsData") {
                collect_hook_targets(comps, &mut out);
            }
        }
        Ok(out)
    }

    /// Returns candidate `level_entities.idx` values on `map_id` that may have large-AOI barriers
    /// or `SceneActorRefComponent` / `AirWallSpawnerComponent` (either directly in entity JSON or
    /// inherited from `BlueprintType` / `template_configs`).
    pub fn query_large_aoi_candidate_indices(
        &self,
        map_id: i32,
        extra_blueprints: &[String],
    ) -> Result<Vec<u32>, SqliteError> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        let mut bp_set: HashSet<String> = extra_blueprints
            .iter()
            .filter(|s| !s.is_empty())
            .cloned()
            .collect();
        {
            let mut tpl_stmt = guard.conn.prepare_cached(
                "SELECT DISTINCT blueprint_type FROM template_configs \
                 WHERE data LIKE '%SceneActorRefComponent%' OR data LIKE '%AirWallSpawnerComponent%'",
            )?;
            let mut rows = tpl_stmt.query([])?;
            while let Some(row) = rows.next()? {
                let bp: String = row.get(0)?;
                if !bp.is_empty() {
                    bp_set.insert(bp);
                }
            }
        }

        let mut seen = HashSet::new();
        let mut out = Vec::new();
        {
            let mut le_stmt = guard.conn.prepare_cached(
                "SELECT idx FROM level_entities WHERE map_id = ?1 AND spawnable = 1 \
                 AND (data LIKE '%SceneActorRefComponent%' OR data LIKE '%AirWallSpawnerComponent%')",
            )?;
            let mut rows = le_stmt.query(params![map_id])?;
            while let Some(row) = rows.next()? {
                let idx_i64: i64 = row.get(0)?;
                if let Ok(idx) = u32::try_from(idx_i64)
                    && seen.insert(idx)
                {
                    out.push(idx);
                }
            }
        }

        if !bp_set.is_empty() {
            let mut all_bps: Vec<String> = bp_set.into_iter().collect();
            all_bps.sort_unstable();
            for chunk in all_bps.chunks(500) {
                let placeholders: String = (0..chunk.len())
                    .map(|i| format!("?{}", i + 2))
                    .collect::<Vec<_>>()
                    .join(",");
                let sql = format!(
                    "SELECT idx FROM level_entities WHERE map_id = ?1 AND spawnable = 1 \
                     AND blueprint_type IN ({placeholders})"
                );
                let mut stmt = guard.conn.prepare(&sql)?;
                let mut bind_vals: Vec<rusqlite::types::Value> = Vec::with_capacity(1 + chunk.len());
                bind_vals.push(rusqlite::types::Value::Integer(i64::from(map_id)));
                for bp in chunk {
                    bind_vals.push(rusqlite::types::Value::Text(bp.clone()));
                }
                let mut rows = stmt.query(rusqlite::params_from_iter(bind_vals))?;
                while let Some(row) = rows.next()? {
                    let idx_i64: i64 = row.get(0)?;
                    if let Ok(idx) = u32::try_from(idx_i64)
                        && seen.insert(idx)
                    {
                        out.push(idx);
                    }
                }
            }
        }
        Ok(out)
    }

    pub fn query_entity_group_rows(&self) -> Result<Vec<(i32, i64, String)>, SqliteError> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stmt = guard.conn.prepare_cached(
            "SELECT map_id, entity_id, data FROM level_entities \
             WHERE data LIKE '%EntityGroupComponent%' \
             OR blueprint_type IN (SELECT DISTINCT blueprint_type FROM template_configs WHERE data LIKE '%EntityGroupComponent%')",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push((row.get(0)?, row.get(1)?, row.get(2)?));
        }
        Ok(out)
    }

    pub fn query_target_gear_group_rows(&self) -> Result<Vec<(i32, i64, String)>, SqliteError> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stmt = guard.conn.prepare_cached(
            "SELECT map_id, entity_id, data FROM level_entities \
             WHERE data LIKE '%TargetGearGroupComponent%' \
             OR blueprint_type IN (SELECT DISTINCT blueprint_type FROM template_configs WHERE data LIKE '%TargetGearGroupComponent%')",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push((row.get(0)?, row.get(1)?, row.get(2)?));
        }
        Ok(out)
    }

    pub fn query_exit_config_rows(&self) -> Result<Vec<(i32, i64, String)>, SqliteError> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stmt = guard.conn.prepare_cached(
            "SELECT map_id, entity_id, data FROM level_entities \
             WHERE data LIKE '%ExitConfig%' \
             OR blueprint_type IN (SELECT DISTINCT blueprint_type FROM template_configs WHERE data LIKE '%ExitConfig%')",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push((row.get(0)?, row.get(1)?, row.get(2)?));
        }
        Ok(out)
    }

    pub fn query_passerby_spawner_rows(&self) -> Result<Vec<(i32, u32)>, SqliteError> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stmt = guard.conn.prepare_cached(
            "SELECT map_id, idx FROM level_entities \
             WHERE data LIKE '%PasserbyNpcSpawnComponent%' \
             OR blueprint_type IN (SELECT DISTINCT blueprint_type FROM template_configs WHERE data LIKE '%PasserbyNpcSpawnComponent%')",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push((row.get(0)?, row.get(1)?));
        }
        Ok(out)
    }

    /// Collects all FunctionIds unlocked by `OpenSystemFunction` node actions.
    pub fn query_action_opened_function_ids(&self) -> Result<Vec<i32>, SqliteError> {
        fn collect(val: &serde_json::Value, out: &mut HashSet<i32>) {
            match val {
                serde_json::Value::Object(map) => {
                    if map.get("Name").and_then(|v| v.as_str()) == Some("OpenSystemFunction")
                        && let Some(fid) = map
                            .get("Params")
                            .and_then(|p| p.get("FunctionId"))
                            .and_then(|v| v.as_i64())
                            .and_then(|v| i32::try_from(v).ok())
                        && fid > 0
                    {
                        out.insert(fid);
                    }
                    for v in map.values() {
                        collect(v, out);
                    }
                }
                serde_json::Value::Array(arr) => {
                    for v in arr {
                        collect(v, out);
                    }
                }
                _ => {}
            }
        }

        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stmt = guard.conn.prepare_cached(
            "SELECT data FROM node_trees WHERE data LIKE '%OpenSystemFunction%'",
        )?;
        let mut rows = stmt.query([])?;
        let mut ids = HashSet::new();
        while let Some(row) = rows.next()? {
            let raw: String = row.get(0)?;
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                collect(&val, &mut ids);
            }
        }
        Ok(ids.into_iter().collect())
    }

    /// Returns candidate twin IDs mapped from `RecallConfig` (`RecallQuests` for `kind=0`, `RecallLevels` for `kind=1`).
    pub fn query_recall_twin_candidates(&self, kind: i32, owner_id: i32) -> Vec<i32> {
        if owner_id <= 0 || (kind != 0 && kind != 1) {
            return Vec::new();
        }
        {
            let guard = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some((ref qmap, ref lmap)) = guard.recall_twins {
                let map = if kind == 0 { qmap } else { lmap };
                return map.get(&owner_id).cloned().unwrap_or_default();
            }
        }
        let raw_opt = self.read_raw_file("RecallConfig");
        let mut qmap: HashMap<i32, Vec<i32>> = HashMap::new();
        let mut lmap: HashMap<i32, Vec<i32>> = HashMap::new();
        if let Some(raw) = raw_opt
            && let Ok(rows) =
                serde_json::from_str::<Vec<crate::inline_tables::RecallConfig>>(&raw)
        {
            let insert_pair = |map: &mut HashMap<i32, Vec<i32>>, a: i32, b: i32| {
                if a <= 0 || b <= 0 || a == b {
                    return;
                }
                let entry_a = map.entry(a).or_default();
                if !entry_a.contains(&b) {
                    entry_a.push(b);
                }
                let entry_b = map.entry(b).or_default();
                if !entry_b.contains(&a) {
                    entry_b.push(a);
                }
            };
            for row in rows {
                for (rk, &orig_id) in &row.RecallQuests {
                    if let Ok(replay_id) = rk.parse::<i32>() {
                        insert_pair(&mut qmap, orig_id, replay_id);
                    }
                }
                for (rk, &orig_id) in &row.RecallLevels {
                    if let Ok(replay_id) = rk.parse::<i32>() {
                        insert_pair(&mut lmap, orig_id, replay_id);
                    }
                }
            }
            for list in qmap.values_mut().chain(lmap.values_mut()) {
                list.sort_unstable();
            }
        }
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (qref, lref) = guard.recall_twins.get_or_insert((qmap, lmap));
        let map = if kind == 0 { qref } else { lref };
        map.get(&owner_id).cloned().unwrap_or_default()
    }

    /// Lazily builds and caches Pure-DFS LevelPlay structural signatures for template-clone matching.
    pub fn get_or_build_lp_template_index(&self) -> Result<Arc<LpTemplateIndex>, SqliteError> {
        {
            let guard = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(ref idx) = guard.lp_template_index {
                return Ok(Arc::clone(idx));
            }
        }
        let mut by_owner: HashMap<i32, Vec<(i32, i32, String, String)>> = HashMap::new();
        {
            let guard = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut stmt = match guard.conn.prepare(
                "SELECT owner_id, \
                 CAST(json_extract(data, '$.Id') AS INTEGER), \
                 COALESCE(CAST(json_extract(data, '$.ParentNodeId') AS INTEGER), 0), \
                 COALESCE(CAST(json_extract(data, '$.Type') AS TEXT), ''), \
                 COALESCE(CAST(json_extract(data, '$.Condition.Type') AS TEXT), '') \
                 FROM node_trees WHERE kind = 1 ORDER BY owner_id, seq",
            ) {
                Ok(s) => s,
                Err(e) if is_missing_table_err(&e) => {
                    return Ok(Arc::new(LpTemplateIndex::default()));
                }
                Err(e) => return Err(SqliteError::from(e)),
            };
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let owner_id: i32 = row.get(0)?;
                let Some(nid) = row.get::<_, Option<i32>>(1)? else {
                    continue;
                };
                let pid: i32 = row.get(2)?;
                let ntype: String = row.get(3)?;
                let ctype: String = row.get(4)?;
                by_owner
                    .entry(owner_id)
                    .or_default()
                    .push((nid, pid, ntype, ctype));
            }
        }
        let mut pure_skels: HashMap<i32, Vec<(i32, i32, String, String)>> = HashMap::new();
        let mut pure_sets: HashMap<i32, HashSet<(i32, i32, String, String)>> = HashMap::new();
        let mut inv: HashMap<(i32, i32, String, String), Vec<i32>> = HashMap::new();
        for (owner_id, skel) in by_owner {
            if !is_genuine_pure_lp_skeleton(&skel) {
                continue;
            }
            let set: HashSet<(i32, i32, String, String)> = skel.iter().cloned().collect();
            for item in &set {
                if item.1 > 0 {
                    inv.entry(item.clone()).or_default().push(owner_id);
                }
            }
            pure_sets.insert(owner_id, set);
            pure_skels.insert(owner_id, skel);
        }
        let built = Arc::new(LpTemplateIndex {
            pure_skels,
            pure_sets,
            inv,
        });
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = guard
            .lp_template_index
            .get_or_insert_with(|| Arc::clone(&built));
        Ok(Arc::clone(entry))
    }

    /// Lazily resolves owning Quests/LevelPlays for `(map_id, entity_id)` from SQLite or `EntityOwnerData`.
    pub fn query_entity_owners(&self, map_id: i32, entity_id: i64) -> Vec<EntityOwnerRef> {
        {
            let guard = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(ref map) = guard.entity_owners_fallback {
                return map.get(&(map_id, entity_id)).cloned().unwrap_or_default();
            }
            match guard.conn.prepare_cached(
                "SELECT owner_type, owner_id FROM entity_owners WHERE map_id = ?1 AND entity_id = ?2",
            ) {
                Ok(mut stmt) => {
                    if let Ok(mut rows) = stmt.query(params![map_id, entity_id]) {
                        let mut out = Vec::new();
                        while let Ok(Some(row)) = rows.next() {
                            let otype: String = row.get(0).unwrap_or_default();
                            let oid: i32 = row.get(1).unwrap_or(0);
                            if otype == "Quest" && oid > 0 {
                                out.push(EntityOwnerRef::Quest(oid));
                            } else if otype == "LevelPlay" && oid > 0 {
                                out.push(EntityOwnerRef::LevelPlay(oid));
                            }
                        }
                        return out;
                    }
                }
                Err(e) if is_missing_table_err(&e) => {}
                Err(_) => return Vec::new(),
            }
        }
        let parsed_map = self
            .read_raw_file("EntityOwnerData")
            .map(|raw| parse_entity_owner_data(&raw))
            .unwrap_or_default();
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let map = guard.entity_owners_fallback.get_or_insert(parsed_map);
        map.get(&(map_id, entity_id)).cloned().unwrap_or_default()
    }

    /// Lazily resolves parent entity references for `(map_id, entity_id)` from SQLite or `ChildEntityOwnerData`.
    pub fn query_child_entity_parents(&self, map_id: i32, entity_id: i64) -> Vec<(i32, i64)> {
        {
            let guard = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(ref map) = guard.child_entity_owners_fallback {
                return map.get(&(map_id, entity_id)).cloned().unwrap_or_default();
            }
            match guard.conn.prepare_cached(
                "SELECT parent_map_id, parent_entity_id FROM child_entity_owners WHERE map_id = ?1 AND entity_id = ?2",
            ) {
                Ok(mut stmt) => {
                    if let Ok(mut rows) = stmt.query(params![map_id, entity_id]) {
                        let mut out = Vec::new();
                        while let Ok(Some(row)) = rows.next() {
                            let pmap: i32 = row.get(0).unwrap_or(0);
                            let peid: i64 = row.get(1).unwrap_or(0);
                            if peid > 0 {
                                out.push((pmap, peid));
                            }
                        }
                        return out;
                    }
                }
                Err(e) if is_missing_table_err(&e) => {}
                Err(_) => return Vec::new(),
            }
        }
        let parsed_map = self
            .read_raw_file("ChildEntityOwnerData")
            .map(|raw| parse_child_entity_owner_data(&raw))
            .unwrap_or_default();
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let map = guard
            .child_entity_owners_fallback
            .get_or_insert(parsed_map);
        map.get(&(map_id, entity_id)).cloned().unwrap_or_default()
    }
}

fn is_genuine_pure_lp_skeleton(skel: &[(i32, i32, String, String)]) -> bool {
    if skel.len() < 4 {
        return false;
    }
    let mut by_id: HashMap<i32, usize> = HashMap::with_capacity(skel.len());
    for (i, (id, _, _, _)) in skel.iter().enumerate() {
        if by_id.insert(*id, i).is_some() {
            return false;
        }
    }
    let mut roots: Vec<usize> = Vec::new();
    let mut ch_idxs: HashMap<i32, Vec<usize>> = HashMap::new();
    for (i, (_, pid, _, _)) in skel.iter().enumerate() {
        if *pid > 0 && by_id.contains_key(pid) {
            ch_idxs.entry(*pid).or_default().push(i);
        } else {
            roots.push(i);
        }
    }
    let mut visited = vec![false; skel.len()];
    let mut dfs_order = Vec::with_capacity(skel.len());
    let mut stack: Vec<usize> = roots.into_iter().rev().collect();
    while let Some(idx) = stack.pop() {
        if visited[idx] {
            continue;
        }
        visited[idx] = true;
        dfs_order.push(idx);
        if let Some(cids) = ch_idxs.get(&skel[idx].0) {
            for &cidx in cids.iter().rev() {
                if !visited[cidx] {
                    stack.push(cidx);
                }
            }
        }
    }
    for (i, &seen) in visited.iter().enumerate() {
        if !seen {
            dfs_order.push(i);
        }
    }
    if !dfs_order.iter().enumerate().all(|(i, &orig)| i == orig) {
        return false;
    }
    let any_parent_non_id = ch_idxs.values().any(|cids| {
        cids.len() > 1 && !cids.windows(2).all(|w| skel[w[0]].0 < skel[w[1]].0)
    });
    if !any_parent_non_id {
        return false;
    }
    let mut has_terminal = false;
    let mut any_seq_non_id = false;
    for (nid, _, ntype, _) in skel {
        if ntype != "Sequence" {
            continue;
        }
        let Some(cids) = ch_idxs.get(nid) else {
            continue;
        };
        let mut seen_t = false;
        let mut non_t_ids = Vec::new();
        for &cidx in cids {
            let nt = skel[cidx].2.as_str();
            if matches!(nt, "QuestSucceed" | "QuestFailed" | "Finish" | "Fail") {
                has_terminal = true;
                seen_t = true;
            } else {
                if seen_t {
                    return false;
                }
                non_t_ids.push(skel[cidx].0);
            }
        }
        if non_t_ids.len() > 1 && !non_t_ids.windows(2).all(|w| w[0] < w[1]) {
            any_seq_non_id = true;
        }
    }
    has_terminal && any_seq_non_id
}

fn parse_guid_map_entity(guid: &str) -> Option<(i32, i64)> {
    let (m_s, e_s) = guid.split_once('_')?;
    let map_id = m_s.parse::<i32>().ok()?;
    let entity_id = e_s.parse::<i64>().ok()?;
    Some((map_id, entity_id))
}

fn parse_entity_owner_data(raw: &str) -> HashMap<(i32, i64), Vec<EntityOwnerRef>> {
    #[allow(non_snake_case)]
    #[derive(serde::Deserialize)]
    struct OwnerItem {
        #[serde(default)]
        Type: String,
        #[serde(default)]
        QuestId: Option<i32>,
        #[serde(default)]
        LevelPlayId: Option<i32>,
    }
    #[allow(non_snake_case)]
    #[derive(serde::Deserialize)]
    struct Row {
        #[serde(default)]
        Guid: String,
        #[serde(default)]
        Owner: Vec<OwnerItem>,
    }
    let Ok(rows) = serde_json::from_str::<Vec<Row>>(raw) else {
        return HashMap::new();
    };
    let mut map: HashMap<(i32, i64), Vec<EntityOwnerRef>> = HashMap::with_capacity(rows.len());
    for row in rows {
        let Some(key) = parse_guid_map_entity(&row.Guid) else {
            continue;
        };
        let mut refs = Vec::new();
        for o in row.Owner {
            match o.Type.as_str() {
                "Quest" => {
                    if let Some(qid) = o.QuestId
                        && qid > 0
                    {
                        refs.push(EntityOwnerRef::Quest(qid));
                    }
                }
                "LevelPlay" => {
                    if let Some(lpid) = o.LevelPlayId
                        && lpid > 0
                    {
                        refs.push(EntityOwnerRef::LevelPlay(lpid));
                    }
                }
                _ => {}
            }
        }
        if !refs.is_empty() {
            map.insert(key, refs);
        }
    }
    map
}

fn parse_child_entity_owner_data(raw: &str) -> HashMap<(i32, i64), Vec<(i32, i64)>> {
    #[allow(non_snake_case)]
    #[derive(serde::Deserialize)]
    struct OwnerItem {
        #[serde(default)]
        Type: String,
        #[serde(default)]
        LevelId: Option<i32>,
        #[serde(default)]
        EntityId: Option<i64>,
    }
    #[allow(non_snake_case)]
    #[derive(serde::Deserialize)]
    struct Row {
        #[serde(default)]
        Guid: String,
        #[serde(default)]
        Owner: Vec<OwnerItem>,
    }
    let Ok(rows) = serde_json::from_str::<Vec<Row>>(raw) else {
        return HashMap::new();
    };
    let mut map: HashMap<(i32, i64), Vec<(i32, i64)>> = HashMap::with_capacity(rows.len());
    for row in rows {
        let Some(key) = parse_guid_map_entity(&row.Guid) else {
            continue;
        };
        let mut parents = Vec::new();
        for o in row.Owner {
            if o.Type == "Entity"
                && let Some(peid) = o.EntityId
                && peid > 0
            {
                parents.push((o.LevelId.unwrap_or(0), peid));
            }
        }
        if !parents.is_empty() {
            map.insert(key, parents);
        }
    }
    map
}

fn is_missing_table_err(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(_, Some(msg)) if msg.contains("no such table")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_cache_rotates_4_buckets_while_preserving_recent_handles() {
        #[derive(Debug)]
        struct Val {
            a: i32,
        }
        let mut cache = RingCache::<i32, Val>::new(2);
        let p1 = cache.insert(1, Val { a: 10 });
        let p2 = cache.insert(2, Val { a: 20 });
        assert_eq!(p1.a, 10);
        assert_eq!(p2.a, 20);

        for i in 3..10 {
            cache.insert(i, Val { a: i * 10 });
            if i == 8 {
                assert_eq!(cache.get(&1).unwrap().a, 10);
            }
        }
        assert!(cache.get(&1).is_none());
        assert_eq!(cache.get(&9).unwrap().a, 90);
    }

    #[test]
    fn assets_db_queries_real_db_when_built() {
        let db_path = test_assets_db_path();
        if !db_path.exists() {
            return;
        }
        let db = AssetsDb::open(&db_path).unwrap();
        let first = db.get_level_entity_by_idx(0).expect("first entity");
        let second = db.get_level_entity_by_idx(0).expect("cached entity");
        assert!(Arc::ptr_eq(&first, &second));

        let suns = db.query_sun_spirit_entities().unwrap();
        assert!(!suns.is_empty());
    }
}

#[cfg(test)]
pub(crate) fn test_assets_db_path() -> std::path::PathBuf {
    if let Some(p) = std::env::var_os("ASSETS_DB_PATH")
        && !p.is_empty()
    {
        return std::path::PathBuf::from(p);
    }
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/assets.db")
}
