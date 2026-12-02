use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::Value;

use crate::assets_db::AssetsDb;

const MAX_CACHED_OWNERS: usize = 4096;

#[derive(Debug, Clone, Copy)]
pub struct ByteSpan {
    pub offset: u64,
    pub len: u32,
}

#[derive(Debug, Clone)]
pub struct NodeEntry {
    pub id: i32,
    pub parent_id: i32,
    pub node_type: String,
    pub count: i32,
    pub reward_id: i32,
    pub data: Value,
}

#[derive(Default)]
struct CacheState {
    slots: HashMap<i32, Arc<Vec<NodeEntry>>>,
    order: VecDeque<i32>,
}

#[derive(Default)]
pub struct LazyNodeStore {
    db: Option<Arc<AssetsDb>>,
    db_owners: HashSet<i32>,
    has_db_owners: bool,
    kind: i32,
    file_path: PathBuf,
    owner_spans: HashMap<i32, Vec<ByteSpan>>,
    cache: Mutex<CacheState>,
}

impl LazyNodeStore {
    pub fn with_db(db: Arc<AssetsDb>, kind: i32, file_path: impl Into<PathBuf>) -> Self {
        let (db_owners, has_db_owners) = match db.query_node_tree_owners(kind) {
            Ok(ids) => (ids.into_iter().collect(), true),
            Err(_) => (HashSet::new(), false),
        };
        Self {
            db: Some(db),
            db_owners,
            has_db_owners,
            kind,
            file_path: file_path.into(),
            owner_spans: HashMap::new(),
            cache: Mutex::new(CacheState::default()),
        }
    }

    pub fn from_file(kind: i32, file_path: impl Into<PathBuf>) -> std::io::Result<Self> {
        let path = file_path.into();
        let mut file = File::open(&path)?;
        let mut read_buf = [0u8; 64 * 1024];
        let mut owner_spans: HashMap<i32, Vec<ByteSpan>> = HashMap::new();

        let mut in_string = false;
        let mut escaped = false;
        let mut depth: i32 = 0;
        let mut obj_start: u64 = 0;
        let mut in_object = false;
        let mut header_buf: Vec<u8> = Vec::with_capacity(512);
        let mut file_offset: u64 = 0;

        loop {
            let n = file.read(&mut read_buf)?;
            if n == 0 {
                break;
            }
            for (i, &ch) in read_buf[..n].iter().enumerate() {
                let abs_pos = file_offset + i as u64;
                if in_object && header_buf.len() < 512 {
                    header_buf.push(ch);
                }
                if in_string {
                    if escaped {
                        escaped = false;
                    } else if ch == b'\\' {
                        escaped = true;
                    } else if ch == b'"' {
                        in_string = false;
                    }
                    continue;
                }
                match ch {
                    b'"' => in_string = true,
                    b'{' => {
                        if depth == 0 {
                            in_object = true;
                            obj_start = abs_pos;
                            header_buf.clear();
                            header_buf.push(b'{');
                        }
                        depth += 1;
                    }
                    b'}' => {
                        if depth > 0 {
                            depth -= 1;
                        }
                        if depth == 0 && in_object {
                            in_object = false;
                            let obj_end = abs_pos + 1;
                            let obj_len_u64 = obj_end - obj_start;
                            let owner_opt = parse_owner_id(&header_buf).or_else(|| {
                                if obj_len_u64 <= 512 || obj_len_u64 > 1024 * 1024 {
                                    return None;
                                }
                                let saved = file.stream_position().ok()?;
                                file.seek(SeekFrom::Start(obj_start)).ok()?;
                                let mut full_buf = vec![0u8; obj_len_u64 as usize];
                                file.read_exact(&mut full_buf).ok()?;
                                let _ = file.seek(SeekFrom::Start(saved));
                                parse_owner_id(&full_buf)
                            });
                            if let Some(owner_id) = owner_opt
                                && let Ok(obj_len) = u32::try_from(obj_len_u64)
                            {
                                owner_spans.entry(owner_id).or_default().push(ByteSpan {
                                    offset: obj_start,
                                    len: obj_len,
                                });
                            }
                            header_buf.clear();
                        }
                    }
                    _ => {}
                }
            }
            file_offset += n as u64;
        }

        Ok(Self {
            db: None,
            db_owners: HashSet::new(),
            has_db_owners: false,
            kind,
            file_path: path,
            owner_spans,
            cache: Mutex::new(CacheState::default()),
        })
    }

    pub fn has_owner(&self, owner_id: i32) -> bool {
        if self.db.is_some() {
            if self.has_db_owners {
                return self.db_owners.contains(&owner_id);
            }
            if let Some(db) = &self.db {
                return db.has_node_tree_owner(self.kind, owner_id);
            }
        }
        self.owner_spans.contains_key(&owner_id)
    }

    pub fn get_owner_nodes(&self, owner_id: i32) -> std::io::Result<Arc<Vec<NodeEntry>>> {
        let mut cache = self
            .cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(hit) = cache.slots.get(&owner_id) {
            return Ok(Arc::clone(hit));
        }

        let mut nodes = Vec::new();
        if let Some(db) = &self.db {
            let raw_slices = db
                .query_node_tree_data_slices(self.kind, owner_id)
                .map_err(std::io::Error::other)?;
            if raw_slices.is_empty() {
                let arc = Arc::new(Vec::new());
                if cache.order.len() >= MAX_CACHED_OWNERS
                    && let Some(oldest) = cache.order.pop_front()
                {
                    cache.slots.remove(&oldest);
                }
                cache.order.push_back(owner_id);
                cache.slots.insert(owner_id, Arc::clone(&arc));
                return Ok(arc);
            }
            for buf in raw_slices {
                let data_val: Value = serde_json::from_str(&buf)
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
                append_node_flattened(&mut nodes, data_val, None);
            }
        } else {
            let Some(spans) = self.owner_spans.get(&owner_id) else {
                return Ok(Arc::new(Vec::new()));
            };
            let mut file = File::open(&self.file_path)?;
            for span in spans {
                file.seek(SeekFrom::Start(span.offset))?;
                let mut buf = vec![0u8; span.len as usize];
                file.read_exact(&mut buf)?;
                let parsed: Value = serde_json::from_slice(&buf)
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
                if let Some(data_val) = parsed.as_object().and_then(|o| o.get("Data").cloned()) {
                    append_node_flattened(&mut nodes, data_val, None);
                }
            }
        }

        normalize_sequence_child_order_with_db(owner_id, &mut nodes, self.db.as_deref());
        let arc = Arc::new(nodes);

        if cache.order.len() >= MAX_CACHED_OWNERS
            && let Some(oldest) = cache.order.pop_front()
        {
            cache.slots.remove(&oldest);
        }
        cache.order.push_back(owner_id);
        cache.slots.insert(owner_id, Arc::clone(&arc));
        Ok(arc)
    }
}

pub fn append_node_flattened(
    nodes: &mut Vec<NodeEntry>,
    node_val: Value,
    override_parent: Option<i32>,
) {
    let Some(obj) = node_val.as_object() else {
        return;
    };
    let Some(id) = obj.get("Id").and_then(Value::as_i64).and_then(|v| i32::try_from(v).ok()) else {
        return;
    };
    let parent_id = override_parent.unwrap_or_else(|| {
        obj.get("ParentNodeId")
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok())
            .unwrap_or(0)
    });
    let node_type = obj
        .get("Type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let count = obj
        .get("Count")
        .and_then(Value::as_i64)
        .and_then(|v| i32::try_from(v).ok())
        .unwrap_or(1);
    let reward_id = obj
        .get("RewardId")
        .and_then(Value::as_i64)
        .and_then(|v| i32::try_from(v).ok())
        .unwrap_or(0);

    let children_vals = obj
        .get("Children")
        .and_then(Value::as_array)
        .cloned();
    let slots_nodes: Option<Vec<Value>> = obj.get("Slots").and_then(Value::as_array).map(|arr| {
        arr.iter()
            .filter_map(|s| s.as_object()?.get("Node").cloned())
            .collect()
    });

    let entry = NodeEntry {
        id,
        parent_id,
        node_type,
        count,
        reward_id,
        data: node_val,
    };
    if let Some(existing_idx) = nodes.iter().position(|n| n.id == id) {
        if override_parent.is_some() || (nodes[existing_idx].parent_id == 0 && parent_id != 0) {
            nodes[existing_idx] = entry;
        }
    } else {
        nodes.push(entry);
    }

    if let Some(children) = children_vals {
        for child_val in children {
            append_node_flattened(nodes, child_val, Some(id));
        }
    }
    if let Some(slot_nodes) = slots_nodes {
        for slot_node in slot_nodes {
            append_node_flattened(nodes, slot_node, Some(id));
        }
    }
}

/// Parses the `(bucket, lo)` prefix/sequence pair from a node's `TidTip`.
fn parse_tid_tip_parts(data: &Value) -> Option<(u64, u32)> {
    let tid = data.as_object()?.get("TidTip")?.as_str()?;
    let last_us = tid.rfind('_')?;
    let lo = tid[last_us + 1..].parse::<u32>().ok()?;
    let hi = tid[..last_us]
        .rfind('_')
        .and_then(|prev| tid[prev + 1..last_us].parse::<u32>().ok())
        .unwrap_or(0);
    let qtag = tid
        .strip_prefix("Quest_")
        .and_then(|rest| rest.split('_').next())
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    Some(((u64::from(qtag) << 32) | u64::from(hi), lo))
}

fn push_unique_i32(out: &mut Vec<i32>, v: i32) {
    if v > 0 && !out.contains(&v) {
        out.push(v);
    }
}

fn merge_unique_i32(dst: &mut Vec<i32>, src: &[i32]) {
    for &v in src {
        push_unique_i32(dst, v);
    }
}

fn merge_unique_vec<T: Clone + PartialEq>(dst: &mut Vec<T>, src: &[T]) {
    for item in src {
        if !dst.contains(item) {
            dst.push(item.clone());
        }
    }
}

fn collect_trial_char_ids(p: &serde_json::Map<String, Value>, out: &mut Vec<i32>) {
    let start_len = out.len();
    if let Some(arr) = p.get("CharacterGroupNew").and_then(Value::as_array) {
        for item in arr {
            if let Some(cid) = item
                .as_object()
                .and_then(|o| o.get("CharacterId"))
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok())
            {
                push_unique_i32(out, cid);
            }
        }
    }
    if let Some(arr) = p.get("CharacterGroup").and_then(Value::as_array) {
        for item in arr {
            if let Some(cid) = item.as_i64().and_then(|v| i32::try_from(v).ok()) {
                push_unique_i32(out, cid);
            }
        }
    }
    if out.len() == start_len
        && let Some(cid) = p
            .get("CharacterId")
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok())
    {
        push_unique_i32(out, cid);
    }
}

fn collect_param_entity_ids(params: &serde_json::Map<String, Value>, out: &mut Vec<i32>) {
    if let Some(eid) = params
        .get("EntityId")
        .and_then(Value::as_i64)
        .and_then(|v| i32::try_from(v).ok())
    {
        push_unique_i32(out, eid);
    }
    if let Some(eids) = params.get("EntityIds").and_then(Value::as_array) {
        for ev in eids {
            if let Some(eid) = ev.as_i64().and_then(|v| i32::try_from(v).ok()) {
                push_unique_i32(out, eid);
            }
        }
    }
}

fn is_world_hub_dungeon(dungeon_id: i32) -> bool {
    dungeon_id == 8
}

#[derive(Default)]
struct LookupCache<'a> {
    db: Option<&'a AssetsDb>,
    flow_orders: HashMap<String, Vec<i32>>,
    flow_states: HashMap<String, Option<Value>>,
    entity_positions: HashMap<i64, Option<[f32; 3]>>,
    entity_state_actions: HashMap<(i64, String), Vec<Value>>,
}

impl<'a> LookupCache<'a> {
    fn new(db: Option<&'a AssetsDb>) -> Self {
        Self {
            db,
            ..Default::default()
        }
    }

    fn flow_state_order_idx(&mut self, flow_key: &str, state_id: i32) -> Option<usize> {
        let states = if let Some(cached) = self.flow_orders.get(flow_key) {
            cached
        } else {
            let loaded = self
                .db
                .and_then(|db| db.query_flow_states_order(flow_key).ok().flatten())
                .unwrap_or_default();
            self.flow_orders
                .entry(flow_key.to_string())
                .or_insert(loaded)
        };
        states.iter().position(|&id| id == state_id)
    }

    fn flow_state_value(&mut self, state_key: &str) -> Option<Value> {
        if let Some(cached) = self.flow_states.get(state_key) {
            return cached.clone();
        }
        let loaded = self
            .db
            .and_then(|db| db.query_flow_state_json(state_key).ok().flatten())
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
        self.flow_states
            .entry(state_key.to_string())
            .or_insert_with(|| loaded.clone());
        loaded
    }

    fn level_entity_pos(&mut self, entity_id: i64) -> Option<[f32; 3]> {
        if entity_id <= 0 {
            return None;
        }
        if let Some(&cached) = self.entity_positions.get(&entity_id) {
            return cached;
        }
        let loaded = self
            .db
            .and_then(|db| db.query_level_entity_pos(entity_id).ok().flatten());
        self.entity_positions.insert(entity_id, loaded);
        loaded
    }

    fn level_entity_state_trigger_actions(&mut self, entity_id: i64, state: &str) -> Vec<Value> {
        if entity_id <= 0 || state.is_empty() {
            return Vec::new();
        }
        let key = (entity_id, state.to_string());
        if let Some(cached) = self.entity_state_actions.get(&key) {
            return cached.clone();
        }
        let loaded = self
            .db
            .and_then(|db| {
                db.query_level_entity_state_trigger_actions(entity_id, state)
                    .ok()
            })
            .unwrap_or_default();
        self.entity_state_actions.insert(key, loaded.clone());
        loaded
    }
}

#[derive(Clone, PartialEq, Eq)]
enum VarSource {
    SelfVar,
    Global,
    Other(i64),
}

#[derive(Clone, PartialEq, Eq)]
struct VarKey {
    source: VarSource,
    name: String,
}

fn parse_var_key(v: &serde_json::Map<String, Value>, owner_id: i32) -> Option<VarKey> {
    let src = v.get("Source").and_then(Value::as_str)?;
    match src {
        "Self" => v.get("Name").and_then(Value::as_str).map(|n| VarKey {
            source: VarSource::SelfVar,
            name: n.to_string(),
        }),
        "Global" => v
            .get("Keyword")
            .or_else(|| v.get("Name"))
            .and_then(Value::as_str)
            .map(|n| VarKey {
                source: VarSource::Global,
                name: n.to_string(),
            }),
        "Other" => {
            let rid = v.get("RefId").and_then(Value::as_i64).unwrap_or(0);
            let ref_type = v.get("RefType").and_then(Value::as_str);
            v.get("Name")
                .or_else(|| v.get("Keyword"))
                .and_then(Value::as_str)
                .map(|n| {
                    let source = if owner_id > 0
                        && rid == i64::from(owner_id)
                        && ref_type.is_none_or(|rt| matches!(rt, "Quest" | "LevelPlay"))
                    {
                        VarSource::SelfVar
                    } else {
                        VarSource::Other(rid)
                    };
                    VarKey {
                        source,
                        name: n.to_string(),
                    }
                })
        }
        _ => None,
    }
}

fn parse_const_val(v: &serde_json::Map<String, Value>) -> Option<(String, Option<f64>)> {
    if v.get("Source").and_then(Value::as_str) != Some("Constant") {
        return None;
    }
    let val = v.get("Value")?;
    let s = if let Some(b) = val.as_bool() {
        b.to_string()
    } else if let Some(st) = val.as_str() {
        st.to_string()
    } else {
        val.to_string()
    };
    let num = val.as_f64().filter(|f| f.is_finite());
    Some((s, num))
}

fn push_pos_obj(obj: &serde_json::Map<String, Value>, out: &mut Vec<[f32; 3]>) {
    if let (Some(x), Some(y), Some(z)) = (
        obj.get("X").and_then(Value::as_f64),
        obj.get("Y").and_then(Value::as_f64),
        obj.get("Z").and_then(Value::as_f64),
    ) && x.is_finite()
        && y.is_finite()
        && z.is_finite()
    {
        out.push([x as f32, y as f32, z as f32]);
    }
}

fn parse_node_dungeon_id(data: &Value) -> i32 {
    data.as_object()
        .and_then(|o| o.get("DungeonId"))
        .and_then(Value::as_i64)
        .and_then(|v| i32::try_from(v).ok())
        .filter(|&d| d > 0)
        .map_or(0, |d| if is_world_hub_dungeon(d) { 8 } else { d })
}

#[derive(Clone, Default)]
struct SlotSemantics {
    tp_dungeons: Vec<i32>,
    cond_dungeons: Vec<i32>,
    ne_dungeons: Vec<i32>,
    node_dungeons: Vec<i32>,
    exit_dungeon: bool,
    finish_dungeon: bool,
    enable_lps: Vec<i32>,
    check_lps: Vec<i32>,
    set_vars: Vec<(VarKey, String)>,
    cmp_vars: Vec<(VarKey, String)>,
    cmp_num_vars: Vec<(VarKey, f64)>,
    unlock_entities: Vec<i32>,
    interact_entities: Vec<i32>,
    add_items: Vec<i32>,
    handin_items: Vec<i32>,
    awake_entities: Vec<i32>,
    awake_finish_entities: Vec<i32>,
    destroy_entities: Vec<i32>,
    destroy_finish_entities: Vec<i32>,
    live_entities: Vec<i32>,
    hide_groups: Vec<String>,
    show_hided_groups: Vec<String>,
    hide_target_ranges: Vec<i32>,
    show_target_ranges: Vec<i32>,
    set_entity_states: Vec<(i32, String)>,
    check_entity_states: Vec<(i32, String)>,
    set_lift_targets: Vec<(i32, i32)>,
    check_lift_targets: Vec<(i32, i32)>,
    add_trials: Vec<i32>,
    rem_trials: Vec<i32>,
    add_guests: Vec<i32>,
    rem_guests: Vec<i32>,
    add_buffs: Vec<i32>,
    rem_buffs: Vec<i32>,
    disable_systems: Vec<i32>,
    enable_systems: Vec<i32>,
    disable_functions: Vec<String>,
    enable_functions: Vec<String>,
    enters_vehicle: bool,
    exits_vehicle: bool,
    checks_in_vehicle: bool,
    starts_supported_walk: bool,
    stops_supported_walk: bool,
    checks_supported_walk: bool,
    lock_time: bool,
    unlock_time: bool,
    adjust_camera: bool,
    restore_camera: bool,
    load_dls: Vec<i32>,
    unload_dls: Vec<i32>,
    load_sls: Vec<String>,
    unload_sls: Vec<String>,
    flow_states: Vec<(String, i32, Option<usize>)>,
    positions: Vec<[f32; 3]>,
    finish_tp_positions: Vec<[f32; 3]>,
    grav_exit_axes: Vec<String>,
    grav_cs_slot0_axes: Vec<String>,
    grav_track_axes: Vec<String>,
}

#[derive(Clone, Copy)]
struct CollectCtx {
    owner_id: i32,
    is_finish: bool,
    is_fail: bool,
    is_enter: bool,
    indirect_producer_only: bool,
    in_interact_opt: bool,
}

fn collect_grav_axes_from_cond(cond: &Value, out: &mut Vec<String>) {
    let Some(obj) = cond.as_object() else {
        return;
    };
    if obj.get("Type").and_then(Value::as_str) == Some("CheckEntityGravityDirection")
        && obj.get("IsNotInTargetDirection").and_then(Value::as_bool) != Some(true)
        && let Some(gd) = obj.get("GravityDirection").and_then(Value::as_object)
        && gd.get("Type").and_then(Value::as_str) == Some("WorldAxis")
        && let Some(ax) = gd.get("WorldAxis").and_then(Value::as_str)
        && !ax.is_empty()
        && !out.iter().any(|x| x == ax)
    {
        out.push(ax.to_string());
    }
    if let Some(nested) = obj.get("Condition") {
        collect_grav_axes_from_cond(nested, out);
    }
    if let Some(subs) = obj.get("Conditions").and_then(Value::as_array) {
        for sub in subs {
            collect_grav_axes_from_cond(sub, out);
        }
    }
}

fn collect_teleport_target_pos(
    params: &serde_json::Map<String, Value>,
    cache: &mut LookupCache<'_>,
    out: &mut Vec<[f32; 3]>,
) {
    let Some(tp_cfg) = params.get("TelePortConfig").and_then(Value::as_object) else {
        return;
    };
    if let Some(tp_pos) = tp_cfg.get("TargetPos").and_then(Value::as_object) {
        push_pos_obj(tp_pos, out);
        return;
    }
    if let Some(eid) = tp_cfg
        .get("GravityAndPosEntityId")
        .or_else(|| tp_cfg.get("LocationEntityId"))
        .or_else(|| tp_cfg.get("EntityId"))
        .and_then(Value::as_i64)
        && let Some(p) = cache.level_entity_pos(eid)
    {
        out.push(p);
        return;
    }
    if let Some(eids) = tp_cfg.get("EntityIds").and_then(Value::as_array)
        && let Some(eid) = eids.first().and_then(Value::as_i64)
        && let Some(p) = cache.level_entity_pos(eid)
    {
        out.push(p);
    }
}

impl SlotSemantics {
    fn merge_from(&mut self, other: &SlotSemantics) {
        merge_unique_i32(&mut self.tp_dungeons, &other.tp_dungeons);
        merge_unique_i32(&mut self.cond_dungeons, &other.cond_dungeons);
        merge_unique_i32(&mut self.ne_dungeons, &other.ne_dungeons);
        merge_unique_i32(&mut self.node_dungeons, &other.node_dungeons);
        self.exit_dungeon |= other.exit_dungeon;
        self.finish_dungeon |= other.finish_dungeon;
        merge_unique_i32(&mut self.enable_lps, &other.enable_lps);
        merge_unique_i32(&mut self.check_lps, &other.check_lps);
        merge_unique_vec(&mut self.set_vars, &other.set_vars);
        merge_unique_vec(&mut self.cmp_vars, &other.cmp_vars);
        merge_unique_vec(&mut self.cmp_num_vars, &other.cmp_num_vars);
        merge_unique_i32(&mut self.unlock_entities, &other.unlock_entities);
        merge_unique_i32(&mut self.interact_entities, &other.interact_entities);
        merge_unique_i32(&mut self.add_items, &other.add_items);
        merge_unique_i32(&mut self.handin_items, &other.handin_items);
        merge_unique_i32(&mut self.awake_entities, &other.awake_entities);
        merge_unique_i32(&mut self.awake_finish_entities, &other.awake_finish_entities);
        merge_unique_i32(&mut self.destroy_entities, &other.destroy_entities);
        merge_unique_i32(&mut self.destroy_finish_entities, &other.destroy_finish_entities);
        merge_unique_i32(&mut self.live_entities, &other.live_entities);
        merge_unique_vec(&mut self.hide_groups, &other.hide_groups);
        merge_unique_vec(&mut self.show_hided_groups, &other.show_hided_groups);
        merge_unique_i32(&mut self.hide_target_ranges, &other.hide_target_ranges);
        merge_unique_i32(&mut self.show_target_ranges, &other.show_target_ranges);
        merge_unique_vec(&mut self.set_entity_states, &other.set_entity_states);
        merge_unique_vec(&mut self.check_entity_states, &other.check_entity_states);
        merge_unique_vec(&mut self.set_lift_targets, &other.set_lift_targets);
        merge_unique_vec(&mut self.check_lift_targets, &other.check_lift_targets);
        merge_unique_i32(&mut self.add_trials, &other.add_trials);
        merge_unique_i32(&mut self.rem_trials, &other.rem_trials);
        merge_unique_i32(&mut self.add_guests, &other.add_guests);
        merge_unique_i32(&mut self.rem_guests, &other.rem_guests);
        merge_unique_i32(&mut self.add_buffs, &other.add_buffs);
        merge_unique_i32(&mut self.rem_buffs, &other.rem_buffs);
        merge_unique_i32(&mut self.disable_systems, &other.disable_systems);
        merge_unique_i32(&mut self.enable_systems, &other.enable_systems);
        merge_unique_vec(&mut self.disable_functions, &other.disable_functions);
        merge_unique_vec(&mut self.enable_functions, &other.enable_functions);
        self.enters_vehicle |= other.enters_vehicle;
        self.exits_vehicle |= other.exits_vehicle;
        self.checks_in_vehicle |= other.checks_in_vehicle;
        self.starts_supported_walk |= other.starts_supported_walk;
        self.stops_supported_walk |= other.stops_supported_walk;
        self.checks_supported_walk |= other.checks_supported_walk;
        self.lock_time |= other.lock_time;
        self.unlock_time |= other.unlock_time;
        self.adjust_camera |= other.adjust_camera;
        self.restore_camera |= other.restore_camera;
        merge_unique_i32(&mut self.load_dls, &other.load_dls);
        merge_unique_i32(&mut self.unload_dls, &other.unload_dls);
        merge_unique_vec(&mut self.load_sls, &other.load_sls);
        merge_unique_vec(&mut self.unload_sls, &other.unload_sls);
        merge_unique_vec(&mut self.flow_states, &other.flow_states);
        self.positions.extend_from_slice(&other.positions);
        self.finish_tp_positions
            .extend_from_slice(&other.finish_tp_positions);
        merge_unique_vec(&mut self.grav_exit_axes, &other.grav_exit_axes);
        merge_unique_vec(&mut self.grav_cs_slot0_axes, &other.grav_cs_slot0_axes);
        merge_unique_vec(&mut self.grav_track_axes, &other.grav_track_axes);
    }
    fn add_flow_ref(
        &mut self,
        cache: &mut LookupCache<'_>,
        fname: &str,
        fid: i32,
        sid: i32,
        ctx: CollectCtx,
        visited: &mut HashSet<String>,
    ) {
        if fname.is_empty() || fid <= 0 || sid < 0 {
            return;
        }
        let flow_key = format!("{fname}_{fid}");
        let idx = cache.flow_state_order_idx(&flow_key, sid);
        let entry = (flow_key.clone(), sid, idx);
        if !self.flow_states.contains(&entry) {
            self.flow_states.push(entry);
        }
        let state_key = format!("{flow_key}_{sid}");
        if visited.len() >= 8 || !visited.insert(state_key.clone()) {
            return;
        }
        if let Some(fs_val) = cache.flow_state_value(&state_key) {
            self.collect_actions(
                fs_val.get("Actions"),
                cache,
                CollectCtx {
                    is_enter: false,
                    ..ctx
                },
                Some((fname, fid)),
                visited,
            );
        }
    }

    fn collect_actions(
        &mut self,
        acts_opt: Option<&Value>,
        cache: &mut LookupCache<'_>,
        ctx: CollectCtx,
        current_flow: Option<(&str, i32)>,
        visited: &mut HashSet<String>,
    ) {
        let Some(arr) = acts_opt.and_then(Value::as_array) else {
            return;
        };
        for act in arr {
            let Some(aobj) = act.as_object() else {
                continue;
            };
            let Some(name) = aobj.get("Name").and_then(Value::as_str) else {
                continue;
            };
            let p_empty = serde_json::Map::new();
            let p = aobj
                .get("Params")
                .and_then(Value::as_object)
                .unwrap_or(&p_empty);

            match name {
                "TeleportDungeon" if !ctx.is_fail && !ctx.indirect_producer_only => {
                    self.exits_vehicle = true;
                    if let Some(did) = p
                        .get("DungeonId")
                        .and_then(Value::as_i64)
                        .and_then(|v| i32::try_from(v).ok())
                        && did > 0
                    {
                        if is_world_hub_dungeon(did) {
                            self.exit_dungeon = true;
                        } else {
                            push_unique_i32(&mut self.tp_dungeons, did);
                        }
                    }
                }
                "ExitDungeon" if !ctx.is_fail && !ctx.indirect_producer_only => {
                    self.exit_dungeon = true;
                    self.exits_vehicle = true;
                }
                "AwakeEntity" if !ctx.is_fail => {
                    let target = if ctx.is_finish {
                        &mut self.awake_finish_entities
                    } else {
                        &mut self.awake_entities
                    };
                    collect_param_entity_ids(p, target);
                }
                "SetEntityVisible" if !ctx.is_fail => {
                    let vis = p.get("Visible").and_then(Value::as_bool).unwrap_or(true);
                    if vis {
                        let target = if ctx.is_finish {
                            &mut self.awake_finish_entities
                        } else {
                            &mut self.awake_entities
                        };
                        collect_param_entity_ids(p, target);
                    } else if !ctx.is_enter && !ctx.indirect_producer_only {
                        let target = if ctx.is_finish {
                            &mut self.destroy_finish_entities
                        } else {
                            &mut self.destroy_entities
                        };
                        collect_param_entity_ids(p, target);
                    }
                }
                "ShowSpecificEntities" if !ctx.is_fail => {
                    let target = if ctx.is_finish {
                        &mut self.awake_finish_entities
                    } else {
                        &mut self.awake_entities
                    };
                    collect_param_entity_ids(p, target);
                }
                "HideSpecificEntities"
                    if !ctx.is_fail && !ctx.is_enter && !ctx.indirect_producer_only =>
                {
                    let target = if ctx.is_finish {
                        &mut self.destroy_finish_entities
                    } else {
                        &mut self.destroy_entities
                    };
                    collect_param_entity_ids(p, target);
                }
                "DestroyEntity" if !ctx.is_fail && !ctx.indirect_producer_only => {
                    let target = if ctx.is_finish {
                        &mut self.destroy_finish_entities
                    } else {
                        &mut self.destroy_entities
                    };
                    collect_param_entity_ids(p, target);
                }
                "BeginFlowTemplate" if !ctx.indirect_producer_only => {
                    if let Some(actors) = p.get("Actors").and_then(Value::as_array) {
                        for ac in actors {
                            if let Some(eid) = ac
                                .as_object()
                                .and_then(|o| o.get("EntityId"))
                                .and_then(Value::as_i64)
                                .and_then(|v| i32::try_from(v).ok())
                            {
                                push_unique_i32(&mut self.live_entities, eid);
                            }
                        }
                    }
                }
                "VehicleEnter" if !ctx.is_fail && !ctx.indirect_producer_only => {
                    if let Some(vt) = p.get("VehicleTarget").and_then(Value::as_object)
                        && let Some(tv) = vt
                            .get("VehicleId")
                            .and_then(Value::as_i64)
                            .and_then(|v| i32::try_from(v).ok())
                    {
                        push_unique_i32(&mut self.live_entities, tv);
                    }
                    if let Some(et) = p.get("EnteringTarget").and_then(Value::as_object) {
                        if let Some(tv) = et
                            .get("TargetVehicle")
                            .and_then(Value::as_i64)
                            .and_then(|v| i32::try_from(v).ok())
                        {
                            push_unique_i32(&mut self.live_entities, tv);
                        }
                        if et
                            .get("Type")
                            .and_then(Value::as_str)
                            .is_none_or(|t| t == "Player")
                        {
                            self.enters_vehicle = true;
                        }
                    } else {
                        self.enters_vehicle = true;
                    }
                }
                "VehicleExit" if !ctx.is_fail && !ctx.indirect_producer_only => {
                    self.exits_vehicle = true;
                }
                "VehicleMoveWithPathLine" if !ctx.is_fail && !ctx.indirect_producer_only => {
                    if p.get("ControlType")
                        .and_then(Value::as_object)
                        .and_then(|c| c.get("Type"))
                        .and_then(Value::as_str)
                        == Some("ExitPathMoving")
                    {
                        self.exits_vehicle = true;
                    }
                }
                "UnlockEntity" if !ctx.is_fail => {
                    collect_param_entity_ids(p, &mut self.unlock_entities)
                }
                "AddItem" if !ctx.is_fail => {
                    if let Some(items) = p.get("Items").and_then(Value::as_array) {
                        for item in items {
                            if let Some(iid) = item
                                .as_object()
                                .and_then(|o| o.get("ItemId"))
                                .and_then(Value::as_i64)
                                .and_then(|v| i32::try_from(v).ok())
                            {
                                push_unique_i32(&mut self.add_items, iid);
                            }
                        }
                    }
                    if let Some(iid) = p
                        .get("ItemId")
                        .and_then(Value::as_i64)
                        .and_then(|v| i32::try_from(v).ok())
                    {
                        push_unique_i32(&mut self.add_items, iid);
                    }
                }
                "ChangeEntityState" if !ctx.is_fail => {
                    if let Some(st) = p.get("State").and_then(Value::as_str) {
                        let mut eids = Vec::new();
                        collect_param_entity_ids(p, &mut eids);
                        for eid in eids {
                            let pair = (eid, st.to_string());
                            if !self.set_entity_states.contains(&pair) {
                                self.set_entity_states.push(pair);
                            }
                            if !ctx.indirect_producer_only {
                                push_unique_i32(&mut self.live_entities, eid);
                            }
                            if visited.len() < 8 {
                                let est_key = format!("est:{eid}:{st}");
                                if visited.insert(est_key) {
                                    let trig_acts = cache
                                        .level_entity_state_trigger_actions(i64::from(eid), st);
                                    if !trig_acts.is_empty() {
                                        self.collect_actions(
                                            Some(&Value::Array(trig_acts)),
                                            cache,
                                            CollectCtx {
                                                is_enter: false,
                                                indirect_producer_only: true,
                                                ..ctx
                                            },
                                            None,
                                            visited,
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
                "ChangeLiftTarget" if !ctx.is_fail => {
                    if let Some(loc) = p
                        .get("Location")
                        .and_then(Value::as_i64)
                        .and_then(|v| i32::try_from(v).ok())
                    {
                        let mut eids = Vec::new();
                        collect_param_entity_ids(p, &mut eids);
                        for eid in eids {
                            let pair = (eid, loc);
                            if !self.set_lift_targets.contains(&pair) {
                                self.set_lift_targets.push(pair);
                            }
                        }
                    }
                }
                "EnableLevelPlay" if !ctx.is_fail => {
                    if let Some(cfgs) = p.get("Configs").and_then(Value::as_array) {
                        for cfg in cfgs {
                            let Some(cobj) = cfg.as_object() else {
                                continue;
                            };
                            if cobj.get("Enable").and_then(Value::as_bool) != Some(false)
                                && let Some(lp) = cobj
                                    .get("LevelPlayId")
                                    .and_then(Value::as_i64)
                                    .and_then(|v| i32::try_from(v).ok())
                            {
                                push_unique_i32(&mut self.enable_lps, lp);
                            }
                        }
                    }
                }
                "HideGroup" if !ctx.indirect_producer_only => {
                    if let Some(gk) = p.get("GroupKey").and_then(Value::as_str)
                        && !gk.is_empty()
                        && !self.hide_groups.iter().any(|g| g == gk)
                    {
                        self.hide_groups.push(gk.to_string());
                    }
                }
                "ShowHidedGroup" if !ctx.indirect_producer_only => {
                    if let Some(gk) = p.get("GroupKey").and_then(Value::as_str)
                        && !gk.is_empty()
                        && !self.show_hided_groups.iter().any(|g| g == gk)
                    {
                        self.show_hided_groups.push(gk.to_string());
                    }
                }
                "HideTargetRange" if !ctx.indirect_producer_only => {
                    if let Some(rid) = p
                        .get("RangeEntity")
                        .and_then(Value::as_i64)
                        .and_then(|v| i32::try_from(v).ok())
                    {
                        push_unique_i32(&mut self.hide_target_ranges, rid);
                    }
                }
                "ShowTargetRange" if !ctx.indirect_producer_only => {
                    if let Some(rids) = p.get("RangeEntities").and_then(Value::as_array) {
                        for rv in rids {
                            if let Some(rid) = rv.as_i64().and_then(|v| i32::try_from(v).ok()) {
                                push_unique_i32(&mut self.show_target_ranges, rid);
                            }
                        }
                    }
                }
                "SetVar" if !ctx.is_fail => {
                    if let Some(vl) = p.get("VarLeft").and_then(Value::as_object)
                        && let Some(vr) = p.get("VarRight").and_then(Value::as_object)
                        && let Some(vk) = parse_var_key(vl, ctx.owner_id)
                        && let Some((val_str, num_opt)) = parse_const_val(vr)
                    {
                        let pair = (vk.clone(), val_str);
                        if !self.set_vars.contains(&pair) {
                            self.set_vars.push(pair);
                        }
                        if let Some(num) = num_opt
                            && num > 0.0
                        {
                            let num_pair = (vk, num);
                            if !self.cmp_num_vars.contains(&num_pair) {
                                self.cmp_num_vars.push(num_pair);
                            }
                        }
                    }
                }
                "AddTrialCharacter" if !ctx.is_fail => {
                    collect_trial_char_ids(p, &mut self.add_trials);
                }
                "RemoveTrialCharacter" if !ctx.is_fail && !ctx.indirect_producer_only => {
                    collect_trial_char_ids(p, &mut self.rem_trials);
                }
                "AddGuestCharacter" if !ctx.is_fail => {
                    if let Some(gid) = p
                        .get("GuestCharacterId")
                        .and_then(Value::as_i64)
                        .and_then(|v| i32::try_from(v).ok())
                    {
                        push_unique_i32(&mut self.add_guests, gid);
                    }
                }
                "RemoveGuestCharacter" if !ctx.is_fail && !ctx.indirect_producer_only => {
                    if let Some(gid) = p
                        .get("GuestCharacterId")
                        .and_then(Value::as_i64)
                        .and_then(|v| i32::try_from(v).ok())
                    {
                        push_unique_i32(&mut self.rem_guests, gid);
                    }
                }
                "AddBuffToPlayer" if !ctx.is_fail => {
                    if let Some(arr) = p.get("BuffIds").and_then(Value::as_array) {
                        for bv in arr {
                            if let Some(bid) = bv.as_i64().and_then(|v| i32::try_from(v).ok()) {
                                push_unique_i32(&mut self.add_buffs, bid);
                            }
                        }
                    }
                    if let Some(bid) = p
                        .get("BuffId")
                        .and_then(Value::as_i64)
                        .and_then(|v| i32::try_from(v).ok())
                    {
                        push_unique_i32(&mut self.add_buffs, bid);
                    }
                }
                "RemoveBuffFromPlayer" if !ctx.is_fail && !ctx.indirect_producer_only => {
                    if let Some(arr) = p.get("BuffIds").and_then(Value::as_array) {
                        for bv in arr {
                            if let Some(bid) = bv.as_i64().and_then(|v| i32::try_from(v).ok()) {
                                push_unique_i32(&mut self.rem_buffs, bid);
                            }
                        }
                    }
                    if let Some(bid) = p
                        .get("BuffId")
                        .and_then(Value::as_i64)
                        .and_then(|v| i32::try_from(v).ok())
                    {
                        push_unique_i32(&mut self.rem_buffs, bid);
                    }
                }
                "SetNpcGroupPerform" if !ctx.is_fail && !ctx.indirect_producer_only => {
                    if p.get("PerformType")
                        .and_then(Value::as_object)
                        .and_then(|pt| pt.get("Type"))
                        .and_then(Value::as_i64)
                        == Some(6)
                        && !ctx.in_interact_opt
                        && (ctx.is_finish || !ctx.is_enter)
                    {
                        self.starts_supported_walk = true;
                    }
                }
                "RemoveNpcGroupPerform" | "ClearNpcGroupPerform"
                    if !ctx.is_fail && !ctx.indirect_producer_only =>
                {
                    self.stops_supported_walk = true;
                }
                "SetAreaTimeState" if !ctx.is_fail => {
                    if p.get("SetAreaTimeConfig")
                        .and_then(Value::as_object)
                        .and_then(|c| c.get("LockTime"))
                        .is_some()
                    {
                        self.lock_time = true;
                    }
                }
                "SetTimeLockState" if !ctx.is_fail => {
                    match p.get("LockState").and_then(Value::as_str) {
                        Some("Lock") => self.lock_time = true,
                        Some("Unlock") if !ctx.indirect_producer_only => self.unlock_time = true,
                        _ => {}
                    }
                }
                "SetPlayerPos" if !ctx.is_fail && !ctx.is_enter && !ctx.indirect_producer_only => {
                    collect_teleport_target_pos(p, cache, &mut self.finish_tp_positions);
                }
                "EnableSystem" if !ctx.is_fail && !ctx.indirect_producer_only => {
                    if let Some(st) = p
                        .get("SystemType")
                        .and_then(Value::as_i64)
                        .and_then(|v| i32::try_from(v).ok())
                    {
                        if p.get("IsEnable").and_then(Value::as_bool) == Some(false) {
                            push_unique_i32(&mut self.disable_systems, st);
                        } else {
                            push_unique_i32(&mut self.enable_systems, st);
                        }
                    }
                }
                "EnableFunction" if !ctx.is_fail && !ctx.indirect_producer_only => {
                    if let Some(ft) = p.get("Type").and_then(Value::as_str)
                        && !ft.is_empty()
                    {
                        let target = if p.get("Enable").and_then(Value::as_bool) == Some(false) {
                            &mut self.disable_functions
                        } else {
                            &mut self.enable_functions
                        };
                        if !target.iter().any(|x| x == ft) {
                            target.push(ft.to_string());
                        }
                    }
                }
                "AdjustPlayerCamera" if !ctx.indirect_producer_only => {
                    self.adjust_camera = true;
                }
                "RestorePlayerCameraAdjustment" if !ctx.indirect_producer_only => {
                    self.restore_camera = true;
                }
                "SwitchDataLayers" if !ctx.indirect_producer_only => {
                    if let Some(dls) = p.get("LoadDataLayers").and_then(Value::as_array) {
                        for dv in dls {
                            if let Some(d) = dv.as_i64().and_then(|v| i32::try_from(v).ok()) {
                                push_unique_i32(&mut self.load_dls, d);
                            }
                        }
                    }
                    if let Some(dls) = p.get("UnloadDataLayers").and_then(Value::as_array) {
                        for dv in dls {
                            if let Some(d) = dv.as_i64().and_then(|v| i32::try_from(v).ok()) {
                                push_unique_i32(&mut self.unload_dls, d);
                            }
                        }
                    }
                }
                "SwitchSubLevels" if !ctx.indirect_producer_only => {
                    if let Some(sls) = p.get("LoadSubLevels").and_then(Value::as_array) {
                        for sv in sls {
                            if let Some(s) = sv.as_str()
                                && !self.load_sls.iter().any(|x| x == s)
                            {
                                self.load_sls.push(s.to_string());
                            }
                        }
                    }
                    if let Some(sls) = p.get("UnloadSubLevels").and_then(Value::as_array) {
                        for sv in sls {
                            if let Some(s) = sv.as_str()
                                && !self.unload_sls.iter().any(|x| x == s)
                            {
                                self.unload_sls.push(s.to_string());
                            }
                        }
                    }
                }
                "PlayFlow" if !ctx.indirect_producer_only => {
                    if let (Some(fname), Some(fid), Some(sid)) = (
                        p.get("FlowListName").and_then(Value::as_str),
                        p.get("FlowId").and_then(Value::as_i64).and_then(|v| i32::try_from(v).ok()),
                        p.get("StateId").and_then(Value::as_i64).and_then(|v| i32::try_from(v).ok()),
                    ) {
                        self.add_flow_ref(cache, fname, fid, sid, ctx, visited);
                    }
                }
                "ChangeState" => {
                    if let Some((fname, fid)) = current_flow
                        && let Some(sid) = p
                            .get("StateId")
                            .and_then(Value::as_i64)
                            .and_then(|v| i32::try_from(v).ok())
                    {
                        self.add_flow_ref(cache, fname, fid, sid, ctx, visited);
                    }
                }
                "AddFlowInteractOption" if !ctx.indirect_producer_only => {
                    if let Some(ty) = p
                        .get("Option")
                        .and_then(Value::as_object)
                        .and_then(|o| o.get("Type"))
                        .and_then(Value::as_object)
                    {
                        let opt_ctx = CollectCtx {
                            is_enter: false,
                            in_interact_opt: true,
                            ..ctx
                        };
                        match ty.get("Type").and_then(Value::as_str) {
                            Some("Flow") => {
                                if let Some(f) = ty.get("Flow").and_then(Value::as_object)
                                    && let (Some(fname), Some(fid), Some(sid)) = (
                                        f.get("FlowListName").and_then(Value::as_str),
                                        f.get("FlowId").and_then(Value::as_i64).and_then(|v| i32::try_from(v).ok()),
                                        f.get("StateId").and_then(Value::as_i64).and_then(|v| i32::try_from(v).ok()),
                                    )
                                {
                                    self.add_flow_ref(cache, fname, fid, sid, opt_ctx, visited);
                                }
                            }
                            Some("Actions") => {
                                self.collect_actions(
                                    ty.get("Actions"),
                                    cache,
                                    opt_ctx,
                                    current_flow,
                                    visited,
                                );
                            }
                            _ => {}
                        }
                    }
                }
                "AddPlayBubble" if !ctx.indirect_producer_only => {
                    if let Some(f) = p.get("Flow").and_then(Value::as_object)
                        && let (Some(fname), Some(fid), Some(sid)) = (
                            f.get("FlowListName").and_then(Value::as_str),
                            f.get("FlowId").and_then(Value::as_i64).and_then(|v| i32::try_from(v).ok()),
                            f.get("StateId").and_then(Value::as_i64).and_then(|v| i32::try_from(v).ok()),
                        )
                    {
                        self.add_flow_ref(cache, fname, fid, sid, ctx, visited);
                    }
                }
                _ => {}
            }

            if let Some(talk_items) = p.get("TalkItems").and_then(Value::as_array) {
                for ti in talk_items {
                    let Some(tobj) = ti.as_object() else {
                        continue;
                    };
                    if tobj.contains_key("Actions") {
                        self.collect_actions(
                            tobj.get("Actions"),
                            cache,
                            CollectCtx {
                                is_enter: false,
                                ..ctx
                            },
                            current_flow,
                            visited,
                        );
                    }
                    if let Some(opts) = tobj.get("Options").and_then(Value::as_array) {
                        for op in opts {
                            if let Some(oobj) = op.as_object()
                                && oobj.contains_key("Actions")
                            {
                                self.collect_actions(
                                    oobj.get("Actions"),
                                    cache,
                                    CollectCtx {
                                        is_enter: false,
                                        ..ctx
                                    },
                                    current_flow,
                                    visited,
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    fn collect_condition(
        &mut self,
        cond: &Value,
        cache: &mut LookupCache<'_>,
        owner_id: i32,
        visited: &mut HashSet<String>,
    ) {
        let Some(obj) = cond.as_object() else {
            return;
        };
        let cond_ctx = CollectCtx {
            owner_id,
            is_finish: false,
            is_fail: false,
            is_enter: false,
            indirect_producer_only: false,
            in_interact_opt: false,
        };
        match obj.get("Type").and_then(Value::as_str) {
            Some("EnterDungeon") => {
                if let Some(did) = obj
                    .get("EnterType")
                    .and_then(Value::as_object)
                    .and_then(|et| et.get("DungeonId"))
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                    && did > 0
                    && !is_world_hub_dungeon(did)
                {
                    push_unique_i32(&mut self.cond_dungeons, did);
                }
            }
            Some("FinishDungeon") => {
                if let Some(did) = obj
                    .get("Condition")
                    .and_then(Value::as_object)
                    .and_then(|c| c.get("DungeonId"))
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                    && did > 0
                    && !is_world_hub_dungeon(did)
                {
                    push_unique_i32(&mut self.cond_dungeons, did);
                }
                self.finish_dungeon = true;
            }
            Some("LeaveDungeon") => {
                self.exit_dungeon = true;
            }
            Some("CompareDungeonId") => {
                if let Some(did) = obj
                    .get("DungeonId")
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                    && did > 0
                {
                    let cmp_op = obj.get("Compare").and_then(Value::as_str).unwrap_or("Eq");
                    if cmp_op == "Eq" {
                        if is_world_hub_dungeon(did) {
                            self.exit_dungeon = true;
                        } else {
                            push_unique_i32(&mut self.cond_dungeons, did);
                        }
                    } else if cmp_op == "Ne" && !is_world_hub_dungeon(did) {
                        push_unique_i32(&mut self.ne_dungeons, did);
                    }
                }
            }
            Some("CheckLevelPlay") => {
                if let Some(lps) = obj.get("LevelPlayIds").and_then(Value::as_array) {
                    for lv in lps {
                        if let Some(lp) = lv.as_i64().and_then(|v| i32::try_from(v).ok()) {
                            push_unique_i32(&mut self.check_lps, lp);
                        }
                    }
                }
            }
            Some("ReachArea") => {
                if let Some(pos_obj) = obj.get("Pos").and_then(Value::as_object) {
                    push_pos_obj(pos_obj, &mut self.positions);
                }
                if let Some(eid) = obj
                    .get("EntityId")
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                    && eid > 0
                {
                    push_unique_i32(&mut self.live_entities, eid);
                    if let Some(p) = cache.level_entity_pos(i64::from(eid)) {
                        self.positions.push(p);
                    }
                }
            }
            Some("CheckInRange") => {
                if let Some(rids) = obj.get("RangeEntities").and_then(Value::as_array) {
                    for rv in rids {
                        if let Some(eid) = rv.as_i64().and_then(|v| i32::try_from(v).ok())
                            && eid > 0
                        {
                            push_unique_i32(&mut self.live_entities, eid);
                            if let Some(p) = cache.level_entity_pos(i64::from(eid)) {
                                self.positions.push(p);
                            }
                        }
                    }
                }
            }
            Some("DoInteract") => {
                let mut record_opt = |opt: &serde_json::Map<String, Value>| {
                    if let Some(eid) = opt
                        .get("EntityId")
                        .and_then(Value::as_i64)
                        .and_then(|v| i32::try_from(v).ok())
                        && eid > 0
                    {
                        push_unique_i32(&mut self.interact_entities, eid);
                        push_unique_i32(&mut self.live_entities, eid);
                        if let Some(p) = cache.level_entity_pos(i64::from(eid)) {
                            self.positions.push(p);
                        }
                    }
                    if let Some(ty) = opt
                        .get("Option")
                        .and_then(Value::as_object)
                        .and_then(|o| o.get("Type"))
                        .and_then(Value::as_object)
                    {
                        let opt_ctx = CollectCtx {
                            in_interact_opt: true,
                            ..cond_ctx
                        };
                        match ty.get("Type").and_then(Value::as_str) {
                            Some("Actions") => {
                                self.collect_actions(
                                    ty.get("Actions"),
                                    cache,
                                    opt_ctx,
                                    None,
                                    visited,
                                );
                            }
                            Some("Flow") => {
                                if let Some(f) = ty.get("Flow").and_then(Value::as_object)
                                    && let (Some(fname), Some(fid), Some(sid)) = (
                                        f.get("FlowListName").and_then(Value::as_str),
                                        f.get("FlowId").and_then(Value::as_i64).and_then(|v| i32::try_from(v).ok()),
                                        f.get("StateId").and_then(Value::as_i64).and_then(|v| i32::try_from(v).ok()),
                                    )
                                {
                                    self.add_flow_ref(cache, fname, fid, sid, opt_ctx, visited);
                                }
                            }
                            _ => {}
                        }
                    }
                };
                if let Some(opts) = obj.get("AddOptions").and_then(Value::as_array) {
                    for opt in opts {
                        if let Some(oobj) = opt.as_object() {
                            record_opt(oobj);
                        }
                    }
                }
                if let Some(oobj) = obj.get("AddOption").and_then(Value::as_object) {
                    record_opt(oobj);
                }
                if let Some(eid) = obj
                    .get("EntityId")
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                    && eid > 0
                {
                    push_unique_i32(&mut self.interact_entities, eid);
                    push_unique_i32(&mut self.live_entities, eid);
                    if let Some(p) = cache.level_entity_pos(i64::from(eid)) {
                        self.positions.push(p);
                    }
                }
            }
            Some("PlayFlow") => {
                if let Some(f) = obj.get("Flow").and_then(Value::as_object)
                    && let (Some(fname), Some(fid), Some(sid)) = (
                        f.get("FlowListName").and_then(Value::as_str),
                        f.get("FlowId").and_then(Value::as_i64).and_then(|v| i32::try_from(v).ok()),
                        f.get("StateId").and_then(Value::as_i64).and_then(|v| i32::try_from(v).ok()),
                    )
                {
                    self.add_flow_ref(cache, fname, fid, sid, cond_ctx, visited);
                }
            }
            Some("HandInItems") => {
                if let Some(items) = obj
                    .get("HandInItems")
                    .and_then(Value::as_object)
                    .and_then(|h| h.get("Items"))
                    .and_then(Value::as_array)
                {
                    for item in items {
                        if let Some(iids) = item
                            .as_object()
                            .and_then(|o| o.get("ItemIds"))
                            .and_then(Value::as_array)
                        {
                            for iidv in iids {
                                if let Some(iid) = iidv.as_i64().and_then(|v| i32::try_from(v).ok())
                                {
                                    push_unique_i32(&mut self.handin_items, iid);
                                }
                            }
                        }
                    }
                }
                if let Some(eid) = obj
                    .get("EntityId")
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                {
                    push_unique_i32(&mut self.live_entities, eid);
                }
            }
            Some("CompareVar") => {
                if let Some(subs) = obj.get("Conditions").and_then(Value::as_array) {
                    for sub in subs {
                        if let Some(sobj) = sub.as_object() {
                            self.record_compare_var_entry(sobj, owner_id);
                        }
                    }
                }
                if obj.contains_key("Var1") && obj.contains_key("Var2") {
                    self.record_compare_var_entry(obj, owner_id);
                }
            }
            Some("CheckEntityState" | "CompareEntityState") => {
                if let Some(subs) = obj.get("Conditions").and_then(Value::as_array) {
                    for sub in subs {
                        if let Some(sobj) = sub.as_object()
                            && let Some(eid) = sobj
                                .get("EntityId")
                                .and_then(Value::as_i64)
                                .and_then(|v| i32::try_from(v).ok())
                            && let Some(st) = sobj.get("State").and_then(Value::as_str)
                        {
                            let pair = (eid, st.to_string());
                            if !self.check_entity_states.contains(&pair) {
                                self.check_entity_states.push(pair);
                            }
                            push_unique_i32(&mut self.live_entities, eid);
                        }
                    }
                } else if let (Some(eid), Some(st)) = (
                    obj.get("EntityId")
                        .and_then(Value::as_i64)
                        .and_then(|v| i32::try_from(v).ok()),
                    obj.get("State").and_then(Value::as_str),
                ) {
                    let pair = (eid, st.to_string());
                    if !self.check_entity_states.contains(&pair) {
                        self.check_entity_states.push(pair);
                    }
                    push_unique_i32(&mut self.live_entities, eid);
                }
            }
            Some("WaitUntilLevelSequenceReachMark") => {
                if let (Some(eid), Some(mark)) = (
                    obj.get("EntityId")
                        .and_then(Value::as_i64)
                        .and_then(|v| i32::try_from(v).ok()),
                    obj.get("Mark").and_then(Value::as_str),
                ) && eid > 0
                    && !mark.is_empty()
                {
                    let state = format!("关卡.LevelSeq标记.标记{mark}");
                    let pair = (eid, state);
                    if !self.check_entity_states.contains(&pair) {
                        self.check_entity_states.push(pair);
                    }
                    push_unique_i32(&mut self.live_entities, eid);
                }
            }
            Some("CompareLift") => {
                if let (Some(eid), Some(loc)) = (
                    obj.get("EntityId")
                        .and_then(Value::as_i64)
                        .and_then(|v| i32::try_from(v).ok()),
                    obj.get("Location")
                        .and_then(Value::as_i64)
                        .and_then(|v| i32::try_from(v).ok()),
                ) {
                    let pair = (eid, loc);
                    if !self.check_lift_targets.contains(&pair) {
                        self.check_lift_targets.push(pair);
                    }
                }
            }
            Some("CheckVehicleCondition" | "UsingVehicle") => {
                let tv = obj.get("TargetVehicle");
                let eid_opt = tv
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                    .or_else(|| {
                        tv.and_then(Value::as_object)
                            .and_then(|o| o.get("EntityId"))
                            .and_then(Value::as_i64)
                            .and_then(|v| i32::try_from(v).ok())
                    });
                if let Some(eid) = eid_opt {
                    push_unique_i32(&mut self.live_entities, eid);
                    if let Some(p) = cache.level_entity_pos(i64::from(eid)) {
                        self.positions.push(p);
                    }
                }
            }
            Some("PlayerInVehicle") => {
                if obj.get("CheckType").and_then(Value::as_bool) != Some(false) {
                    self.checks_in_vehicle = true;
                }
            }
            Some("CheckIsSupportedWalking") => {
                if obj.get("IsSupported").and_then(Value::as_bool) != Some(false) {
                    self.checks_supported_walk = true;
                }
            }
            Some("CheckEntityGravityDirection") => {
                collect_grav_axes_from_cond(cond, &mut self.grav_exit_axes);
            }
            Some("AwakeAndLoadEntity") => {
                collect_param_entity_ids(obj, &mut self.awake_entities);
                collect_param_entity_ids(obj, &mut self.live_entities);
            }
            Some("WaitBattleCondition" | "CheckTargetBattleAttribute") => {
                if let Some(opts) = obj.get("Option").and_then(Value::as_array) {
                    for opt in opts {
                        if let Some(eid) = opt
                            .as_object()
                            .and_then(|o| o.get("EntityId"))
                            .and_then(Value::as_i64)
                            .and_then(|v| i32::try_from(v).ok())
                        {
                            push_unique_i32(&mut self.live_entities, eid);
                        }
                    }
                }
            }
            Some("Kill") => {
                if let Some(arr) = obj.get("ExistTargets").and_then(Value::as_array) {
                    for ev in arr {
                        if let Some(eid) = ev.as_i64().and_then(|v| i32::try_from(v).ok()) {
                            push_unique_i32(&mut self.live_entities, eid);
                        }
                    }
                }
                if let Some(arr) = obj.get("TargetEntities").and_then(Value::as_array) {
                    for ev in arr {
                        if let Some(eid) = ev.as_i64().and_then(|v| i32::try_from(v).ok()) {
                            push_unique_i32(&mut self.live_entities, eid);
                        }
                    }
                }
            }
            Some("ListenToEvent") => {
                if let Some(et) = obj.get("EventType").and_then(Value::as_object) {
                    match et.get("Type").and_then(Value::as_str) {
                        Some("EntityStateChange") => {
                            if let (Some(eid), Some(st)) = (
                                et.get("EntityId")
                                    .and_then(Value::as_i64)
                                    .and_then(|v| i32::try_from(v).ok()),
                                et.get("State").and_then(Value::as_str),
                            ) {
                                let pair = (eid, st.to_string());
                                if !self.check_entity_states.contains(&pair) {
                                    self.check_entity_states.push(pair);
                                }
                                push_unique_i32(&mut self.live_entities, eid);
                            }
                        }
                        Some("EnterArea") => {
                            if let Some(eid) = et
                                .get("AreaEntityId")
                                .and_then(Value::as_i64)
                                .and_then(|v| i32::try_from(v).ok())
                                && eid > 0
                            {
                                push_unique_i32(&mut self.live_entities, eid);
                                if let Some(p) = cache.level_entity_pos(i64::from(eid)) {
                                    self.positions.push(p);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        // CheckConditionGroup nests its condition object under `"Condition"` as well as `"Conditions"`.
        if let Some(nested) = obj.get("Condition")
            && nested.is_object()
        {
            self.collect_condition(nested, cache, owner_id, visited);
        }
        if let Some(subs) = obj.get("Conditions").and_then(Value::as_array) {
            for sub in subs {
                self.collect_condition(sub, cache, owner_id, visited);
            }
        }
    }

    fn record_compare_var_entry(&mut self, sobj: &serde_json::Map<String, Value>, owner_id: i32) {
        let cmp_op = sobj.get("Compare").and_then(Value::as_str).unwrap_or("Eq");
        let Some(v1) = sobj.get("Var1").and_then(Value::as_object) else {
            return;
        };
        let Some(v2) = sobj.get("Var2").and_then(Value::as_object) else {
            return;
        };
        for side in [v1, v2] {
            if side.get("Source").and_then(Value::as_str) == Some("Other")
                && side.get("RefType").and_then(Value::as_str) == Some("Entity")
                && let Some(eid) = side
                    .get("RefId")
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                    .filter(|&e| e > 0)
            {
                push_unique_i32(&mut self.live_entities, eid);
            }
        }
        let (vk, val_str, num_opt, eff_op) =
            if let (Some(vk), Some((val_str, num_opt))) =
                (parse_var_key(v1, owner_id), parse_const_val(v2))
            {
                (vk, val_str, num_opt, cmp_op)
            } else if let (Some(vk), Some((val_str, num_opt))) =
                (parse_var_key(v2, owner_id), parse_const_val(v1))
            {
                let flipped = match cmp_op {
                    "Lt" => "Gt",
                    "Le" => "Ge",
                    "Gt" => "Lt",
                    "Ge" => "Le",
                    other => other,
                };
                (vk, val_str, num_opt, flipped)
            } else {
                return;
            };
        if eff_op == "Eq" {
            let pair = (vk.clone(), val_str);
            if !self.cmp_vars.contains(&pair) {
                self.cmp_vars.push(pair);
            }
        }
        if let Some(num) = num_opt
            && matches!(eff_op, "Eq" | "Ge" | "Gt")
        {
            let num_pair = (vk, num);
            if !self.cmp_num_vars.contains(&num_pair) {
                self.cmp_num_vars.push(num_pair);
            }
        }
    }
}

fn collect_local_semantics(
    n: &NodeEntry,
    cache: &mut LookupCache<'_>,
    owner_id: i32,
) -> SlotSemantics {
    let mut sem = SlotSemantics::default();
    if n.node_type == "AlwaysFalse" || n.node_type == "QuestFailed" {
        return sem;
    }
    let mut visited = HashSet::new();
    push_unique_i32(&mut sem.node_dungeons, parse_node_dungeon_id(&n.data));
    let base_ctx = CollectCtx {
        owner_id,
        is_finish: false,
        is_fail: false,
        is_enter: false,
        indirect_producer_only: false,
        in_interact_opt: false,
    };
    if let Some(obj) = n.data.as_object() {
        sem.collect_actions(
            obj.get("EnterActions"),
            cache,
            CollectCtx {
                is_enter: true,
                ..base_ctx
            },
            None,
            &mut visited,
        );
        sem.collect_actions(obj.get("Actions"), cache, base_ctx, None, &mut visited);
        sem.collect_actions(
            obj.get("FinishActions"),
            cache,
            CollectCtx {
                is_finish: true,
                ..base_ctx
            },
            None,
            &mut visited,
        );
        sem.collect_actions(
            obj.get("FailActions"),
            cache,
            CollectCtx {
                is_finish: true,
                is_fail: true,
                ..base_ctx
            },
            None,
            &mut visited,
        );
        if let Some(sc) = obj.get("SaveConfig").and_then(Value::as_object) {
            sem.collect_actions(
                sc.get("EnterActions"),
                cache,
                CollectCtx {
                    is_enter: true,
                    ..base_ctx
                },
                None,
                &mut visited,
            );
            sem.collect_actions(
                sc.get("InitConditionActions"),
                cache,
                CollectCtx {
                    is_enter: true,
                    ..base_ctx
                },
                None,
                &mut visited,
            );
        }
        if let Some(oc) = obj.get("OccupationConfig").and_then(Value::as_object) {
            sem.collect_actions(
                oc.get("EnterActions"),
                cache,
                CollectCtx {
                    is_enter: true,
                    ..base_ctx
                },
                None,
                &mut visited,
            );
            sem.collect_actions(
                oc.get("ExitActions"),
                cache,
                CollectCtx {
                    is_finish: true,
                    ..base_ctx
                },
                None,
                &mut visited,
            );
        }
        if let Some(tt) = obj
            .get("TrackTarget")
            .and_then(Value::as_object)
            .and_then(|tt| tt.get("TrackType"))
            .and_then(Value::as_object)
        {
            if let Some(locs) = tt.get("Locations").and_then(Value::as_array) {
                for loc in locs {
                    if let Some(lobj) = loc.as_object() {
                        push_pos_obj(lobj, &mut sem.positions);
                    }
                }
            }
            if let Some(eids) = tt.get("EntityIds").and_then(Value::as_array) {
                for ev in eids {
                    if let Some(eid) = ev.as_i64().and_then(|v| i32::try_from(v).ok())
                        && eid > 0
                    {
                        push_unique_i32(&mut sem.live_entities, eid);
                        if let Some(p) = cache.level_entity_pos(i64::from(eid)) {
                            sem.positions.push(p);
                        }
                    }
                }
            }
            if let Some(ax) = tt
                .get("GravityDirection")
                .and_then(Value::as_object)
                .and_then(|gd| gd.get("WorldAxis"))
                .and_then(Value::as_str)
                && !ax.is_empty()
                && !sem.grav_track_axes.iter().any(|x| x == ax)
            {
                sem.grav_track_axes.push(ax.to_string());
            }
        }
        if let Some(cond) = obj.get("Condition") {
            sem.collect_condition(cond, cache, owner_id, &mut visited);
        }
        if let Some(exit_cond) = obj.get("ExitCondition") {
            sem.collect_condition(exit_cond, cache, owner_id, &mut visited);
        }
        if n.node_type == "ConditionSelector"
            && let Some(first_slot) = obj
                .get("Slots")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
            && let Some(slot_cond) = first_slot.as_object().and_then(|s| s.get("Condition"))
        {
            collect_grav_axes_from_cond(slot_cond, &mut sem.grav_cs_slot0_axes);
        }
    }
    sem
}

fn collect_lseq_marks_from_cond(cond: &Value, out: &mut Vec<(i32, String)>) {
    let Some(obj) = cond.as_object() else {
        return;
    };
    if obj.get("Type").and_then(Value::as_str) == Some("WaitUntilLevelSequenceReachMark")
        && let (Some(eid), Some(mark)) = (
            obj.get("EntityId")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok()),
            obj.get("Mark").and_then(Value::as_str),
        )
        && eid > 0
        && !mark.is_empty()
    {
        let pair = (eid, format!("关卡.LevelSeq标记.标记{mark}"));
        if !out.contains(&pair) {
            out.push(pair);
        }
    }
    if let Some(nested) = obj.get("Condition") {
        collect_lseq_marks_from_cond(nested, out);
    }
    if let Some(subs) = obj.get("Conditions").and_then(Value::as_array) {
        for sub in subs {
            collect_lseq_marks_from_cond(sub, out);
        }
    }
}

fn collect_always_false_lseq_marks(
    nid: i32,
    nodes_by_id: &HashMap<i32, usize>,
    nodes: &[NodeEntry],
    children_by_pid: &HashMap<i32, Vec<i32>>,
    out: &mut Vec<(i32, String)>,
    visiting: &mut HashSet<i32>,
) {
    if !visiting.insert(nid) {
        return;
    }
    if let Some(&idx) = nodes_by_id.get(&nid)
        && let Some(cond) = nodes[idx].data.get("Condition")
    {
        collect_lseq_marks_from_cond(cond, out);
    }
    if let Some(cids) = children_by_pid.get(&nid) {
        for &cid in cids {
            collect_always_false_lseq_marks(cid, nodes_by_id, nodes, children_by_pid, out, visiting);
        }
    }
    visiting.remove(&nid);
}

#[allow(clippy::too_many_arguments)]
fn get_or_build_subtree_sem(
    nid: i32,
    nodes_by_id: &HashMap<i32, usize>,
    nodes: &[NodeEntry],
    children_by_pid: &HashMap<i32, Vec<i32>>,
    ordered_children: &HashMap<i32, Vec<i32>>,
    cache: &mut LookupCache<'_>,
    owner_id: i32,
    local_sems: &mut HashMap<i32, SlotSemantics>,
    subtree_sems: &mut HashMap<i32, SlotSemantics>,
    visiting: &mut HashSet<i32>,
) -> SlotSemantics {
    if let Some(hit) = subtree_sems.get(&nid) {
        return hit.clone();
    }
    let Some(&idx) = nodes_by_id.get(&nid) else {
        return SlotSemantics::default();
    };
    let n = &nodes[idx];
    if n.node_type == "QuestFailed" {
        return SlotSemantics::default();
    }
    if n.node_type == "AlwaysFalse" {
        let mut sem = SlotSemantics::default();
        let mut af_vis = HashSet::new();
        collect_always_false_lseq_marks(
            nid,
            nodes_by_id,
            nodes,
            children_by_pid,
            &mut sem.check_entity_states,
            &mut af_vis,
        );
        return sem;
    }
    if !visiting.insert(nid) {
        return SlotSemantics::default();
    }
    let mut sem = local_sems
        .entry(n.id)
        .or_insert_with(|| collect_local_semantics(n, cache, owner_id))
        .clone();
    let child_ids: Vec<i32> = ordered_children
        .get(&nid)
        .or_else(|| children_by_pid.get(&nid))
        .cloned()
        .unwrap_or_default();
    for cid in child_ids {
        let child_sem = get_or_build_subtree_sem(
            cid,
            nodes_by_id,
            nodes,
            children_by_pid,
            ordered_children,
            cache,
            owner_id,
            local_sems,
            subtree_sems,
            visiting,
        );
        sem.merge_from(&child_sem);
    }
    visiting.remove(&nid);
    subtree_sems.insert(nid, sem.clone());
    sem
}

struct ChildSlot {
    entry: NodeEntry,
    primary_tid: Option<(u8, u32)>,
    orig_pos: usize,
}

fn merge_tid_entry(dst: &mut Vec<(u64, u32)>, hi: u64, lo: u32) -> bool {
    if let Some(pair) = dst.iter_mut().find(|(h, _)| *h == hi) {
        if lo < pair.1 {
            pair.1 = lo;
            return true;
        }
        false
    } else {
        dst.push((hi, lo));
        true
    }
}

fn any_overlap_i32(a: &[i32], b: &[i32]) -> bool {
    a.iter().any(|x| b.contains(x))
}

fn dist3_sq(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    dx * dx + dy * dy + dz * dz
}

fn edge_creates_cycle(edges: &[Vec<usize>], u: usize, v: usize) -> bool {
    if u == v {
        return true;
    }
    let mut stack = vec![v];
    let mut vis = vec![false; edges.len()];
    vis[v] = true;
    while let Some(cur) = stack.pop() {
        if cur == u {
            return true;
        }
        for &nxt in &edges[cur] {
            if !vis[nxt] {
                vis[nxt] = true;
                stack.push(nxt);
            }
        }
    }
    false
}

fn is_terminal_quest_node(node_type: &str) -> bool {
    node_type == "QuestSucceed" || node_type == "QuestFailed"
}

fn compute_node_depth(
    nid: i32,
    nodes_by_id: &HashMap<i32, usize>,
    nodes: &[NodeEntry],
    memo: &mut HashMap<i32, usize>,
    visiting: &mut HashSet<i32>,
) -> usize {
    if let Some(&d) = memo.get(&nid) {
        return d;
    }
    if !visiting.insert(nid) {
        return 0;
    }
    let d = nodes_by_id
        .get(&nid)
        .and_then(|&idx| {
            let pid = nodes[idx].parent_id;
            if pid > 0 && nodes_by_id.contains_key(&pid) {
                Some(1 + compute_node_depth(pid, nodes_by_id, nodes, memo, visiting))
            } else {
                None
            }
        })
        .unwrap_or(0);
    visiting.remove(&nid);
    memo.insert(nid, d);
    d
}

/// Reorders `Sequence` and `Select` children into chronological execution order
/// using causal dependencies, `Flow.States` progression, spatial continuity, and `TidTip` rank.
pub fn normalize_sequence_child_order(owner_id: i32, nodes: &mut [NodeEntry]) {
    normalize_sequence_child_order_with_db(owner_id, nodes, None);
}

pub fn normalize_sequence_child_order_with_db(
    owner_id: i32,
    nodes: &mut [NodeEntry],
    db: Option<&AssetsDb>,
) {
    if nodes.len() <= 1 {
        return;
    }

    let owner_prefix = if owner_id >= 1_000_000 {
        (owner_id / 1_000_000) as u32
    } else {
        0
    };
    let owner_bucket = (u64::from(owner_id.max(0) as u32) << 32) | u64::from(owner_prefix);
    let mut prefix_counts: Vec<(u64, usize)> = Vec::new();
    let mut sub_tids: Vec<Vec<(u64, u32)>> = vec![Vec::new(); nodes.len()];
    let mut nodes_by_id: HashMap<i32, usize> = HashMap::with_capacity(nodes.len());
    let mut children_by_pid: HashMap<i32, Vec<i32>> = HashMap::new();

    for (i, node) in nodes.iter().enumerate() {
        nodes_by_id.entry(node.id).or_insert(i);
        children_by_pid
            .entry(node.parent_id)
            .or_default()
            .push(node.id);
        if node.node_type == "AlwaysFalse" {
            continue;
        }
        if let Some((hi, lo)) = parse_tid_tip_parts(&node.data) {
            sub_tids[i].push((hi, lo));
            if hi != 0 {
                if let Some(entry) = prefix_counts.iter_mut().find(|(h, _)| *h == hi) {
                    entry.1 += 1;
                } else {
                    prefix_counts.push((hi, 1));
                }
            }
        }
    }

    let eff_prefix = if prefix_counts.iter().any(|&(h, _)| h == owner_bucket)
        || prefix_counts.is_empty()
    {
        owner_bucket
    } else if let Some(&(h, _)) = prefix_counts
        .iter()
        .find(|&&(h, _)| (h & 0xFFFF_FFFF) == u64::from(owner_prefix))
    {
        h
    } else {
        prefix_counts
            .iter()
            .max_by_key(|&&(h, cnt)| (cnt, std::cmp::Reverse(h)))
            .map_or(owner_bucket, |&(h, _)| h)
    };

    for _ in 0..nodes.len() {
        let mut changed = false;
        for i in 0..nodes.len() {
            if nodes[i].node_type == "AlwaysFalse" || nodes[i].parent_id <= 0 {
                continue;
            }
            let pid = nodes[i].parent_id;
            let Some(&pi) = nodes_by_id.get(&pid) else {
                continue;
            };
            if nodes[pi].node_type == "AlwaysFalse" || sub_tids[i].is_empty() {
                continue;
            }
            let child_tids = sub_tids[i].clone();
            for &(hi, lo) in &child_tids {
                if merge_tid_entry(&mut sub_tids[pi], hi, lo) {
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    // Order parents bottom-up (deepest first) so outer parents observe accurate child endpoints.
    let mut depth_memo = HashMap::with_capacity(nodes.len());
    let mut depth_vis = HashSet::new();
    let mut seq_parents: Vec<(i32, bool, usize)> = Vec::new();
    for p in nodes.iter() {
        let is_seq = p.node_type == "Sequence";
        let is_sel = p.node_type == "Select";
        if (is_seq || is_sel) && !seq_parents.iter().any(|&(sid, _, _)| sid == p.id) {
            let depth = compute_node_depth(p.id, &nodes_by_id, nodes, &mut depth_memo, &mut depth_vis);
            seq_parents.push((p.id, is_seq, depth));
        }
    }
    seq_parents.sort_by(|a, b| b.2.cmp(&a.2));

    let needs_semantic_order = seq_parents.iter().any(|&(pid, is_seq, _)| {
        is_seq
            && children_by_pid.get(&pid).is_some_and(|cids| {
                cids.iter()
                    .filter(|&&cid| {
                        nodes_by_id
                            .get(&cid)
                            .is_some_and(|&idx| !is_terminal_quest_node(&nodes[idx].node_type))
                    })
                    .count()
                    > 1
            })
    });

    let mut cache = LookupCache::new(if needs_semantic_order { db } else { None });
    let mut local_sems: HashMap<i32, SlotSemantics> = HashMap::new();
    let mut subtree_sems: HashMap<i32, SlotSemantics> = HashMap::new();
    let mut sem_vis = HashSet::new();
    let mut ordered_children: HashMap<i32, Vec<i32>> = HashMap::new();

    let mut parent_of_node: HashMap<i32, i32> = HashMap::with_capacity(nodes.len());
    let mut fail_ranges_by_parent: HashMap<i32, Vec<([f32; 3], f32)>> = HashMap::new();
    let mut transfer_fail_parents: HashSet<i32> = HashSet::new();
    for n in nodes.iter() {
        parent_of_node.insert(n.id, n.parent_id);
        if n.node_type == "QuestFailed"
            && n.parent_id > 0
            && let Some(fc) = n.data.as_object().and_then(|o| o.get("FailedCondition"))
        {
            if fc.get("IsTransferFailure").and_then(Value::as_bool) == Some(true) {
                transfer_fail_parents.insert(n.parent_id);
            }
            if let Some(rl) = fc.get("RangeLimiting").and_then(Value::as_object)
                && let Some(rng) = rl.get("Range").and_then(Value::as_f64).map(|v| v as f32)
                && rng > 0.0
            {
                let mut center_opt = None;
                if let Some(reids) = rl.get("RangeEntities").and_then(Value::as_array)
                    && let Some(eid) = reids.first().and_then(Value::as_i64)
                {
                    center_opt = cache.level_entity_pos(eid);
                }
                if center_opt.is_none()
                    && let Some(pt_obj) = rl.get("Point").and_then(Value::as_object)
                {
                    let mut tmp = Vec::new();
                    push_pos_obj(pt_obj, &mut tmp);
                    if let Some(&p) = tmp.first()
                        && (p[0] != 0.0 || p[1] != 0.0 || p[2] != 0.0)
                    {
                        center_opt = Some(p);
                    }
                }
                if let Some(center) = center_opt {
                    fail_ranges_by_parent
                        .entry(n.parent_id)
                        .or_default()
                        .push((center, rng));
                }
            }
        }
    }

    for (parent_id, is_sequence, _) in seq_parents {
        let mut positions = Vec::new();
        let mut non_term = Vec::new();
        let mut term = Vec::new();

        for (i, node) in nodes.iter().enumerate() {
            if node.parent_id != parent_id {
                continue;
            }
            positions.push(i);
            let slot = ChildSlot {
                entry: node.clone(),
                primary_tid: None,
                orig_pos: i,
            };
            if is_sequence && is_terminal_quest_node(&node.node_type) {
                term.push(slot);
            } else {
                non_term.push(slot);
            }
        }
        if positions.len() <= 1 {
            continue;
        }

        if is_sequence && non_term.len() > 1 {
            let n_cnt = non_term.len();
            let is_id_sorted = non_term.windows(2).all(|w| w[0].entry.id < w[1].entry.id);

            // Compute dominant TidTip tier (0 = dominant bucket, 1 = foreign/secondary bucket) per child.
            let mut hi_cov: Vec<(u64, usize)> = Vec::new();
            for s in &non_term {
                let node_idx = s.orig_pos;
                for &(h, _) in &sub_tids[node_idx] {
                    if let Some(e) = hi_cov.iter_mut().find(|(eh, _)| *eh == h) {
                        e.1 += 1;
                    } else {
                        hi_cov.push((h, 1));
                    }
                }
            }
            if !hi_cov.is_empty() {
                let global_cnt = |h: u64| {
                    prefix_counts
                        .iter()
                        .find(|&&(ph, _)| ph == h)
                        .map_or(0, |&(_, c)| c)
                };
                let &(best_hi, best_cov) = hi_cov
                    .iter()
                    .max_by_key(|&&(h, cov)| {
                        (
                            cov,
                            h == eff_prefix,
                            h == owner_bucket,
                            (h & 0xFFFF_FFFF) == u64::from(owner_prefix),
                            h != 0,
                            global_cnt(h),
                            std::cmp::Reverse(h),
                        )
                    })
                    .unwrap();
                let own_cov = hi_cov
                    .iter()
                    .find(|&&(h, _)| h == eff_prefix)
                    .map_or(0, |&(_, c)| c);
                let dom_hi = if own_cov == 0
                    || (best_hi != eff_prefix && best_cov >= own_cov.saturating_mul(2).max(3))
                {
                    best_hi
                } else {
                    eff_prefix
                };
                let cov_of = |h: u64| hi_cov.iter().find(|&&(eh, _)| eh == h).map_or(0, |&(_, c)| c);

                for s in &mut non_term {
                    let tmap = &sub_tids[s.orig_pos];
                    if tmap.is_empty() {
                        continue;
                    }
                    if let Some(&(_, lo)) = tmap.iter().find(|&&(h, _)| h == dom_hi) {
                        s.primary_tid = Some((0, lo));
                    } else if let Some(&(_, lo)) = tmap.iter().find(|&&(h, _)| h == eff_prefix) {
                        s.primary_tid = Some((0, lo));
                    } else if let Some(&(_, lo)) = tmap.iter().max_by_key(|&&(h, _)| {
                        (
                            cov_of(h),
                            h == owner_bucket,
                            (h & 0xFFFF_FFFF) == u64::from(owner_prefix),
                            h != 0,
                            global_cnt(h),
                            std::cmp::Reverse(h),
                        )
                    }) {
                        s.primary_tid = Some((1, lo));
                    }
                }
            }

            let sems: Vec<SlotSemantics> = non_term
                .iter()
                .map(|s| {
                    sem_vis.clear();
                    get_or_build_subtree_sem(
                        s.entry.id,
                        &nodes_by_id,
                        nodes,
                        &children_by_pid,
                        &ordered_children,
                        &mut cache,
                        owner_id,
                        &mut local_sems,
                        &mut subtree_sems,
                        &mut sem_vis,
                    )
                })
                .collect();

            let sibling_fail_ranges: &[([f32; 3], f32)] = parent_of_node
                .get(&parent_id)
                .and_then(|gp| fail_ranges_by_parent.get(gp))
                .map_or(&[], Vec::as_slice);
            let sibling_has_transfer_fail = parent_of_node
                .get(&parent_id)
                .is_some_and(|gp| transfer_fail_parents.contains(gp));

            let non_hub_dungeons = |s: &SlotSemantics| -> Vec<i32> {
                let mut out = Vec::new();
                for &d in s
                    .tp_dungeons
                    .iter()
                    .chain(s.cond_dungeons.iter())
                    .chain(s.node_dungeons.iter())
                {
                    if d > 0 && !is_world_hub_dungeon(d) && !out.contains(&d) {
                        out.push(d);
                    }
                }
                out
            };

            let num_var_lt = |a: &SlotSemantics, b: &SlotSemantics| -> bool {
                a.cmp_num_vars.iter().any(|(vk1, val1)| {
                    b.cmp_num_vars.iter().any(|(vk2, val2)| {
                        vk1 == vk2
                            && *val1 < *val2
                            && !a
                                .cmp_num_vars
                                .iter()
                                .any(|(vk3, val3)| vk3 == vk1 && *val3 >= *val2)
                            && !b
                                .cmp_num_vars
                                .iter()
                                .any(|(vk3, val3)| vk3 == vk1 && *val3 <= *val1)
                    })
                })
            };
            let mut candidates: Vec<(u8, usize, usize, usize)> = Vec::new();
            for u in 0..n_cnt {
                let su = &sems[u];
                let u_nh = non_hub_dungeons(su);
                for v in 0..n_cnt {
                    if u == v {
                        continue;
                    }
                    let sv = &sems[v];
                    let v_nh = non_hub_dungeons(sv);
                    let raw_tie = usize::from(u > v);

                    // P1: Dungeon lifecycle (TeleportDungeon(D) enters sibling sub-tree for D,
                    // and CompareDungeonId(Eq D) runs inside D before sibling CompareDungeonId(Ne D)).
                    let u_enters_v = any_overlap_i32(&su.tp_dungeons, &sv.cond_dungeons)
                        || su.tp_dungeons.iter().any(|&d| {
                            sv.node_dungeons.contains(&d) && !sv.tp_dungeons.contains(&d)
                        });
                    let v_enters_u = any_overlap_i32(&sv.tp_dungeons, &su.cond_dungeons)
                        || sv.tp_dungeons.iter().any(|&d| {
                            su.node_dungeons.contains(&d) && !su.tp_dungeons.contains(&d)
                        });
                    if u_enters_v && !v_enters_u && !num_var_lt(sv, su) {
                        candidates.push((1, raw_tie, u, v));
                    }

                    let eq_d_before_ne_d = su
                        .tp_dungeons
                        .iter()
                        .chain(su.cond_dungeons.iter())
                        .any(|&d| {
                            d > 0
                                && !is_world_hub_dungeon(d)
                                && sv.ne_dungeons.contains(&d)
                                && !sv.tp_dungeons.contains(&d)
                                && !sv.cond_dungeons.contains(&d)
                        });
                    if eq_d_before_ne_d {
                        candidates.push((1, raw_tie, u, v));
                    }

                    let u_nonhub_exit = !su.node_dungeons.contains(&8)
                        && ((!u_nh.is_empty()
                            && (su.exit_dungeon
                                || su.finish_dungeon
                                || any_overlap_i32(&sv.ne_dungeons, &u_nh)))
                            || su.finish_dungeon);
                    let v_only_hub = sv.node_dungeons.contains(&8)
                        && v_nh.is_empty()
                        && !sv.finish_dungeon
                        && !sv.exit_dungeon;
                    if u_nonhub_exit && v_only_hub {
                        candidates.push((1, raw_tie, u, v));
                    }

                    // P1b: Dungeon-entry wait gate (CompareDungeonId Eq D + Var == X before bare Var == X)
                    if !su.cond_dungeons.is_empty()
                        && sv.cond_dungeons.is_empty()
                        && !su.cmp_vars.is_empty()
                        && su.cmp_vars == sv.cmp_vars
                        && !su.finish_dungeon
                    {
                        candidates.push((4, raw_tie, u, v));
                    }

                    // P2: Intra-parent or same-dungeon FinishDungeon / LeaveDungeon comes last
                    let same_scope = any_overlap_i32(&u_nh, &v_nh)
                        || (u_nh.is_empty()
                            && v_nh.is_empty()
                            && !su.node_dungeons.contains(&8)
                            && !sv.node_dungeons.contains(&8));
                    if same_scope
                        && (sv.exit_dungeon || sv.finish_dungeon)
                        && !(su.exit_dungeon || su.finish_dungeon)
                    {
                        candidates.push((2, raw_tie, u, v));
                    }

                    // Sibling QuestFailed RangeLimiting exit rule: teleporting outside the
                    // monitored range must happen after siblings whose targets live inside it.
                    if !sibling_fail_ranges.is_empty() {
                        let range_exited = sibling_fail_ranges.iter().any(|&(center, rng)| {
                            let r2 = rng * rng;
                            let v_exits = sv
                                .finish_tp_positions
                                .iter()
                                .any(|&p| dist3_sq(p, center) > r2);
                            let u_inside = !su.positions.is_empty()
                                && su.positions.iter().all(|&p| dist3_sq(p, center) <= r2)
                                && !su
                                    .finish_tp_positions
                                    .iter()
                                    .any(|&p| dist3_sq(p, center) > r2);
                            u_inside && v_exits
                        });
                        if range_exited {
                            candidates.push((2, raw_tie, u, v));
                        }
                    }
                    if sibling_has_transfer_fail
                        && (!sv.tp_dungeons.is_empty() || sv.exit_dungeon)
                        && su.tp_dungeons.is_empty()
                        && !su.exit_dungeon
                    {
                        candidates.push((2, raw_tie, u, v));
                    }

                    // P3: EnableLevelPlay -> CheckLevelPlay
                    if any_overlap_i32(&su.enable_lps, &sv.check_lps)
                        && !any_overlap_i32(&su.enable_lps, &sv.enable_lps)
                    {
                        candidates.push((3, raw_tie, u, v));
                    }

                    // P4: SetVar -> CompareVar & strictly increasing numeric CompareVar thresholds
                    if su
                        .set_vars
                        .iter()
                        .any(|sv_pair| sv.cmp_vars.contains(sv_pair) && !sv.set_vars.contains(sv_pair))
                    {
                        candidates.push((4, raw_tie, u, v));
                    }
                    if num_var_lt(su, sv) {
                        candidates.push((4, raw_tie, u, v));
                    }

                    // P5: Entity & Item lifecycle
                    if any_overlap_i32(&su.unlock_entities, &sv.interact_entities)
                        && !any_overlap_i32(&su.unlock_entities, &sv.unlock_entities)
                    {
                        candidates.push((5, raw_tie, u, v));
                    }
                    if any_overlap_i32(&su.add_items, &sv.handin_items)
                        && !any_overlap_i32(&su.add_items, &sv.add_items)
                    {
                        candidates.push((5, raw_tie, u, v));
                    }

                    let pure_u_awake_live = su.awake_entities.iter().any(|e| {
                        !su.destroy_entities.contains(e)
                            && !su.destroy_finish_entities.contains(e)
                            && !sv.awake_entities.contains(e)
                            && !sv.awake_finish_entities.contains(e)
                            && sv.live_entities.contains(e)
                    });
                    // Pure initial setup node `u` that only awakens `e` before a sibling `v`
                    // whose own lifecycle (e.g. SaveConfig retry + entry/exit cleanup) both
                    // re-awakens and destroys `e`. Requiring `sv.awake_entities.contains(e)`
                    // avoids inverting epilogue nodes that re-awake entities destroyed earlier.
                    let pure_u_awake_self_reset_v = su.awake_entities.iter().any(|e| {
                        !su.destroy_entities.contains(e)
                            && !su.destroy_finish_entities.contains(e)
                            && !su.live_entities.contains(e)
                            && sv.awake_entities.contains(e)
                            && (sv.destroy_entities.contains(e)
                                || sv.destroy_finish_entities.contains(e))
                    });
                    // Also handle Kuro's pattern where producer spawns in FinishActions and consumer
                    // either uses it or destroys it (even with an idempotent EnterActions AwakeEntity fallback).
                    let finish_u_awake_consumer = su.awake_finish_entities.iter().any(|e| {
                        !su.destroy_entities.contains(e)
                            && !su.destroy_finish_entities.contains(e)
                            && !sv.awake_finish_entities.contains(e)
                            && (sv.live_entities.contains(e)
                                || sv.destroy_entities.contains(e)
                                || sv.destroy_finish_entities.contains(e))
                    });
                    if pure_u_awake_live || pure_u_awake_self_reset_v || finish_u_awake_consumer {
                        candidates.push((5, raw_tie, u, v));
                    }

                    let destroys_u_entity =
                        sv.destroy_entities
                            .iter()
                            .chain(sv.destroy_finish_entities.iter())
                            .any(|e| {
                                let v_spawns_cleanly = sv.awake_entities.contains(e)
                                    || sv.awake_finish_entities.contains(e);
                                !v_spawns_cleanly
                                    && !su.destroy_entities.contains(e)
                                    && !su.destroy_finish_entities.contains(e)
                                    && (su.live_entities.contains(e)
                                        || su.awake_finish_entities.contains(e))
                            });
                    if destroys_u_entity {
                        candidates.push((6, raw_tie, u, v));
                    }

                    if su.enters_vehicle
                        && !su.exits_vehicle
                        && !sv.enters_vehicle
                        && sv.checks_in_vehicle
                    {
                        candidates.push((5, raw_tie, u, v));
                    }
                    if su.starts_supported_walk
                        && !sv.starts_supported_walk
                        && sv.checks_supported_walk
                    {
                        candidates.push((5, raw_tie, u, v));
                    }

                    // P6: ChangeEntityState / ChangeLiftTarget / Gravity transitions -> Check/Compare/Event
                    if su.set_entity_states.iter().any(|pair| {
                        sv.check_entity_states.contains(pair) && !sv.set_entity_states.contains(pair)
                    }) || su.set_lift_targets.iter().any(|pair| {
                        sv.check_lift_targets.contains(pair) && !sv.set_lift_targets.contains(pair)
                    }) {
                        candidates.push((7, raw_tie, u, v));
                    }

                    let is_non_neg_z = |ax: &str| ax != "NegativeZ";
                    let grav_consumer = su.grav_cs_slot0_axes.is_empty()
                        && !su.grav_exit_axes.iter().any(|a| a == "NegativeZ")
                        && su.grav_exit_axes.iter().any(|g| {
                            is_non_neg_z(g) && sv.grav_cs_slot0_axes.iter().any(|a| a == g)
                        })
                        && sv.grav_exit_axes.iter().any(|a| a == "NegativeZ");
                    let grav_handoff = !su.grav_cs_slot0_axes.is_empty()
                        && su.grav_exit_axes.iter().any(|a| a == "NegativeZ")
                        && sv.grav_cs_slot0_axes.is_empty()
                        && sv.grav_track_axes.iter().any(|a| a == "NegativeZ")
                        && sv.grav_exit_axes.iter().any(|a| is_non_neg_z(a));
                    if grav_consumer || grav_handoff {
                        candidates.push((7, raw_tie, u, v));
                    }

                    // P7: Paired scopes (excluding camera tweaks which sit below Flow.States)
                    let paired_scope = su.hide_groups.iter().any(|g| {
                        sv.show_hided_groups.contains(g) && !sv.hide_groups.contains(g)
                    }) || (any_overlap_i32(&su.hide_target_ranges, &sv.show_target_ranges)
                        && !any_overlap_i32(&su.hide_target_ranges, &sv.hide_target_ranges))
                        || ((is_id_sorted || u < v)
                            && su.add_trials.iter().any(|&tid| {
                                !su.rem_trials.contains(&tid)
                                    && sv.rem_trials.contains(&tid)
                                    && !sv.add_trials.contains(&tid)
                                    && {
                                        let pure_adders = sems
                                            .iter()
                                            .filter(|s| {
                                                s.add_trials.contains(&tid)
                                                    && !s.rem_trials.contains(&tid)
                                            })
                                            .count();
                                        let pure_removers = sems
                                            .iter()
                                            .filter(|s| {
                                                s.rem_trials.contains(&tid)
                                                    && !s.add_trials.contains(&tid)
                                            })
                                            .count();
                                        pure_adders == 1 || pure_removers == 1
                                    }
                            }))
                        || (any_overlap_i32(&su.add_guests, &sv.rem_guests)
                            && !any_overlap_i32(&su.add_guests, &sv.add_guests))
                        || (any_overlap_i32(&su.add_buffs, &sv.rem_buffs)
                            && !any_overlap_i32(&su.add_buffs, &sv.add_buffs))
                        || (any_overlap_i32(&su.disable_systems, &sv.enable_systems)
                            && !any_overlap_i32(&su.disable_systems, &sv.disable_systems))
                        || (su.disable_functions.iter().any(|f| {
                            sv.enable_functions.contains(f) && !sv.disable_functions.contains(f)
                        }))
                        || (su.starts_supported_walk
                            && !su.stops_supported_walk
                            && sv.stops_supported_walk
                            && !sv.starts_supported_walk)
                        || (su.lock_time && !su.unlock_time && sv.unlock_time && !sv.lock_time)
                        || (any_overlap_i32(&su.load_dls, &sv.unload_dls)
                            && !any_overlap_i32(&su.load_dls, &sv.load_dls))
                        || (su.load_sls.iter().any(|s| sv.unload_sls.contains(s) && !sv.load_sls.contains(s)));
                    if paired_scope {
                        candidates.push((8, raw_tie, u, v));
                    }

                    // P8: Same-(FlowListName, FlowId) chronological Flow.States index
                    let same_flow_earlier = su.flow_states.iter().any(|(fk_u, _, _)| {
                        sv.flow_states.iter().any(|(fk_v, _, _)| fk_u == fk_v) && {
                            let max_u = su
                                .flow_states
                                .iter()
                                .filter(|(fk, _, _)| fk == fk_u)
                                .filter_map(|(_, _, idx)| *idx)
                                .max();
                            let min_v = sv
                                .flow_states
                                .iter()
                                .filter(|(fk, _, _)| fk == fk_u)
                                .filter_map(|(_, _, idx)| *idx)
                                .min();
                            matches!((max_u, min_v), (Some(mu), Some(mv)) if mu < mv)
                        }
                    });
                    if same_flow_earlier {
                        candidates.push((9, raw_tie, u, v));
                    }

                    // P8c (softer than Flow.States): AdjustPlayerCamera -> RestorePlayerCameraAdjustment
                    if su.adjust_camera && !su.restore_camera && sv.restore_camera && !sv.adjust_camera {
                        candidates.push((10, raw_tie, u, v));
                    }
                }
            }

            let mut edges: Vec<Vec<usize>> = vec![Vec::new(); n_cnt];
            candidates.sort();
            for (_, _, u, v) in candidates {
                if !edges[u].contains(&v) && !edge_creates_cycle(&edges, u, v) {
                    edges[u].push(v);
                }
            }

            // P9: Soft spatial handoff and directional multi-waypoint trajectory continuation
            let mut spatial_cands: Vec<(u64, usize, usize)> = Vec::new();
            for u in 0..n_cnt {
                let Some(&end_u) = sems[u].positions.last() else {
                    continue;
                };
                let start_u = sems[u].positions[0];
                let span_u = dist3_sq(start_u, end_u).sqrt();
                for v in 0..n_cnt {
                    if u == v || sems[v].positions.is_empty() {
                        continue;
                    }
                    let start_v = sems[v].positions[0];
                    let end_v = *sems[v].positions.last().unwrap();
                    let d_uv = dist3_sq(end_u, start_v).sqrt();
                    let d_vu = dist3_sq(end_v, start_u).sqrt();

                    let u_dom = matches!(non_term[u].primary_tid, Some((0, _)));
                    let v_dom = matches!(non_term[v].primary_tid, Some((0, _)));
                    let soft_untagged = !(u_dom && v_dom) && d_uv < 5000.0 && d_uv + 500.0 < d_vu;

                    let span_v = dist3_sq(start_v, end_v).sqrt();
                    let directional_traj = sems[u].positions.len() >= 2
                        && sems[v].positions.len() >= 2
                        && span_u > 3000.0
                        && span_v > 3000.0
                        && d_uv < 10000.0
                        && d_uv * 2.5 < d_vu
                        && d_uv < dist3_sq(start_u, start_v).sqrt()
                        && d_uv < dist3_sq(end_u, end_v).sqrt();

                    if soft_untagged || directional_traj {
                        spatial_cands.push((d_uv as u64, u, v));
                    }
                }
            }
            spatial_cands.sort();
            for (_, u, v) in spatial_cands {
                if !edges[u].contains(&v) && !edge_creates_cycle(&edges, u, v) {
                    edges[u].push(v);
                }
            }

            // Compute Kahn's reverse-DAG topological propagation of effective TidTip priority so
            // a prerequisite node (e.g. Flow 9 State 1 before State 3) inherits its consumer's rank.
            let mut eff_tid: Vec<Option<(u8, u32)>> =
                non_term.iter().map(|s| s.primary_tid).collect();
            let mut in_deg = vec![0usize; n_cnt];
            for adj in &edges {
                for &v in adj {
                    in_deg[v] += 1;
                }
            }
            let mut rev_topo = Vec::with_capacity(n_cnt);
            let mut deg_tmp = in_deg.clone();
            let mut q: Vec<usize> = (0..n_cnt).filter(|&i| deg_tmp[i] == 0).collect();
            while let Some(u) = q.pop() {
                rev_topo.push(u);
                for &v in &edges[u] {
                    deg_tmp[v] -= 1;
                    if deg_tmp[v] == 0 {
                        q.push(v);
                    }
                }
            }
            for &u in rev_topo.iter().rev() {
                for &v in &edges[u] {
                    if let Some(ev) = eff_tid[v] {
                        eff_tid[u] = Some(match eff_tid[u] {
                            Some(eu) => eu.min(ev),
                            None => ev,
                        });
                    }
                }
            }

            // Kahn's Priority-Queue Topological Sort
            let mut ready: Vec<usize> = (0..n_cnt).filter(|&i| in_deg[i] == 0).collect();
            let mut ordered: Vec<usize> = Vec::with_capacity(n_cnt);
            let mut last_pos: Option<[f32; 3]> = None;
            let mut last_tp_dungeons: Vec<i32> = Vec::new();
            while !ready.is_empty() {
                let best_pos_in_ready = (0..ready.len())
                    .min_by_key(|&r_idx| {
                        let i = ready[r_idx];
                        let enters_just_tp = !last_tp_dungeons.is_empty()
                            && (any_overlap_i32(&last_tp_dungeons, &sems[i].cond_dungeons)
                                || last_tp_dungeons.iter().any(|&d| {
                                    sems[i].node_dungeons.contains(&d)
                                        && !sems[i].tp_dungeons.contains(&d)
                                }));
                        let dungeon_cont_key = u8::from(!enters_just_tp);
                        let is_untagged = non_term[i].primary_tid.is_none();
                        let prox_close = match (last_pos, sems[i].positions.first()) {
                            (Some(lp), Some(&sp)) => {
                                let thresh = if is_id_sorted { 3500.0 } else { 2500.0 };
                                is_untagged && dist3_sq(lp, sp) < thresh * thresh
                            }
                            _ => false,
                        };
                        let prox_key = u8::from(!prox_close);
                        let (tier, lo) = eff_tid[i].unwrap_or((2, u32::MAX));
                        (dungeon_cont_key, prox_key, tier, lo, i)
                    })
                    .unwrap();
                let best = ready.swap_remove(best_pos_in_ready);
                ordered.push(best);
                last_tp_dungeons = sems[best].tp_dungeons.clone();
                if let Some(&ep) = sems[best].positions.last() {
                    last_pos = Some(ep);
                }
                for &nxt in &edges[best] {
                    in_deg[nxt] -= 1;
                    if in_deg[nxt] == 0 {
                        ready.push(nxt);
                    }
                }
            }

            let reordered: Vec<ChildSlot> = ordered
                .into_iter()
                .map(|i| ChildSlot {
                    entry: non_term[i].entry.clone(),
                    primary_tid: non_term[i].primary_tid,
                    orig_pos: non_term[i].orig_pos,
                })
                .collect();
            non_term = reordered;
        }

        let combined_ids: Vec<i32> = non_term
            .iter()
            .chain(term.iter())
            .map(|c| c.entry.id)
            .collect();
        ordered_children.insert(parent_id, combined_ids);

        for (write_i, c) in non_term.into_iter().chain(term).enumerate() {
            let dst = positions[write_i];
            nodes_by_id.insert(c.entry.id, dst);
            nodes[dst] = c.entry;
        }
    }

    // Re-flatten in pre-order DFS so flat array positions match execution order
    // (required for SaveConfig rollback checkpoints using flat sequence positions).
    let mut id_to_idx: HashMap<i32, usize> = HashMap::with_capacity(nodes.len());
    for (i, n) in nodes.iter().enumerate() {
        id_to_idx.entry(n.id).or_insert(i);
    }
    let mut final_children: HashMap<i32, Vec<usize>> = HashMap::new();
    let mut roots: Vec<usize> = Vec::new();
    for (i, n) in nodes.iter().enumerate() {
        if n.parent_id > 0 && id_to_idx.contains_key(&n.parent_id) {
            final_children.entry(n.parent_id).or_default().push(i);
        } else {
            roots.push(i);
        }
    }
    let mut dfs_order: Vec<usize> = Vec::with_capacity(nodes.len());
    let mut visited_dfs = vec![false; nodes.len()];
    let mut stack: Vec<usize> = roots.into_iter().rev().collect();
    while let Some(idx) = stack.pop() {
        if visited_dfs[idx] {
            continue;
        }
        visited_dfs[idx] = true;
        dfs_order.push(idx);
        if let Some(ch_idxs) = final_children.get(&nodes[idx].id) {
            for &c_idx in ch_idxs.iter().rev() {
                if !visited_dfs[c_idx] {
                    stack.push(c_idx);
                }
            }
        }
    }
    for (i, &seen) in visited_dfs.iter().enumerate() {
        if !seen {
            dfs_order.push(i);
        }
    }
    if dfs_order.iter().enumerate().any(|(pos, &orig)| pos != orig) {
        let mut slots: Vec<Option<NodeEntry>> = nodes.iter().cloned().map(Some).collect();
        for (dst, orig) in dfs_order.into_iter().enumerate() {
            nodes[dst] = slots[orig].take().expect("dfs permutation is bijective");
        }
    }
}

fn parse_owner_id(header: &[u8]) -> Option<i32> {
    let s = std::str::from_utf8(header).ok()?;
    let pos = s.find("\"Key\"")?;
    let after = &s[pos + "\"Key\"".len()..];
    let colon = after.find(':')?;
    let open_q = after[colon + 1..].find('"')?;
    let rest = &after[colon + 1 + open_q + 1..];
    let underscore = rest.find('_')?;
    rest[..underscore].parse::<i32>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_sequence_child_order_pairs_teleport_dungeon_with_sibling_sequence() {
        let raw_nodes = [
            r#"{"Type":"Sequence","Id":2,"ParentNodeId":1}"#,
            r#"{"Type":"Sequence","Id":13,"ParentNodeId":2}"#,
            r#"{"Type":"ChildQuest","Id":20,"ParentNodeId":13,"TidTip":"Quest_145000005_ChildQuestTip_145_10"}"#,
            r#"{"Type":"Sequence","Id":24,"ParentNodeId":2,"DungeonId":904}"#,
            r#"{"Type":"ChildQuest","Id":36,"ParentNodeId":24,"TidTip":"Quest_145000005_ChildQuestTip_145_32"}"#,
            r#"{"Type":"Sequence","Id":26,"ParentNodeId":2}"#,
            r#"{"Type":"ChildQuest","Id":27,"ParentNodeId":26,"TidTip":"Quest_145000005_ChildQuestTip_145_23"}"#,
            r#"{"Type":"ParallelSelect","Id":190,"ParentNodeId":2}"#,
            r#"{"Type":"ChildQuest","Id":405,"ParentNodeId":190,"TidTip":"Quest_145000005_ChildQuestTip_145_20","Condition":{"Type":"DoInteract","AddOptions":[{"EntityId":145750144,"Option":{"Type":{"Type":"Actions","Actions":[{"Name":"TeleportDungeon","Params":{"DungeonId":904}}]}}}]}}"#,
        ];
        let mut nodes = Vec::new();
        for raw in raw_nodes {
            let val: Value = serde_json::from_str(raw).unwrap();
            append_node_flattened(&mut nodes, val, None);
        }
        normalize_sequence_child_order(145000005, &mut nodes);
        let child_order: Vec<i32> = nodes
            .iter()
            .filter(|n| n.parent_id == 2)
            .map(|n| n.id)
            .collect();
        assert_eq!(child_order, vec![13, 190, 24, 26]);
    }

    #[test]
    fn normalize_sequence_child_order_keeps_145000005_n24_doors_before_climax() {
        let db_path = std::path::Path::new("/root/wuwa-server/assets/assets.db");
        if !db_path.exists() {
            return;
        }
        let db = AssetsDb::open(db_path).unwrap();
        let quests = LazyNodeStore::with_db(db, 0, "");
        let nodes = quests.get_owner_nodes(145000005).unwrap();
        let n24 = children_ids(&nodes, 24);
        let n361 = children_ids(&nodes, 361);
        let pos24 = |id: i32| n24.iter().position(|&x| x == id).unwrap();
        // Doors / preparation (36 -> 37 -> 304 -> 349 -> 306) must all precede climax 361.
        assert!(pos24(36) < pos24(37));
        assert!(pos24(37) < pos24(361));
        assert!(pos24(304) < pos24(361));
        assert!(pos24(349) < pos24(361));
        assert!(pos24(306) < pos24(361));
        assert_eq!(n361, vec![41, 210, 310, 42]);
    }

    #[test]
    fn normalize_sequence_child_order_orders_destroy_and_hide_groups_causally() {
        let causal = build_and_normalize(
            99900001,
            &[
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                r#"{"Type":"ChildQuest","Id":10,"ParentNodeId":1,"Condition":{"Type":"DoInteract","AddOptions":[{"EntityId":55001}]},"FinishActions":[{"Name":"DestroyEntity","Params":{"EntityIds":[55001]}}]}"#,
                r#"{"Type":"ChildQuest","Id":11,"ParentNodeId":1,"EnterActions":[{"Name":"AwakeEntity","Params":{"EntityIds":[55001]}}]}"#,
                r#"{"Type":"ChildQuest","Id":12,"ParentNodeId":1,"EnterActions":[{"Name":"ShowHidedGroup","Params":{"GroupKey":"grp_a"}}]}"#,
                r#"{"Type":"ChildQuest","Id":13,"ParentNodeId":1,"EnterActions":[{"Name":"HideGroup","Params":{"GroupKey":"grp_a","HideConfig":{"Type":"SpecifyEntity","EntityIds":[55002]}}}]}"#,
            ],
        );
        let order = children_ids(&causal, 1);
        let pos = |id: i32| order.iter().position(|&x| x == id).unwrap();
        assert!(pos(11) < pos(10), "expected AwakeEntity before DestroyEntity, got {order:?}");
        assert!(pos(13) < pos(12), "expected HideGroup before ShowHidedGroup, got {order:?}");
    }

    fn build_and_normalize(owner_id: i32, raw_nodes: &[&str]) -> Vec<NodeEntry> {
        let mut nodes = Vec::new();
        for raw in raw_nodes {
            let val: Value = serde_json::from_str(raw).unwrap();
            append_node_flattened(&mut nodes, val, None);
        }
        normalize_sequence_child_order(owner_id, &mut nodes);
        nodes
    }

    fn children_ids(nodes: &[NodeEntry], parent_id: i32) -> Vec<i32> {
        nodes
            .iter()
            .filter(|n| n.parent_id == parent_id)
            .map(|n| n.id)
            .collect()
    }

    #[test]
    fn normalize_sequence_child_order_handles_foreign_prefix_and_causal_deps() {
        // 1) Cloned quest using a foreign TidTip prefix (`880` under `32750004`)
        let foreign = build_and_normalize(
            32750004,
            &[
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                r#"{"Type":"ChildQuest","Id":10,"ParentNodeId":1,"TidTip":"Quest_32750004_ChildQuestTip_880_10"}"#,
                r#"{"Type":"ChildQuest","Id":11,"ParentNodeId":1,"TidTip":"Quest_32750004_ChildQuestTip_880_2"}"#,
                r#"{"Type":"QuestSucceed","Id":3,"ParentNodeId":1}"#,
            ],
        );
        assert_eq!(children_ids(&foreign, 1), vec![11, 10, 3]);

        // 2) Dominant coverage overrides 1-node owner_prefix isolation (`154000000`: Stage 1 before Stage 2)
        let dom = build_and_normalize(
            154000000,
            &[
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                r#"{"Type":"Sequence","Id":653,"ParentNodeId":1}"#,
                r#"{"Type":"ChildQuest","Id":275,"ParentNodeId":653,"TidTip":"Quest_154000000_ChildQuestTip_163_113"}"#,
                r#"{"Type":"Sequence","Id":259,"ParentNodeId":1}"#,
                r#"{"Type":"ChildQuest","Id":307,"ParentNodeId":259,"TidTip":"Quest_154000000_ChildQuestTip_163_195"}"#,
                r#"{"Type":"Sequence","Id":652,"ParentNodeId":1}"#,
                r#"{"Type":"ChildQuest","Id":2,"ParentNodeId":652,"TidTip":"Quest_154000000_ChildQuestTip_154_1"}"#,
                r#"{"Type":"ChildQuest","Id":175,"ParentNodeId":652,"TidTip":"Quest_154000000_ChildQuestTip_163_15"}"#,
            ],
        );
        assert_eq!(children_ids(&dom, 1), vec![652, 653, 259]);

        // 3) TeleportDungeon FinishAction keeps TidTip order and pairs before FinishDungeon
        let tp_cond = build_and_normalize(
            168800009,
            &[
                r#"{"Type":"Sequence","Id":85,"ParentNodeId":0}"#,
                r#"{"Type":"ChildQuest","Id":88,"ParentNodeId":85,"TidTip":"Quest_168800009_ChildQuestTip_168_46","Condition":{"Type":"FinishDungeon","Condition":{"DungeonId":1542}}}"#,
                r#"{"Type":"ChildQuest","Id":89,"ParentNodeId":85,"TidTip":"Quest_168800009_ChildQuestTip_168_47"}"#,
                r#"{"Type":"ChildQuest","Id":244,"ParentNodeId":85,"TidTip":"Quest_168800009_ChildQuestTip_168_154","FinishActions":[{"Name":"TeleportDungeon","Params":{"DungeonId":1542}}]}"#,
            ],
        );
        assert_eq!(children_ids(&tp_cond, 85), vec![244, 88, 89]);

        // 4) Untagged Action producers move before consumers: EnableLevelPlay, SetVar, UnlockEntity, AwakeEntity FinishActions
        let producers = build_and_normalize(
            115750000,
            &[
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                r#"{"Type":"ChildQuest","Id":2,"ParentNodeId":1,"TidTip":"Quest_115750000_ChildQuestTip_115_1","Condition":{"Type":"CheckLevelPlay","LevelPlayIds":[115750000]}}"#,
                r#"{"Type":"Action","Id":4,"ParentNodeId":1,"Actions":[{"Name":"EnableLevelPlay","Params":{"Configs":[{"LevelPlayId":115750000,"Enable":true}]}}]}"#,
                r#"{"Type":"ChildQuest","Id":35,"ParentNodeId":1,"TidTip":"Quest_115750000_ChildQuestTip_115_19","Condition":{"Type":"CompareVar","Conditions":[{"Var1":{"Source":"Self","Name":"Step"},"Compare":"Eq","Var2":{"Source":"Constant","Value":1}}]}}"#,
                r#"{"Type":"Action","Id":39,"ParentNodeId":1,"Actions":[{"Name":"SetVar","Params":{"VarLeft":{"Source":"Self","Name":"Step"},"VarRight":{"Source":"Constant","Value":1}}}]}"#,
                r#"{"Type":"ChildQuest","Id":17,"ParentNodeId":1,"TidTip":"Quest_115750000_ChildQuestTip_115_25","Condition":{"Type":"DoInteract","AddOptions":[{"EntityId":99001}]}}"#,
                r#"{"Type":"Action","Id":37,"ParentNodeId":1,"Actions":[{"Name":"UnlockEntity","Params":{"EntityIds":[99001]}}]}"#,
                r#"{"Type":"ChildQuest","Id":50,"ParentNodeId":1,"TidTip":"Quest_115750000_ChildQuestTip_115_44","Condition":{"Type":"Kill","ExistTargets":[99002]}}"#,
                r#"{"Type":"ChildQuest","Id":423,"ParentNodeId":1,"FinishActions":[{"Name":"AwakeEntity","Params":{"EntityIds":[99002]}}]}"#,
                r#"{"Type":"ChildQuest","Id":529,"ParentNodeId":1,"TidTip":"Quest_115750000_ChildQuestTip_115_45","Condition":{"Type":"Kill","ExistTargets":[99003]}}"#,
                r#"{"Type":"ChildQuest","Id":538,"ParentNodeId":1,"TidTip":"Quest_115750000_ChildQuestTip_115_62","FinishActions":[{"Name":"AwakeEntity","Params":{"EntityIds":[99003]}}]}"#,
            ],
        );
        let order = children_ids(&producers, 1);
        let pos = |id: i32| order.iter().position(|&x| x == id).unwrap();
        assert!(pos(4) < pos(2));
        assert!(pos(39) < pos(35));
        assert!(pos(37) < pos(17));
        assert!(pos(423) < pos(50));
        assert!(pos(538) < pos(529));
    }

    #[test]
    fn normalize_sequence_child_order_real_assets_db_invariants() {
        let db_path = std::path::Path::new("/root/wuwa-server/assets/assets.db");
        if !db_path.exists() {
            return;
        }
        let db = AssetsDb::open(db_path).unwrap();
        let quests = LazyNodeStore::with_db(Arc::clone(&db), 0, "");
        let lps = LazyNodeStore::with_db(Arc::clone(&db), 1, "");

        let check_before = |store: &LazyNodeStore, owner_id: i32, parent_id: i32, a: i32, b: i32| {
            let nodes = store.get_owner_nodes(owner_id).unwrap();
            let ids = children_ids(&nodes, parent_id);
            let pa = ids.iter().position(|&x| x == a).unwrap();
            let pb = ids.iter().position(|&x| x == b).unwrap();
            assert!(
                pa < pb,
                "owner={owner_id} parent={parent_id}: expected {a} before {b}, got {ids:?}"
            );
        };

        // 145000005 & clone 251700000 (Day 0..3 + Caves + Towers + Sanctum)
        for oid in [145000005, 251700000] {
            let nodes = quests.get_owner_nodes(oid).unwrap();
            assert_eq!(children_ids(&nodes, 1), vec![2, 3, 4, 5, 6, 131, 7, 8], "{oid}:1");
            assert_eq!(children_ids(&nodes, 143), vec![49, 423, 50], "{oid}:143");
            assert_eq!(children_ids(&nodes, 123), vec![442, 127, 443, 661], "{oid}:123");
            assert_eq!(children_ids(&nodes, 3), vec![531, 67, 426, 477, 234, 478, 395, 481, 78, 80], "{oid}:3");
            assert_eq!(children_ids(&nodes, 4), vec![92, 485, 237, 490, 97], "{oid}:4");
            check_before(&quests, oid, 44, 143, 51);
            check_before(&quests, oid, 144, 213, 424);
            check_before(&quests, oid, 144, 424, 425);
        }
        assert_eq!(
            children_ids(&quests.get_owner_nodes(145000005).unwrap(), 2),
            vec![13, 190, 24, 26],
            "145000005:2"
        );
        check_before(&quests, 251700000, 2, 13, 190);
        check_before(&quests, 251700000, 2, 190, 26);
        assert_eq!(
            children_ids(&quests.get_owner_nodes(145000005).unwrap(), 447),
            vec![326, 62, 611],
            "145000005:447"
        );
        assert_eq!(
            children_ids(&quests.get_owner_nodes(145000005).unwrap(), 67),
            vec![247, 445, 472],
            "145000005:67"
        );

        // Major Story & Companion quests verified in audit
        check_before(&quests, 151000000, 47, 38, 29);
        check_before(&quests, 146000002, 33, 34, 32);
        check_before(&quests, 145000004, 183, 244, 176);
        check_before(&quests, 147000002, 72, 70, 43);
        check_before(&quests, 147000002, 72, 71, 43);
        check_before(&quests, 915000004, 94, 109, 30);
        check_before(&quests, 936000003, 167, 194, 142);
        check_before(&quests, 936000003, 167, 194, 169);
        check_before(&quests, 175000000, 1, 2, 71);
        check_before(&quests, 175000000, 1, 105, 12);
        check_before(&quests, 168800009, 85, 244, 88);
        check_before(&quests, 168800009, 152, 159, 160);
        check_before(&quests, 121000037, 106, 110, 75);
        check_before(&quests, 121000037, 106, 75, 76);
        check_before(&quests, 311000000, 160, 125, 126);
        check_before(&quests, 154000000, 1, 652, 653);
        check_before(&quests, 145000004, 4, 39, 40);
        check_before(&quests, 143000000, 1, 126, 4);
        check_before(&quests, 147000000, 1, 81, 92);
        check_before(&quests, 923700000, 1, 28, 2);
        check_before(&quests, 115750000, 1, 8, 10);
        check_before(&quests, 122000009, 1, 81, 6);
        check_before(&quests, 147000002, 75, 101, 50);
        check_before(&quests, 147000007, 1, 18, 5);
        check_before(&quests, 151000002, 1, 10, 23);
        check_before(&quests, 151000002, 29, 66, 9);
        check_before(&quests, 161750001, 1, 38, 5);
        check_before(&quests, 169750002, 1, 6, 8);
        check_before(&quests, 311000001, 263, 266, 261);
        check_before(&quests, 690000001, 337, 97, 56);
        check_before(&quests, 915000004, 180, 179, 36);
        check_before(&quests, 915000004, 182, 181, 133);
        check_before(&quests, 192000006, 1, 35, 25);
        check_before(&quests, 880000044, 53, 161, 59);
        check_before(&quests, 923700000, 1, 2, 6);
        check_before(&lps, 217750007, 7, 10, 15);
        check_before(&lps, 146850025, 1, 6, 11);
        check_before(&lps, 313700010, 29, 41, 42);
        assert_eq!(
            children_ids(&quests.get_owner_nodes(189000000).unwrap(), 1),
            vec![2, 5, 101, 4, 7, 3]
        );
        check_before(&quests, 171000004, 1, 2, 26);
        check_before(&quests, 171000004, 1, 26, 12);
        check_before(&quests, 171000004, 1, 12, 3);
        check_before(&quests, 690000001, 29, 25, 35);
        check_before(&quests, 690000001, 29, 35, 69);
        check_before(&quests, 690000001, 29, 69, 119);
        check_before(&quests, 690000001, 29, 119, 122);
        check_before(&quests, 886000001, 32, 38, 45);
        check_before(&quests, 886000001, 32, 45, 79);
        check_before(&quests, 886000001, 32, 38, 99);
        assert_eq!(
            children_ids(&quests.get_owner_nodes(192000006).unwrap(), 118),
            vec![44, 87, 54]
        );
        check_before(&quests, 886000000, 14, 15, 143);
        check_before(&quests, 886000000, 14, 143, 13);
        check_before(&quests, 886000000, 14, 13, 203);
        check_before(&quests, 886000000, 14, 16, 167);
        check_before(&lps, 190000001, 70, 16, 15);
        check_before(&lps, 190000001, 70, 15, 31);
        check_before(&lps, 190000001, 70, 31, 69);
        check_before(&quests, 168800009, 119, 125, 126);
        check_before(&quests, 168800009, 119, 126, 127);
        check_before(&quests, 168800009, 119, 127, 151);
        check_before(&quests, 168800009, 119, 127, 128);
        check_before(&quests, 168800009, 119, 151, 343);
        check_before(&quests, 168800009, 119, 343, 289);
        check_before(&quests, 114000029, 292, 286, 287);
        check_before(&quests, 114000029, 292, 287, 288);
        check_before(&quests, 114000029, 292, 288, 283);
        check_before(&quests, 114000029, 292, 283, 70);
        check_before(&quests, 114000029, 292, 70, 73);
        check_before(&quests, 114000029, 292, 73, 370);
        check_before(&quests, 114000029, 292, 359, 397);
        check_before(&quests, 114000029, 292, 397, 364);
        assert_eq!(
            children_ids(&quests.get_owner_nodes(168000001).unwrap(), 2),
            vec![4, 48, 63]
        );
        assert_eq!(
            children_ids(&quests.get_owner_nodes(119000000).unwrap(), 113),
            vec![115, 124, 116]
        );
        check_before(&quests, 119000000, 1, 102, 113);
        check_before(&quests, 311000002, 80, 65, 84);
        assert_eq!(
            children_ids(&quests.get_owner_nodes(189000005).unwrap(), 129),
            vec![135, 158]
        );
        assert_eq!(
            children_ids(&quests.get_owner_nodes(880000045).unwrap(), 100),
            vec![70, 31, 42, 32]
        );
        assert_eq!(
            children_ids(&quests.get_owner_nodes(915000003).unwrap(), 200),
            vec![307, 202, 203, 211]
        );
        check_before(&quests, 915000003, 1, 274, 179);
        check_before(&quests, 915000003, 1, 179, 12);
        check_before(&quests, 915000003, 1, 12, 318);
        check_before(&quests, 915000003, 1, 12, 18);
        check_before(&quests, 114000032, 1, 11, 17);
        check_before(&quests, 114000032, 1, 17, 27);
        check_before(&quests, 114000032, 17, 18, 59);
        check_before(&quests, 114000032, 17, 59, 37);
        check_before(&quests, 114000032, 17, 37, 21);
        assert_eq!(
            children_ids(&quests.get_owner_nodes(880000044).unwrap(), 34),
            vec![79, 35, 55, 53, 60, 62, 68, 70, 92]
        );
        check_before(&quests, 915000005, 45, 29, 58);
        check_before(&quests, 915000005, 45, 58, 72);
        check_before(&quests, 915000005, 45, 75, 72);
        check_before(&quests, 915000005, 45, 72, 12);
        check_before(&quests, 915000005, 45, 12, 19);
        check_before(&quests, 915000005, 45, 12, 20);
        check_before(&quests, 915000005, 45, 20, 63);
        check_before(&quests, 690000001, 39, 377, 128);
        check_before(&quests, 690000001, 39, 377, 342);
        check_before(&quests, 690000001, 39, 253, 131);
        check_before(&quests, 690000001, 39, 342, 131);
        check_before(&quests, 690000001, 39, 342, 258);
        assert_eq!(
            children_ids(&lps.get_owner_nodes(147700000).unwrap(), 1),
            vec![399, 17, 77]
        );
        assert_eq!(
            children_ids(&lps.get_owner_nodes(147700000).unwrap(), 17),
            vec![376, 377, 234]
        );
        assert_eq!(
            children_ids(&lps.get_owner_nodes(147700000).unwrap(), 378),
            vec![374, 156, 192, 213]
        );
        assert_eq!(
            children_ids(&lps.get_owner_nodes(147700000).unwrap(), 374),
            vec![386, 375, 388, 83, 114, 135]
        );
        check_before(&lps, 109000062, 64, 458, 469);
        check_before(&lps, 109000062, 64, 469, 478);
        check_before(&lps, 109000062, 64, 478, 196);
        check_before(&lps, 170000000, 93, 383, 29);
        check_before(&lps, 170000000, 97, 416, 50);
        {
            let lp170 = lps.get_owner_nodes(170000000).unwrap();
            let fpos = |id: i32| lp170.iter().position(|n| n.id == id).unwrap();
            assert!(fpos(28) < fpos(192));
            assert!(fpos(28) < fpos(303));
        }
        assert_eq!(
            children_ids(&quests.get_owner_nodes(880000044).unwrap(), 55),
            vec![134, 132]
        );
        assert_eq!(
            children_ids(&quests.get_owner_nodes(880000044).unwrap(), 60),
            vec![141, 140]
        );
        assert_eq!(
            children_ids(&quests.get_owner_nodes(880000044).unwrap(), 86),
            vec![88, 87]
        );
        let tpl = db
            .find_template_by_blueprint("branch3.4_232_Gameplay_3_7")
            .expect("branch3.4_232_Gameplay_3_7 template must deserialize");
        assert!(tpl.ComponentsData.has_extra(crate::tables::entity_components::extra::ExtraKind::TargetGearComponent));
        let le683 = db
            .get_level_entity_by_idx(174613)
            .expect("683000054 level entity must deserialize");
        assert!(le683.ComponentsData.has_extra(crate::tables::entity_components::extra::ExtraKind::TargetGearComponent));
    }

    #[test]
    fn normalize_sequence_child_order_generalizes_across_non_main_quest_types() {
        // 1) Synthetic causal rules that apply identically regardless of quest type/id:
        //    - AdjustPlayerCamera -> RestorePlayerCameraAdjustment (P8c)
        //    - AddGuestCharacter -> RemoveGuestCharacter (P7b)
        //    - WaitBattleCondition -> AwakeAndLoadEntity (P7c)
        //    - CompareDungeonId Eq D -> CompareDungeonId Ne D (P1b)
        //    - Terminal QuestSucceed always last
        let camera_guest = build_and_normalize(
            999_001_001,
            &[
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                r#"{"Type":"QuestSucceed","Id":3,"ParentNodeId":1}"#,
                r#"{"Type":"ChildQuest","Id":10,"ParentNodeId":1,"FinishActions":[{"Name":"RestorePlayerCameraAdjustment","Params":{}},{"Name":"RemoveGuestCharacter","Params":{"CharacterGroup":[101]}}]}"#,
                r#"{"Type":"ChildQuest","Id":20,"ParentNodeId":1,"FinishActions":[{"Name":"AdjustPlayerCamera","Params":{}},{"Name":"AddGuestCharacter","Params":{"CharacterGroup":[101]}}]}"#,
            ],
        );
        assert_eq!(children_ids(&camera_guest, 1), vec![20, 10, 3]);

        let dungeon_and_battle = build_and_normalize(
            999_001_002,
            &[
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                r#"{"Type":"ChildQuest","Id":30,"ParentNodeId":1,"Condition":{"Type":"CompareDungeonId","Compare":"Ne","DungeonId":1521}}"#,
                r#"{"Type":"ChildQuest","Id":40,"ParentNodeId":1,"Condition":{"Type":"WaitBattleCondition","Option":[{"EntityId":777}]}}"#,
                r#"{"Type":"ChildQuest","Id":50,"ParentNodeId":1,"Condition":{"Type":"AwakeAndLoadEntity","EntityId":777}}"#,
                r#"{"Type":"ChildQuest","Id":60,"ParentNodeId":1,"Condition":{"Type":"CompareDungeonId","Compare":"Eq","DungeonId":1521}}"#,
            ],
        );
        let ord = children_ids(&dungeon_and_battle, 1);
        let p = |id: i32| ord.iter().position(|&x| x == id).unwrap();
        assert!(p(60) < p(30), "Eq Dungeon must precede Ne Dungeon: {ord:?}");
        assert!(p(50) < p(40), "AwakeAndLoadEntity must precede WaitBattleCondition: {ord:?}");

        // 2) Real non-main quests across Types 2, 3, 4, 7, 9, 10, 11, 16, 17 and LevelPlays:
        let db_path = std::path::Path::new("/root/wuwa-server/assets/assets.db");
        if !db_path.exists() {
            return;
        }
        let db = AssetsDb::open(db_path).unwrap();
        let quests = LazyNodeStore::with_db(Arc::clone(&db), 0, "");
        let lps = LazyNodeStore::with_db(Arc::clone(&db), 1, "");

        let non_main_quest_ids = [
            // Type 2
            109000006, 109000009, 135000005, 122000004,
            // Type 3
            154000000, 155000000, 886000000, 121000037,
            // Type 4
            159900004,
            // Type 7
            133850004, 133850003, 880000034,
            // Type 9
            122000009, 939000000, 161850000,
            // Type 10
            915000000, 165000003, 880000038,
            // Type 11
            880700000, 880700005,
            // Type 16 & 17
            159000000, 923000000,
        ];
        for qid in non_main_quest_ids {
            let nodes = quests
                .get_owner_nodes(qid)
                .unwrap_or_else(|e| panic!("missing quest {qid}: {e}"));
            assert!(!nodes.is_empty(), "quest {qid} empty");
            for seq in nodes.iter().filter(|n| n.node_type == "Sequence") {
                let mut seen_terminal = false;
                for ch in nodes.iter().filter(|n| n.parent_id == seq.id) {
                    let is_term = is_terminal_quest_node(&ch.node_type);
                    if is_term {
                        seen_terminal = true;
                    } else {
                        assert!(
                            !seen_terminal,
                            "quest {qid} seq {} has non-terminal child {} ({}) after terminal child",
                            seq.id, ch.id, ch.node_type
                        );
                    }
                }
            }
        }
        for lpid in [190000001, 217750007, 146850025, 313700010] {
            let nodes = lps
                .get_owner_nodes(lpid)
                .unwrap_or_else(|e| panic!("missing level_play {lpid}: {e}"));
            assert!(!nodes.is_empty(), "level_play {lpid} empty");
            for seq in nodes.iter().filter(|n| n.node_type == "Sequence") {
                let mut seen_terminal = false;
                for ch in nodes.iter().filter(|n| n.parent_id == seq.id) {
                    let is_term = is_terminal_quest_node(&ch.node_type);
                    if is_term {
                        seen_terminal = true;
                    } else {
                        assert!(
                            !seen_terminal,
                            "level_play {lpid} seq {} has non-terminal child {} after terminal child",
                            seq.id, ch.id
                        );
                    }
                }
            }
        }
    }
}
