use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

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

        let mut raw_vals = Vec::new();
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
            raw_vals.reserve(raw_slices.len());
            for buf in raw_slices {
                let data_val: Value = serde_json::from_str(&buf)
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
                raw_vals.push(data_val);
            }
        } else {
            let Some(spans) = self.owner_spans.get(&owner_id) else {
                return Ok(Arc::new(Vec::new()));
            };
            raw_vals.reserve(spans.len());
            let mut file = File::open(&self.file_path)?;
            for span in spans {
                file.seek(SeekFrom::Start(span.offset))?;
                let mut buf = vec![0u8; span.len as usize];
                file.read_exact(&mut buf)?;
                let parsed: Value = serde_json::from_slice(&buf)
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
                if let Some(data_val) = parsed.as_object().and_then(|o| o.get("Data").cloned()) {
                    raw_vals.push(data_val);
                }
            }
        }

        let mut nodes = load_nodes_preserving_row_order(raw_vals);
        normalize_sequence_child_order_with_kind_and_db(self.kind, owner_id, &mut nodes, self.db.as_deref());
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

fn parse_single_node_entry(node_val: Value, override_parent: Option<i32>) -> Option<NodeEntry> {
    let obj = node_val.as_object()?;
    let id = obj
        .get("Id")
        .and_then(Value::as_i64)
        .and_then(|v| i32::try_from(v).ok())?;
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
    Some(NodeEntry {
        id,
        parent_id,
        node_type,
        count,
        reward_id,
        data: node_val,
    })
}

fn append_missing_nested_nodes(
    nodes: &mut Vec<NodeEntry>,
    id_to_idx: &mut HashMap<i32, usize>,
    node_val: &Value,
    parent_id: i32,
) {
    fn visit_child(
        nodes: &mut Vec<NodeEntry>,
        id_to_idx: &mut HashMap<i32, usize>,
        child_val: &Value,
        parent_id: i32,
    ) {
        let Some(cid) = child_val
            .as_object()
            .and_then(|o| o.get("Id"))
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok())
        else {
            return;
        };
        if let Some(&existing_idx) = id_to_idx.get(&cid) {
            if nodes[existing_idx].parent_id == 0 && parent_id != 0 {
                nodes[existing_idx].parent_id = parent_id;
            }
        } else if let Some(entry) = parse_single_node_entry(child_val.clone(), Some(parent_id)) {
            id_to_idx.insert(cid, nodes.len());
            nodes.push(entry);
        }
        append_missing_nested_nodes(nodes, id_to_idx, child_val, cid);
    }

    let Some(obj) = node_val.as_object() else {
        return;
    };
    if let Some(children) = obj.get("Children").and_then(Value::as_array) {
        for child_val in children {
            visit_child(nodes, id_to_idx, child_val, parent_id);
        }
    }
    if let Some(slots) = obj.get("Slots").and_then(Value::as_array) {
        for slot in slots {
            if let Some(slot_node) = slot.as_object().and_then(|s| s.get("Node")) {
                visit_child(nodes, id_to_idx, slot_node, parent_id);
            }
        }
    }
}

/// Preserves exact top-level source row order when loading an owner's nodes if doing
/// so forms a strict pre-order DFS tree (plus any missing inline children). Otherwise,
/// falls back to `append_node_flattened` when inline `Children`/`Slots[].Node` expansion
/// yields a strict pre-order DFS ordering.
fn load_nodes_preserving_row_order(raw_vals: Vec<Value>) -> Vec<NodeEntry> {
    let mut nodes: Vec<NodeEntry> = Vec::with_capacity(raw_vals.len());
    let mut id_to_idx: HashMap<i32, usize> = HashMap::with_capacity(raw_vals.len());
    for val in raw_vals {
        let Some(entry) = parse_single_node_entry(val, None) else {
            continue;
        };
        if let Some(&existing_idx) = id_to_idx.get(&entry.id) {
            if nodes[existing_idx].parent_id == 0 && entry.parent_id != 0 {
                nodes[existing_idx].parent_id = entry.parent_id;
            }
        } else {
            id_to_idx.insert(entry.id, nodes.len());
            nodes.push(entry);
        }
    }
    let top_len = nodes.len();
    let container_indices: Vec<(usize, i32)> = nodes[..top_len]
        .iter()
        .enumerate()
        .filter_map(|(i, n)| {
            let obj = n.data.as_object()?;
            (obj.contains_key("Children") || obj.contains_key("Slots")).then_some((i, n.id))
        })
        .collect();
    if container_indices.is_empty() {
        return nodes;
    }
    for (idx, nid) in container_indices {
        let data = nodes[idx].data.clone();
        append_missing_nested_nodes(&mut nodes, &mut id_to_idx, &data, nid);
    }
    if !is_strict_preorder_dfs(&nodes, &id_to_idx) {
        let mut flat_nodes: Vec<NodeEntry> = Vec::with_capacity(nodes.len());
        for top in &nodes[..top_len] {
            append_node_flattened(&mut flat_nodes, top.data.clone(), None);
        }
        let flat_by_id: HashMap<i32, usize> = flat_nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id, i))
            .collect();
        if is_strict_preorder_dfs(&flat_nodes, &flat_by_id) {
            return flat_nodes;
        }
    }
    nodes
}

pub fn append_node_flattened(
    nodes: &mut Vec<NodeEntry>,
    node_val: Value,
    override_parent: Option<i32>,
) {
    let Some(entry) = parse_single_node_entry(node_val, override_parent) else {
        return;
    };
    let id = entry.id;
    let parent_id = entry.parent_id;
    let children_vals = entry
        .data
        .as_object()
        .and_then(|o| o.get("Children"))
        .and_then(Value::as_array)
        .cloned();
    let slots_nodes: Option<Vec<Value>> = entry
        .data
        .as_object()
        .and_then(|o| o.get("Slots"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|s| s.as_object()?.get("Node").cloned())
                .collect()
        });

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
    level_entity_positions: HashMap<i64, Vec<(i32, [f32; 3])>>,
    preferred_map: Option<i32>,
    entity_state_actions: HashMap<(i64, String), Vec<Value>>,
    entity_qte_hook_targets: HashMap<i64, Vec<i32>>,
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

    fn load_level_entity_positions(&mut self, entity_id: i64) -> &[(i32, [f32; 3])] {
        if entity_id <= 0 {
            return &[];
        }
        if !self.level_entity_positions.contains_key(&entity_id) {
            let loaded = self
                .db
                .and_then(|db| db.query_level_entity_positions(entity_id).ok())
                .unwrap_or_default();
            self.level_entity_positions.insert(entity_id, loaded);
        }
        self.level_entity_positions
            .get(&entity_id)
            .map_or(&[], Vec::as_slice)
    }

    fn level_entity_pos_for_map(
        &mut self,
        entity_id: i64,
        preferred_map: Option<i32>,
    ) -> Option<[f32; 3]> {
        let rows = self.load_level_entity_positions(entity_id);
        if rows.len() == 1 {
            return Some(rows[0].1);
        }
        if rows.len() > 1
            && let Some(pref) = preferred_map
            && let Some((_, pos)) = rows.iter().find(|(mid, _)| *mid == pref)
        {
            return Some(*pos);
        }
        rows.first().map(|r| r.1)
    }

    fn level_entity_pos(&mut self, entity_id: i64) -> Option<[f32; 3]> {
        self.level_entity_pos_for_map(entity_id, self.preferred_map)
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

    fn level_entity_qte_hook_targets(&mut self, entity_id: i64) -> Vec<i32> {
        if entity_id <= 0 {
            return Vec::new();
        }
        if let Some(cached) = self.entity_qte_hook_targets.get(&entity_id) {
            return cached.clone();
        }
        let loaded = self
            .db
            .and_then(|db| db.query_level_entity_qte_hook_targets(entity_id).ok())
            .unwrap_or_default();
        self.entity_qte_hook_targets
            .insert(entity_id, loaded.clone());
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

fn is_zero_pos_obj(obj: &serde_json::Map<String, Value>) -> bool {
    matches!(
        (
            obj.get("X").and_then(Value::as_f64),
            obj.get("Y").and_then(Value::as_f64),
            obj.get("Z").and_then(Value::as_f64),
        ),
        (Some(x), Some(y), Some(z)) if x == 0.0 && y == 0.0 && z == 0.0
    )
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
    tp_world_hub: bool,
    exit_dungeon: bool,
    finish_dungeon: bool,
    chapter_end_ui: bool,
    subtree_node_ids: Vec<i32>,
    req_finished_nodes: Vec<i32>,
    req_unfinished_nodes: Vec<i32>,
    enable_lps: Vec<i32>,
    check_lps: Vec<i32>,
    set_vars: Vec<(VarKey, String)>,
    set_var_finish_consts: Vec<(VarKey, Option<f64>, String)>,
    rand_vars: Vec<VarKey>,
    cmp_vars: Vec<(VarKey, String)>,
    cmp_var_keys: Vec<VarKey>,
    cmp_num_vars: Vec<(VarKey, f64)>,
    unlock_entities: Vec<i32>,
    lock_entities: Vec<i32>,
    interact_entities: Vec<i32>,
    add_scene_tags: Vec<(i32, i32)>,
    rem_scene_tags: Vec<(i32, i32)>,
    add_items: Vec<i32>,
    handin_items: Vec<i32>,
    destroy_items: Vec<i32>,
    trigger_guides: Vec<i32>,
    cond_guides: Vec<i32>,
    add_flow_opts: Vec<i32>,
    rem_flow_opts: Vec<i32>,
    awake_entities: Vec<i32>,
    awake_finish_entities: Vec<i32>,
    destroy_entities: Vec<i32>,
    destroy_finish_entities: Vec<i32>,
    live_entities: Vec<i32>,
    driven_hook_awake: Vec<i32>,
    driven_hook_destroy: Vec<i32>,
    check_entities_exist: Vec<i32>,
    check_entities_not_exist: Vec<i32>,
    opens_qte: bool,
    hide_groups: Vec<String>,
    show_hided_groups: Vec<String>,
    hide_target_ranges: Vec<i32>,
    show_target_ranges: Vec<i32>,
    set_entity_states: Vec<(i32, String)>,
    check_entity_states: Vec<(i32, String)>,
    has_terminal: bool,
    term_reset_normal_entities: Vec<i32>,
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
    fade_in_no_auto_out: bool,
    fade_out_first: bool,
    check_role_eq: Vec<i32>,
    check_role_ne: Vec<i32>,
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
        self.tp_world_hub |= other.tp_world_hub;
        self.exit_dungeon |= other.exit_dungeon;
        self.finish_dungeon |= other.finish_dungeon;
        self.chapter_end_ui |= other.chapter_end_ui;
        merge_unique_i32(&mut self.subtree_node_ids, &other.subtree_node_ids);
        merge_unique_i32(&mut self.req_finished_nodes, &other.req_finished_nodes);
        merge_unique_i32(&mut self.req_unfinished_nodes, &other.req_unfinished_nodes);
        merge_unique_i32(&mut self.enable_lps, &other.enable_lps);
        merge_unique_i32(&mut self.check_lps, &other.check_lps);
        merge_unique_vec(&mut self.set_vars, &other.set_vars);
        merge_unique_vec(&mut self.set_var_finish_consts, &other.set_var_finish_consts);
        merge_unique_vec(&mut self.rand_vars, &other.rand_vars);
        merge_unique_vec(&mut self.cmp_vars, &other.cmp_vars);
        merge_unique_vec(&mut self.cmp_var_keys, &other.cmp_var_keys);
        merge_unique_vec(&mut self.cmp_num_vars, &other.cmp_num_vars);
        merge_unique_i32(&mut self.unlock_entities, &other.unlock_entities);
        merge_unique_i32(&mut self.lock_entities, &other.lock_entities);
        merge_unique_i32(&mut self.interact_entities, &other.interact_entities);
        merge_unique_vec(&mut self.add_scene_tags, &other.add_scene_tags);
        merge_unique_vec(&mut self.rem_scene_tags, &other.rem_scene_tags);
        merge_unique_i32(&mut self.add_items, &other.add_items);
        merge_unique_i32(&mut self.handin_items, &other.handin_items);
        merge_unique_i32(&mut self.destroy_items, &other.destroy_items);
        merge_unique_i32(&mut self.trigger_guides, &other.trigger_guides);
        merge_unique_i32(&mut self.cond_guides, &other.cond_guides);
        merge_unique_i32(&mut self.add_flow_opts, &other.add_flow_opts);
        merge_unique_i32(&mut self.rem_flow_opts, &other.rem_flow_opts);
        merge_unique_i32(&mut self.awake_entities, &other.awake_entities);
        merge_unique_i32(&mut self.awake_finish_entities, &other.awake_finish_entities);
        merge_unique_i32(&mut self.destroy_entities, &other.destroy_entities);
        merge_unique_i32(&mut self.destroy_finish_entities, &other.destroy_finish_entities);
        merge_unique_i32(&mut self.live_entities, &other.live_entities);
        merge_unique_i32(&mut self.driven_hook_awake, &other.driven_hook_awake);
        merge_unique_i32(&mut self.driven_hook_destroy, &other.driven_hook_destroy);
        merge_unique_i32(&mut self.check_entities_exist, &other.check_entities_exist);
        merge_unique_i32(
            &mut self.check_entities_not_exist,
            &other.check_entities_not_exist,
        );
        self.opens_qte |= other.opens_qte;
        merge_unique_vec(&mut self.hide_groups, &other.hide_groups);
        merge_unique_vec(&mut self.show_hided_groups, &other.show_hided_groups);
        merge_unique_i32(&mut self.hide_target_ranges, &other.hide_target_ranges);
        merge_unique_i32(&mut self.show_target_ranges, &other.show_target_ranges);
        merge_unique_vec(&mut self.set_entity_states, &other.set_entity_states);
        merge_unique_vec(&mut self.check_entity_states, &other.check_entity_states);
        self.has_terminal |= other.has_terminal;
        merge_unique_i32(
            &mut self.term_reset_normal_entities,
            &other.term_reset_normal_entities,
        );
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
        self.fade_in_no_auto_out |= other.fade_in_no_auto_out;
        self.fade_out_first |= other.fade_out_first;
        merge_unique_i32(&mut self.check_role_eq, &other.check_role_eq);
        merge_unique_i32(&mut self.check_role_ne, &other.check_role_ne);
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
        let mut saw_disable_auto_fade_out = false;
        let mut saw_fade_in = false;
        let mut saw_fade_out = false;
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
                            self.tp_world_hub = true;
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
                    let mut eids = Vec::new();
                    collect_param_entity_ids(p, &mut eids);
                    let target = if ctx.is_finish {
                        &mut self.awake_finish_entities
                    } else {
                        &mut self.awake_entities
                    };
                    merge_unique_i32(target, &eids);
                    if !ctx.indirect_producer_only {
                        for eid in eids {
                            let hooks = cache.level_entity_qte_hook_targets(i64::from(eid));
                            merge_unique_i32(&mut self.driven_hook_awake, &hooks);
                        }
                    }
                }
                // Visibility toggles do not prove lifecycle create/destroy ordering;
                // hidden entities may pre-exist or become visible later in the quest.
                "SetEntityVisible" | "ShowSpecificEntities" | "HideSpecificEntities" => {}
                "DestroyEntity" if !ctx.is_fail && !ctx.indirect_producer_only => {
                    let mut eids = Vec::new();
                    collect_param_entity_ids(p, &mut eids);
                    let target = if ctx.is_finish {
                        &mut self.destroy_finish_entities
                    } else {
                        &mut self.destroy_entities
                    };
                    merge_unique_i32(target, &eids);
                    for eid in eids {
                        let hooks = cache.level_entity_qte_hook_targets(i64::from(eid));
                        merge_unique_i32(&mut self.driven_hook_destroy, &hooks);
                    }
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
                    collect_param_entity_ids(p, &mut self.unlock_entities);
                    if !ctx.indirect_producer_only {
                        collect_param_entity_ids(p, &mut self.live_entities);
                    }
                }
                "LockEntity" if !ctx.is_fail && !ctx.indirect_producer_only => {
                    collect_param_entity_ids(p, &mut self.lock_entities);
                    collect_param_entity_ids(p, &mut self.live_entities);
                }
                "AddItem" | "GetItem" if !ctx.is_fail => {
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
                "DestroyQuestItem"
                    if !ctx.is_fail && !ctx.is_enter && !ctx.indirect_producer_only =>
                {
                    if let Some(iid) = p
                        .get("ItemId")
                        .and_then(Value::as_i64)
                        .and_then(|v| i32::try_from(v).ok())
                    {
                        push_unique_i32(&mut self.destroy_items, iid);
                    }
                    if let Some(items) = p.get("Items").and_then(Value::as_array) {
                        for item in items {
                            if let Some(iid) = item
                                .as_i64()
                                .or_else(|| item.as_object().and_then(|o| o.get("ItemId")).and_then(Value::as_i64))
                                .and_then(|v| i32::try_from(v).ok())
                            {
                                push_unique_i32(&mut self.destroy_items, iid);
                            }
                        }
                    }
                }
                "GuideTrigger" if !ctx.is_fail => {
                    if let Some(gid) = p
                        .get("GuideId")
                        .and_then(Value::as_i64)
                        .and_then(|v| i32::try_from(v).ok())
                    {
                        push_unique_i32(&mut self.trigger_guides, gid);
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
                "RandomVar" if !ctx.is_fail => {
                    if let Some(res) = p.get("Result").and_then(Value::as_object)
                        && let Some(vk) = parse_var_key(res, ctx.owner_id)
                        && !self.rand_vars.contains(&vk)
                    {
                        self.rand_vars.push(vk);
                    }
                }
                "SetVar" if !ctx.is_fail => {
                    if let Some(vl) = p.get("VarLeft").and_then(Value::as_object)
                        && let Some(vr) = p.get("VarRight").and_then(Value::as_object)
                    {
                        for vo in [vl, vr] {
                            if vo.get("Source").and_then(Value::as_str) == Some("Other")
                                && let Some(eid) = vo
                                    .get("RefId")
                                    .and_then(Value::as_i64)
                                    .and_then(|v| i32::try_from(v).ok())
                                && eid > 0
                            {
                                push_unique_i32(&mut self.live_entities, eid);
                            }
                        }
                        if let Some(vk) = parse_var_key(vl, ctx.owner_id) {
                            if let Some((val_str, num_opt)) = parse_const_val(vr) {
                                let pair = (vk.clone(), val_str.clone());
                                if !self.set_vars.contains(&pair) {
                                    self.set_vars.push(pair);
                                }
                                if !ctx.is_enter && vk.source == VarSource::SelfVar {
                                    let fpair = (vk.clone(), num_opt, val_str);
                                    if !self.set_var_finish_consts.contains(&fpair) {
                                        self.set_var_finish_consts.push(fpair);
                                    }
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
                "SetPlotMode" if !ctx.is_fail => {
                    if p.get("DisableAutoFadeOut").and_then(Value::as_bool) == Some(true) {
                        saw_disable_auto_fade_out = true;
                    }
                }
                "FadeInScreen" if !ctx.is_fail => {
                    saw_fade_in = true;
                }
                "FadeOutScreen" if !ctx.is_fail => {
                    if !saw_fade_in {
                        self.fade_out_first = true;
                    }
                    saw_fade_out = true;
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
                    if let Some(sls) = p
                        .get("LoadLevels")
                        .or_else(|| p.get("LoadSubLevels"))
                        .and_then(Value::as_array)
                    {
                        for sv in sls {
                            if let Some(s) = sv.as_str()
                                && !self.load_sls.iter().any(|x| x == s)
                            {
                                self.load_sls.push(s.to_string());
                            }
                        }
                    }
                    if let Some(sls) = p
                        .get("UnloadLevels")
                        .or_else(|| p.get("UnloadSubLevels"))
                        .and_then(Value::as_array)
                    {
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
                    if !ctx.is_fail
                        && let Some(eid) = p
                            .get("EntityId")
                            .and_then(Value::as_i64)
                            .and_then(|v| i32::try_from(v).ok())
                    {
                        push_unique_i32(&mut self.add_flow_opts, eid);
                    }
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
                "RemoveFlowInteractOption" if !ctx.is_fail && !ctx.indirect_producer_only => {
                    if let Some(eid) = p
                        .get("EntityId")
                        .and_then(Value::as_i64)
                        .and_then(|v| i32::try_from(v).ok())
                    {
                        push_unique_i32(&mut self.rem_flow_opts, eid);
                    }
                }
                "PromptQuestChapterUI" if !ctx.is_fail && !ctx.indirect_producer_only => {
                    if p.get("ChapterState").and_then(Value::as_i64) == Some(1) {
                        self.chapter_end_ui = true;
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
                "ModifySceneItemAttributeTag" if !ctx.is_fail && !ctx.indirect_producer_only => {
                    let mut eids = Vec::new();
                    collect_param_entity_ids(p, &mut eids);
                    let mut tags = Vec::new();
                    if let Some(arr) = p.get("PerformanceTag").and_then(Value::as_array) {
                        for v in arr {
                            if let Some(t) = v.as_i64().and_then(|x| i32::try_from(x).ok()) {
                                push_unique_i32(&mut tags, t);
                            }
                        }
                    } else if let Some(t) = p
                        .get("PerformanceTag")
                        .and_then(Value::as_i64)
                        .and_then(|x| i32::try_from(x).ok())
                    {
                        push_unique_i32(&mut tags, t);
                    }
                    let is_add = p.get("IsAddTag").and_then(Value::as_bool).unwrap_or(true);
                    for eid in eids {
                        push_unique_i32(&mut self.live_entities, eid);
                        let dst = if is_add {
                            &mut self.add_scene_tags
                        } else {
                            &mut self.rem_scene_tags
                        };
                        for &t in &tags {
                            let pair = (eid, t);
                            if !dst.contains(&pair) {
                                dst.push(pair);
                            }
                        }
                    }
                }
                "OpenQte" if !ctx.is_fail && !ctx.indirect_producer_only => {
                    self.opens_qte = true;
                    if let Some(eid) = p
                        .get("Config")
                        .and_then(Value::as_object)
                        .and_then(|c| c.get("LevelQteEntity"))
                        .and_then(Value::as_object)
                        .and_then(|e| e.get("EntityId"))
                        .and_then(Value::as_i64)
                        .and_then(|v| i32::try_from(v).ok())
                    {
                        push_unique_i32(&mut self.live_entities, eid);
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
        if saw_disable_auto_fade_out && saw_fade_in && !saw_fade_out {
            self.fade_in_no_auto_out = true;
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
            Some("CheckLevelPlayState") => {
                if let Some(lp) = obj
                    .get("LevelId")
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                    && lp > 0
                {
                    push_unique_i32(&mut self.check_lps, lp);
                }
            }
            Some("ReachArea") => {
                let has_entity_ref = obj
                    .get("EntityId")
                    .and_then(Value::as_i64)
                    .is_some_and(|v| v > 0)
                    || obj
                        .get("RangeEntities")
                        .and_then(Value::as_array)
                        .is_some_and(|arr| arr.iter().any(|rv| rv.as_i64().is_some_and(|v| v > 0)));
                let mut pushed_pos = false;
                if let Some(pos_obj) = obj.get("Pos").and_then(Value::as_object)
                    && !(has_entity_ref && is_zero_pos_obj(pos_obj))
                {
                    let before = self.positions.len();
                    push_pos_obj(pos_obj, &mut self.positions);
                    pushed_pos = self.positions.len() > before;
                }
                if let Some(eid) = obj
                    .get("RangeEntityId")
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                    && eid > 0
                {
                    push_unique_i32(&mut self.live_entities, eid);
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
                        pushed_pos = true;
                    }
                }
                if let Some(rids) = obj.get("RangeEntities").and_then(Value::as_array) {
                    for rv in rids {
                        if let Some(eid) = rv.as_i64().and_then(|v| i32::try_from(v).ok())
                            && eid > 0
                        {
                            push_unique_i32(&mut self.live_entities, eid);
                            if !pushed_pos
                                && let Some(p) = cache.level_entity_pos(i64::from(eid))
                            {
                                self.positions.push(p);
                            }
                        }
                    }
                }
            }
            Some("CheckTreasureBeenClaimed") => {
                if let Some(eid) = obj
                    .get("EntityId")
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                    && eid > 0
                {
                    push_unique_i32(&mut self.live_entities, eid);
                    push_unique_i32(&mut self.interact_entities, eid);
                }
            }
            Some("CheckInRange" | "CheckInRangeProperly") => {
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
                    if let Some(opt_obj) = opt.get("Option").and_then(Value::as_object) {
                        if let Some(opt_cond) = opt_obj.get("Condition") {
                            self.collect_condition(opt_cond, cache, owner_id, visited);
                        }
                        if let Some(ty) = opt_obj.get("Type").and_then(Value::as_object) {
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
                    && eid > 0
                {
                    push_unique_i32(&mut self.live_entities, eid);
                }
                if let Some(eid) = obj
                    .get("AddOption")
                    .and_then(Value::as_object)
                    .and_then(|o| o.get("EntityId"))
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                    && eid > 0
                {
                    push_unique_i32(&mut self.live_entities, eid);
                }
            }
            Some("CheckChildQuestFinished") => {
                let qid = obj.get("QuestId").and_then(Value::as_i64).unwrap_or(0);
                if (qid == 0 || qid == i64::from(owner_id))
                    && let Some(cid) = obj
                        .get("ChildQuestId")
                        .and_then(Value::as_i64)
                        .and_then(|v| i32::try_from(v).ok())
                    && cid > 0
                {
                    let cmp = obj.get("Compare").and_then(Value::as_str).unwrap_or("Eq");
                    if cmp == "Eq" {
                        push_unique_i32(&mut self.req_finished_nodes, cid);
                    } else if cmp == "Ne" {
                        push_unique_i32(&mut self.req_unfinished_nodes, cid);
                    }
                }
            }
            Some("GetItem") => {
                if let Some(items) = obj.get("Items").and_then(Value::as_array) {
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
                if let Some(iid) = obj
                    .get("ItemId")
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                {
                    push_unique_i32(&mut self.add_items, iid);
                }
            }
            Some("CheckItem") => {
                if let Some(items) = obj.get("Items").and_then(Value::as_array) {
                    for item in items {
                        if let Some(iid) = item
                            .as_object()
                            .and_then(|o| o.get("ItemId"))
                            .and_then(Value::as_i64)
                            .and_then(|v| i32::try_from(v).ok())
                        {
                            push_unique_i32(&mut self.handin_items, iid);
                        }
                    }
                }
                if let Some(iid) = obj
                    .get("ItemId")
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                {
                    push_unique_i32(&mut self.handin_items, iid);
                }
            }
            Some("Guide") => {
                if let Some(gid) = obj
                    .get("GuideGroupId")
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                {
                    push_unique_i32(&mut self.cond_guides, gid);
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
                let is_negated = |m: &serde_json::Map<String, Value>| {
                    m.get("Compare")
                        .and_then(Value::as_str)
                        .is_some_and(|c| {
                            c.eq_ignore_ascii_case("Ne") || c.eq_ignore_ascii_case("NotEq")
                        })
                };
                if let Some(subs) = obj.get("Conditions").and_then(Value::as_array) {
                    for sub in subs {
                        if let Some(sobj) = sub.as_object()
                            && let Some(eid) = sobj
                                .get("EntityId")
                                .and_then(Value::as_i64)
                                .and_then(|v| i32::try_from(v).ok())
                            && let Some(st) = sobj.get("State").and_then(Value::as_str)
                        {
                            if !is_negated(sobj) {
                                let pair = (eid, st.to_string());
                                if !self.check_entity_states.contains(&pair) {
                                    self.check_entity_states.push(pair);
                                }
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
                    if !is_negated(obj) {
                        let pair = (eid, st.to_string());
                        if !self.check_entity_states.contains(&pair) {
                            self.check_entity_states.push(pair);
                        }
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
            Some("CheckEntitesExist") => {
                let want_exist = obj.get("IsExist").and_then(Value::as_bool).unwrap_or(true);
                let mut eids = Vec::new();
                collect_param_entity_ids(obj, &mut eids);
                for eid in eids {
                    if want_exist {
                        push_unique_i32(&mut self.check_entities_exist, eid);
                        push_unique_i32(&mut self.live_entities, eid);
                    } else {
                        push_unique_i32(&mut self.check_entities_not_exist, eid);
                    }
                }
            }
            Some("MonsterCreator") => {
                let mut pos_cand: Option<i32> = None;
                if let Some(eids) = obj.get("MonsterCreatorEntityIds").and_then(Value::as_array) {
                    for ev in eids {
                        if let Some(eid) = ev.as_i64().and_then(|v| i32::try_from(v).ok()) {
                            push_unique_i32(&mut self.live_entities, eid);
                            if eid > 0 && pos_cand.is_none() {
                                pos_cand = Some(eid);
                            }
                        }
                    }
                }
                if self.positions.is_empty()
                    && let Some(eid) = pos_cand
                    && let Some(p) = cache.level_entity_pos(i64::from(eid))
                {
                    self.positions.push(p);
                }
            }
            Some("WaitBattleCondition" | "CheckTargetBattleAttribute") => {
                if let Some(opts) = obj.get("Option").and_then(Value::as_array) {
                    for opt in opts {
                        if let Some(o) = opt.as_object() {
                            if let Some(eid) = o
                                .get("EntityId")
                                .and_then(Value::as_i64)
                                .and_then(|v| i32::try_from(v).ok())
                            {
                                push_unique_i32(&mut self.live_entities, eid);
                            }
                            if let Some(eids) = o.get("EntityIds").and_then(Value::as_array) {
                                for ev in eids {
                                    if let Some(eid) =
                                        ev.as_i64().and_then(|v| i32::try_from(v).ok())
                                    {
                                        push_unique_i32(&mut self.live_entities, eid);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Some("Kill") => {
                let mut kill_pos_cand: Option<i32> = None;
                for key in ["ExistTargets", "TargetsToAwake", "TargetEntities"] {
                    if let Some(arr) = obj.get(key).and_then(Value::as_array) {
                        for ev in arr {
                            if let Some(eid) = ev.as_i64().and_then(|v| i32::try_from(v).ok()) {
                                push_unique_i32(&mut self.live_entities, eid);
                                if eid > 0 && kill_pos_cand.is_none() {
                                    kill_pos_cand = Some(eid);
                                }
                            }
                        }
                    }
                }
                if self.positions.is_empty()
                    && let Some(eid) = kill_pos_cand
                    && let Some(p) = cache.level_entity_pos(i64::from(eid))
                {
                    self.positions.push(p);
                }
            }
            Some("ListenToEvent") => {
                if let Some(et) = obj.get("EventType").and_then(Value::as_object) {
                    match et.get("Type").and_then(Value::as_str) {
                        Some("EntityStateChange") => {
                            if let Some(eid) = et
                                .get("EntityId")
                                .and_then(Value::as_i64)
                                .and_then(|v| i32::try_from(v).ok())
                                && eid > 0
                            {
                                push_unique_i32(&mut self.live_entities, eid);
                                if let Some(st) = et.get("State").and_then(Value::as_str) {
                                    let pair = (eid, st.to_string());
                                    if !self.check_entity_states.contains(&pair) {
                                        self.check_entity_states.push(pair);
                                    }
                                }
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
            Some("DetectCombatState" | "CheckTeleControlState" | "CheckEntityHasSceneItemAttributeTag") => {
                if let Some(eid) = obj
                    .get("EntityId")
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                    && eid > 0
                {
                    push_unique_i32(&mut self.live_entities, eid);
                }
            }
            Some("DetectCombatState2") => {
                if let Some(conds) = obj.get("Conditions").and_then(Value::as_array) {
                    for c in conds {
                        if let Some(eid) = c
                            .as_object()
                            .and_then(|o| o.get("EntityId"))
                            .and_then(Value::as_i64)
                            .and_then(|v| i32::try_from(v).ok())
                            && eid > 0
                        {
                            push_unique_i32(&mut self.live_entities, eid);
                        }
                    }
                }
            }
            Some("CheckHookLockPoint") => {
                if let Some(eids) = obj.get("EntityIds").and_then(Value::as_array) {
                    for ev in eids {
                        if let Some(eid) = ev.as_i64().and_then(|v| i32::try_from(v).ok())
                            && eid > 0
                        {
                            push_unique_i32(&mut self.live_entities, eid);
                        }
                    }
                }
            }
            Some("CheckEntityLocked") => {
                if let Some(eids) = obj.get("Entities").and_then(Value::as_array) {
                    for ev in eids {
                        if let Some(eid) = ev.as_i64().and_then(|v| i32::try_from(v).ok())
                            && eid > 0
                        {
                            push_unique_i32(&mut self.live_entities, eid);
                        }
                    }
                }
            }
            Some("CheckEntityHasBuff") => {
                if let Some(eid) = obj
                    .get("Target")
                    .and_then(Value::as_object)
                    .and_then(|t| t.get("MonsterEntityId"))
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                    && eid > 0
                {
                    push_unique_i32(&mut self.live_entities, eid);
                }
            }
            Some("TakePhoto" | "TakePhoto2") => {
                if let Some(pts) = obj.get("PhotoTargets").and_then(Value::as_array) {
                    for pt in pts {
                        if let Some(eid) = pt
                            .as_object()
                            .and_then(|o| o.get("EntityId"))
                            .and_then(Value::as_i64)
                            .and_then(|v| i32::try_from(v).ok())
                            && eid > 0
                        {
                            push_unique_i32(&mut self.live_entities, eid);
                        }
                    }
                }
                if let Some(eid) = obj
                    .get("PosCondition")
                    .and_then(Value::as_object)
                    .and_then(|p| p.get("RangeEntity"))
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                    && eid > 0
                {
                    push_unique_i32(&mut self.live_entities, eid);
                }
            }
            Some("CheckCurrentRole") => {
                if let Some(rid) = obj
                    .get("RoleId")
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                    && rid > 0
                {
                    let cmp = obj.get("Compare").and_then(Value::as_str).unwrap_or("Eq");
                    match cmp {
                        "Eq" | "==" => push_unique_i32(&mut self.check_role_eq, rid),
                        "Ne" | "NotEq" | "!=" => push_unique_i32(&mut self.check_role_ne, rid),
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
        if !self.cmp_var_keys.contains(&vk) {
            self.cmp_var_keys.push(vk.clone());
        }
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
    preferred_map: Option<i32>,
) -> SlotSemantics {
    let mut sem = SlotSemantics::default();
    if n.node_type == "AlwaysFalse" || n.node_type == "QuestFailed" {
        return sem;
    }
    let prev_map = cache.preferred_map;
    cache.preferred_map = preferred_map;
    let mut visited = HashSet::new();
    push_unique_i32(&mut sem.subtree_node_ids, n.id);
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
        if let Some(single_act) = obj.get("Action") {
            let wrapped = Value::Array(vec![single_act.clone()]);
            sem.collect_actions(Some(&wrapped), cache, base_ctx, None, &mut visited);
        }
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
        let is_timer_cond = obj
            .get("Condition")
            .and_then(Value::as_object)
            .and_then(|c| c.get("Type"))
            .and_then(Value::as_str)
            == Some("Timer");
        if let Some(tt) = obj
            .get("TrackTarget")
            .and_then(Value::as_object)
            .and_then(|tt| tt.get("TrackType"))
            .and_then(Value::as_object)
        {
            if !is_timer_cond
                && let Some(locs) = tt.get("Locations").and_then(Value::as_array)
            {
                for loc in locs {
                    if let Some(lobj) = loc.as_object() {
                        push_pos_obj(lobj, &mut sem.positions);
                    }
                }
            }
            if !is_timer_cond
                && let Some(eids) = tt.get("EntityIds").and_then(Value::as_array)
            {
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
            && let Some(slots) = obj.get("Slots").and_then(Value::as_array)
        {
            for (slot_idx, slot) in slots.iter().enumerate() {
                if let Some(slot_cond) = slot.as_object().and_then(|s| s.get("Condition")) {
                    if slot_idx == 0 {
                        collect_grav_axes_from_cond(slot_cond, &mut sem.grav_cs_slot0_axes);
                    }
                    let mut tmp = SlotSemantics::default();
                    let mut slot_vis = HashSet::new();
                    tmp.collect_condition(slot_cond, cache, owner_id, &mut slot_vis);
                    merge_unique_i32(&mut sem.live_entities, &tmp.live_entities);
                    merge_unique_i32(&mut sem.interact_entities, &tmp.interact_entities);
                    for pair in tmp.check_entity_states {
                        if !sem.check_entity_states.contains(&pair) {
                            sem.check_entity_states.push(pair);
                        }
                    }

                }
            }
        }
    }
    cache.preferred_map = prev_map;
    sem
}

fn collect_lseq_marks_from_cond(cond: &Value, out: &mut Vec<(i32, String)>, live_out: &mut Vec<i32>) {
    let Some(obj) = cond.as_object() else {
        return;
    };
    match obj.get("Type").and_then(Value::as_str) {
        Some("WaitUntilLevelSequenceReachMark") => {
            if let (Some(eid), Some(mark)) = (
                obj.get("EntityId")
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok()),
                obj.get("Mark").and_then(Value::as_str),
            ) && eid > 0
                && !mark.is_empty()
            {
                let pair = (eid, format!("关卡.LevelSeq标记.标记{mark}"));
                if !out.contains(&pair) {
                    out.push(pair);
                }
                push_unique_i32(live_out, eid);
            }
        }
        Some("CheckEntityState") => {
            if let Some(eid) = obj
                .get("EntityId")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok())
                .filter(|&e| e > 0)
            {
                push_unique_i32(live_out, eid);
            }
        }
        _ => {}
    }
    if let Some(eid) = obj
        .get("EntityId")
        .and_then(Value::as_i64)
        .and_then(|v| i32::try_from(v).ok())
        .filter(|&e| e > 0)
        && obj.get("State").and_then(Value::as_str).is_some()
    {
        push_unique_i32(live_out, eid);
    }
    if let Some(nested) = obj.get("Condition") {
        collect_lseq_marks_from_cond(nested, out, live_out);
    }
    if let Some(subs) = obj.get("Conditions").and_then(Value::as_array) {
        for sub in subs {
            collect_lseq_marks_from_cond(sub, out, live_out);
        }
    }
}

fn collect_always_false_lseq_marks(
    nid: i32,
    nodes_by_id: &HashMap<i32, usize>,
    nodes: &[NodeEntry],
    children_by_pid: &HashMap<i32, Vec<i32>>,
    out: &mut Vec<(i32, String)>,
    live_out: &mut Vec<i32>,
    visiting: &mut HashSet<i32>,
) {
    if !visiting.insert(nid) {
        return;
    }
    if let Some(&idx) = nodes_by_id.get(&nid)
        && let Some(cond) = nodes[idx].data.get("Condition")
    {
        collect_lseq_marks_from_cond(cond, out, live_out);
    }
    if let Some(cids) = children_by_pid.get(&nid) {
        for &cid in cids {
            collect_always_false_lseq_marks(
                cid,
                nodes_by_id,
                nodes,
                children_by_pid,
                out,
                live_out,
                visiting,
            );
        }
    }
    visiting.remove(&nid);
}

#[allow(clippy::too_many_arguments)]
fn collect_always_false_flow_refs(
    nid: i32,
    nodes_by_id: &HashMap<i32, usize>,
    nodes: &[NodeEntry],
    children_by_pid: &HashMap<i32, Vec<i32>>,
    cache: &mut LookupCache<'_>,
    owner_id: i32,
    out: &mut Vec<(String, i32, Option<usize>)>,
    visiting: &mut HashSet<i32>,
) {
    if !visiting.insert(nid) {
        return;
    }
    let Some(&idx) = nodes_by_id.get(&nid) else {
        visiting.remove(&nid);
        return;
    };
    let n = &nodes[idx];
    if n.node_type == "QuestFailed" {
        visiting.remove(&nid);
        return;
    }
    if let Some(obj) = n.data.as_object() {
        let mut tmp = SlotSemantics::default();
        let mut act_vis = HashSet::new();
        let base_ctx = CollectCtx {
            owner_id,
            is_finish: false,
            is_fail: false,
            is_enter: false,
            indirect_producer_only: false,
            in_interact_opt: false,
        };
        tmp.collect_actions(
            obj.get("EnterActions"),
            cache,
            CollectCtx {
                is_enter: true,
                ..base_ctx
            },
            None,
            &mut act_vis,
        );
        tmp.collect_actions(obj.get("Actions"), cache, base_ctx, None, &mut act_vis);
        tmp.collect_actions(
            obj.get("FinishActions"),
            cache,
            CollectCtx {
                is_finish: true,
                ..base_ctx
            },
            None,
            &mut act_vis,
        );
        if let Some(sc) = obj.get("SaveConfig").and_then(Value::as_object) {
            tmp.collect_actions(
                sc.get("EnterActions"),
                cache,
                CollectCtx {
                    is_enter: true,
                    ..base_ctx
                },
                None,
                &mut act_vis,
            );
        }
        merge_unique_vec(out, &tmp.flow_states);
    }
    if let Some(cids) = children_by_pid.get(&nid) {
        for &cid in cids {
            collect_always_false_flow_refs(
                cid,
                nodes_by_id,
                nodes,
                children_by_pid,
                cache,
                owner_id,
                out,
                visiting,
            );
        }
    }
    visiting.remove(&nid);
}

fn collect_json_entity_ids(val: &Value, out: &mut Vec<i64>) {
    const SINGLE_KEYS: &[&str] = &[
        "EntityId",
        "TargetEntityId",
        "GravityAndPosEntityId",
        "LocationEntityId",
        "TriggerEntityId",
    ];
    const LIST_KEYS: &[&str] = &[
        "EntityIds",
        "ExistTargets",
        "TargetsToAwake",
        "TargetEntities",
        "RangeEntities",
        "MonsterCreatorEntityIds",
    ];
    match val {
        Value::Object(obj) => {
            for k in SINGLE_KEYS {
                if let Some(eid) = obj.get(*k).and_then(Value::as_i64)
                    && eid > 0
                {
                    out.push(eid);
                }
            }
            for k in LIST_KEYS {
                if let Some(arr) = obj.get(*k).and_then(Value::as_array) {
                    for v in arr {
                        if let Some(eid) = v.as_i64()
                            && eid > 0
                        {
                            out.push(eid);
                        }
                    }
                }
            }
            for child in obj.values() {
                collect_json_entity_ids(child, out);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_json_entity_ids(item, out);
            }
        }
        _ => {}
    }
}

fn pick_best_map_tally(counts: &HashMap<i32, usize>) -> Option<i32> {
    counts
        .iter()
        .max_by_key(|&(&mid, &cnt)| (cnt, !is_world_hub_dungeon(mid), std::cmp::Reverse(mid)))
        .map(|(&mid, _)| mid)
}

fn infer_node_preferred_maps(
    nodes: &[NodeEntry],
    children_by_pid: &HashMap<i32, Vec<i32>>,
    cache: &mut LookupCache<'_>,
) -> HashMap<i32, i32> {
    let mut node_maps: HashMap<i32, i32> = HashMap::new();
    let mut tmp_eids = Vec::new();
    for n in nodes {
        if n.node_type == "AlwaysFalse" {
            continue;
        }
        let Some(obj) = n.data.as_object() else {
            continue;
        };
        tmp_eids.clear();
        for key in ["Condition", "TrackTarget", "EnterActions", "FinishActions", "Actions"] {
            if let Some(v) = obj.get(key) {
                collect_json_entity_ids(v, &mut tmp_eids);
            }
        }
        let mut counts: HashMap<i32, usize> = HashMap::new();
        for &eid in &tmp_eids {
            let rows = cache.load_level_entity_positions(eid);
            if rows.len() == 1 {
                *counts.entry(rows[0].0).or_default() += 1;
            }
        }
        if let Some(best) = pick_best_map_tally(&counts) {
            node_maps.insert(n.id, best);
        }
    }

    // Propagate bottom-up to parents lacking a direct unambiguous map.
    for _ in 0..nodes.len() {
        let mut changed = false;
        for n in nodes {
            if n.node_type == "AlwaysFalse" || node_maps.contains_key(&n.id) {
                continue;
            }
            if let Some(cids) = children_by_pid.get(&n.id) {
                let mut counts: HashMap<i32, usize> = HashMap::new();
                for cid in cids {
                    if let Some(&mid) = node_maps.get(cid) {
                        *counts.entry(mid).or_default() += 1;
                    }
                }
                if let Some(best) = pick_best_map_tally(&counts) {
                    node_maps.insert(n.id, best);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    // Propagate top-down from parents to remaining nodes without an unambiguous map.
    for _ in 0..nodes.len() {
        let mut changed = false;
        for n in nodes {
            if n.node_type == "AlwaysFalse" || node_maps.contains_key(&n.id) || n.parent_id <= 0 {
                continue;
            }
            if let Some(&pmid) = node_maps.get(&n.parent_id) {
                node_maps.insert(n.id, pmid);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    node_maps
}

#[allow(clippy::too_many_arguments)]
fn get_or_build_subtree_sem(
    nid: i32,
    nodes_by_id: &HashMap<i32, usize>,
    nodes: &[NodeEntry],
    children_by_pid: &HashMap<i32, Vec<i32>>,
    ordered_children: &HashMap<i32, Vec<i32>>,
    node_preferred_map: &HashMap<i32, i32>,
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
        let mut sem = SlotSemantics {
            has_terminal: true,
            ..Default::default()
        };
        collect_terminal_reset_actions_from_node(n, &mut sem.term_reset_normal_entities);
        return sem;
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
            &mut sem.live_entities,
            &mut af_vis,
        );
        let mut term_vis = HashSet::new();
        collect_subtree_terminal_resets(
            nid,
            nodes_by_id,
            nodes,
            children_by_pid,
            &mut sem.has_terminal,
            &mut sem.term_reset_normal_entities,
            &mut term_vis,
        );
        return sem;
    }
    if !visiting.insert(nid) {
        return SlotSemantics::default();
    }
    let pref_map = node_preferred_map.get(&n.id).copied();
    let mut sem = local_sems
        .entry(n.id)
        .or_insert_with(|| collect_local_semantics(n, cache, owner_id, pref_map))
        .clone();
    if n.node_type == "QuestSucceed" {
        sem.has_terminal = true;
        collect_terminal_reset_actions_from_node(n, &mut sem.term_reset_normal_entities);
    }
    let child_ids: Vec<i32> = ordered_children
        .get(&nid)
        .or_else(|| children_by_pid.get(&nid))
        .cloned()
        .unwrap_or_default();
    let mut af_flows: Vec<(String, i32, Option<usize>)> = Vec::new();
    let mut af_flow_vis = HashSet::new();
    for cid in child_ids {
        if nodes_by_id
            .get(&cid)
            .is_some_and(|&cidx| nodes[cidx].node_type == "AlwaysFalse")
        {
            af_flow_vis.clear();
            collect_always_false_flow_refs(
                cid,
                nodes_by_id,
                nodes,
                children_by_pid,
                cache,
                owner_id,
                &mut af_flows,
                &mut af_flow_vis,
            );
        }
        let child_sem = get_or_build_subtree_sem(
            cid,
            nodes_by_id,
            nodes,
            children_by_pid,
            ordered_children,
            node_preferred_map,
            cache,
            owner_id,
            local_sems,
            subtree_sems,
            visiting,
        );
        sem.merge_from(&child_sem);
    }
    if sem.flow_states.is_empty() && !af_flows.is_empty() {
        merge_unique_vec(&mut sem.flow_states, &af_flows);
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

fn non_hub_dungeons(s: &SlotSemantics) -> Vec<i32> {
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
}

fn has_cross_map_transition(s: &SlotSemantics) -> bool {
    !s.tp_dungeons.is_empty() || s.exit_dungeon || s.tp_world_hub || s.finish_dungeon
}

fn same_dungeon_scope(a: &SlotSemantics, b: &SlotSemantics) -> bool {
    let a_nh = non_hub_dungeons(a);
    let b_nh = non_hub_dungeons(b);
    (a_nh.is_empty() && b_nh.is_empty()) || any_overlap_i32(&a_nh, &b_nh)
}

fn slot_entry_pos(s: &SlotSemantics) -> Option<[f32; 3]> {
    s.positions.first().copied()
}

fn slot_exit_pos(s: &SlotSemantics) -> Option<[f32; 3]> {
    s.finish_tp_positions
        .last()
        .or_else(|| s.positions.last())
        .copied()
}

#[allow(clippy::too_many_arguments)]
fn build_sequence_causal_edges(
    sems: &[SlotSemantics],
    slot_ids: &[i32],
    slot_node_types: &[&str],
    phb_ranks: &HashMap<i32, u32>,
    sibling_fail_ranges: &[([f32; 3], f32)],
    sibling_has_transfer_fail: bool,
    in_nonhub_dungeon: bool,
    is_id_sorted: bool,
    seed_edges: Option<Vec<Vec<usize>>>,
) -> Vec<Vec<usize>> {
    let n_cnt = sems.len();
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
                || su
                    .tp_dungeons
                    .iter()
                    .any(|&d| sv.node_dungeons.contains(&d) && !sv.tp_dungeons.contains(&d));
            let v_enters_u = any_overlap_i32(&sv.tp_dungeons, &su.cond_dungeons)
                || sv
                    .tp_dungeons
                    .iter()
                    .any(|&d| su.node_dungeons.contains(&d) && !su.tp_dungeons.contains(&d));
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

            let u_exits = su.exit_dungeon
                || ((in_nonhub_dungeon || !u_nh.is_empty()) && su.tp_world_hub);
            let v_exits = sv.exit_dungeon
                || ((in_nonhub_dungeon || !v_nh.is_empty()) && sv.tp_world_hub);

            let u_nonhub_exit = !su.node_dungeons.contains(&8)
                && ((!u_nh.is_empty()
                    && (u_exits
                        || su.finish_dungeon
                        || any_overlap_i32(&sv.ne_dungeons, &u_nh)))
                    || su.finish_dungeon);
            let v_only_hub = sv.node_dungeons.contains(&8)
                && v_nh.is_empty()
                && !sv.finish_dungeon
                && !v_exits;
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
            let has_nh_ctx = in_nonhub_dungeon || !u_nh.is_empty() || !v_nh.is_empty();
            let u_end = su.exit_dungeon || (has_nh_ctx && su.tp_world_hub) || su.finish_dungeon;
            let v_end = sv.exit_dungeon || (has_nh_ctx && sv.tp_world_hub) || sv.finish_dungeon;
            if same_scope && v_end && !u_end {
                candidates.push((2, raw_tie, u, v));
            }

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
                && (!sv.tp_dungeons.is_empty() || sv.exit_dungeon || sv.tp_world_hub)
                && su.tp_dungeons.is_empty()
                && !su.exit_dungeon
                && !su.tp_world_hub
            {
                candidates.push((2, raw_tie, u, v));
            }

            // P3: EnableLevelPlay -> CheckLevelPlay, and CheckChildQuestFinished wait gates
            if any_overlap_i32(&su.enable_lps, &sv.check_lps)
                && !any_overlap_i32(&su.enable_lps, &sv.enable_lps)
            {
                candidates.push((3, raw_tie, u, v));
            }
            if any_overlap_i32(&su.subtree_node_ids, &sv.req_finished_nodes)
                && !any_overlap_i32(&sv.subtree_node_ids, &sv.req_finished_nodes)
            {
                candidates.push((3, raw_tie, u, v));
            }
            if any_overlap_i32(&su.req_unfinished_nodes, &sv.subtree_node_ids)
                && !any_overlap_i32(&su.req_unfinished_nodes, &su.subtree_node_ids)
            {
                candidates.push((3, raw_tie, u, v));
            }

            // P4: SetVar/RandomVar -> CompareVar & strictly increasing numeric CompareVar thresholds
            if su
                .set_vars
                .iter()
                .any(|sv_pair| sv.cmp_vars.contains(sv_pair) && !sv.set_vars.contains(sv_pair))
                || su
                    .rand_vars
                    .iter()
                    .any(|vk| sv.cmp_var_keys.contains(vk) && !sv.rand_vars.contains(vk))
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
            if any_overlap_i32(&su.unlock_entities, &sv.lock_entities)
                && !any_overlap_i32(&su.unlock_entities, &sv.unlock_entities)
                && !any_overlap_i32(&su.lock_entities, &sv.lock_entities)
            {
                candidates.push((5, raw_tie, u, v));
            }
            if any_overlap_i32(&su.add_items, &sv.handin_items)
                && !any_overlap_i32(&su.add_items, &sv.add_items)
            {
                candidates.push((5, raw_tie, u, v));
            }
            if any_overlap_i32(&su.add_items, &sv.destroy_items)
                && !any_overlap_i32(&su.add_items, &sv.add_items)
                && !any_overlap_i32(&su.destroy_items, &sv.destroy_items)
            {
                candidates.push((5, raw_tie, u, v));
            }
            if any_overlap_i32(&su.trigger_guides, &sv.cond_guides)
                && !any_overlap_i32(&su.trigger_guides, &sv.trigger_guides)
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
            let pure_u_awake_self_reset_v = su.awake_entities.iter().any(|e| {
                !su.destroy_entities.contains(e)
                    && !su.destroy_finish_entities.contains(e)
                    && !su.live_entities.contains(e)
                    && sv.awake_entities.contains(e)
                    && (sv.destroy_entities.contains(e)
                        || sv.destroy_finish_entities.contains(e))
            });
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

            let destroys_u_entity = sv
                .destroy_entities
                .iter()
                .chain(sv.destroy_finish_entities.iter())
                .any(|e| {
                    let v_spawns_cleanly = sv.awake_entities.contains(e)
                        || sv.awake_finish_entities.contains(e);
                    !v_spawns_cleanly
                        && !su.destroy_entities.contains(e)
                        && !su.destroy_finish_entities.contains(e)
                        && (su.live_entities.contains(e)
                            || (slot_node_types.get(u).copied() == Some("Action")
                                && su.awake_entities.contains(e))
                            || su.awake_finish_entities.contains(e))
                });
            if destroys_u_entity {
                candidates.push((6, raw_tie, u, v));
            }
            let drives_v_hook = su.driven_hook_awake.iter().any(|h| {
                !su.driven_hook_destroy.contains(h)
                    && !sv.driven_hook_awake.contains(h)
                    && (sv.live_entities.contains(h)
                        || sv.check_entity_states.iter().any(|(ce, _)| ce == h))
            });
            let destroys_u_hook_driver = sv.driven_hook_destroy.iter().any(|h| {
                !sv.driven_hook_awake.contains(h)
                    && !su.driven_hook_destroy.contains(h)
                    && (su.live_entities.contains(h)
                        || su.check_entity_states.iter().any(|(ce, _)| ce == h))
                    && !sv.live_entities.contains(h)
                    && !sv.check_entity_states.iter().any(|(ce, _)| ce == h)
            });
            if drives_v_hook || destroys_u_hook_driver {
                candidates.push((6, raw_tie, u, v));
            }

            if su.enters_vehicle
                && !su.exits_vehicle
                && !sv.enters_vehicle
                && sv.checks_in_vehicle
            {
                candidates.push((5, raw_tie, u, v));
            }
            if su.starts_supported_walk && !sv.starts_supported_walk && sv.checks_supported_walk {
                candidates.push((5, raw_tie, u, v));
            }
            if su.check_entities_exist.iter().any(|e| {
                !su.check_entities_not_exist.contains(e)
                    && sv.check_entities_not_exist.contains(e)
                    && !sv.check_entities_exist.contains(e)
            }) {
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

            // P6a: Soft paired-scope heuristic for ChangeEntityState(E, 激活) -> ChangeEntityState(E, 常态)
            // when E has a unique pure activator or unique pure resetter across sibling slots.
            // Kept at priority 12 (below PlotHandBook prio 0, P1..P6, Flow.States prio 9,
            // paired_scope prio 10, and P8c prio 11) because default-active overworld controllers
            // (e.g. 125850033 in Quest 125000126) are turned 常态 at quest start and restored to 激活 at quest end.
            let state_activate_to_normal = su.set_entity_states.iter().any(|(e, st)| {
                st.contains("激活")
                    && !su
                        .set_entity_states
                        .iter()
                        .any(|(se, sst)| se == e && sst.contains("常态"))
                    && sv
                        .set_entity_states
                        .iter()
                        .any(|(ve, vst)| ve == e && vst.contains("常态"))
                    && !sv
                        .set_entity_states
                        .iter()
                        .any(|(ve, vst)| ve == e && vst.contains("激活"))
                    && {
                        let pure_activators = sems
                            .iter()
                            .filter(|s| {
                                s.set_entity_states
                                    .iter()
                                    .any(|(se, sst)| se == e && sst.contains("激活"))
                                    && !s
                                        .set_entity_states
                                        .iter()
                                        .any(|(se, sst)| se == e && sst.contains("常态"))
                            })
                            .count();
                        let pure_resetters = sems
                            .iter()
                            .filter(|s| {
                                s.set_entity_states
                                    .iter()
                                    .any(|(se, sst)| se == e && sst.contains("常态"))
                                    && !s
                                        .set_entity_states
                                        .iter()
                                        .any(|(se, sst)| se == e && sst.contains("激活"))
                            })
                            .count();
                        pure_activators == 1 || pure_resetters == 1
                    }
            });
            if state_activate_to_normal {
                candidates.push((12, raw_tie, u, v));
            }

            // P6b: Start-wait (E == 激活 / DoInteract(E)) before terminal Reset-to-Normal (E -> 常态)
            let is_active_waiter = |s: &SlotSemantics, e: i32| -> bool {
                s.interact_entities.contains(&e)
                    || s.check_entity_states
                        .iter()
                        .any(|(ce, st)| *ce == e && st.contains("激活"))
            };
            if !su.has_terminal
                && sv.has_terminal
                && sv
                    .term_reset_normal_entities
                    .iter()
                    .any(|&e| is_active_waiter(su, e) && !is_active_waiter(sv, e))
            {
                candidates.push((6, raw_tie, u, v));
            }

            let is_non_neg_z = |ax: &str| ax != "NegativeZ";
            let grav_consumer = su.grav_cs_slot0_axes.is_empty()
                && !su.grav_exit_axes.iter().any(|a| a == "NegativeZ")
                && su
                    .grav_exit_axes
                    .iter()
                    .any(|g| is_non_neg_z(g) && sv.grav_cs_slot0_axes.iter().any(|a| a == g))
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
                !su.show_hided_groups.contains(g)
                    && sv.show_hided_groups.contains(g)
                    && !sv.hide_groups.contains(g)
            }) || su.hide_target_ranges.iter().any(|r| {
                !su.show_target_ranges.contains(r)
                    && sv.show_target_ranges.contains(r)
                    && !sv.hide_target_ranges.contains(r)
            }) || ((is_id_sorted || u < v)
                && su.add_trials.iter().any(|&tid| {
                    !su.rem_trials.contains(&tid)
                        && sv.rem_trials.contains(&tid)
                        && !sv.add_trials.contains(&tid)
                        && {
                            let pure_adders = sems
                                .iter()
                                .filter(|s| {
                                    s.add_trials.contains(&tid) && !s.rem_trials.contains(&tid)
                                })
                                .count();
                            let pure_removers = sems
                                .iter()
                                .filter(|s| {
                                    s.rem_trials.contains(&tid) && !s.add_trials.contains(&tid)
                                })
                                .count();
                            pure_adders == 1 || pure_removers == 1
                        }
                }))
                || su.add_guests.iter().any(|g| {
                    !su.rem_guests.contains(g) && sv.rem_guests.contains(g) && !sv.add_guests.contains(g)
                })
                || su.add_buffs.iter().any(|&bid| {
                    !su.rem_buffs.contains(&bid)
                        && sv.rem_buffs.contains(&bid)
                        && !sv.add_buffs.contains(&bid)
                        && {
                            let total_adders =
                                sems.iter().filter(|s| s.add_buffs.contains(&bid)).count();
                            let total_removers =
                                sems.iter().filter(|s| s.rem_buffs.contains(&bid)).count();
                            total_adders == 1 && total_removers == 1
                        }
                })
                || su.add_flow_opts.iter().any(|&eid| {
                    !su.rem_flow_opts.contains(&eid)
                        && sv.rem_flow_opts.contains(&eid)
                        && !sv.add_flow_opts.contains(&eid)
                        && {
                            let pure_adders = sems
                                .iter()
                                .filter(|s| {
                                    s.add_flow_opts.contains(&eid) && !s.rem_flow_opts.contains(&eid)
                                })
                                .count();
                            let pure_removers = sems
                                .iter()
                                .filter(|s| {
                                    s.rem_flow_opts.contains(&eid) && !s.add_flow_opts.contains(&eid)
                                })
                                .count();
                            pure_adders == 1 && pure_removers == 1
                        }
                })
                || su.disable_systems.iter().any(|k| {
                    !su.enable_systems.contains(k)
                        && sv.enable_systems.contains(k)
                        && !sv.disable_systems.contains(k)
                        && {
                            let pure_disablers = sems
                                .iter()
                                .filter(|s| {
                                    s.disable_systems.contains(k) && !s.enable_systems.contains(k)
                                })
                                .count();
                            let pure_enablers = sems
                                .iter()
                                .filter(|s| {
                                    s.enable_systems.contains(k) && !s.disable_systems.contains(k)
                                })
                                .count();
                            pure_disablers == 1 && pure_enablers == 1
                        }
                })
                || su.disable_functions.iter().any(|f| {
                    !su.enable_functions.contains(f)
                        && sv.enable_functions.contains(f)
                        && !sv.disable_functions.contains(f)
                        && {
                            let pure_disablers = sems
                                .iter()
                                .filter(|s| {
                                    s.disable_functions.contains(f)
                                        && !s.enable_functions.contains(f)
                                })
                                .count();
                            let pure_enablers = sems
                                .iter()
                                .filter(|s| {
                                    s.enable_functions.contains(f)
                                        && !s.disable_functions.contains(f)
                                })
                                .count();
                            pure_disablers == 1 && pure_enablers == 1
                        }
                })
                || (su.starts_supported_walk
                    && !su.stops_supported_walk
                    && sv.stops_supported_walk
                    && !sv.starts_supported_walk)
                || (su.lock_time && !su.unlock_time && sv.unlock_time && !sv.lock_time)
                || su.load_dls.iter().any(|d| {
                    !su.unload_dls.contains(d)
                        && sv.unload_dls.contains(d)
                        && !sv.load_dls.contains(d)
                })
                || su.load_sls.iter().any(|s| {
                    !su.unload_sls.contains(s)
                        && sv.unload_sls.contains(s)
                        && !sv.load_sls.contains(s)
                })
                || su.add_scene_tags.iter().any(|p| {
                    !su.rem_scene_tags.contains(p)
                        && sv.rem_scene_tags.contains(p)
                        && !sv.add_scene_tags.contains(p)
                })
                || su.check_role_eq.iter().any(|&rid| {
                    !su.check_role_ne.contains(&rid)
                        && sv.check_role_ne.contains(&rid)
                        && !sv.check_role_eq.contains(&rid)
                })
                || (su.fade_in_no_auto_out
                    && !su.fade_out_first
                    && sv.fade_out_first
                    && !sv.fade_in_no_auto_out
                    && sems
                        .iter()
                        .filter(|s| s.fade_in_no_auto_out && !s.fade_out_first)
                        .count()
                        == 1
                    && sems
                        .iter()
                        .filter(|s| s.fade_out_first && !s.fade_in_no_auto_out)
                        .count()
                        == 1);

            // P_PHB (prio 0): Official PlotHandBookConfig chronology takes top precedence over
            // heuristic entity/flow/camera guesses when acyclic.
            if let (Some(&ru), Some(&rv)) = (
                slot_ids.get(u).and_then(|id| phb_ranks.get(id)),
                slot_ids.get(v).and_then(|id| phb_ranks.get(id)),
            ) && ru < rv
            {
                let phb_tie = ((ru as usize) << 16) | (rv as usize).min(0xFFFF);
                candidates.push((0, phb_tie, u, v));
            }

            // P8 (prio 9): Same-(FlowListName, FlowId) chronological Flow.States index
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

            if paired_scope {
                candidates.push((10, raw_tie, u, v));
            }

            // P8c (prio 11, softer than Flow.States and paired scopes):
            // AdjustPlayerCamera -> RestorePlayerCameraAdjustment (skipping defensive init resets
            // inside gameplay setup Actions), ChapterEnd UI banner, and raw setup Action -> ParallelSelect.
            let v_is_setup_action = slot_node_types.get(v).copied() == Some("Action")
                && sv.destroy_entities.is_empty()
                && sv.destroy_finish_entities.is_empty()
                && (sv.opens_qte
                    || !sv.add_buffs.is_empty()
                    || !sv.awake_entities.is_empty()
                    || !sv.set_vars.is_empty());
            if su.adjust_camera
                && !su.restore_camera
                && sv.restore_camera
                && !sv.adjust_camera
                && !v_is_setup_action
            {
                candidates.push((11, raw_tie, u, v));
            }
            let u_is_setup_cam_reset = u < v
                && slot_node_types.get(u).copied() == Some("Action")
                && su.destroy_entities.is_empty()
                && su.destroy_finish_entities.is_empty()
                && su.restore_camera
                && !su.adjust_camera
                && (su.opens_qte
                    || !su.add_buffs.is_empty()
                    || !su.awake_entities.is_empty()
                    || !su.set_vars.is_empty())
                && sv.adjust_camera
                && !sv.restore_camera;
            if u_is_setup_cam_reset {
                candidates.push((11, 0, u, v));
            }
            if sv.chapter_end_ui && !su.chapter_end_ui && !su.exit_dungeon && !su.finish_dungeon {
                candidates.push((11, raw_tie, u, v));
            }
            let u_is_setup_action = u < v
                && slot_node_types.get(u).copied() == Some("Action")
                && slot_node_types.get(v).copied() == Some("ParallelSelect")
                && sv.has_terminal
                && (su.opens_qte
                    || (!su.add_buffs.is_empty() && su.rem_buffs.is_empty())
                    || (su.adjust_camera && !su.restore_camera))
                && su.destroy_entities.is_empty()
                && su.destroy_finish_entities.is_empty()
                && !has_cross_map_transition(su)
                && !su.chapter_end_ui;
            if u_is_setup_action {
                candidates.push((11, 0, u, v));
            }
        }
    }

    // Paired CheckCurrentRole(Eq, R) -> CheckCurrentRole(Ne, R) brackets: keep any intermediate
    // camera/fade presentation Action sitting between Eq and Ne in raw order inside the bracket.
    for u in 0..n_cnt {
        let su = &sems[u];
        for &rid in &su.check_role_eq {
            if su.check_role_ne.contains(&rid) {
                continue;
            }
            for w in (u + 2)..n_cnt {
                let sw = &sems[w];
                if !sw.check_role_ne.contains(&rid) || sw.check_role_eq.contains(&rid) {
                    continue;
                }
                for (mid, sm) in sems.iter().enumerate().take(w).skip(u + 1) {
                    if slot_node_types.get(mid).copied() == Some("Action")
                        && (sm.adjust_camera || sm.fade_out_first)
                        && !sm.restore_camera
                        && !sm.fade_in_no_auto_out
                    {
                        candidates.push((10, 0, u, mid));
                        candidates.push((10, 0, mid, w));
                    }
                }
            }
        }
    }

    // P4b: Paired Self SetVar enable (truthy FinishAction) -> reset (falsy FinishAction).
    let is_truthy_c = |n: Option<f64>, s: &str| n.is_some_and(|x| x > 0.0) || s == "true";
    let is_falsy_c = |n: Option<f64>, s: &str| n.is_some_and(|x| x == 0.0) || s == "false";
    let mut seen_p4b_vars: Vec<&VarKey> = Vec::new();
    for s in sems {
        for (vk, _, _) in &s.set_var_finish_consts {
            if !seen_p4b_vars.contains(&vk) {
                seen_p4b_vars.push(vk);
            }
        }
    }
    for vk in seen_p4b_vars {
        let cmp_falsy = sems.iter().any(|s| {
            s.cmp_vars
                .iter()
                .any(|(ck, cs)| ck == vk && (cs == "0" || cs == "false"))
        });
        if cmp_falsy {
            continue;
        }
        let mut truthy_only = Vec::new();
        let mut falsy_only = Vec::new();
        for (idx, s) in sems.iter().enumerate() {
            let has_t = s
                .set_var_finish_consts
                .iter()
                .any(|(k, n, st)| k == vk && is_truthy_c(*n, st));
            let has_f = s
                .set_var_finish_consts
                .iter()
                .any(|(k, n, st)| k == vk && is_falsy_c(*n, st));
            if has_t && !has_f {
                truthy_only.push(idx);
            } else if has_f && !has_t {
                falsy_only.push(idx);
            }
        }
        if truthy_only.len() == 1 && falsy_only.len() == 1 {
            let u = truthy_only[0];
            let v = falsy_only[0];
            candidates.push((10, usize::from(u > v), u, v));
        }
    }

    // P7c: Unreferenced (AwakeEntity, DestroyEntity) scope brackets (e.g. level-play fall zones
    // whose entities are never referenced by intermediate gameplay/trigger nodes).
    for u in 0..n_cnt {
        if slot_node_types.get(u).copied() != Some("Action") {
            continue;
        }
        let su = &sems[u];
        if su.awake_entities.is_empty()
            || !su.destroy_entities.is_empty()
            || !su.destroy_finish_entities.is_empty()
            || !su.flow_states.is_empty()
            || has_cross_map_transition(su)
        {
            continue;
        }
        for v in 0..n_cnt {
            if u == v || slot_node_types.get(v).copied() != Some("Action") {
                continue;
            }
            let sv = &sems[v];
            if sv.destroy_entities.is_empty()
                || !sv.awake_entities.is_empty()
                || !sv.awake_finish_entities.is_empty()
                || !sv.flow_states.is_empty()
                || has_cross_map_transition(sv)
            {
                continue;
            }
            let same_set = su.awake_entities.iter().all(|e| sv.destroy_entities.contains(e))
                && sv.destroy_entities.iter().all(|e| su.awake_entities.contains(e));
            if !same_set {
                continue;
            }
            let unreferenced = su.awake_entities.iter().all(|e| {
                (0..n_cnt).all(|k| {
                    k == u
                        || k == v
                        || (!sems[k].awake_entities.contains(e)
                            && !sems[k].awake_finish_entities.contains(e)
                            && !sems[k].destroy_entities.contains(e)
                            && !sems[k].destroy_finish_entities.contains(e)
                            && !sems[k].live_entities.contains(e)
                            && !sems[k].unlock_entities.contains(e)
                            && !sems[k].lock_entities.contains(e)
                            && !sems[k].interact_entities.contains(e))
                })
            });
            if !unreferenced {
                continue;
            }
            candidates.push((10, usize::from(u > v), u, v));
            for m in 0..n_cnt {
                if m != u && m != v && slot_node_types.get(m).copied() != Some("Action") {
                    candidates.push((11, usize::from(u > m), u, m));
                    candidates.push((11, usize::from(m > v), m, v));
                }
            }
        }
    }

    // P7d: Unique (AddBuffToPlayer Action, RemoveBuffFromPlayer Action) scope brackets: keep
    // non-Action gameplay siblings inside the buff scope so setup runs before wait/check nodes.
    for u in 0..n_cnt {
        if slot_node_types.get(u).copied() != Some("Action") {
            continue;
        }
        let su = &sems[u];
        if su.add_buffs.is_empty()
            || !su.destroy_entities.is_empty()
            || !su.destroy_finish_entities.is_empty()
            || has_cross_map_transition(su)
            || su.chapter_end_ui
        {
            continue;
        }
        for v in 0..n_cnt {
            if u == v || slot_node_types.get(v).copied() != Some("Action") {
                continue;
            }
            let sv = &sems[v];
            if sv.rem_buffs.is_empty()
                || !sv.awake_entities.is_empty()
                || !sv.awake_finish_entities.is_empty()
                || has_cross_map_transition(sv)
            {
                continue;
            }
            let unique_buff_bracket = su.add_buffs.iter().any(|&bid| {
                !su.rem_buffs.contains(&bid)
                    && sv.rem_buffs.contains(&bid)
                    && !sv.add_buffs.contains(&bid)
                    && sems.iter().filter(|s| s.add_buffs.contains(&bid)).count() == 1
                    && sems.iter().filter(|s| s.rem_buffs.contains(&bid)).count() == 1
            });
            if !unique_buff_bracket {
                continue;
            }
            for m in 0..n_cnt {
                if m != u && m != v && slot_node_types.get(m).copied() != Some("Action") {
                    candidates.push((11, usize::from(u > m), u, m));
                    candidates.push((11, usize::from(m > v), m, v));
                }
            }
        }
    }

    let mut edges: Vec<Vec<usize>> = seed_edges.unwrap_or_else(|| vec![Vec::new(); n_cnt]);
    candidates.sort();
    for (_, _, u, v) in candidates {
        if !edges[u].contains(&v) && !edge_creates_cycle(&edges, u, v) {
            edges[u].push(v);
        }
    }
    edges
}

fn propagate_anchor_into_wrappers(
    nid: i32,
    entry: Option<[f32; 3]>,
    exit: Option<[f32; 3]>,
    nodes_by_id: &HashMap<i32, usize>,
    nodes: &[NodeEntry],
    children_by_pid: &HashMap<i32, Vec<i32>>,
    node_anchors: &mut HashMap<i32, (Option<[f32; 3]>, Option<[f32; 3]>)>,
) {
    let Some(&idx) = nodes_by_id.get(&nid) else {
        return;
    };
    let nt = nodes[idx].node_type.as_str();
    if matches!(nt, "AlwaysFalse" | "QuestFailed" | "QuestSucceed") {
        return;
    }
    node_anchors.insert(nid, (entry, exit));
    if nt != "Sequence"
        && let Some(cids) = children_by_pid.get(&nid)
    {
        for &cid in cids {
            propagate_anchor_into_wrappers(
                cid,
                entry,
                exit,
                nodes_by_id,
                nodes,
                children_by_pid,
                node_anchors,
            );
        }
    }
}

fn step_dist_mm(a: [f32; 3], b: [f32; 3]) -> u64 {
    (dist3_sq(a, b).sqrt() * 10.0).round() as u64
}

/// Finds a strictly shorter anchored 3D spatial order among valid topological permutations
/// of positioned slots (`2 <= m <= 12`) using exact Held-Karp bitmask DP, projecting the
/// full causal DAG onto positioned nodes so non-positioned siblings keep their Pass-1 places.
fn optimize_sequence_spatial_path(
    sems: &[SlotSemantics],
    causal_edges: &[Vec<usize>],
    entry_anchor: Option<[f32; 3]>,
    exit_anchor: Option<[f32; 3]>,
) -> Option<Vec<usize>> {
    const MAX_LOCAL_SPAN: f32 = 150_000.0;
    const MIN_SAVED_MM: u64 = 25_000; // 2,500 cm = 25 m
    let n = sems.len();
    if n < 2 {
        return None;
    }

    let pos_indices: Vec<usize> = (0..n).filter(|&i| !sems[i].positions.is_empty()).collect();
    let m = pos_indices.len();
    if !(2..=12).contains(&m) {
        return None;
    }
    let pos_sems: Vec<([f32; 3], [f32; 3])> = pos_indices
        .iter()
        .map(|&i| (sems[i].positions[0], *sems[i].positions.last().unwrap()))
        .collect();

    let max_span_sq = MAX_LOCAL_SPAN * MAX_LOCAL_SPAN;
    let mut seq_diam_sq: f32 = 0.0;
    for a in 0..m {
        for b in (a + 1)..m {
            if !same_dungeon_scope(&sems[pos_indices[a]], &sems[pos_indices[b]]) {
                return None;
            }
            let (sa, ea) = pos_sems[a];
            let (sb, eb) = pos_sems[b];
            let d_s = dist3_sq(sa, sb);
            let d_e = dist3_sq(ea, eb);
            if d_s > max_span_sq || d_e > max_span_sq {
                return None;
            }
            seq_diam_sq = seq_diam_sq.max(d_s).max(d_e);
        }
    }

    let max_anchor_dist = seq_diam_sq.sqrt().max(30_000.0).min(MAX_LOCAL_SPAN);
    let max_anchor_dist_sq = max_anchor_dist * max_anchor_dist;
    let eff_entry = entry_anchor.filter(|&ea| {
        (0..m).all(|k| dist3_sq(ea, pos_sems[k].0) <= max_span_sq)
            && (0..m).any(|k| dist3_sq(ea, pos_sems[k].0) <= max_anchor_dist_sq)
    });
    let eff_exit = exit_anchor.filter(|&xa| {
        !sems.iter().any(has_cross_map_transition)
            && (0..m).all(|k| dist3_sq(pos_sems[k].1, xa) <= max_span_sq)
            && (0..m).any(|k| dist3_sq(pos_sems[k].1, xa) <= max_anchor_dist_sq)
    });

    // Compute transitive causal reachability across all n slots and project onto positioned slots.
    let mut reach = vec![vec![false; n]; n];
    for u in 0..n {
        let mut stack = causal_edges[u].clone();
        while let Some(v) = stack.pop() {
            if reach[u][v] {
                continue;
            }
            reach[u][v] = true;
            stack.extend_from_slice(&causal_edges[v]);
        }
    }
    let mut pos_prereq = vec![0u16; m];
    for a in 0..m {
        for b in 0..m {
            if a != b && reach[pos_indices[a]][pos_indices[b]] {
                pos_prereq[b] |= 1u16 << a;
            }
        }
    }

    let base_mm = {
        let mut total = 0u64;
        let mut prev = eff_entry;
        for &(st, en) in &pos_sems {
            if let Some(p) = prev {
                total = total.saturating_add(step_dist_mm(p, st));
            }
            prev = Some(en);
        }
        if let (Some(p), Some(xa)) = (prev, eff_exit) {
            total = total.saturating_add(step_dist_mm(p, xa));
        }
        total
    };

    let states = 1usize << m;
    let mut cost = vec![(u64::MAX, u64::MAX); states * m];
    let mut par_last = vec![u8::MAX; states * m];
    for j in 0..m {
        if pos_prereq[j] == 0 {
            let init_mm = eff_entry.map_or(0, |ea| step_dist_mm(ea, pos_sems[j].0));
            cost[(1usize << j) * m + j] = (init_mm, 0);
        }
    }

    for mask in 1..states {
        for last in 0..m {
            let cur = cost[mask * m + last];
            if cur.0 == u64::MAX {
                continue;
            }
            let prev_pos = pos_sems[last].1;
            for j in 0..m {
                if (mask & (1usize << j)) != 0 || (pos_prereq[j] & !(mask as u16)) != 0 {
                    continue;
                }
                let add_mm = step_dist_mm(prev_pos, pos_sems[j].0);
                let add_inv = (mask >> j).count_ones() as u64;
                let next_mask = mask | (1usize << j);
                let idx = next_mask * m + j;
                let cand = (cur.0.saturating_add(add_mm), cur.1.saturating_add(add_inv));
                if cand < cost[idx] {
                    cost[idx] = cand;
                    par_last[idx] = last as u8;
                }
            }
        }
    }

    let full_mask = states - 1;
    let mut best_final: Option<((u64, u64), usize)> = None;
    for last in 0..m {
        let cur = cost[full_mask * m + last];
        if cur.0 == u64::MAX {
            continue;
        }
        let exit_leg = eff_exit.map_or(0, |xa| step_dist_mm(pos_sems[last].1, xa));
        let score = (cur.0.saturating_add(exit_leg), cur.1);
        if best_final.is_none_or(|(b, _)| score < b) {
            best_final = Some((score, last));
        }
    }

    let ((opt_mm, _), mut cur_last) = best_final?;
    if opt_mm >= base_mm || base_mm - opt_mm < MIN_SAVED_MM || opt_mm * 100 > base_mm * 80 {
        return None;
    }

    let mut rev_pos = Vec::with_capacity(m);
    let mut cur_mask = full_mask;
    loop {
        rev_pos.push(cur_last);
        let prev_l = par_last[cur_mask * m + cur_last];
        cur_mask &= !(1usize << cur_last);
        if cur_mask == 0 {
            break;
        }
        if prev_l == u8::MAX {
            return None;
        }
        cur_last = prev_l as usize;
    }
    rev_pos.reverse();
    if rev_pos.len() != m || (0..m).all(|i| rev_pos[i] == i) {
        return None;
    }

    let mut aug_edges = causal_edges.to_vec();
    for k in 0..(m - 1) {
        let u = pos_indices[rev_pos[k]];
        let v = pos_indices[rev_pos[k + 1]];
        if !aug_edges[u].contains(&v) {
            if edge_creates_cycle(&aug_edges, u, v) {
                return None;
            }
            aug_edges[u].push(v);
        }
    }
    let mut in_deg = vec![0usize; n];
    for adj in &aug_edges {
        for &v in adj {
            in_deg[v] += 1;
        }
    }
    let mut ready: Vec<usize> = (0..n).filter(|&i| in_deg[i] == 0).collect();
    let mut full_order = Vec::with_capacity(n);
    while let Some(&best) = ready.iter().min() {
        let pos = ready.iter().position(|&x| x == best).unwrap();
        ready.swap_remove(pos);
        full_order.push(best);
        for &nxt in &aug_edges[best] {
            in_deg[nxt] -= 1;
            if in_deg[nxt] == 0 {
                ready.push(nxt);
            }
        }
    }
    if full_order.len() != n || (0..n).all(|i| full_order[i] == i) {
        return None;
    }
    Some(full_order)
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

fn parent_in_nonhub_dungeon(
    mut pid: i32,
    nodes: &[NodeEntry],
    nodes_by_id: &HashMap<i32, usize>,
) -> bool {
    for _ in 0..nodes.len() {
        let Some(&idx) = nodes_by_id.get(&pid) else {
            return false;
        };
        let d = parse_node_dungeon_id(&nodes[idx].data);
        if d > 0 && !is_world_hub_dungeon(d) {
            return true;
        }
        let next_pid = nodes[idx].parent_id;
        if next_pid <= 0 || next_pid == pid {
            return false;
        }
        pid = next_pid;
    }
    false
}

/// Returns `true` when `nodes` is already laid out in exact pre-order DFS order
/// under its own parent-child links.
fn is_strict_preorder_dfs(nodes: &[NodeEntry], nodes_by_id: &HashMap<i32, usize>) -> bool {
    let mut roots: Vec<usize> = Vec::new();
    let mut ch_idxs: HashMap<i32, Vec<usize>> = HashMap::new();
    for (i, n) in nodes.iter().enumerate() {
        if n.parent_id > 0 && nodes_by_id.contains_key(&n.parent_id) {
            ch_idxs.entry(n.parent_id).or_default().push(i);
        } else {
            roots.push(i);
        }
    }
    let mut visited = vec![false; nodes.len()];
    let mut dfs_order = Vec::with_capacity(nodes.len());
    let mut stack: Vec<usize> = roots.into_iter().rev().collect();
    while let Some(idx) = stack.pop() {
        if visited[idx] {
            continue;
        }
        visited[idx] = true;
        dfs_order.push(idx);
        if let Some(cids) = ch_idxs.get(&nodes[idx].id) {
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
    dfs_order.iter().enumerate().all(|(i, &orig)| i == orig)
}

/// Detects genuine pre-order DFS trees exported in authored chronological order (100% terminal-clean
/// and non-ID-sorted at parent level), so already-ordered Quests/LevelPlays are preserved intact.
fn is_genuine_pure_dfs_tree(
    nodes: &[NodeEntry],
    nodes_by_id: &HashMap<i32, usize>,
    children_by_pid: &HashMap<i32, Vec<i32>>,
    sub_tids: &[Vec<(u64, u32)>],
    eff_prefix: u64,
) -> bool {
    // 1. Flat slice must already be exact pre-order DFS traversal under current child lists.
    if !is_strict_preorder_dfs(nodes, nodes_by_id) {
        return false;
    }

    // 2. Must have at least one non-ID-sorted multi-child parent (rules out ID-sorted table exports).
    let any_parent_non_id = children_by_pid.iter().any(|(pid, cids)| {
        *pid > 0
            && nodes_by_id.contains_key(pid)
            && cids.len() > 1
            && !cids.windows(2).all(|w| w[0] < w[1])
    });
    if !any_parent_non_id {
        return false;
    }

    // 3. Must have at least one Sequence terminal node and ZERO terminal-before-non-terminal cases.
    let mut has_terminal = false;
    let mut any_seq_non_id = false;
    let mut multi_seq_children: Vec<Vec<i32>> = Vec::new();
    for n in nodes {
        if n.node_type != "Sequence" {
            continue;
        }
        let Some(cids) = children_by_pid.get(&n.id) else {
            continue;
        };
        let mut seen_t = false;
        let mut non_t = Vec::new();
        for &cid in cids {
            let is_t = nodes_by_id
                .get(&cid)
                .is_some_and(|&idx| is_terminal_quest_node(&nodes[idx].node_type));
            if is_t {
                has_terminal = true;
                seen_t = true;
            } else {
                if seen_t {
                    return false;
                }
                non_t.push(cid);
            }
        }
        if non_t.len() > 1 {
            if !non_t.windows(2).all(|w| w[0] < w[1]) {
                any_seq_non_id = true;
            }
            multi_seq_children.push(non_t);
        }
    }
    if !has_terminal {
        return false;
    }

    // 4. If every Sequence's non-terminal children happen to be ID-sorted (only Select/ParallelSelect/etc.
    // are non-ID-sorted), verify no Sequence has an inverted same-bucket TidTip sequence (rules out
    // partially ID-sorted cases like `32750004`).
    if !any_seq_non_id {
        for non_t in &multi_seq_children {
            let mut prev_lo: Option<u32> = None;
            for &cid in non_t {
                let Some(&idx) = nodes_by_id.get(&cid) else {
                    continue;
                };
                if let Some(&(_, lo)) = sub_tids[idx].iter().find(|&&(h, _)| h == eff_prefix) {
                    if prev_lo.is_some_and(|p| lo < p) {
                        return false;
                    }
                    prev_lo = Some(lo);
                }
            }
        }
    }

    if has_sequence_terminal_causal_inversion(nodes, nodes_by_id, children_by_pid) {
        return false;
    }

    true
}

fn extract_obj_eids(obj: &serde_json::Map<String, Value>, extra_keys: &[&str], out: &mut HashSet<i32>) {
    for k in ["EntityId", "TargetEntityId", "InteractEntityId"] {
        if let Some(eid) = obj
            .get(k)
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok())
            && eid > 0
        {
            out.insert(eid);
        }
    }
    for k in ["EntityIds", "TargetEntityIds", "Entities"]
        .iter()
        .chain(extra_keys.iter())
    {
        if let Some(arr) = obj.get(*k).and_then(Value::as_array) {
            for v in arr {
                if let Some(eid) = v.as_i64().and_then(|x| i32::try_from(x).ok()) {
                    if eid > 0 {
                        out.insert(eid);
                    }
                } else if let Some(sub) = v.as_object()
                    && let Some(eid) = sub
                        .get("EntityId")
                        .or_else(|| sub.get("Id"))
                        .and_then(Value::as_i64)
                        .and_then(|x| i32::try_from(x).ok())
                    && eid > 0
                {
                    out.insert(eid);
                }
            }
        }
    }
}

fn collect_terminal_reset_actions_from_node(node: &NodeEntry, out: &mut Vec<i32>) {
    let mut eids = HashSet::new();
    for key in ["FinishActions", "FailActions"] {
        let Some(arr) = node.data.get(key).and_then(Value::as_array) else {
            continue;
        };
        for act in arr {
            let Some(aobj) = act.as_object() else {
                continue;
            };
            if aobj.get("Name").and_then(Value::as_str) != Some("ChangeEntityState") {
                continue;
            }
            let Some(params) = aobj.get("Params").and_then(Value::as_object) else {
                continue;
            };
            let st = params
                .get("State")
                .or_else(|| params.get("TargetState"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if st.contains("常态") {
                extract_obj_eids(params, &[], &mut eids);
            }
        }
    }
    for eid in eids {
        push_unique_i32(out, eid);
    }
}

fn collect_subtree_terminal_resets(
    nid: i32,
    nodes_by_id: &HashMap<i32, usize>,
    nodes: &[NodeEntry],
    children_by_pid: &HashMap<i32, Vec<i32>>,
    has_terminal: &mut bool,
    term_resets: &mut Vec<i32>,
    visiting: &mut HashSet<i32>,
) {
    if !visiting.insert(nid) {
        return;
    }
    if let Some(&idx) = nodes_by_id.get(&nid) {
        let n = &nodes[idx];
        if is_terminal_quest_node(&n.node_type) {
            *has_terminal = true;
            collect_terminal_reset_actions_from_node(n, term_resets);
        }
    }
    if let Some(cids) = children_by_pid.get(&nid) {
        for &cid in cids {
            collect_subtree_terminal_resets(
                cid,
                nodes_by_id,
                nodes,
                children_by_pid,
                has_terminal,
                term_resets,
                visiting,
            );
        }
    }
    visiting.remove(&nid);
}

#[derive(Clone, Default)]
struct SubtreeTermCausalInfo {
    has_terminal: bool,
    term_reset_normal_eids: HashSet<i32>,
    wait_active_eids: HashSet<i32>,
    kill_eids: HashSet<i32>,
    awake_eids: HashSet<i32>,
}

fn scan_term_causal_cond(val: &Value, info: &mut SubtreeTermCausalInfo) {
    let Some(obj) = val.as_object() else {
        return;
    };
    match obj.get("Type").and_then(Value::as_str) {
        Some("CheckEntityState" | "CompareEntityState") => {
            let is_negated = |m: &serde_json::Map<String, Value>| {
                m.get("Compare")
                    .and_then(Value::as_str)
                    .is_some_and(|c| c.eq_ignore_ascii_case("Ne") || c.eq_ignore_ascii_case("NotEq"))
            };
            let st = obj
                .get("State")
                .or_else(|| obj.get("TargetState"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if !is_negated(obj) && st.contains("激活") {
                extract_obj_eids(obj, &[], &mut info.wait_active_eids);
            }
            if let Some(subs) = obj.get("Conditions").and_then(Value::as_array) {
                for sub in subs {
                    if let Some(sobj) = sub.as_object() {
                        let sst = sobj
                            .get("State")
                            .or_else(|| sobj.get("TargetState"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if !is_negated(sobj) && sst.contains("激活") {
                            extract_obj_eids(sobj, &[], &mut info.wait_active_eids);
                        }
                    }
                }
            }
        }
        Some("DoInteract") => {
            extract_obj_eids(obj, &[], &mut info.wait_active_eids);
            if let Some(opts) = obj.get("AddOptions").and_then(Value::as_array) {
                for opt in opts {
                    if let Some(oobj) = opt.as_object() {
                        extract_obj_eids(oobj, &[], &mut info.wait_active_eids);
                    }
                }
            }
            if let Some(oobj) = obj.get("AddOption").and_then(Value::as_object) {
                extract_obj_eids(oobj, &[], &mut info.wait_active_eids);
            }
        }
        Some("Kill") => {
            extract_obj_eids(
                obj,
                &["ExistTargets", "TargetsToAwake", "Targets"],
                &mut info.kill_eids,
            );
        }
        _ => {}
    }
    for k in ["Condition", "ChildQuest"] {
        if let Some(sub) = obj.get(k) {
            scan_term_causal_cond(sub, info);
        }
    }
    if let Some(subs) = obj.get("Conditions").and_then(Value::as_array) {
        for sub in subs {
            scan_term_causal_cond(sub, info);
        }
    }
}

fn scan_term_causal_acts(val: Option<&Value>, is_terminal: bool, info: &mut SubtreeTermCausalInfo) {
    let Some(arr) = val.and_then(Value::as_array) else {
        return;
    };
    for act in arr {
        let Some(aobj) = act.as_object() else {
            continue;
        };
        let Some(name) = aobj.get("Name").and_then(Value::as_str) else {
            continue;
        };
        let Some(params) = aobj.get("Params").and_then(Value::as_object) else {
            continue;
        };
        if name == "ChangeEntityState" && is_terminal {
            let st = params
                .get("State")
                .or_else(|| params.get("TargetState"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if st.contains("常态") {
                extract_obj_eids(params, &[], &mut info.term_reset_normal_eids);
            }
        } else if name == "AwakeEntity" {
            extract_obj_eids(params, &[], &mut info.awake_eids);
        }
    }
}

fn collect_subtree_term_causal_info(
    nid: i32,
    nodes_by_id: &HashMap<i32, usize>,
    nodes: &[NodeEntry],
    children_by_pid: &HashMap<i32, Vec<i32>>,
    memo: &mut HashMap<i32, SubtreeTermCausalInfo>,
    visiting: &mut HashSet<i32>,
) -> SubtreeTermCausalInfo {
    if let Some(cached) = memo.get(&nid) {
        return cached.clone();
    }
    if !visiting.insert(nid) {
        return SubtreeTermCausalInfo::default();
    }
    let mut info = SubtreeTermCausalInfo::default();
    if let Some(&idx) = nodes_by_id.get(&nid) {
        let n = &nodes[idx];
        let is_term = is_terminal_quest_node(&n.node_type);
        if is_term {
            info.has_terminal = true;
            scan_term_causal_acts(n.data.get("FinishActions"), true, &mut info);
            scan_term_causal_acts(n.data.get("FailActions"), true, &mut info);
        } else {
            scan_term_causal_acts(n.data.get("Actions"), false, &mut info);
            if let Some(single) = n.data.get("Action") {
                let arr = Value::Array(vec![single.clone()]);
                scan_term_causal_acts(Some(&arr), false, &mut info);
            }
            if n.node_type == "ChildQuest" {
                if let Some(cond) = n.data.get("Condition") {
                    scan_term_causal_cond(cond, &mut info);
                }
                scan_term_causal_acts(n.data.get("EnterActions"), false, &mut info);
                scan_term_causal_acts(n.data.get("FinishActions"), false, &mut info);
            }
        }
    }
    if let Some(cids) = children_by_pid.get(&nid) {
        for &cid in cids {
            let child = collect_subtree_term_causal_info(
                cid,
                nodes_by_id,
                nodes,
                children_by_pid,
                memo,
                visiting,
            );
            info.has_terminal |= child.has_terminal;
            info.term_reset_normal_eids
                .extend(child.term_reset_normal_eids);
            info.wait_active_eids.extend(child.wait_active_eids);
            info.kill_eids.extend(child.kill_eids);
            info.awake_eids.extend(child.awake_eids);
        }
    }
    visiting.remove(&nid);
    memo.insert(nid, info.clone());
    info
}

fn has_sequence_terminal_causal_inversion(
    nodes: &[NodeEntry],
    nodes_by_id: &HashMap<i32, usize>,
    children_by_pid: &HashMap<i32, Vec<i32>>,
) -> bool {
    let mut memo = HashMap::with_capacity(nodes.len());
    let mut visiting = HashSet::new();
    for n in nodes {
        if n.node_type != "Sequence" {
            continue;
        }
        let Some(cids) = children_by_pid.get(&n.id) else {
            continue;
        };
        if cids.len() < 2 {
            continue;
        }
        let infos: Vec<SubtreeTermCausalInfo> = cids
            .iter()
            .map(|&cid| {
                collect_subtree_term_causal_info(
                    cid,
                    nodes_by_id,
                    nodes,
                    children_by_pid,
                    &mut memo,
                    &mut visiting,
                )
            })
            .collect();
        for i in 0..infos.len() {
            if !infos[i].has_terminal {
                continue;
            }
            for j in (i + 1)..infos.len() {
                if infos[j].has_terminal {
                    continue;
                }
                let reset_before_wait = infos[i].term_reset_normal_eids.iter().any(|e| {
                    infos[j].wait_active_eids.contains(e)
                        && !infos[i].wait_active_eids.contains(e)
                });
                let kill_before_awake = infos[i]
                    .kill_eids
                    .iter()
                    .any(|e| infos[j].awake_eids.contains(e) && !infos[i].awake_eids.contains(e));
                if reset_before_wait || kill_before_awake {
                    return true;
                }
            }
        }
    }
    false
}

fn tree_has_terminal_causal_inversion(db: &AssetsDb, kind: i32, owner_id: i32) -> bool {
    let Ok(raw_slices) = db.query_node_tree_data_slices(kind, owner_id) else {
        return false;
    };
    let mut cand_nodes = Vec::with_capacity(raw_slices.len());
    for raw in raw_slices {
        if let Ok(val) = serde_json::from_str::<Value>(&raw)
            && let Some(entry) = parse_single_node_entry(val, None)
        {
            cand_nodes.push(entry);
        }
    }
    if cand_nodes.len() <= 1 {
        return false;
    }
    let mut cand_by_id = HashMap::with_capacity(cand_nodes.len());
    let mut cand_children: HashMap<i32, Vec<i32>> = HashMap::new();
    for (i, n) in cand_nodes.iter().enumerate() {
        cand_by_id.entry(n.id).or_insert(i);
        cand_children.entry(n.parent_id).or_default().push(n.id);
    }
    has_sequence_terminal_causal_inversion(&cand_nodes, &cand_by_id, &cand_children)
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

fn collect_phb_match_keys(
    val: &Value,
    nid: i32,
    tid_to_ids: &mut HashMap<String, Vec<i32>>,
    flow_to_ids: &mut HashMap<(String, i32, i32), Vec<i32>>,
) {
    match val {
        Value::Object(map) => {
            if let Some(tt) = map.get("TidTip").and_then(Value::as_str)
                && !tt.is_empty()
            {
                let ids = tid_to_ids.entry(tt.to_string()).or_default();
                if !ids.contains(&nid) {
                    ids.push(nid);
                }
            }
            if let Some(fl) = map.get("FlowListName").and_then(Value::as_str)
                && !fl.is_empty()
                && let Some(fid) = map
                    .get("FlowId")
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                && let Some(sid) = map
                    .get("StateId")
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
            {
                let ids = flow_to_ids.entry((fl.to_string(), fid, sid)).or_default();
                if !ids.contains(&nid) {
                    ids.push(nid);
                }
            }
            for (k, v) in map {
                // Do not descend into child subtree containers so parent nodes do not inherit descendant TidTip/Flow keys.
                if k == "Slots" || k == "Children" {
                    continue;
                }
                collect_phb_match_keys(v, nid, tid_to_ids, flow_to_ids);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_phb_match_keys(item, nid, tid_to_ids, flow_to_ids);
            }
        }
        _ => {}
    }
}

fn build_plot_handbook_ranks(
    nodes: &[NodeEntry],
    owner_id: i32,
    db: &AssetsDb,
) -> HashMap<i32, u32> {
    let Ok(steps) = db.query_plot_handbook_steps(owner_id) else {
        return HashMap::new();
    };
    if steps.is_empty() {
        return HashMap::new();
    }

    let mut tid_to_ids: HashMap<String, Vec<i32>> = HashMap::new();
    let mut flow_to_ids: HashMap<(String, i32, i32), Vec<i32>> = HashMap::new();
    let mut info_by_id: HashMap<i32, (&str, i32)> = HashMap::with_capacity(nodes.len());
    for node in nodes {
        info_by_id.insert(node.id, (node.node_type.as_str(), node.parent_id));
        collect_phb_match_keys(&node.data, node.id, &mut tid_to_ids, &mut flow_to_ids);
    }

    let mut ranks: HashMap<i32, u32> = HashMap::new();
    for step in &steps {
        let Ok(rank) = u32::try_from(step.step_idx) else {
            continue;
        };
        let matched = if !step.tid_tip.is_empty()
            && let Some(nids) = tid_to_ids.get(&step.tid_tip)
            && nids.len() == 1
        {
            Some(nids[0])
        } else if !step.flow_list.is_empty()
            && let Some(nids) = flow_to_ids.get(&(step.flow_list.clone(), step.flow_id, step.state_id))
            && nids.len() == 1
        {
            Some(nids[0])
        } else {
            None
        };
        if let Some(nid) = matched {
            ranks.entry(nid).or_insert(rank);
        }
    }

    if ranks.is_empty() {
        return ranks;
    }

    // Propagate earliest PlotHandBook rank upward so Sequence/ParallelSelect parents inherit min descendant rank.
    for _ in 0..nodes.len() {
        let mut changed = false;
        for node in nodes {
            if is_terminal_quest_node(&node.node_type) || node.parent_id <= 0 {
                continue;
            }
            let Some(&(ptype, _)) = info_by_id.get(&node.parent_id) else {
                continue;
            };
            if is_terminal_quest_node(ptype) {
                continue;
            }
            if let Some(&r) = ranks.get(&node.id) {
                match ranks.entry(node.parent_id) {
                    std::collections::hash_map::Entry::Vacant(e) => {
                        e.insert(r);
                        changed = true;
                    }
                    std::collections::hash_map::Entry::Occupied(mut e) if r < *e.get() => {
                        *e.get_mut() = r;
                        changed = true;
                    }
                    _ => {}
                }
            }
        }
        if !changed {
            break;
        }
    }
    ranks
}

fn apply_twin_edges(
    parent_id: i32,
    slot_ids: impl Iterator<Item = i32>,
    twin_ranks: &HashMap<(i32, i32), usize>,
    edges: &mut [Vec<usize>],
) {
    let mut ranked: Vec<(usize, usize)> = slot_ids
        .enumerate()
        .filter_map(|(idx, id)| twin_ranks.get(&(parent_id, id)).map(|&rank| (rank, idx)))
        .collect();
    if ranked.len() < 2 {
        return;
    }
    ranked.sort_unstable();
    for w in ranked.windows(2) {
        let u = w[0].1;
        let v = w[1].1;
        if !edges[u].contains(&v) && !edge_creates_cycle(edges, u, v) {
            edges[u].push(v);
        }
    }
}

fn is_strict_dfs_skeleton(skel: &[(i32, i32, &str)]) -> bool {
    if skel.len() <= 1 {
        return false;
    }
    let mut by_id: HashMap<i32, usize> = HashMap::with_capacity(skel.len());
    for (i, &(id, _, _)) in skel.iter().enumerate() {
        if by_id.insert(id, i).is_some() {
            return false;
        }
    }
    let mut roots: Vec<usize> = Vec::new();
    let mut ch_idxs: HashMap<i32, Vec<usize>> = HashMap::new();
    for (i, &(_, pid, _)) in skel.iter().enumerate() {
        if pid > 0 && by_id.contains_key(&pid) {
            ch_idxs.entry(pid).or_default().push(i);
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
    for &(nid, _, ntype) in skel {
        if ntype != "Sequence" {
            continue;
        }
        let Some(cids) = ch_idxs.get(&nid) else {
            continue;
        };
        let mut seen_t = false;
        for &cidx in cids {
            if is_terminal_quest_node(skel[cidx].2) {
                seen_t = true;
            } else if seen_t {
                return false;
            }
        }
    }
    true
}

fn is_pure_dfs_skeleton(skel: &[(i32, i32, &str)]) -> bool {
    if skel.len() <= 1 {
        return false;
    }
    let mut by_id: HashMap<i32, usize> = HashMap::with_capacity(skel.len());
    for (i, &(id, _, _)) in skel.iter().enumerate() {
        if by_id.insert(id, i).is_some() {
            return false;
        }
    }
    let mut roots: Vec<usize> = Vec::new();
    let mut ch_idxs: HashMap<i32, Vec<usize>> = HashMap::new();
    for (i, &(_, pid, _)) in skel.iter().enumerate() {
        if pid > 0 && by_id.contains_key(&pid) {
            ch_idxs.entry(pid).or_default().push(i);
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
    for &(nid, _, ntype) in skel {
        if ntype != "Sequence" {
            continue;
        }
        let Some(cids) = ch_idxs.get(&nid) else {
            continue;
        };
        let mut seen_t = false;
        let mut non_t_ids = Vec::new();
        for &cidx in cids {
            if is_terminal_quest_node(skel[cidx].2) {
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

fn walk_content_tokens(
    val: &Value,
    owner_i64: i64,
    flows: &mut HashSet<String>,
    int6s: &mut HashSet<i64>,
) {
    match val {
        Value::Object(map) => {
            if let Some(fl) = map.get("FlowListName").and_then(Value::as_str)
                && !fl.is_empty()
            {
                flows.insert(fl.to_string());
            }
            for v in map.values() {
                walk_content_tokens(v, owner_i64, flows, int6s);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                walk_content_tokens(item, owner_i64, flows, int6s);
            }
        }
        Value::Number(num) => {
            if let Some(n) = num.as_i64()
                && n >= 100_000
                && n != owner_i64
            {
                int6s.insert(n);
            }
        }
        Value::String(s) => {
            let mut cur: Option<i64> = None;
            for b in s.bytes() {
                if b.is_ascii_digit() {
                    cur = Some(
                        cur.unwrap_or(0)
                            .saturating_mul(10)
                            .saturating_add(i64::from(b - b'0')),
                    );
                } else if let Some(n) = cur.take()
                    && n >= 100_000
                    && n != owner_i64
                {
                    int6s.insert(n);
                }
            }
            if let Some(n) = cur
                && n >= 100_000
                && n != owner_i64
            {
                int6s.insert(n);
            }
        }
        _ => {}
    }
}

fn node_cond_type_str(data: &Value) -> &str {
    data.get("Condition")
        .and_then(|c| c.get("Type"))
        .and_then(Value::as_str)
        .unwrap_or("")
}

fn build_subset_twin_ranks(
    kind: i32,
    owner_id: i32,
    nodes: &[NodeEntry],
    db: &AssetsDb,
) -> (HashMap<(i32, i32), usize>, bool) {
    let mut order_opt: Option<Vec<(i32, i32)>> = None;
    let mut is_structural_lp_clone = false;
    let node_pairs: HashSet<(i32, i32)> = nodes.iter().map(|n| (n.id, n.parent_id)).collect();

    // 0a) Official RecallConfig mapping (`RecallQuests` / `RecallLevels`) — works for any tree size.
    let recall_cands = db.query_recall_twin_candidates(kind, owner_id);
    if !recall_cands.is_empty() {
        let min_inter = if nodes.len() >= 10 { 3 } else { 2 };
        let mut best_score: Option<(usize, std::cmp::Reverse<i32>)> = None;
        let mut best_order: Option<Vec<(i32, i32)>> = None;
        for cid in recall_cands {
            if cid == owner_id {
                continue;
            }
            let Ok(skel) = db.query_node_tree_skeleton(kind, cid) else {
                continue;
            };
            let skel_ref: Vec<(i32, i32, &str)> = skel
                .iter()
                .map(|(id, pid, nt)| (*id, *pid, nt.as_str()))
                .collect();
            if !is_strict_dfs_skeleton(&skel_ref) {
                continue;
            }
            let inter = skel
                .iter()
                .filter(|(id, pid, _)| node_pairs.contains(&(*id, *pid)))
                .count();
            if inter < min_inter {
                continue;
            }
            let score = (inter, std::cmp::Reverse(cid));
            if best_score.is_none_or(|b| score > b)
                && !tree_has_terminal_causal_inversion(db, kind, cid)
            {
                best_score = Some(score);
                best_order = Some(skel.into_iter().map(|(id, pid, _)| (id, pid)).collect());
            }
        }
        order_opt = best_order;
    }

    // 0b) Explicit table entry (e.g. rebuild with subset twin) whose length differs from nodes.len().
    if order_opt.is_none()
        && let Ok(Some(twin_id)) = db.query_node_tree_pure_twin(kind, owner_id)
        && twin_id != owner_id
        && let Ok(twin_order) = db.query_node_tree_twin_order(kind, twin_id)
        && twin_order.len() != nodes.len()
        && !twin_order.is_empty()
    {
        let twin_pairs: HashSet<(i32, i32)> = twin_order.iter().copied().collect();
        let inter = node_pairs.intersection(&twin_pairs).count();
        let union = node_pairs.len() + twin_pairs.len() - inter;
        if inter >= 3
            && inter * 100 >= union * 75
            && !tree_has_terminal_causal_inversion(db, kind, twin_id)
        {
            order_opt = Some(twin_order);
        }
    }

    // 0c) Cached dynamic content-verified Pure-DFS (>=15 nodes) + LevelPlay template-clone (>=4 nodes).
    if order_opt.is_none() && nodes.len() >= 4 {
        let best_id = if let Some(cached) = db.get_cached_subset_pure_twin(kind, owner_id) {
            cached
        } else {
            let mut chosen: Option<i32> = None;
            if nodes.len() >= 15 {
                let n = nodes.len();
                let min_cnt = (n * 85 / 100).max(10);
                let max_cnt = n * 100 / 85;
                if let Ok(counts) = db.query_node_tree_owner_counts(kind) {
                    let cands: Vec<i32> = counts
                        .into_iter()
                        .filter(|&(cid, cnt)| cid != owner_id && cnt >= min_cnt && cnt <= max_cnt)
                        .map(|(cid, _)| cid)
                        .collect();
                    if !cands.is_empty() && cands.len() <= 1200 {
                        let b_set: HashSet<(i32, i32, &str)> = nodes
                            .iter()
                            .map(|node| (node.id, node.parent_id, node.node_type.as_str()))
                            .collect();
                        let mut b_tokens: Option<(HashSet<String>, HashSet<i64>)> = None;
                        let mut best_score: Option<(usize, usize, usize, usize)> = None;

                        for cid in cands {
                            let Ok(skel) = db.query_node_tree_skeleton(kind, cid) else {
                                continue;
                            };
                            if skel.len() < 10 {
                                continue;
                            }
                            let mut inter = 0usize;
                            for (id, pid, nt) in &skel {
                                if b_set.contains(&(*id, *pid, nt.as_str())) {
                                    inter += 1;
                                }
                            }
                            if inter < 10 {
                                continue;
                            }
                            let union = b_set.len() + skel.len() - inter;
                            if inter * 100 < union * 85 {
                                continue;
                            }
                            let skel_ref: Vec<(i32, i32, &str)> = skel
                                .iter()
                                .map(|(id, pid, nt)| (*id, *pid, nt.as_str()))
                                .collect();
                            if !is_pure_dfs_skeleton(&skel_ref) {
                                continue;
                            }
                            let (b_flows, b_ints) = b_tokens.get_or_insert_with(|| {
                                let mut flows = HashSet::new();
                                let mut int6s = HashSet::new();
                                for node in nodes {
                                    walk_content_tokens(
                                        &node.data,
                                        i64::from(owner_id),
                                        &mut flows,
                                        &mut int6s,
                                    );
                                }
                                (flows, int6s)
                            });
                            let Ok(raw_slices) = db.query_node_tree_data_slices(kind, cid) else {
                                continue;
                            };
                            let mut c_flows = HashSet::new();
                            let mut c_ints = HashSet::new();
                            for raw in &raw_slices {
                                if let Ok(val) = serde_json::from_str::<Value>(raw) {
                                    walk_content_tokens(
                                        &val,
                                        i64::from(cid),
                                        &mut c_flows,
                                        &mut c_ints,
                                    );
                                }
                            }
                            if !b_flows.is_empty() && !c_flows.is_empty() && b_flows.is_disjoint(&c_flows) {
                                continue;
                            }
                            let shared_flows = b_flows.intersection(&c_flows).count();
                            let shared_ints = b_ints.intersection(&c_ints).count();
                            if shared_flows == 0 && shared_ints < 3 {
                                continue;
                            }
                            let score = (inter * 1000 / union, shared_flows, shared_ints, inter);
                            if best_score.is_none_or(|b| score > b)
                                && !tree_has_terminal_causal_inversion(db, kind, cid)
                            {
                                best_score = Some(score);
                                chosen = Some(cid);
                            }
                        }
                    }
                }
            }
            if chosen.is_none()
                && kind == 1
                && let Ok(lp_idx) = db.get_or_build_lp_template_index()
                && !lp_idx.inv.is_empty()
            {
                let b_sig: HashSet<(i32, i32, String, String)> = nodes
                    .iter()
                    .map(|n| {
                        (
                            n.id,
                            n.parent_id,
                            n.node_type.clone(),
                            node_cond_type_str(&n.data).to_string(),
                        )
                    })
                    .collect();
                let mut hit_cnts: HashMap<i32, usize> = HashMap::new();
                for item in &b_sig {
                    if item.1 > 0
                        && let Some(cids) = lp_idx.inv.get(item)
                    {
                        for &cid in cids {
                            if cid != owner_id {
                                *hit_cnts.entry(cid).or_insert(0) += 1;
                            }
                        }
                    }
                }
                let mut best_score: Option<(usize, usize, std::cmp::Reverse<i32>)> = None;
                for (cid, hits) in hit_cnts {
                    if hits < 3 {
                        continue;
                    }
                    let Some(pset) = lp_idx.pure_sets.get(&cid) else {
                        continue;
                    };
                    let inter = b_sig.intersection(pset).count();
                    let union = b_sig.len() + pset.len() - inter;
                    if inter >= 4 && inter * 100 >= union * 70 {
                        let score = (inter * 1000 / union, inter, std::cmp::Reverse(cid));
                        if best_score.is_none_or(|b| score > b)
                            && !tree_has_terminal_causal_inversion(db, kind, cid)
                        {
                            best_score = Some(score);
                            chosen = Some(cid);
                        }
                    }
                }
            }
            db.set_cached_subset_pure_twin(kind, owner_id, chosen);
            chosen
        };
        if let Some(pid) = best_id
            && !tree_has_terminal_causal_inversion(db, kind, pid)
            && let Ok(twin_order) = db.query_node_tree_twin_order(kind, pid)
        {
            if kind == 1 && nodes.len() < 15 {
                is_structural_lp_clone = true;
            }
            order_opt = Some(twin_order);
        }
    }

    let Some(twin_order) = order_opt else {
        return (HashMap::new(), false);
    };
    let node_parents: HashMap<i32, i32> = nodes.iter().map(|n| (n.id, n.parent_id)).collect();
    let mut ranks = HashMap::with_capacity(twin_order.len());
    for (rank, (nid, tpid)) in twin_order.into_iter().enumerate() {
        if node_parents.get(&nid).copied() == Some(tpid) {
            ranks.insert((tpid, nid), rank);
        }
    }
    (ranks, is_structural_lp_clone)
}

fn try_apply_pure_twin_order(
    kind: i32,
    owner_id: i32,
    nodes: &mut [NodeEntry],
    nodes_by_id: &HashMap<i32, usize>,
    db: &AssetsDb,
) -> bool {
    if nodes_by_id.len() != nodes.len() {
        return false;
    }
    let apply_order = |twin_order: &[(i32, i32)], nodes: &mut [NodeEntry]| -> bool {
        if twin_order.len() != nodes.len() {
            return false;
        }
        let mut perm: Vec<usize> = Vec::with_capacity(nodes.len());
        let mut used = vec![false; nodes.len()];
        for &(tid, tpid) in twin_order {
            let Some(&idx) = nodes_by_id.get(&tid) else {
                return false;
            };
            if used[idx] || nodes[idx].parent_id != tpid {
                return false;
            }
            used[idx] = true;
            perm.push(idx);
        }
        let mut perm_nodes: Vec<NodeEntry> = Vec::with_capacity(nodes.len());
        for orig in perm {
            perm_nodes.push(nodes[orig].clone());
        }
        let mut perm_by_id = HashMap::with_capacity(perm_nodes.len());
        let mut perm_children: HashMap<i32, Vec<i32>> = HashMap::new();
        for (i, n) in perm_nodes.iter().enumerate() {
            perm_by_id.entry(n.id).or_insert(i);
            perm_children.entry(n.parent_id).or_default().push(n.id);
        }
        if has_sequence_terminal_causal_inversion(&perm_nodes, &perm_by_id, &perm_children) {
            return false;
        }
        nodes.clone_from_slice(&perm_nodes);
        true
    };

    if let Ok(Some(twin_id)) = db.query_node_tree_pure_twin(kind, owner_id)
        && twin_id != owner_id
        && let Ok(twin_order) = db.query_node_tree_twin_order(kind, twin_id)
        && apply_order(&twin_order, nodes)
    {
        return true;
    }

    for cid in db.query_recall_twin_candidates(kind, owner_id) {
        if cid == owner_id {
            continue;
        }
        let Ok(skel) = db.query_node_tree_skeleton(kind, cid) else {
            continue;
        };
        if skel.len() != nodes.len() {
            continue;
        }
        let skel_ref: Vec<(i32, i32, &str)> = skel
            .iter()
            .map(|(id, pid, nt)| (*id, *pid, nt.as_str()))
            .collect();
        if !is_strict_dfs_skeleton(&skel_ref) {
            continue;
        }
        let twin_order: Vec<(i32, i32)> = skel.into_iter().map(|(id, pid, _)| (id, pid)).collect();
        if apply_order(&twin_order, nodes) {
            return true;
        }
    }
    false
}

/// Reorders `Sequence` and `Select` children into chronological execution order
/// using Pure-DFS twin lookup, `PlotHandBookConfig` chronology, causal dependencies,
/// `Flow.States` progression, spatial continuity, and `TidTip` rank.
pub fn normalize_sequence_child_order(owner_id: i32, nodes: &mut [NodeEntry]) {
    normalize_sequence_child_order_with_kind_and_db(0, owner_id, nodes, None);
}

pub fn normalize_sequence_child_order_with_db(
    owner_id: i32,
    nodes: &mut [NodeEntry],
    db: Option<&AssetsDb>,
) {
    normalize_sequence_child_order_with_kind_and_db(0, owner_id, nodes, db);
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(untagged)]
enum OwnerSequenceOverride {
    /// Map of `parent_id` (decimal string) -> ordered direct child node IDs.
    ByParent(HashMap<String, Vec<i32>>),
    /// Flat ordered list of node IDs for the owner (implied order per `parent_id`).
    FlatOrder(Vec<i32>),
}

#[derive(Debug, Default, serde::Deserialize)]
struct QuestSequenceOverridesFile {
    #[serde(default)]
    quests: HashMap<String, OwnerSequenceOverride>,
    #[serde(default)]
    level_plays: HashMap<String, OwnerSequenceOverride>,
}

type SequenceOverridesCache =
    Option<(PathBuf, Option<SystemTime>, Arc<QuestSequenceOverridesFile>)>;

static SEQUENCE_OVERRIDES_CACHE: OnceLock<Mutex<SequenceOverridesCache>> = OnceLock::new();

fn resolve_sequence_overrides_path(db: Option<&AssetsDb>) -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("SONORO_QUEST_SEQUENCE_OVERRIDES")
        && !p.is_empty()
    {
        return Some(PathBuf::from(p));
    }
    if let Some(dir) = db.and_then(AssetsDb::db_dir) {
        let candidate = dir.join("quest_sequence_overrides.json");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    let fallback =
        Path::new(crate::assets_db::DEFAULT_ASSETS_DB_PATH).with_file_name("quest_sequence_overrides.json");
    if fallback.is_file() {
        Some(fallback)
    } else {
        None
    }
}

fn load_sequence_overrides(db: Option<&AssetsDb>) -> Option<Arc<QuestSequenceOverridesFile>> {
    let path = resolve_sequence_overrides_path(db)?;
    let modified = std::fs::metadata(&path).ok().and_then(|m| m.modified().ok());
    let cache = SEQUENCE_OVERRIDES_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock()
        && let Some((cached_path, cached_mtime, cached_data)) = guard.as_ref()
        && *cached_path == path
        && *cached_mtime == modified
    {
        return Some(Arc::clone(cached_data));
    }

    let raw = std::fs::read_to_string(&path).ok()?;
    let parsed: QuestSequenceOverridesFile = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(err) => {
            eprintln!(
                "[LazyNodeStore] Failed to parse {}: {err}",
                path.display()
            );
            return None;
        }
    };
    let arc = Arc::new(parsed);
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((path, modified, Arc::clone(&arc)));
    }
    Some(arc)
}

fn reorder_parent_children_by_rank(
    nodes: &mut [NodeEntry],
    parent_id: i32,
    rank_map: &HashMap<i32, usize>,
) {
    let mut positions = Vec::new();
    let mut children = Vec::new();
    for (idx, node) in nodes.iter().enumerate() {
        if node.parent_id == parent_id {
            positions.push(idx);
            children.push(node.clone());
        }
    }
    if positions.len() <= 1 {
        return;
    }
    children.sort_by_key(|entry| rank_map.get(&entry.id).copied().unwrap_or(usize::MAX));
    for (write_i, entry) in children.into_iter().enumerate() {
        nodes[positions[write_i]] = entry;
    }
}

const MAIN_QUEST_SEQUENCE_OVERRIDES: &[(i32, i32, &[i32])] = &[
    // 125000120 - 1.1主线_梦境遗尘 (pure twin: 121800000)
    (125000120, 1, &[103, 93, 3]),
    (125000120, 93, &[95, 96, 94, 106, 107]),
    (125000120, 103, &[104, 109, 108]),
    // 125000121 - 1.1主线_远赴乘霄&山间古镇 (pure twin: 121800001)
    (125000121, 1, &[87, 88, 86, 3]),
    (125000121, 86, &[38, 39, 40]),
    (125000121, 87, &[2, 4, 5, 109, 110, 167, 8, 9, 10, 11, 13, 157, 168, 158, 14, 15, 16, 111, 19]),
    (125000121, 88, &[20, 33, 145, 35, 160, 36, 166]),
    (125000121, 118, &[149, 150, 163]),
    (125000121, 166, &[132, 140, 141]),
    // 125000122 - 1.1主线_朝觐之路 (pure twin: 121800003)
    (125000122, 1, &[2, 85, 3]),
    (125000122, 2, &[117, 118, 116, 47, 49, 122, 135, 50, 51]),
    (125000122, 85, &[52, 53, 54, 55, 56, 58, 59, 60, 134, 61, 62]),
    (125000122, 143, &[137, 145]),
    // 125000123 - 1.1主线_时序之主 (pure twin: 121800005)
    (125000123, 1, &[2, 76, 3]),
    (125000123, 2, &[64, 80, 83, 65]),
    (125000123, 76, &[78, 79]),
    // 125000124 - 1.1主线_风消雪霁 (pure twin: 121800006)
    (125000124, 1, &[80, 86, 89, 85]),
    // 133000009 - 乘宵山主线_叩天关 (pure twin: 121800002)
    (133000009, 1, &[149, 42, 43, 89, 144, 94, 95, 126, 103, 90, 108, 92, 45, 141, 148, 150, 101, 3]),
    (133000009, 95, &[104, 96, 145, 97, 117, 105]),
    (133000009, 101, &[112, 147, 98, 100, 102]),
    (133000009, 108, &[109, 110, 146, 111]),
    (133000009, 127, &[128, 133]),
    (133000009, 149, &[118, 119, 120, 121, 135, 41]),
    (133000009, 150, &[93, 99, 143, 142]),
    // 140800000 - 千里卷戎旌 (no twin; verified via entity/state/trial chain)
    (140800000, 1, &[332, 333, 290, 6, 3]),
    (140800000, 261, &[263, 266]),
    (140800000, 262, &[259, 264]),
    (140800000, 291, &[292, 321]),
    (140800000, 294, &[295, 325]),
    (140800000, 332, &[331, 260]),
    (140800000, 333, &[2, 330]),
    // 146000002 - 眠龙庭 (pure twin: 121800004)
    (146000002, 1, &[11, 30, 3]),
    (146000002, 11, &[13, 4, 12]),
    (146000002, 20, &[15, 55, 53, 18, 35, 39, 7]),
    (146000002, 24, &[27, 6]),
    (146000002, 31, &[9, 5, 51, 19, 22, 8]),
    (146000002, 33, &[34, 32, 49]),
    (146000002, 41, &[42, 59]),
    (146000002, 57, &[58, 16]),
    (146000002, 59, &[61, 63]),
    (146000002, 65, &[67, 64]),
    // 880000017 - 第一阶段必要委托 (pure twin: 32750004)
    (880000017, 1, &[46, 3]),
    (880000017, 5, &[2, 16, 19, 36, 11, 6]),
    (880000017, 39, &[40, 41]),
    (880000017, 46, &[35, 5]),
    // 880000021 - 第二阶段必要委托 (pure twin: 32750005)
    (880000021, 1, &[52, 3]),
    (880000021, 31, &[2, 27, 4, 19, 28, 29, 30]),
    (880000021, 39, &[40, 50]),
    (880000021, 46, &[37, 48]),
    (880000021, 52, &[54, 32, 61, 31]),
    (880000021, 55, &[56, 57]),
    (880000021, 61, &[51, 26]),
    // 880000025 - 第三阶段必要委托 (pure twin: 32750006)
    (880000025, 1, &[31, 3]),
    (880000025, 20, &[22, 21]),
    (880000025, 27, &[26, 4, 10, 6, 20, 19]),
    (880000025, 31, &[34, 28, 49, 27]),
    (880000025, 40, &[41, 42]),
    (880000025, 43, &[44, 45]),
    (880000025, 46, &[47, 48]),
    (880000025, 49, &[32, 5]),
    // 880000032 - 第四阶段必要委托 (pure twin: 32750027)
    (880000032, 1, &[39, 3]),
    (880000032, 38, &[8, 9]),
    (880000032, 39, &[40, 61, 12, 63, 38, 21]),
    (880000032, 40, &[47, 44, 45]),
    (880000032, 52, &[53, 54]),
    (880000032, 55, &[56, 57]),
    (880000032, 58, &[59, 60]),
    (880000032, 61, &[20, 11]),
    (880000032, 62, &[25, 24, 26, 27, 22, 46]),
    // Audited remaining edge cases (936000003 PHB inversion, 153750000 & 154000000 awake chains)
    (936000003, 312, &[235, 153, 154]),
    (153750000, 1, &[11, 2, 5, 10, 3]),
    (154000000, 445, &[446, 474, 495, 496, 499, 479, 483, 484, 486]),
];

fn collect_builtin_main_quest_overrides(
    kind: i32,
    owner_id: i32,
    nodes: &mut [NodeEntry],
) -> HashSet<i32> {
    let mut overridden = HashSet::new();
    if kind != 0 {
        return overridden;
    }
    for &(qid, parent_id, child_order) in MAIN_QUEST_SEQUENCE_OVERRIDES {
        if qid != owner_id || child_order.is_empty() {
            continue;
        }
        let rank_map: HashMap<i32, usize> = child_order
            .iter()
            .enumerate()
            .map(|(rank, &cid)| (cid, rank))
            .collect();
        reorder_parent_children_by_rank(nodes, parent_id, &rank_map);
        overridden.insert(parent_id);
    }
    overridden
}

fn collect_owner_sequence_override(
    nodes: &mut [NodeEntry],
    ov: &OwnerSequenceOverride,
) -> HashSet<i32> {
    let mut overridden = HashSet::new();
    match ov {
        OwnerSequenceOverride::ByParent(parent_map) => {
            for (pid_str, child_order) in parent_map {
                let Ok(parent_id) = pid_str.parse::<i32>() else {
                    continue;
                };
                if child_order.is_empty() {
                    continue;
                }
                let mut rank_map = HashMap::with_capacity(child_order.len());
                for (rank, &cid) in child_order.iter().enumerate() {
                    rank_map.entry(cid).or_insert(rank);
                }
                reorder_parent_children_by_rank(nodes, parent_id, &rank_map);
                overridden.insert(parent_id);
            }
        }
        OwnerSequenceOverride::FlatOrder(flat_ids) => {
            if flat_ids.is_empty() {
                return overridden;
            }
            let mut rank_map = HashMap::with_capacity(flat_ids.len());
            for (rank, &nid) in flat_ids.iter().enumerate() {
                rank_map.entry(nid).or_insert(rank);
            }
            let mut parent_ids = Vec::new();
            let mut seen = HashSet::new();
            for node in nodes.iter() {
                if node.parent_id > 0 && seen.insert(node.parent_id) {
                    parent_ids.push(node.parent_id);
                }
            }
            for parent_id in parent_ids {
                reorder_parent_children_by_rank(nodes, parent_id, &rank_map);
                overridden.insert(parent_id);
            }
        }
    }
    overridden
}

fn collect_sequence_overrides(
    kind: i32,
    owner_id: i32,
    nodes: &mut [NodeEntry],
    db: Option<&AssetsDb>,
) -> HashSet<i32> {
    if let Some(file) = load_sequence_overrides(db) {
        let owner_key = owner_id.to_string();
        let map = if kind == 0 {
            &file.quests
        } else {
            &file.level_plays
        };
        if let Some(ov) = map.get(&owner_key) {
            return collect_owner_sequence_override(nodes, ov);
        }
    }
    collect_builtin_main_quest_overrides(kind, owner_id, nodes)
}

pub fn normalize_sequence_child_order_with_kind_and_db(
    kind: i32,
    owner_id: i32,
    nodes: &mut [NodeEntry],
    db: Option<&AssetsDb>,
) {
    if nodes.len() <= 1 {
        return;
    }

    let overridden_parents = collect_sequence_overrides(kind, owner_id, nodes, db);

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

    if overridden_parents.is_empty()
        && is_genuine_pure_dfs_tree(nodes, &nodes_by_id, &children_by_pid, &sub_tids, eff_prefix)
    {
        return;
    }

    if overridden_parents.is_empty()
        && let Some(db) = db
        && try_apply_pure_twin_order(kind, owner_id, nodes, &nodes_by_id, db)
    {
        return;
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
            && !overridden_parents.contains(&pid)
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

    let has_unoverridden_multi_parent = seq_parents.iter().any(|&(pid, _, _)| {
        !overridden_parents.contains(&pid)
            && children_by_pid.get(&pid).is_some_and(|cids| cids.len() > 1)
    });
    if !overridden_parents.is_empty() && !has_unoverridden_multi_parent {
        reflatten_preorder_dfs(nodes);
        return;
    }

    let phb_ranks = if kind == 0 && needs_semantic_order {
        db.map(|d| build_plot_handbook_ranks(nodes, owner_id, d))
            .unwrap_or_default()
    } else {
        HashMap::new()
    };
    let (twin_ranks, is_structural_lp_clone) = if needs_semantic_order {
        db.map(|d| build_subset_twin_ranks(kind, owner_id, nodes, d))
            .unwrap_or_default()
    } else {
        (HashMap::new(), false)
    };
    let mut cache = LookupCache::new(if needs_semantic_order { db } else { None });
    let node_preferred_map = if needs_semantic_order && db.is_some() {
        infer_node_preferred_maps(nodes, &children_by_pid, &mut cache)
    } else {
        HashMap::new()
    };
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
                    let pref = node_preferred_map.get(&n.id).copied();
                    center_opt = cache.level_entity_pos_for_map(eid, pref);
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

    for (parent_id, is_sequence, _) in &seq_parents {
        let parent_id = *parent_id;
        let is_sequence = *is_sequence;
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
        if overridden_parents.contains(&parent_id) {
            let exact_ids: Vec<i32> = nodes
                .iter()
                .filter(|n| n.parent_id == parent_id)
                .map(|n| n.id)
                .collect();
            ordered_children.insert(parent_id, exact_ids);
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
                    let same_q_zero = tmap.iter().find(|&&(h, _)| {
                        (h & 0xFFFF_FFFF) == 0
                            && (dom_hi & 0xFFFF_FFFF) != 0
                            && ((h >> 32) == (dom_hi >> 32)
                                || (h >> 32) == u64::from(owner_id.max(0) as u32))
                    });
                    if let Some(&(_, lo)) = tmap.iter().find(|&&(h, _)| h == dom_hi) {
                        s.primary_tid = Some((0, lo));
                    } else if let Some(&(_, lo)) = tmap.iter().find(|&&(h, _)| h == eff_prefix) {
                        s.primary_tid = Some((0, lo));
                    } else if let Some(&(_, lo)) = same_q_zero {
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
                        &node_preferred_map,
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

            let in_nonhub_dungeon = parent_in_nonhub_dungeon(parent_id, nodes, &nodes_by_id);
            let slot_ids: Vec<i32> = non_term.iter().map(|s| s.entry.id).collect();
            let slot_node_types: Vec<&str> =
                non_term.iter().map(|s| s.entry.node_type.as_str()).collect();
            let mut seed_edges = vec![Vec::new(); n_cnt];
            if !twin_ranks.is_empty() && !is_structural_lp_clone {
                apply_twin_edges(
                    parent_id,
                    non_term.iter().map(|s| s.entry.id),
                    &twin_ranks,
                    &mut seed_edges,
                );
            }
            let mut edges = build_sequence_causal_edges(
                &sems,
                &slot_ids,
                &slot_node_types,
                &phb_ranks,
                sibling_fail_ranges,
                sibling_has_transfer_fail,
                in_nonhub_dungeon,
                is_id_sorted,
                Some(seed_edges),
            );
            if !twin_ranks.is_empty() && is_structural_lp_clone {
                apply_twin_edges(
                    parent_id,
                    non_term.iter().map(|s| s.entry.id),
                    &twin_ranks,
                    &mut edges,
                );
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

                    let u_tagged = non_term[u].primary_tid.is_some();
                    let v_tagged = non_term[v].primary_tid.is_some();
                    let soft_untagged =
                        !(u_tagged && v_tagged) && d_uv < 5000.0 && d_uv + 500.0 < d_vu;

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
                        let (tier, lo) = eff_tid[i].unwrap_or_else(|| {
                            if !hi_cov.is_empty() && non_term[i].entry.node_type == "Condition" {
                                (0, 0)
                            } else {
                                (2, u32::MAX)
                            }
                        });
                        let twin_key = twin_ranks
                            .get(&(parent_id, non_term[i].entry.id))
                            .copied()
                            .unwrap_or(usize::MAX);
                        (dungeon_cont_key, prox_key, tier, lo, twin_key, i)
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

    // Pass 2: Top-down anchored DAG-constrained shortest 3D spatial path refinement (2 sweeps
    // so outer neighbor anchors refine inner sequences, and refined inner endpoints refine outer).
    if needs_semantic_order {
        let mut node_anchors: HashMap<i32, (Option<[f32; 3]>, Option<[f32; 3]>)> = HashMap::new();
        for _sweep in 0..2 {
            subtree_sems.clear();
            node_anchors.clear();
            for &(parent_id, is_sequence, _) in seq_parents.iter().rev() {
                if !is_sequence {
                    continue;
                }
                let mut positions = Vec::new();
                let mut non_term = Vec::new();
                let mut term = Vec::new();
                for (i, node) in nodes.iter().enumerate() {
                    if node.parent_id != parent_id {
                        continue;
                    }
                    positions.push(i);
                    if is_terminal_quest_node(&node.node_type) {
                        term.push(node.clone());
                    } else {
                        non_term.push(node.clone());
                    }
                }
                if non_term.len() < 2 {
                    continue;
                }

                let is_id_sorted = non_term.windows(2).all(|w| w[0].id < w[1].id);
                let mut sems: Vec<SlotSemantics> = non_term
                    .iter()
                    .map(|entry| {
                        sem_vis.clear();
                        get_or_build_subtree_sem(
                            entry.id,
                            &nodes_by_id,
                            nodes,
                            &children_by_pid,
                            &ordered_children,
                            &node_preferred_map,
                            &mut cache,
                            owner_id,
                            &mut local_sems,
                            &mut subtree_sems,
                            &mut sem_vis,
                        )
                    })
                    .collect();

                let (parent_entry, parent_exit) =
                    node_anchors.get(&parent_id).copied().unwrap_or((None, None));
                let sibling_fail_ranges: &[([f32; 3], f32)] = parent_of_node
                    .get(&parent_id)
                    .and_then(|gp| fail_ranges_by_parent.get(gp))
                    .map_or(&[], Vec::as_slice);
                let sibling_has_transfer_fail = parent_of_node
                    .get(&parent_id)
                    .is_some_and(|gp| transfer_fail_parents.contains(gp));
                let in_nonhub_dungeon = parent_in_nonhub_dungeon(parent_id, nodes, &nodes_by_id);
                let slot_ids: Vec<i32> = non_term.iter().map(|c| c.id).collect();
                let slot_node_types: Vec<&str> =
                    non_term.iter().map(|c| c.node_type.as_str()).collect();
                let mut seed_edges = vec![Vec::new(); non_term.len()];
                if !twin_ranks.is_empty() && !is_structural_lp_clone {
                    apply_twin_edges(
                        parent_id,
                        non_term.iter().map(|c| c.id),
                        &twin_ranks,
                        &mut seed_edges,
                    );
                }
                let mut causal_edges = build_sequence_causal_edges(
                    &sems,
                    &slot_ids,
                    &slot_node_types,
                    &phb_ranks,
                    sibling_fail_ranges,
                    sibling_has_transfer_fail,
                    in_nonhub_dungeon,
                    is_id_sorted,
                    Some(seed_edges),
                );
                if !twin_ranks.is_empty() && is_structural_lp_clone {
                    apply_twin_edges(
                        parent_id,
                        non_term.iter().map(|c| c.id),
                        &twin_ranks,
                        &mut causal_edges,
                    );
                }

                let has_phase_boundary = non_term.iter().any(|c| {
                    c.data
                        .get("Condition")
                        .and_then(Value::as_object)
                        .and_then(|co| co.get("Type"))
                        .and_then(Value::as_str)
                        == Some("ReadPhoneMessage")
                        || local_sems.get(&c.id).is_some_and(|ls| {
                            !ls.load_sls.is_empty()
                                || !ls.unload_sls.is_empty()
                                || !ls.load_dls.is_empty()
                                || !ls.unload_dls.is_empty()
                        })
                });

                if !overridden_parents.contains(&parent_id)
                    && !has_phase_boundary
                    && let Some(perm) = optimize_sequence_spatial_path(
                        &sems,
                        &causal_edges,
                        parent_entry,
                        parent_exit,
                    )
                {
                    non_term = perm.iter().map(|&idx| non_term[idx].clone()).collect();
                    sems = perm.into_iter().map(|idx| sems[idx].clone()).collect();
                    let combined_ids: Vec<i32> = non_term
                        .iter()
                        .chain(term.iter())
                        .map(|c| c.id)
                        .collect();
                    ordered_children.insert(parent_id, combined_ids);
                    for (write_i, c) in non_term.iter().chain(term.iter()).enumerate() {
                        let dst = positions[write_i];
                        nodes_by_id.insert(c.id, dst);
                        nodes[dst] = c.clone();
                    }
                }

                // Propagate neighbor entry/exit anchors down into each child & its wrapper nodes.
                let n_cnt = sems.len();
                for i in 0..n_cnt {
                    let mut child_entry = None;
                    let mut crossed = false;
                    for j in (0..i).rev() {
                        if has_cross_map_transition(&sems[j]) {
                            if same_dungeon_scope(&sems[j], &sems[i]) {
                                child_entry = sems[j].finish_tp_positions.last().copied();
                            }
                            crossed = true;
                            break;
                        }
                        if same_dungeon_scope(&sems[j], &sems[i])
                            && let Some(p) = slot_exit_pos(&sems[j])
                        {
                            child_entry = Some(p);
                            break;
                        }
                    }
                    if child_entry.is_none() && !crossed {
                        child_entry = parent_entry;
                    }

                    let mut child_exit = None;
                    if !has_cross_map_transition(&sems[i]) {
                        let mut exit_crossed = false;
                        for k in (i + 1)..n_cnt {
                            if has_cross_map_transition(&sems[k]) {
                                if same_dungeon_scope(&sems[k], &sems[i]) {
                                    child_exit = slot_entry_pos(&sems[k]);
                                }
                                exit_crossed = true;
                                break;
                            }
                            if same_dungeon_scope(&sems[k], &sems[i])
                                && let Some(p) = slot_entry_pos(&sems[k])
                            {
                                child_exit = Some(p);
                                break;
                            }
                        }
                        if child_exit.is_none() && !exit_crossed {
                            child_exit = parent_exit;
                        }
                    }

                    propagate_anchor_into_wrappers(
                        non_term[i].id,
                        child_entry,
                        child_exit,
                        &nodes_by_id,
                        nodes,
                        &children_by_pid,
                        &mut node_anchors,
                    );
                }
            }
        }
    }

    reflatten_preorder_dfs(nodes);
}

/// Re-flattens `nodes` in pre-order DFS so flat array positions match execution order
/// (required for `SaveConfig` rollback checkpoints using flat sequence positions).
fn reflatten_preorder_dfs(nodes: &mut [NodeEntry]) {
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
        let db_path = &crate::assets_db::test_assets_db_path();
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
        let db_path = &crate::assets_db::test_assets_db_path();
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
            assert_eq!(children_ids(&nodes, 44), vec![143, 51, 520], "{oid}:44");
            assert_eq!(children_ids(&nodes, 144), vec![213, 424, 46, 425], "{oid}:144");
            assert_eq!(children_ids(&nodes, 394), vec![66, 280, 401, 437, 142], "{oid}:394");
            assert_eq!(children_ids(&nodes, 329), vec![330, 331, 332, 72], "{oid}:329");
            assert_eq!(children_ids(&nodes, 489), vec![283, 284, 96], "{oid}:489");
            assert_eq!(children_ids(&nodes, 382), vec![545, 314, 550], "{oid}:382");
            assert_eq!(children_ids(&nodes, 306), vec![422, 309], "{oid}:306");
            assert_eq!(children_ids(&nodes, 497), vec![315, 286, 287, 288], "{oid}:497");
            assert_eq!(children_ids(&nodes, 97), vec![98, 647, 463, 99, 100, 107, 380], "{oid}:97");
        }
        assert_eq!(
            children_ids(&lps.get_owner_nodes(106000077).unwrap(), 59),
            vec![72, 60, 74, 61],
            "106000077:59"
        );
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
        // PlotHandBookConfig places ReachArea (124) before PlayFlow 8:1 (115) and LeaveDungeon (116).
        assert_eq!(
            children_ids(&quests.get_owner_nodes(119000000).unwrap(), 113),
            vec![124, 115, 116]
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
        // PlotHandBookConfig steps 0..10 (27: rooftop -> TeleportDungeon 8), 11..25 (11: icefield ->
        // TeleportDungeon 906), and 26..30 (17: return to academy + DestroyEntity 114750014).
        check_before(&quests, 114000032, 1, 27, 11);
        check_before(&quests, 114000032, 1, 11, 17);

        // Hardcoded 12 Type 1 Main Quests (without PlotHandBookConfig) exact sequence ordering.
        for &(qid, pid, expected) in MAIN_QUEST_SEQUENCE_OVERRIDES {
            let nodes = quests.get_owner_nodes(qid).unwrap();
            assert_eq!(
                children_ids(&nodes, pid),
                expected,
                "hardcoded Type 1 main quest override mismatch for {qid}:{pid}"
            );
        }
        // PlotHandBookConfig steps 26..30 place ReachArea (21) before PlayFlow 57 (37).
        assert_eq!(
            children_ids(&quests.get_owner_nodes(114000032).unwrap(), 17),
            vec![18, 59, 20, 21, 37]
        );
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
        check_before(&lps, 109000062, 31, 205, 491);
        check_before(&lps, 109000062, 31, 491, 218);
        check_before(&lps, 109000062, 31, 218, 523);
        check_before(&lps, 109000062, 31, 523, 217);
        check_before(&lps, 109000062, 31, 217, 143);
        check_before(&lps, 109000062, 31, 143, 207);
        check_before(&lps, 109000062, 31, 218, 522);
        check_before(&lps, 109000062, 511, 509, 506);
        check_before(&lps, 109000062, 511, 506, 510);
        check_before(&lps, 109000062, 511, 504, 510);
        check_before(&lps, 109000062, 134, 512, 2);
        check_before(&lps, 109000062, 134, 512, 524);
        check_before(&lps, 109000062, 134, 524, 568);
        check_before(&lps, 109000062, 134, 568, 513);
        check_before(&lps, 109000062, 210, 507, 87);
        check_before(&lps, 109000062, 210, 87, 508);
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
        let le683_idx = db
            .query_level_entity_index_rows()
            .unwrap()
            .into_iter()
            .find(|r| r.entity_id == 683000054 && r.map_id == 911)
            .expect("683000054 on map 911 must exist in level_entities")
            .idx;
        let le683 = db
            .get_level_entity_by_idx(le683_idx)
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

        // P4b: FinishActions SelfVar reset-to-falsy goes AFTER positive writer & CompareVar consumer,
        // while EnterActions init-reset (or SelfVar falsy read by a sibling CompareVar) does NOT trigger P4b.
        let p4b_reset = build_and_normalize(
            999_001_003,
            &[
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                r#"{"Type":"ChildQuest","Id":10,"ParentNodeId":1,"Condition":{"Type":"CompareVar","Conditions":[{"Var1":{"Source":"Self","Name":"Step"},"Compare":"Eq","Var2":{"Source":"Constant","Value":1}}]},"FinishActions":[{"Name":"SetVar","Params":{"VarLeft":{"Source":"Self","Name":"Step"},"VarRight":{"Source":"Constant","Value":0}}}]}"#,
                r#"{"Type":"Action","Id":20,"ParentNodeId":1,"Actions":[{"Name":"SetVar","Params":{"VarLeft":{"Source":"Self","Name":"Step"},"VarRight":{"Source":"Constant","Value":1}}}]}"#,
            ],
        );
        assert_eq!(children_ids(&p4b_reset, 1), vec![20, 10]);

        let p4b_enter_skip = build_and_normalize(
            999_001_004,
            &[
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                r#"{"Type":"ChildQuest","Id":10,"ParentNodeId":1,"EnterActions":[{"Name":"SetVar","Params":{"VarLeft":{"Source":"Self","Name":"MiGong"},"VarRight":{"Source":"Constant","Value":0}}}]}"#,
                r#"{"Type":"Action","Id":20,"ParentNodeId":1,"Actions":[{"Name":"SetVar","Params":{"VarLeft":{"Source":"Self","Name":"MiGong"},"VarRight":{"Source":"Constant","Value":1}}}]}"#,
            ],
        );
        // Raw JSON order [10, 20] preserved since EnterActions reset isn't FinishActions reset.
        assert_eq!(children_ids(&p4b_enter_skip, 1), vec![10, 20]);

        let p4b_falsy_consumer_skip = build_and_normalize(
            999_001_005,
            &[
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                r#"{"Type":"ChildQuest","Id":10,"ParentNodeId":1,"FinishActions":[{"Name":"SetVar","Params":{"VarLeft":{"Source":"Self","Name":"Gate"},"VarRight":{"Source":"Constant","Value":0}}}]}"#,
                r#"{"Type":"ChildQuest","Id":20,"ParentNodeId":1,"Condition":{"Type":"CompareVar","Conditions":[{"Var1":{"Source":"Self","Name":"Gate"},"Compare":"Eq","Var2":{"Source":"Constant","Value":0}}]},"FinishActions":[{"Name":"SetVar","Params":{"VarLeft":{"Source":"Self","Name":"Gate"},"VarRight":{"Source":"Constant","Value":1}}}]}"#,
            ],
        );
        // Sibling 20 reads Gate==0, so P4b does not fire; raw [10, 20] preserved (note 10 writes 0 -> 20 reads 0).
        assert_eq!(children_ids(&p4b_falsy_consumer_skip, 1), vec![10, 20]);

        // Held-Karp spatial TSP optimization:
        // Raw zigzags: entry(0,0) -> (10000,0) -> (500,0) -> (9000,0) -> (1000,0) -> exit(11000,0)
        // Optimal monotonic tour saves >20% and >25m.
        let held_karp_reorders = build_and_normalize(
            999_001_006,
            &[
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                r#"{"Type":"ChildQuest","Id":10,"ParentNodeId":1,"TidTip":"Quest_999001006_ChildQuestTip_999_1","Condition":{"Type":"ReachArea","Pos":{"X":0.0,"Y":0.0,"Z":0.0}},"FinishActions":[{"Name":"AwakeEntity","Params":{"EntityIds":[9001]}}]}"#,
                r#"{"Type":"Sequence","Id":20,"ParentNodeId":1,"FinishActions":[{"Name":"DestroyEntity","Params":{"EntityIds":[9001]}},{"Name":"AwakeEntity","Params":{"EntityIds":[9002]}}]}"#,
                r#"{"Type":"ChildQuest","Id":21,"ParentNodeId":20,"TidTip":"Quest_999001006_ChildQuestTip_999_2","Condition":{"Type":"ReachArea","Pos":{"X":10000.0,"Y":0.0,"Z":0.0}}}"#,
                r#"{"Type":"ChildQuest","Id":22,"ParentNodeId":20,"TidTip":"Quest_999001006_ChildQuestTip_999_2","Condition":{"Type":"ReachArea","Pos":{"X":500.0,"Y":0.0,"Z":0.0}}}"#,
                r#"{"Type":"ChildQuest","Id":23,"ParentNodeId":20,"TidTip":"Quest_999001006_ChildQuestTip_999_2","Condition":{"Type":"ReachArea","Pos":{"X":9000.0,"Y":0.0,"Z":0.0}}}"#,
                r#"{"Type":"ChildQuest","Id":24,"ParentNodeId":20,"TidTip":"Quest_999001006_ChildQuestTip_999_2","Condition":{"Type":"ReachArea","Pos":{"X":1000.0,"Y":0.0,"Z":0.0}}}"#,
                r#"{"Type":"ChildQuest","Id":30,"ParentNodeId":1,"TidTip":"Quest_999001006_ChildQuestTip_999_3","Condition":{"Type":"ReachArea","Pos":{"X":11000.0,"Y":0.0,"Z":0.0}},"FinishActions":[{"Name":"DestroyEntity","Params":{"EntityIds":[9002]}}]}"#,
            ],
        );
        assert_eq!(children_ids(&held_karp_reorders, 20), vec![22, 24, 23, 21]);

        // Below 25m / 20% gate: raw zigzag over small distances (<= 2000cm) preserves raw order.
        let held_karp_below_gate = build_and_normalize(
            999_001_007,
            &[
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                r#"{"Type":"ChildQuest","Id":10,"ParentNodeId":1,"Condition":{"Type":"ReachArea","Pos":{"X":0.0,"Y":0.0,"Z":0.0}}}"#,
                r#"{"Type":"Sequence","Id":20,"ParentNodeId":1}"#,
                r#"{"Type":"ChildQuest","Id":21,"ParentNodeId":20,"Condition":{"Type":"ReachArea","Pos":{"X":500.0,"Y":0.0,"Z":0.0}}}"#,
                r#"{"Type":"ChildQuest","Id":22,"ParentNodeId":20,"Condition":{"Type":"ReachArea","Pos":{"X":100.0,"Y":0.0,"Z":0.0}}}"#,
                r#"{"Type":"ChildQuest","Id":23,"ParentNodeId":20,"Condition":{"Type":"ReachArea","Pos":{"X":400.0,"Y":0.0,"Z":0.0}}}"#,
                r#"{"Type":"ChildQuest","Id":30,"ParentNodeId":1,"Condition":{"Type":"ReachArea","Pos":{"X":600.0,"Y":0.0,"Z":0.0}}}"#,
            ],
        );
        assert_eq!(children_ids(&held_karp_below_gate, 20), vec![21, 22, 23]);

        // 2) Real non-main quests across Types 2, 3, 4, 7, 9, 10, 11, 16, 17 and LevelPlays:
        let db_path = &crate::assets_db::test_assets_db_path();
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

    #[test]
    fn normalize_sequence_child_order_universal_rules_and_pure_dfs_preservation() {
        // 1) Genuine pure-DFS preservation vs ID-sorted recovery:
        // Pure-DFS tree has a Sequence terminal at end and a non-ID-sorted multi-child parent.
        let pure_dfs = build_and_normalize(
            999_002_001,
            &[
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                r#"{"Type":"ChildQuest","Id":2,"ParentNodeId":1,"TidTip":"Quest_999002001_ChildQuestTip_999_1"}"#,
                r#"{"Type":"ParallelSelect","Id":9,"ParentNodeId":1}"#,
                r#"{"Type":"Sequence","Id":20,"ParentNodeId":9}"#,
                r#"{"Type":"ChildQuest","Id":15,"ParentNodeId":9}"#,
                r#"{"Type":"Action","Id":4,"ParentNodeId":1}"#,
                r#"{"Type":"ChildQuest","Id":5,"ParentNodeId":1,"TidTip":"Quest_999002001_ChildQuestTip_999_2"}"#,
                r#"{"Type":"QuestSucceed","Id":3,"ParentNodeId":1}"#,
            ],
        );
        // Must remain untouched in authored chronological pure-DFS order [2, 9, 4, 5, 3].
        assert_eq!(children_ids(&pure_dfs, 1), vec![2, 9, 4, 5, 3]);

        // 2) Overworld TeleportDungeon(8) is NOT treated as dungeon exit when no non-hub dungeon exists,
        // while inside a non-hub DungeonId ancestor it still moves to the end.
        let overworld_tp8 = build_and_normalize(
            999_002_002,
            &[
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                r#"{"Type":"ChildQuest","Id":10,"ParentNodeId":1,"TidTip":"Quest_999002002_ChildQuestTip_999_50","FinishActions":[{"Name":"TeleportDungeon","Params":{"DungeonId":8}}]}"#,
                r#"{"Type":"ChildQuest","Id":20,"ParentNodeId":1,"TidTip":"Quest_999002002_ChildQuestTip_999_10"}"#,
            ],
        );
        // Without a non-hub dungeon context, TidTip 10 < 50 wins cleanly.
        assert_eq!(children_ids(&overworld_tp8, 1), vec![20, 10]);

        let dungeon_ancestor_tp8 = build_and_normalize(
            999_002_003,
            &[
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0,"DungeonId":904}"#,
                r#"{"Type":"Sequence","Id":2,"ParentNodeId":1}"#,
                r#"{"Type":"ChildQuest","Id":10,"ParentNodeId":2,"TidTip":"Quest_999002003_ChildQuestTip_999_1","FinishActions":[{"Name":"TeleportDungeon","Params":{"DungeonId":8}}]}"#,
                r#"{"Type":"ChildQuest","Id":20,"ParentNodeId":2,"TidTip":"Quest_999002003_ChildQuestTip_999_50"}"#,
            ],
        );
        assert_eq!(children_ids(&dungeon_ancestor_tp8, 2), vec![20, 10]);

        // 3) Multi-wave Buff total-count guard: if buff is reused/swapped by a 3rd node, do NOT
        // let Wave 2's AddBuff pull Wave 2 ahead of Wave 1's RemoveBuff.
        let multi_buff = build_and_normalize(
            999_002_004,
            &[
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                r#"{"Type":"ChildQuest","Id":83,"ParentNodeId":1,"TidTip":"Quest_999002004_ChildQuestTip_999_10","FinishActions":[{"Name":"RemoveBuffFromPlayer","Params":{"BuffIds":[640016]}}]}"#,
                r#"{"Type":"ChildQuest","Id":456,"ParentNodeId":1,"TidTip":"Quest_999002004_ChildQuestTip_999_50","EnterActions":[{"Name":"AddBuffToPlayer","Params":{"BuffIds":[640016]}}]}"#,
                r#"{"Type":"ChildQuest","Id":484,"ParentNodeId":1,"TidTip":"Quest_999002004_ChildQuestTip_999_90","FinishActions":[{"Name":"RemoveBuffFromPlayer","Params":{"BuffIds":[640016]}},{"Name":"AddBuffToPlayer","Params":{"BuffIds":[640016]}}]}"#,
            ],
        );
        assert_eq!(children_ids(&multi_buff, 1), vec![83, 456, 484]);

        // 4) CheckChildQuestFinished (Eq/Ne) + Condition wait-gate priority + RandomVar->CompareVar:
        let cond_wait_tagged = build_and_normalize(
            999_002_005,
            &[
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                r#"{"Type":"Condition","Id":11,"ParentNodeId":1,"Condition":{"Type":0,"Conditions":[{"Type":"CheckChildQuestFinished","QuestId":999002005,"ChildQuestId":99,"Compare":"Eq"}]}}"#,
                r#"{"Type":"ChildQuest","Id":72,"ParentNodeId":1,"TidTip":"Quest_999002005_ChildQuestTip_999_1"}"#,
                r#"{"Type":"ChildQuest","Id":75,"ParentNodeId":1,"TidTip":"Quest_999002005_ChildQuestTip_999_5","FinishActions":[{"Name":"PlayFlow","Params":{}}]}"#,
                r#"{"Type":"Condition","Id":76,"ParentNodeId":1,"Condition":{"Type":0,"Conditions":[{"Type":"CheckChildQuestFinished","QuestId":999002005,"ChildQuestId":72,"Compare":"Eq"}]}}"#,
            ],
        );
        let ord5 = children_ids(&cond_wait_tagged, 1);
        let pos5 = |id: i32| ord5.iter().position(|&x| x == id).unwrap();
        // External Condition gate 11 runs before tagged 72; sibling-dependent Condition 76 waits for 72.
        assert!(pos5(11) < pos5(72), "Condition gate 11 before 72: {ord5:?}");
        assert!(pos5(72) < pos5(76), "72 before CheckChildQuestFinished(72) gate 76: {ord5:?}");

        let random_var_gate = build_and_normalize(
            999_002_006,
            &[
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                r#"{"Type":"Action","Id":4,"ParentNodeId":1,"Actions":[{"Name":"RandomVar","Params":{"Result":{"Source":"Self","Name":"Dice"}}}]}"#,
                r#"{"Type":"Action","Id":10,"ParentNodeId":1,"Actions":[{"Name":"SetVar","Params":{"VarLeft":{"Source":"Self","Name":"Talk"},"VarRight":{"Source":"Constant","Value":0}}}]}"#,
                r#"{"Type":"Condition","Id":11,"ParentNodeId":1,"Condition":{"Type":0,"Conditions":[{"Type":"CompareVar","Var1":{"Source":"Self","Name":"Dice"},"Compare":"Ne","Var2":{"Source":"Constant","Value":0}}]}}"#,
            ],
        );
        let ord6 = children_ids(&random_var_gate, 1);
        assert!(
            ord6.iter().position(|&x| x == 4) < ord6.iter().position(|&x| x == 11),
            "RandomVar 4 must precede CompareVar Condition 11: {ord6:?}"
        );

        // 5) New generic parsers: MonsterCreator, GetItem->HandInItems/DestroyQuestItem,
        // GuideTrigger->Guide, AddFlowInteractOption->RemoveFlowInteractOption, PromptQuestChapterUI(1).
        let parsers = build_and_normalize(
            999_002_007,
            &[
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                r#"{"Type":"ChildQuest","Id":10,"ParentNodeId":1,"Condition":{"Type":"MonsterCreator","MonsterCreatorEntityIds":[8001]}}"#,
                r#"{"Type":"Action","Id":11,"ParentNodeId":1,"Actions":[{"Name":"AwakeEntity","Params":{"EntityIds":[8001]}}]}"#,
                r#"{"Type":"ChildQuest","Id":20,"ParentNodeId":1,"Condition":{"Type":"HandInItems","HandInItems":{"Items":[{"ItemIds":[3001]}]}}}"#,
                r#"{"Type":"ChildQuest","Id":21,"ParentNodeId":1,"FinishActions":[{"Name":"DestroyQuestItem","Params":{"ItemId":3001}}]}"#,
                r#"{"Type":"ChildQuest","Id":22,"ParentNodeId":1,"FinishActions":[{"Name":"GetItem","Params":{"Items":[{"ItemId":3001}]}}]}"#,
                r#"{"Type":"ChildQuest","Id":30,"ParentNodeId":1,"Condition":{"Type":"Guide","GuideGroupId":5001}}"#,
                r#"{"Type":"Action","Id":31,"ParentNodeId":1,"Actions":[{"Name":"GuideTrigger","Params":{"GuideId":5001}}]}"#,
                r#"{"Type":"ChildQuest","Id":40,"ParentNodeId":1,"FinishActions":[{"Name":"RemoveFlowInteractOption","Params":{"EntityId":7001}}]}"#,
                r#"{"Type":"Action","Id":41,"ParentNodeId":1,"Actions":[{"Name":"AddFlowInteractOption","Params":{"EntityId":7001}}]}"#,
                r#"{"Type":"ChildQuest","Id":50,"ParentNodeId":1,"TidTip":"Quest_999002007_ChildQuestTip_999_1","EnterActions":[{"Name":"PromptQuestChapterUI","Params":{"ChapterState":1}}]}"#,
                r#"{"Type":"ChildQuest","Id":51,"ParentNodeId":1,"TidTip":"Quest_999002007_ChildQuestTip_999_90"}"#,
            ],
        );
        let ord7 = children_ids(&parsers, 1);
        let p7 = |id: i32| ord7.iter().position(|&x| x == id).unwrap();
        assert!(p7(11) < p7(10), "AwakeEntity -> MonsterCreator: {ord7:?}");
        assert!(p7(22) < p7(20), "GetItem -> HandInItems: {ord7:?}");
        assert!(p7(22) < p7(21), "GetItem -> DestroyQuestItem: {ord7:?}");
        assert!(p7(31) < p7(30), "GuideTrigger -> Guide: {ord7:?}");
        assert!(p7(41) < p7(40), "AddFlowInteractOption -> RemoveFlowInteractOption: {ord7:?}");
        assert!(p7(51) < p7(50), "PromptQuestChapterUI(ChapterState=1) at end: {ord7:?}");

        // 6) Pass 2 Held-Karp projection keeps non-positioned siblings anchored relative to Pass 1.
        let projected = build_and_normalize(
            999_002_008,
            &[
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                r#"{"Type":"ChildQuest","Id":10,"ParentNodeId":1,"TidTip":"Quest_999002008_ChildQuestTip_999_1","Condition":{"Type":"ReachArea","Pos":{"X":0.0,"Y":0.0,"Z":0.0}},"FinishActions":[{"Name":"AwakeEntity","Params":{"EntityIds":[9101]}}]}"#,
                r#"{"Type":"Sequence","Id":20,"ParentNodeId":1,"FinishActions":[{"Name":"DestroyEntity","Params":{"EntityIds":[9101]}},{"Name":"AwakeEntity","Params":{"EntityIds":[9102]}}]}"#,
                r#"{"Type":"ChildQuest","Id":21,"ParentNodeId":20,"TidTip":"Quest_999002008_ChildQuestTip_999_2","Condition":{"Type":"PlayFlow","Flow":{"FlowListName":"F","FlowId":1,"StateId":1}}}"#,
                r#"{"Type":"ChildQuest","Id":22,"ParentNodeId":20,"TidTip":"Quest_999002008_ChildQuestTip_999_3","Condition":{"Type":"ReachArea","Pos":{"X":10000.0,"Y":0.0,"Z":0.0}}}"#,
                r#"{"Type":"ChildQuest","Id":23,"ParentNodeId":20,"TidTip":"Quest_999002008_ChildQuestTip_999_4","Condition":{"Type":"ReachArea","Pos":{"X":500.0,"Y":0.0,"Z":0.0}}}"#,
                r#"{"Type":"ChildQuest","Id":24,"ParentNodeId":20,"TidTip":"Quest_999002008_ChildQuestTip_999_5","Condition":{"Type":"ReachArea","Pos":{"X":9000.0,"Y":0.0,"Z":0.0}}}"#,
                r#"{"Type":"ChildQuest","Id":25,"ParentNodeId":20,"TidTip":"Quest_999002008_ChildQuestTip_999_6","Condition":{"Type":"ReachArea","Pos":{"X":1000.0,"Y":0.0,"Z":0.0}}}"#,
                r#"{"Type":"ChildQuest","Id":30,"ParentNodeId":1,"TidTip":"Quest_999002008_ChildQuestTip_999_7","Condition":{"Type":"ReachArea","Pos":{"X":11000.0,"Y":0.0,"Z":0.0}},"FinishActions":[{"Name":"DestroyEntity","Params":{"EntityIds":[9102]}}]}"#,
            ],
        );
        // Non-positioned node 21 stays at index 0 while positioned nodes [22..25] reorder [23, 25, 24, 22].
        assert_eq!(children_ids(&projected, 20), vec![21, 23, 25, 24, 22]);

        // 7) Real assets.db multi-quest-type & LevelPlay regression assertions:
        let db_path = &crate::assets_db::test_assets_db_path();
        if !db_path.exists() {
            return;
        }
        let db = AssetsDb::open(db_path).unwrap();
        let quests = LazyNodeStore::with_db(Arc::clone(&db), 0, "");
        let lps = LazyNodeStore::with_db(Arc::clone(&db), 1, "");

        // Pure-DFS preservation: 251700000 (Ch2 Act IV replay), Type 2 Side Quests, Type 15/11, LevelPlays:
        let n251 = quests.get_owner_nodes(251700000).unwrap();
        assert_eq!(children_ids(&n251, 13), vec![12, 319, 614, 20, 22]);
        assert_eq!(children_ids(&n251, 603), vec![83, 456, 84, 85, 484, 519]);
        assert_eq!(children_ids(&n251, 607), vec![608, 325]);
        assert_eq!(children_ids(&n251, 619), vec![420, 656, 655]);
        assert_eq!(children_ids(&n251, 5), vec![658, 241, 16, 494, 242, 499, 114, 120]);
        assert_eq!(children_ids(&n251, 7), vec![133, 559, 670, 556]);
        assert_eq!(
            children_ids(&quests.get_owner_nodes(152900001).unwrap(), 1),
            vec![2, 4, 5, 6, 7, 8, 9, 16, 17, 3]
        );
        assert_eq!(
            children_ids(&quests.get_owner_nodes(159900009).unwrap(), 1),
            vec![2, 4, 5, 7, 3]
        );
        assert_eq!(
            children_ids(&quests.get_owner_nodes(32750019).unwrap(), 1),
            vec![2, 8, 4, 26, 18, 21]
        );
        assert_eq!(
            children_ids(&lps.get_owner_nodes(2000000).unwrap(), 6),
            vec![9, 10, 14]
        );
        assert_eq!(
            children_ids(&lps.get_owner_nodes(6700000).unwrap(), 1),
            vec![12, 4, 11, 10, 3]
        );

        // Ch2 Act IV (145000005) recovers exact GT order via its Pure-DFS Replay twin (251700000).
        let n145 = quests.get_owner_nodes(145000005).unwrap();
        let s13 = children_ids(&n145, 13);
        let p13 = |id: i32| s13.iter().position(|&x| x == id).unwrap();
        assert!(p13(614) < p13(20) && p13(20) < p13(22), "145000005:13 Flow order: {s13:?}");
        assert_eq!(children_ids(&n145, 603), vec![83, 456, 84, 85, 484, 519]);
        assert_eq!(children_ids(&n145, 607), vec![608, 325]);

        // Type 11 World Quest 880700000 Condition wait-gates + Type 1 880000025:40:
        let n880 = quests.get_owner_nodes(880700000).unwrap();
        assert_eq!(children_ids(&n880, 10), vec![11, 72]);
        assert_eq!(children_ids(&n880, 14), vec![15, 74]);
        assert_eq!(children_ids(&n880, 64), vec![65, 66]);
        assert_eq!(children_ids(&n880, 110), vec![111, 112]);
        assert_eq!(children_ids(&quests.get_owner_nodes(880000025).unwrap(), 40), vec![41, 42]);

        // 145000004 _0_<lo> TidTip ordering:
        let n144 = quests.get_owner_nodes(145000004).unwrap();
        assert_eq!(children_ids(&n144, 366), vec![7, 579]);
        assert_eq!(children_ids(&n144, 437), vec![31, 562]);
    }

    #[test]
    fn normalize_sequence_child_order_sqlite_twin_and_plot_handbook() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::SeqCst);

        // 1) Legacy/minimal SQLite DB without node_tree_twins / plot_handbook_steps falls back gracefully.
        let legacy_path = std::env::temp_dir().join(format!(
            "sonoro_node_order_legacy_{}_{unique}.db",
            std::process::id()
        ));
        {
            let _ = std::fs::remove_file(&legacy_path);
            let conn = rusqlite::Connection::open(&legacy_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE node_trees (kind INTEGER NOT NULL, owner_id INTEGER NOT NULL, seq INTEGER NOT NULL, data TEXT NOT NULL, PRIMARY KEY (kind, owner_id, seq));",
            )
            .unwrap();
            for (seq, json) in [
                (0, r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#),
                (1, r#"{"Type":"ChildQuest","Id":10,"ParentNodeId":1,"TidTip":"Quest_100_ChildQuestTip_1_20"}"#),
                (2, r#"{"Type":"ChildQuest","Id":20,"ParentNodeId":1,"TidTip":"Quest_100_ChildQuestTip_1_10"}"#),
            ] {
                conn.execute(
                    "INSERT INTO node_trees VALUES (0, 100, ?1, ?2)",
                    rusqlite::params![seq, json],
                )
                .unwrap();
            }
        }
        let legacy_db = AssetsDb::open(&legacy_path).unwrap();
        assert_eq!(legacy_db.query_node_tree_pure_twin(0, 100).unwrap(), None);
        assert!(legacy_db.query_plot_handbook_steps(100).unwrap().is_empty());
        let legacy_store = LazyNodeStore::with_db(legacy_db, 0, "");
        assert_eq!(children_ids(&legacy_store.get_owner_nodes(100).unwrap(), 1), vec![20, 10]);
        let _ = std::fs::remove_file(&legacy_path);

        // 2) Full v3-style DB testing Pure-DFS Twin Matching, mismatch rejection, and PlotHandBookConfig
        //    (including overcoming swapped TidTip, preserving causal edges, and Held-Karp Pass 2 guard).
        let db_path = std::env::temp_dir().join(format!(
            "sonoro_node_order_v3_{}_{unique}.db",
            std::process::id()
        ));
        {
            let _ = std::fs::remove_file(&db_path);
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "
                CREATE TABLE node_trees (kind INTEGER NOT NULL, owner_id INTEGER NOT NULL, seq INTEGER NOT NULL, data TEXT NOT NULL, PRIMARY KEY (kind, owner_id, seq));
                CREATE TABLE node_tree_twins (kind INTEGER NOT NULL, broken_owner_id INTEGER NOT NULL, pure_owner_id INTEGER NOT NULL, PRIMARY KEY (kind, broken_owner_id));
                CREATE TABLE plot_handbook_steps (quest_id INTEGER NOT NULL, step_idx INTEGER NOT NULL, tid_tip TEXT NOT NULL, flow_list TEXT NOT NULL, flow_id INTEGER NOT NULL, state_id INTEGER NOT NULL, PRIMARY KEY (quest_id, step_idx));
                ",
            )
            .unwrap();

            // Owner 201 (broken) <-> Owner 202 (pure twin with non-trivial order [30, 10, 20, 99])
            for (oid, rows) in [
                (
                    201,
                    [
                        r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                        r#"{"Type":"ChildQuest","Id":10,"ParentNodeId":1}"#,
                        r#"{"Type":"ChildQuest","Id":20,"ParentNodeId":1}"#,
                        r#"{"Type":"ChildQuest","Id":30,"ParentNodeId":1}"#,
                        r#"{"Type":"QuestSucceed","Id":99,"ParentNodeId":1}"#,
                    ],
                ),
                (
                    202,
                    [
                        r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                        r#"{"Type":"ChildQuest","Id":30,"ParentNodeId":1}"#,
                        r#"{"Type":"ChildQuest","Id":10,"ParentNodeId":1}"#,
                        r#"{"Type":"ChildQuest","Id":20,"ParentNodeId":1}"#,
                        r#"{"Type":"QuestSucceed","Id":99,"ParentNodeId":1}"#,
                    ],
                ),
            ] {
                for (seq, j) in rows.into_iter().enumerate() {
                    conn.execute(
                        "INSERT INTO node_trees VALUES (0, ?1, ?2, ?3)",
                        rusqlite::params![oid, seq as i32, j],
                    )
                    .unwrap();
                }
            }
            conn.execute("INSERT INTO node_tree_twins VALUES (0, 201, 202)", [])
                .unwrap();

            // Owner 203 has mismatched parent on node 20 vs twin 202 -> bijection MUST reject twin override.
            for (seq, j) in [
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                r#"{"Type":"ChildQuest","Id":10,"ParentNodeId":1,"TidTip":"Quest_203_ChildQuestTip_2_20"}"#,
                r#"{"Type":"ChildQuest","Id":20,"ParentNodeId":10,"TidTip":"Quest_203_ChildQuestTip_2_10"}"#,
                r#"{"Type":"ChildQuest","Id":30,"ParentNodeId":1,"TidTip":"Quest_203_ChildQuestTip_2_5"}"#,
                r#"{"Type":"QuestSucceed","Id":99,"ParentNodeId":1}"#,
            ]
            .into_iter()
            .enumerate()
            {
                conn.execute(
                    "INSERT INTO node_trees VALUES (0, 203, ?1, ?2)",
                    rusqlite::params![seq as i32, j],
                )
                .unwrap();
            }
            conn.execute("INSERT INTO node_tree_twins VALUES (0, 203, 202)", [])
                .unwrap();

            // Owner 301 (no twin): PlotHandBookConfig test:
            // - Swapped TidTip: node 10 has TidTip 90, node 20 has TidTip 10, yet PlotHandBook says 10 then 20
            //   while giving spatial zigzag (0->10000->500->9000->1000->11000) so Held-Karp Pass 2 MUST NOT reorder!
            // - Official PlotHandBookConfig (P_PHB prio 0) takes top precedence over heuristic AwakeEntity(888)->DoInteract(888)
            //   when a real quest reuses or splits entities across acts (so node 30 step 0 precedes node 40 step 4).
            // - Untagged Flow action node 50 (no TidTip) matched cleanly by (flow_list, flow_id, state_id).
            for (seq, j) in [
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                r#"{"Type":"ChildQuest","Id":10,"ParentNodeId":1,"TidTip":"Quest_301_ChildQuestTip_3_90","Condition":{"Type":"ReachArea","Pos":{"X":10000.0,"Y":0.0,"Z":0.0}}}"#,
                r#"{"Type":"ChildQuest","Id":20,"ParentNodeId":1,"TidTip":"Quest_301_ChildQuestTip_3_10","Condition":{"Type":"ReachArea","Pos":{"X":500.0,"Y":0.0,"Z":0.0}}}"#,
                r#"{"Type":"ChildQuest","Id":30,"ParentNodeId":1,"TidTip":"Quest_301_ChildQuestTip_3_200","Condition":{"Type":"DoInteract","AddOptions":[{"EntityId":888}]}}"#,
                r#"{"Type":"ChildQuest","Id":40,"ParentNodeId":1,"TidTip":"Quest_301_ChildQuestTip_3_300","FinishActions":[{"Name":"AwakeEntity","Params":{"EntityIds":[888]}}]}"#,
                r#"{"Type":"Action","Id":50,"ParentNodeId":1,"Actions":[{"Name":"PlayFlow","Params":{"FlowListName":"Story_301","FlowId":2,"StateId":4}}]}"#,
                r#"{"Type":"QuestSucceed","Id":99,"ParentNodeId":1}"#,
            ]
            .into_iter()
            .enumerate()
            {
                conn.execute(
                    "INSERT INTO node_trees VALUES (0, 301, ?1, ?2)",
                    rusqlite::params![seq as i32, j],
                )
                .unwrap();
            }
            for (idx, tt, fl, fid, sid) in [
                (0, "Quest_301_ChildQuestTip_3_200", "", 0, 0),
                (1, "", "Story_301", 2, 4),
                (2, "Quest_301_ChildQuestTip_3_90", "", 0, 0),
                (3, "Quest_301_ChildQuestTip_3_10", "", 0, 0),
                (4, "Quest_301_ChildQuestTip_3_300", "", 0, 0),
            ] {
                conn.execute(
                    "INSERT INTO plot_handbook_steps VALUES (301, ?1, ?2, ?3, ?4, ?5)",
                    rusqlite::params![idx, tt, fl, fid, sid],
                )
                .unwrap();
            }
        }

        let db = AssetsDb::open(&db_path).unwrap();
        let store = LazyNodeStore::with_db(db, 0, "");

        // Twin match applied verbatim
        assert_eq!(children_ids(&store.get_owner_nodes(201).unwrap(), 1), vec![30, 10, 20, 99]);
        // Mismatched tree 203 rejects twin 202 cleanly and falls back to TidTip heuristic ([30, 10, 99] under 1)
        assert_eq!(children_ids(&store.get_owner_nodes(203).unwrap(), 1), vec![30, 10, 99]);

        // PlotHandBookConfig ordering (P_PHB prio 0) + Flow lookup + Pass 2 protection
        let ord301 = children_ids(&store.get_owner_nodes(301).unwrap(), 1);
        let pos301 = |id: i32| ord301.iter().position(|&x| x == id).unwrap();
        assert!(pos301(30) < pos301(40), "PlotHandBook (prio 0) must keep step 0 (30) before step 4 (40): {ord301:?}");
        assert!(pos301(50) < pos301(10), "PlotHandBook Flow action 50 must precede 10: {ord301:?}");
        assert!(pos301(10) < pos301(20), "PlotHandBook must beat swapped TidTip & Pass 2 spatial Held-Karp: {ord301:?}");
        assert_eq!(ord301.last().copied(), Some(99));

        let _ = std::fs::remove_file(&db_path);
    }

    #[test]
    fn load_nodes_preserving_row_order_keeps_pure_dfs_with_condition_selector_slots() {
        // 1) Pure-DFS tree where ConditionSelector (20) embeds inline Slots[].Node (25), while an
        //    AlwaysFalse sibling (30) precedes top-level rows 25..26 -> flat DFS order must be kept intact
        //    so is_genuine_pure_dfs_tree preserves exact authored child order [30, 40, 20, 99].
        let raw_pure_dfs: Vec<Value> = [
            r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
            r#"{"Type":"AlwaysFalse","Id":30,"ParentNodeId":1}"#,
            r#"{"Type":"Sequence","Id":31,"ParentNodeId":30}"#,
            r#"{"Type":"ChildQuest","Id":32,"ParentNodeId":31}"#,
            r#"{"Type":"ChildQuest","Id":40,"ParentNodeId":1}"#,
            r#"{"Type":"ConditionSelector","Id":20,"ParentNodeId":1,"Slots":[{"Node":{"Type":"Sequence","Id":25,"Children":[{"Type":"Action","Id":26}]}}]}"#,
            r#"{"Type":"Sequence","Id":25,"ParentNodeId":20}"#,
            r#"{"Type":"Action","Id":26,"ParentNodeId":25}"#,
            r#"{"Type":"QuestSucceed","Id":99,"ParentNodeId":1}"#,
        ]
        .into_iter()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();

        let mut loaded = load_nodes_preserving_row_order(raw_pure_dfs);
        let ids_before: Vec<i32> = loaded.iter().map(|n| n.id).collect();
        assert_eq!(ids_before, vec![1, 30, 31, 32, 40, 20, 25, 26, 99]);
        normalize_sequence_child_order(999_003_001, &mut loaded);
        assert_eq!(children_ids(&loaded, 1), vec![30, 40, 20, 99]);

        // 2) Nested-only Children / Slots without top-level duplicates are flattened into strict pre-order DFS.
        let nested_only: Vec<Value> = [
            r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
            r#"{"Type":"ConditionSelector","Id":10,"ParentNodeId":1,"Slots":[{"Node":{"Type":"Sequence","Id":11,"Children":[{"Type":"Action","Id":12}]}}]}"#,
            r#"{"Type":"QuestSucceed","Id":99,"ParentNodeId":1}"#,
        ]
        .into_iter()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
        let loaded_nested = load_nodes_preserving_row_order(nested_only);
        assert_eq!(
            loaded_nested.iter().map(|n| (n.id, n.parent_id)).collect::<Vec<_>>(),
            vec![(1, 0), (10, 1), (11, 10), (12, 11), (99, 1)]
        );

        // 3) Synthetic broken top-level row order (children 20..21 placed after sibling 99) is repaired
        //    via ConditionSelector.Slots flattening into strict pre-order DFS so pure-DFS stays intact.
        let broken_rows_fixed_by_slots: Vec<Value> = [
            r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
            r#"{"Type":"ConditionSelector","Id":10,"ParentNodeId":1,"Slots":[{"Node":{"Type":"Sequence","Id":20,"Children":[{"Type":"Action","Id":21}]}}]}"#,
            r#"{"Type":"QuestSucceed","Id":99,"ParentNodeId":1}"#,
            r#"{"Type":"Sequence","Id":20,"ParentNodeId":10}"#,
            r#"{"Type":"Action","Id":21,"ParentNodeId":20}"#,
        ]
        .into_iter()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
        let mut loaded_repaired = load_nodes_preserving_row_order(broken_rows_fixed_by_slots);
        assert_eq!(
            loaded_repaired.iter().map(|n| (n.id, n.parent_id)).collect::<Vec<_>>(),
            vec![(1, 0), (10, 1), (20, 10), (21, 20), (99, 1)]
        );
        normalize_sequence_child_order(999_003_002, &mut loaded_repaired);
        assert_eq!(children_ids(&loaded_repaired, 1), vec![10, 99]);

        // 4) Real assets.db:
        //    - Replay copies containing ConditionSelector.Slots (Quest 121700005 & LP 121700001)
        //      match their raw Sequence child order AND their broken counterpart (114000029 & LP 102000033) 100%.
        //    - Quest 181700008 (non-DFS raw rows whose flattened inline slots are pure-DFS) preserves
        //      strict pre-order DFS and raw Sequence child order.
        //    - Quest 693850000 (non-DFS raw rows with terminal QuestFailed before Action in Sequence 28)
        //      flattens via ConditionSelector.Slots to [29, 19] while keeping strict pre-order DFS.
        let db_path = &crate::assets_db::test_assets_db_path();
        if !db_path.exists() {
            return;
        }
        let db = AssetsDb::open(db_path).unwrap();
        for (kind, broken_id, pure_id) in [(0, 114000029, 121700005), (1, 102000033, 121700001)] {
            let store = LazyNodeStore::with_db(Arc::clone(&db), kind, "");
            let pure_nodes = store.get_owner_nodes(pure_id).unwrap();
            let broken_nodes = store.get_owner_nodes(broken_id).unwrap();
            let raw_order = db.query_node_tree_twin_order(kind, pure_id).unwrap();
            assert!(!raw_order.is_empty());

            let seq_ids: Vec<i32> = pure_nodes
                .iter()
                .filter(|n| n.node_type == "Sequence")
                .map(|n| n.id)
                .collect();
            assert!(!seq_ids.is_empty());
            for sid in seq_ids {
                let raw_kids: Vec<i32> = raw_order
                    .iter()
                    .filter(|&&(_, pid)| pid == sid)
                    .map(|&(id, _)| id)
                    .collect();
                assert_eq!(children_ids(&pure_nodes, sid), raw_kids, "kind={kind} pure={pure_id} seq={sid}");
                assert_eq!(children_ids(&broken_nodes, sid), raw_kids, "kind={kind} broken={broken_id} seq={sid}");
            }
        }
        let quest_store = LazyNodeStore::with_db(Arc::clone(&db), 0, "");
        let nodes_181 = quest_store.get_owner_nodes(181700008).unwrap();
        let by_id_181: HashMap<i32, usize> =
            nodes_181.iter().enumerate().map(|(i, n)| (n.id, i)).collect();
        assert!(is_strict_preorder_dfs(&nodes_181, &by_id_181));
        let raw_order_181 = db.query_node_tree_twin_order(0, 181700008).unwrap();
        for n in nodes_181.iter().filter(|n| n.node_type == "Sequence") {
            let raw_kids: Vec<i32> = raw_order_181
                .iter()
                .filter(|&&(_, pid)| pid == n.id)
                .map(|&(id, _)| id)
                .collect();
            assert_eq!(children_ids(&nodes_181, n.id), raw_kids, "quest=181700008 seq={}", n.id);
        }

        let nodes_693 = quest_store.get_owner_nodes(693850000).unwrap();
        let by_id_693: HashMap<i32, usize> =
            nodes_693.iter().enumerate().map(|(i, n)| (n.id, i)).collect();
        assert!(is_strict_preorder_dfs(&nodes_693, &by_id_693));
        assert_eq!(children_ids(&nodes_693, 28), vec![29, 19]);
    }

    #[test]
    fn lp_169000002_keeps_do_interact_node_80_before_awake_sequence_node_81() {
        let db_path = &crate::assets_db::test_assets_db_path();
        if !db_path.exists() {
            return;
        }
        let db = AssetsDb::open(db_path).unwrap();
        let lp_store = LazyNodeStore::with_db(db, 1, "");
        let nodes = lp_store.get_owner_nodes(169_000_002).unwrap();
        assert_eq!(
            children_ids(&nodes, 79),
            vec![80, 81],
            "LP 169000002 Node 79 must keep DoInteract(80) before Sequence(81)"
        );
        let pos = |id: i32| nodes.iter().position(|n| n.id == id).unwrap();
        assert!(pos(80) < pos(81));
        assert!(pos(80) < pos(82));
    }

    #[test]
    fn normalize_sequence_child_order_subset_pure_dfs_twin_recovery() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::SeqCst);
        let db_path = std::env::temp_dir().join(format!(
            "sonoro_subset_twin_{}_{unique}.db",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&db_path);
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "
                CREATE TABLE node_trees (kind INTEGER NOT NULL, owner_id INTEGER NOT NULL, seq INTEGER NOT NULL, data TEXT NOT NULL, PRIMARY KEY (kind, owner_id, seq));
                CREATE TABLE node_tree_twins (kind INTEGER NOT NULL, broken_owner_id INTEGER NOT NULL, pure_owner_id INTEGER NOT NULL, PRIMARY KEY (kind, broken_owner_id));
                ",
            )
            .unwrap();

            // 16-node Pure-DFS twin (301) with non-ID Sequence order ([20, 10, 99], [25, 21..26], [15, 11..16])
            let pure_301 = [
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                r#"{"Type":"Sequence","Id":20,"ParentNodeId":1}"#,
                r#"{"Type":"ChildQuest","Id":25,"ParentNodeId":20,"FinishActions":[{"Name":"PlayFlow","Params":{"FlowListName":"剧情_测试_SubsetTwin","FlowId":1,"StateId":1}},{"Name":"AwakeEntity","Params":{"EntityIds":[990001]}}]}"#,
                r#"{"Type":"ChildQuest","Id":21,"ParentNodeId":20}"#,
                r#"{"Type":"ChildQuest","Id":22,"ParentNodeId":20}"#,
                r#"{"Type":"ChildQuest","Id":23,"ParentNodeId":20}"#,
                r#"{"Type":"ChildQuest","Id":24,"ParentNodeId":20}"#,
                r#"{"Type":"ChildQuest","Id":26,"ParentNodeId":20}"#,
                r#"{"Type":"Sequence","Id":10,"ParentNodeId":1}"#,
                r#"{"Type":"ChildQuest","Id":15,"ParentNodeId":10}"#,
                r#"{"Type":"ChildQuest","Id":11,"ParentNodeId":10}"#,
                r#"{"Type":"ChildQuest","Id":12,"ParentNodeId":10}"#,
                r#"{"Type":"ChildQuest","Id":13,"ParentNodeId":10}"#,
                r#"{"Type":"ChildQuest","Id":14,"ParentNodeId":10}"#,
                r#"{"Type":"ChildQuest","Id":16,"ParentNodeId":10}"#,
                r#"{"Type":"QuestSucceed","Id":99,"ParentNodeId":1}"#,
            ];
            for (seq, j) in pure_301.into_iter().enumerate() {
                conn.execute(
                    "INSERT INTO node_trees VALUES (0, 301, ?1, ?2)",
                    rusqlite::params![seq as i32, j],
                )
                .unwrap();
            }

            // 17-node ID-sorted broken copy (302) adding extra chest-spawn Action 88 under Seq 20
            let broken_302 = [
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                r#"{"Type":"Sequence","Id":10,"ParentNodeId":1}"#,
                r#"{"Type":"ChildQuest","Id":11,"ParentNodeId":10}"#,
                r#"{"Type":"ChildQuest","Id":12,"ParentNodeId":10}"#,
                r#"{"Type":"ChildQuest","Id":13,"ParentNodeId":10}"#,
                r#"{"Type":"ChildQuest","Id":14,"ParentNodeId":10}"#,
                r#"{"Type":"ChildQuest","Id":15,"ParentNodeId":10}"#,
                r#"{"Type":"ChildQuest","Id":16,"ParentNodeId":10}"#,
                r#"{"Type":"Sequence","Id":20,"ParentNodeId":1}"#,
                r#"{"Type":"ChildQuest","Id":21,"ParentNodeId":20}"#,
                r#"{"Type":"ChildQuest","Id":22,"ParentNodeId":20}"#,
                r#"{"Type":"ChildQuest","Id":23,"ParentNodeId":20}"#,
                r#"{"Type":"ChildQuest","Id":24,"ParentNodeId":20}"#,
                r#"{"Type":"ChildQuest","Id":25,"ParentNodeId":20,"FinishActions":[{"Name":"PlayFlow","Params":{"FlowListName":"剧情_测试_SubsetTwin","FlowId":1,"StateId":1}},{"Name":"AwakeEntity","Params":{"EntityIds":[990001]}}]}"#,
                r#"{"Type":"ChildQuest","Id":26,"ParentNodeId":20}"#,
                r#"{"Type":"Action","Id":88,"ParentNodeId":20,"Desc":"唤醒宝箱","Actions":[{"Name":"AwakeEntity","Params":{"EntityIds":[990888]}}]}"#,
                r#"{"Type":"QuestSucceed","Id":99,"ParentNodeId":1}"#,
            ];
            for (seq, j) in broken_302.into_iter().enumerate() {
                conn.execute(
                    "INSERT INTO node_trees VALUES (0, 302, ?1, ?2)",
                    rusqlite::params![seq as i32, j],
                )
                .unwrap();
            }

            // 16-node ID-sorted unrelated tree (303) with same skeleton but disjoint FlowListName/entity IDs
            let unrelated_303 = [
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                r#"{"Type":"Sequence","Id":10,"ParentNodeId":1}"#,
                r#"{"Type":"ChildQuest","Id":11,"ParentNodeId":10}"#,
                r#"{"Type":"ChildQuest","Id":12,"ParentNodeId":10}"#,
                r#"{"Type":"ChildQuest","Id":13,"ParentNodeId":10}"#,
                r#"{"Type":"ChildQuest","Id":14,"ParentNodeId":10}"#,
                r#"{"Type":"ChildQuest","Id":15,"ParentNodeId":10}"#,
                r#"{"Type":"ChildQuest","Id":16,"ParentNodeId":10}"#,
                r#"{"Type":"Sequence","Id":20,"ParentNodeId":1}"#,
                r#"{"Type":"ChildQuest","Id":21,"ParentNodeId":20}"#,
                r#"{"Type":"ChildQuest","Id":22,"ParentNodeId":20}"#,
                r#"{"Type":"ChildQuest","Id":23,"ParentNodeId":20}"#,
                r#"{"Type":"ChildQuest","Id":24,"ParentNodeId":20}"#,
                r#"{"Type":"ChildQuest","Id":25,"ParentNodeId":20,"FinishActions":[{"Name":"PlayFlow","Params":{"FlowListName":"剧情_完全不同","FlowId":9,"StateId":1}},{"Name":"AwakeEntity","Params":{"EntityIds":[880001]}}]}"#,
                r#"{"Type":"ChildQuest","Id":26,"ParentNodeId":20}"#,
                r#"{"Type":"QuestSucceed","Id":99,"ParentNodeId":1}"#,
            ];
            for (seq, j) in unrelated_303.into_iter().enumerate() {
                conn.execute(
                    "INSERT INTO node_trees VALUES (0, 303, ?1, ?2)",
                    rusqlite::params![seq as i32, j],
                )
                .unwrap();
            }
        }

        let db = AssetsDb::open(&db_path).unwrap();
        let store = LazyNodeStore::with_db(db, 0, "");
        let n302 = store.get_owner_nodes(302).unwrap();
        assert_eq!(children_ids(&n302, 1), vec![20, 10, 99]);
        assert_eq!(children_ids(&n302, 10), vec![15, 11, 12, 13, 14, 16]);
        let ch20_302 = children_ids(&n302, 20);
        assert!(ch20_302.contains(&88));
        let ch20_shared: Vec<i32> = ch20_302.into_iter().filter(|&id| id != 88).collect();
        assert_eq!(ch20_shared, vec![25, 21, 22, 23, 24, 26]);

        let n303 = store.get_owner_nodes(303).unwrap();
        assert_eq!(children_ids(&n303, 1), vec![10, 20, 99]);
        assert_eq!(children_ids(&n303, 10), vec![11, 12, 13, 14, 15, 16]);
        let _ = std::fs::remove_file(&db_path);
    }

    #[test]
    fn lp_109000062_recovers_full_three_part_order_from_subset_twin_251700010() {
        let db_path = &crate::assets_db::test_assets_db_path();
        if !db_path.exists() {
            return;
        }
        let db = AssetsDb::open(db_path).unwrap();
        let lp_store = LazyNodeStore::with_db(db, 1, "");
        let nodes = lp_store.get_owner_nodes(109_000_062).unwrap();

        let exact_seqs: &[(i32, &[i32])] = &[
            (1, &[433, 3]),
            (433, &[31, 44, 64]),
            // Part 1
            (31, &[205, 491, 218, 523, 522, 217, 143, 207]),
            (210, &[490, 507, 87, 508]),
            (511, &[509, 504, 506, 510]),
            (215, &[216, 135]),
            (134, &[512, 2, 524, 568, 604, 513]),
            (136, &[514, 357, 214, 517, 515]),
            (621, &[521, 37]),
            (255, &[256, 257]),
            (312, &[539, 206, 98, 534, 540]),
            (537, &[541, 538]),
            // Part 2
            (44, &[155, 549, 550, 112]),
            (158, &[316, 159]),
            (317, &[542, 381, 11, 626, 445, 551, 119, 383, 544, 583, 606, 543]),
            (160, &[545, 318, 405, 546]),
            // Part 3
            (64, &[171, 458, 469, 478, 196, 566, 235, 567, 227, 457]),
            (459, &[554, 631, 462, 463, 590, 607, 555]),
            (470, &[556, 473, 608, 557]),
            (479, &[558, 481, 597, 609, 559]),
            (204, &[560, 326, 69, 636, 619, 71, 415, 561]),
        ];
        for &(pid, expected) in exact_seqs {
            assert_eq!(
                children_ids(&nodes, pid),
                expected,
                "LP 109000062 Sequence {pid} must match twin 251700010 order"
            );
        }

        let chest_seqs: &[(i32, i32, &[i32])] = &[
            (144, 624, &[525, 152, 528, 612, 529, 443, 530, 333, 301, 576, 605, 526]),
            (258, 622, &[532, 123, 533]),
            (181, 625, &[552, 324, 444, 553]),
            (228, 623, &[562, 75, 563, 620]),
        ];
        for &(pid, chest_id, expected_shared) in chest_seqs {
            let kids = children_ids(&nodes, pid);
            assert!(
                kids.contains(&chest_id),
                "LP 109000062 Sequence {pid} must retain chest Action {chest_id}: {kids:?}"
            );
            let shared: Vec<i32> = kids.into_iter().filter(|&id| id != chest_id).collect();
            assert_eq!(
                shared, expected_shared,
                "LP 109000062 Sequence {pid} (without chest {chest_id}) must match twin 251700010 order"
            );
        }
    }

    #[test]
    fn normalize_sequence_child_order_recall_config_and_lp_template_clones() {
        let db_path = &crate::assets_db::test_assets_db_path();
        if !db_path.exists() {
            return;
        }
        let db = AssetsDb::open(db_path).unwrap();

        // 1) RecallConfig: Quest 114000026 (62 nodes) recovers 121700000 (39 nodes) shared Sequence orders.
        let quest_store = LazyNodeStore::with_db(Arc::clone(&db), 0, "");
        let q114 = quest_store.get_owner_nodes(114_000_026).unwrap();
        let r1217 = quest_store.get_owner_nodes(121_700_000).unwrap();
        for sid in [12, 112, 150] {
            let rk = children_ids(&r1217, sid);
            let qk = children_ids(&q114, sid);
            assert!(
                rk.iter().all(|id| qk.contains(id)),
                "Quest 114000026 seq {sid} must contain 121700000 children: {qk:?}"
            );
            let filtered: Vec<i32> = qk.into_iter().filter(|id| rk.contains(id)).collect();
            assert_eq!(filtered, rk, "Quest 114000026 seq {sid} must match 121700000 order");
        }

        // 2) RecallConfig exact length twin missing from node_tree_twins: Quest 125000120 <- 121800000.
        let q125 = quest_store.get_owner_nodes(125_000_120).unwrap();
        let r1218 = quest_store.get_owner_nodes(121_800_000).unwrap();
        for sid in [1, 93, 103] {
            assert_eq!(
                children_ids(&q125, sid),
                children_ids(&r1218, sid),
                "Quest 125000120 seq {sid} must match RecallConfig twin 121800000"
            );
        }

        // 3) LevelPlay 109000062 retains full 251700010 order via RecallConfig Priority 0a.
        let lp_store = LazyNodeStore::with_db(Arc::clone(&db), 1, "");
        let lp109 = lp_store.get_owner_nodes(109_000_062).unwrap();
        assert_eq!(children_ids(&lp109, 31), vec![205, 491, 218, 523, 522, 217, 143, 207]);

        // 4) Template-Clone LevelPlay matching: LpTemplateIndex + broken LP 2750000 <- pure 16000004.
        let lp_idx = db.get_or_build_lp_template_index().unwrap();
        assert!(!lp_idx.pure_skels.is_empty());
        assert!(lp_idx.pure_skels.contains_key(&16_000_004));
        let lp275 = lp_store.get_owner_nodes(2_750_000).unwrap();
        assert_eq!(children_ids(&lp275, 1), vec![4, 2, 3]);
    }

    #[test]
    fn inverted_terminal_reset_and_kill_level_plays_order_prerequisites_first() {
        let db_path = &crate::assets_db::test_assets_db_path();
        if !db_path.exists() {
            return;
        }
        let db = AssetsDb::open(db_path).unwrap();
        let lp_store = LazyNodeStore::with_db(Arc::clone(&db), 1, "");

        let pos_of = |nodes: &[NodeEntry], pid: i32, cid: i32| -> usize {
            children_ids(nodes, pid)
                .into_iter()
                .position(|id| id == cid)
                .unwrap_or_else(|| panic!("missing child {cid} under parent {pid}"))
        };

        // Non-regression: pure-DFS challenge template 148750000 keeps [2, 34, 52].
        let lp148 = lp_store.get_owner_nodes(148_750_000).unwrap();
        assert_eq!(children_ids(&lp148, 1), vec![2, 34, 52]);

        // Poisoned pure-DFS challenge 166850018 & twin 166850021 must place console trigger 126 BEFORE main loop 34.
        for lpid in [166_850_018i32, 166_850_021i32] {
            let nodes = lp_store.get_owner_nodes(lpid).unwrap();
            assert!(
                pos_of(&nodes, 1, 126) < pos_of(&nodes, 1, 34),
                "LP {lpid} must order console trigger 126 before gameplay loop 34: {:?}",
                children_ids(&nodes, 1)
            );
        }

        // Inverted terminal-reset challenge family 938000004..938000007, 938850000: 75 before 3.
        for lpid in [938_000_004, 938_000_005, 938_000_006, 938_000_007, 938_850_000] {
            let nodes = lp_store.get_owner_nodes(lpid).unwrap();
            assert!(
                pos_of(&nodes, 1, 75) < pos_of(&nodes, 1, 3),
                "LP {lpid} must order start gate 75 before main loop 3: {:?}",
                children_ids(&nodes, 1)
            );
        }

        // Inverted Kill before AwakeEntity: LP 135000026 Sequence 2 places AwakeEntity 10 before Kill 4.
        let lp135 = lp_store.get_owner_nodes(135_000_026).unwrap();
        assert!(
            pos_of(&lp135, 2, 10) < pos_of(&lp135, 2, 4),
            "LP 135000026 must order AwakeEntity 10 before Kill 4: {:?}",
            children_ids(&lp135, 2)
        );

        // Inverted QuestFailed reset before CheckEntityState: LP 111000074 Sequence 17 places 16 before 10.
        let lp111 = lp_store.get_owner_nodes(111_000_074).unwrap();
        assert!(
            pos_of(&lp111, 17, 16) < pos_of(&lp111, 17, 10),
            "LP 111000074 must order trigger wait 16 before reset loop 10: {:?}",
            children_ids(&lp111, 17)
        );
    }

    #[test]
    fn normalize_sequence_child_order_125000125_and_lp_143850005_and_plot_handbook_audit() {
        // 1) Synthetic tests:
        //    (a) PlotHandBook beats EnableSystem/AdjustCamera->RestoreCamera while hard AwakeEntity wins;
        //    (b) AwakeAndLoadEntity -> OpenQte and CheckEntitesExist(true) -> CheckEntitesExist(false).
        use std::sync::atomic::{AtomicUsize, Ordering};
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::SeqCst);
        let db_path = std::env::temp_dir().join(format!(
            "sonoro_node_order_phb_qte_{}_{unique}.db",
            std::process::id()
        ));
        {
            let _ = std::fs::remove_file(&db_path);
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "
                CREATE TABLE node_trees (kind INTEGER NOT NULL, owner_id INTEGER NOT NULL, seq INTEGER NOT NULL, data TEXT NOT NULL, PRIMARY KEY (kind, owner_id, seq));
                CREATE TABLE plot_handbook_steps (quest_id INTEGER NOT NULL, step_idx INTEGER NOT NULL, tid_tip TEXT NOT NULL, flow_list TEXT NOT NULL, flow_id INTEGER NOT NULL, state_id INTEGER NOT NULL, PRIMARY KEY (quest_id, step_idx));
                ",
            )
            .unwrap();
            for (seq, j) in [
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                r#"{"Type":"ChildQuest","Id":2,"ParentNodeId":1,"TidTip":"Quest_401_ChildQuestTip_1_1","EnterActions":[{"Name":"EnableSystem","Params":{"SystemType":10015,"IsEnable":true}}],"FinishActions":[{"Name":"RestorePlayerCameraAdjustment","Params":{}}]}"#,
                r#"{"Type":"ChildQuest","Id":108,"ParentNodeId":1,"TidTip":"Quest_401_ChildQuestTip_1_2","FinishActions":[{"Name":"EnableSystem","Params":{"SystemType":10015,"IsEnable":false}},{"Name":"AdjustPlayerCamera","Params":{}}]}"#,
                r#"{"Type":"ChildQuest","Id":126,"ParentNodeId":1,"TidTip":"Quest_401_ChildQuestTip_1_3","EnterActions":[{"Name":"EnableSystem","Params":{"SystemType":10015,"IsEnable":false}}],"Condition":{"Type":"DoInteract","AddOptions":[{"EntityId":999}]}}"#,
                r#"{"Type":"ChildQuest","Id":130,"ParentNodeId":1,"TidTip":"Quest_401_ChildQuestTip_1_4","FinishActions":[{"Name":"AwakeEntity","Params":{"EntityIds":[999]}}]}"#,
            ]
            .into_iter()
            .enumerate()
            {
                conn.execute(
                    "INSERT INTO node_trees VALUES (0, 401, ?1, ?2)",
                    rusqlite::params![seq as i32, j],
                )
                .unwrap();
            }
            for (idx, tt) in [
                (0, "Quest_401_ChildQuestTip_1_1"),
                (1, "Quest_401_ChildQuestTip_1_2"),
                (2, "Quest_401_ChildQuestTip_1_3"),
                (3, "Quest_401_ChildQuestTip_1_4"),
            ] {
                conn.execute(
                    "INSERT INTO plot_handbook_steps VALUES (401, ?1, ?2, '', 0, 0)",
                    rusqlite::params![idx, tt],
                )
                .unwrap();
            }
        }
        let synth_db = AssetsDb::open(&db_path).unwrap();
        let synth_store = LazyNodeStore::with_db(synth_db, 0, "");
        let ord401 = children_ids(&synth_store.get_owner_nodes(401).unwrap(), 1);
        let pos401 = |id: i32| ord401.iter().position(|&x| x == id).unwrap();
        assert!(pos401(2) < pos401(108), "PlotHandBook must beat EnableSystem/Camera: {ord401:?}");
        assert!(pos401(126) < pos401(130), "PlotHandBook (prio 0) must keep step 2 (126) before step 3 (130): {ord401:?}");
        let _ = std::fs::remove_file(&db_path);

        let qte_nodes = build_and_normalize(
            999_001_050,
            &[
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                r#"{"Type":"Sequence","Id":2,"ParentNodeId":1}"#,
                r#"{"Type":"Action","Id":5,"ParentNodeId":2,"Actions":[{"Name":"RestorePlayerCameraAdjustment","Params":{}},{"Name":"AddBuffToPlayer","Params":{"BuffIds":[10]}},{"Name":"OpenQte","Params":{"Config":{"Type":"LevelQte","LevelQteEntity":{"EntityId":555}}}}]}"#,
                r#"{"Type":"Action","Id":10,"ParentNodeId":2,"Actions":[{"Name":"AdjustPlayerCamera","Params":{}}]}"#,
                r#"{"Type":"ParallelSelect","Id":7,"ParentNodeId":2}"#,
                r#"{"Type":"Sequence","Id":34,"ParentNodeId":7}"#,
                r#"{"Type":"ChildQuest","Id":8,"ParentNodeId":34,"TidTip":"LevelPlay_999001050_ChildQuestTip_1_6","Condition":{"Type":"CheckEntitesExist","EntityIds":[444],"IsExist":false}}"#,
                r#"{"Type":"QuestFailed","Id":33,"ParentNodeId":7}"#,
                r#"{"Type":"ChildQuest","Id":36,"ParentNodeId":2,"TidTip":"LevelPlay_999001050_ChildQuestTip_2_3","Condition":{"Type":"CheckEntitesExist","EntityIds":[444],"IsExist":true}}"#,
                r#"{"Type":"ChildQuest","Id":35,"ParentNodeId":2,"TidTip":"LevelPlay_999001050_ChildQuestTip_2_1","Condition":{"Type":"AwakeAndLoadEntity","EntityIds":[555]}}"#,
            ],
        );
        assert_eq!(children_ids(&qte_nodes, 2), vec![35, 36, 5, 10, 7]);

        // 2) Real assets.db verification for Quest 125000125, LP 143850005, Quest 886000002, Quest 915000003,
        //    and PlotHandBook steps ordering across all 100 PlotHandBook quests.
        let real_path = &crate::assets_db::test_assets_db_path();
        if !real_path.exists() {
            return;
        }
        let db = AssetsDb::open(real_path).unwrap();
        let quests = LazyNodeStore::with_db(Arc::clone(&db), 0, "");
        let lps = LazyNodeStore::with_db(Arc::clone(&db), 1, "");

        let q125 = quests.get_owner_nodes(125_000_125).unwrap();
        assert_eq!(
            children_ids(&q125, 47),
            vec![2, 4, 68, 107, 108, 126, 196],
            "Quest 125000125 Sequence 47 must preserve Arrival in Septimont chronology"
        );

        let q126 = quests.get_owner_nodes(125_000_126).unwrap();
        assert_eq!(
            children_ids(&q126, 1),
            vec![27, 28, 36, 46, 3],
            "Quest 125000126 root Sequence 1 must preserve Act chronology"
        );
        assert_eq!(
            children_ids(&q126, 28).first().copied(),
            Some(86),
            "Quest 125000126 Sequence 28 must run N86 (SwitchDataLayers 850002/850001) first"
        );
        let ord126_46 = children_ids(&q126, 46);
        let p126_46 = |id: i32| ord126_46.iter().position(|&x| x == id).unwrap();
        assert!(
            p126_46(158) < p126_46(133)
                && p126_46(133) < p126_46(47)
                && p126_46(47) < p126_46(172)
                && p126_46(172) < p126_46(228)
                && p126_46(228) < p126_46(53)
                && p126_46(53) < p126_46(138)
                && p126_46(138) < p126_46(55)
                && p126_46(55) < p126_46(75),
            "Quest 125000126 Sequence 46 must preserve Finals chronology: {ord126_46:?}"
        );
        assert_eq!(children_ids(&q126, 172), vec![221, 168]);

        let lp143 = lps.get_owner_nodes(143_850_005).unwrap();
        assert_eq!(
            children_ids(&lp143, 2),
            vec![36, 35, 5, 10, 7],
            "LP 143850005 Sequence 2 must check orb/awake entities, setup QTE & camera before ParallelSelect 7"
        );

        let lp146 = lps.get_owner_nodes(146_850_003).unwrap();
        assert_eq!(
            children_ids(&lp146, 9),
            vec![6, 2, 5, 81, 52, 51, 73, 4],
            "LP 146850003 Sequence 9 must order laps 1->2->3 and final slash sequentially"
        );
        let ord146_4 = children_ids(&lp146, 4);
        let p146_4 = |id: i32| ord146_4.iter().position(|&x| x == id).unwrap();
        assert!(
            p146_4(85) < p146_4(42)
                && p146_4(41) < p146_4(42)
                && p146_4(42) < p146_4(43)
                && p146_4(43) < p146_4(44)
                && p146_4(44) < p146_4(50),
            "LP 146850003 Sequence 4 must preserve slash setup/enter/camera/exit/restore order: {ord146_4:?}"
        );
        let ord146_2 = children_ids(&lp146, 2);
        let p146_2 = |id: i32| ord146_2.iter().position(|&x| x == id).unwrap();
        assert!(p146_2(11) < p146_2(13) && p146_2(13) < p146_2(38), "LP 146850003 Seq 2 order: {ord146_2:?}");
        let ord146_52 = children_ids(&lp146, 52);
        let p146_52 = |id: i32| ord146_52.iter().position(|&x| x == id).unwrap();
        assert!(p146_52(53) < p146_52(55) && p146_52(55) < p146_52(65), "LP 146850003 Seq 52 order: {ord146_52:?}");

        let q886 = quests.get_owner_nodes(886_000_002).unwrap();
        let ord886 = children_ids(&q886, 13);
        let p886 = |id: i32| ord886.iter().position(|&x| x == id).unwrap();
        assert!(
            p886(134) < p886(141),
            "Quest 886000002 Sequence 13 must place 134 before 141 per PlotHandBook: {ord886:?}"
        );

        let q915 = quests.get_owner_nodes(915_000_003).unwrap();
        assert_eq!(children_ids(&q915, 200), vec![307, 202, 203, 211]);

        let phb_quests = db
            .query_node_tree_owners(0)
            .unwrap()
            .into_iter()
            .filter(|&qid| !db.query_plot_handbook_steps(qid).unwrap_or_default().is_empty())
            .collect::<Vec<_>>();
        assert!(phb_quests.len() >= 99);
        let mut audited_125000125 = false;
        for qid in phb_quests {
            let skel = db.query_node_tree_skeleton(0, qid).unwrap_or_default();
            let skel_ref: Vec<(i32, i32, &str)> = skel
                .iter()
                .map(|(id, pid, nt)| (*id, *pid, nt.as_str()))
                .collect();
            let has_exact_recall_twin = db
                .query_recall_twin_candidates(0, qid)
                .into_iter()
                .any(|cid| {
                    cid != qid
                        && db.query_node_tree_skeleton(0, cid).ok().is_some_and(|cs| {
                            cs.len() == skel.len() && {
                                let cs_ref: Vec<(i32, i32, &str)> = cs
                                    .iter()
                                    .map(|(id, pid, nt)| (*id, *pid, nt.as_str()))
                                    .collect();
                                is_strict_dfs_skeleton(&cs_ref)
                            }
                        })
                });
            if is_strict_dfs_skeleton(&skel_ref)
                || db.query_node_tree_pure_twin(0, qid).ok().flatten().is_some()
                || has_exact_recall_twin
            {
                continue;
            }
            if qid == 125_000_125 {
                audited_125000125 = true;
            }
            let nodes = quests.get_owner_nodes(qid).unwrap();
            let phb_ranks = build_plot_handbook_ranks(&nodes, qid, &db);
            let (twin_ranks, _) = build_subset_twin_ranks(0, qid, &nodes, &db);
            let by_pid = {
                let mut m: HashMap<i32, Vec<i32>> = HashMap::new();
                for n in nodes.iter().filter(|n| !is_terminal_quest_node(&n.node_type)) {
                    m.entry(n.parent_id).or_default().push(n.id);
                }
                m
            };
            let seq_pids: Vec<i32> = nodes
                .iter()
                .filter(|n| n.node_type == "Sequence")
                .map(|n| n.id)
                .collect();
            for pid in seq_pids {
                let Some(ch_ids) = by_pid.get(&pid) else {
                    continue;
                };
                for w in ch_ids.windows(2) {
                    if let (Some(&ra), Some(&rb)) = (phb_ranks.get(&w[0]), phb_ranks.get(&w[1]))
                        && ra > rb
                    {
                        // Allowed ONLY if a hard P1..P6 structural dependency or subset twin forced w[0] before w[1].
                        let ranked_nodes: Vec<_> = ch_ids
                            .iter()
                            .filter_map(|id| nodes.iter().find(|n| n.id == *id).cloned())
                            .collect();
                        let empty_phb = HashMap::new();
                        let mut cache = LookupCache::new(Some(&db));
                        let pref: HashMap<i32, i32> = HashMap::new();
                        let mut local_sems = HashMap::new();
                        let mut sub_sems = HashMap::new();
                        let mut vis = HashSet::new();
                        let mut by_id = HashMap::new();
                        for (i, n) in nodes.iter().enumerate() {
                            by_id.insert(n.id, i);
                        }
                        let children_by_pid = {
                            let mut c: HashMap<i32, Vec<i32>> = HashMap::new();
                            for n in nodes.iter() {
                                c.entry(n.parent_id).or_default().push(n.id);
                            }
                            c
                        };
                        let sems: Vec<SlotSemantics> = ranked_nodes
                            .iter()
                            .map(|n| {
                                vis.clear();
                                get_or_build_subtree_sem(
                                    n.id,
                                    &by_id,
                                    &nodes,
                                    &children_by_pid,
                                    &children_by_pid,
                                    &pref,
                                    &mut cache,
                                    qid,
                                    &mut local_sems,
                                    &mut sub_sems,
                                    &mut vis,
                                )
                            })
                            .collect();
                        let s_ids: Vec<i32> = ranked_nodes.iter().map(|n| n.id).collect();
                        let s_types: Vec<&str> =
                            ranked_nodes.iter().map(|n| n.node_type.as_str()).collect();
                        let mut seed_edges = vec![Vec::new(); s_ids.len()];
                        if !twin_ranks.is_empty() {
                            apply_twin_edges(pid, s_ids.iter().copied(), &twin_ranks, &mut seed_edges);
                        }
                        let in_nonhub_dungeon = parent_in_nonhub_dungeon(pid, &nodes, &by_id);
                        let no_edges = build_sequence_causal_edges(
                            &sems,
                            &s_ids,
                            &s_types,
                            &empty_phb,
                            &[],
                            false,
                            in_nonhub_dungeon,
                            false,
                            Some(seed_edges),
                        );
                        let idx0 = s_ids.iter().position(|&id| id == w[0]).unwrap();
                        let idx1 = s_ids.iter().position(|&id| id == w[1]).unwrap();
                        assert!(
                            edge_creates_cycle(&no_edges, idx1, idx0),
                            "Quest {qid} Sequence {pid}: node {} (phb {ra}) placed before {} (phb {rb}) without hard conflict! order={ch_ids:?}",
                            w[0],
                            w[1]
                        );
                    }
                }
            }
        }
        assert!(audited_125000125, "Quest 125000125 must be audited in full");
    }

    #[test]
    fn normalize_sequence_orders_state_activate_to_normal_fade_handoff_and_role_brackets() {
        let state_nodes = build_and_normalize(
            999_001_060,
            &[
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                r#"{"Type":"Action","Id":10,"ParentNodeId":1,"Actions":[{"Name":"ChangeEntityState","Params":{"Type":"BatchDirectly","EntityId":0,"EntityIds":[701,702],"State":"关卡.Common.状态.常态"}}]}"#,
                r#"{"Type":"Action","Id":20,"ParentNodeId":1,"Actions":[{"Name":"ChangeEntityState","Params":{"Type":"Directly","EntityId":701,"State":"关卡.Common.状态.激活"}}]}"#,
            ],
        );
        assert_eq!(children_ids(&state_nodes, 1), vec![20, 10]);

        let role_nodes = build_and_normalize(
            999_001_061,
            &[
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                r#"{"Type":"ChildQuest","Id":42,"ParentNodeId":1,"Condition":{"Type":"CheckCurrentRole","RoleId":5021,"Compare":"Eq"}}"#,
                r#"{"Type":"Action","Id":43,"ParentNodeId":1,"Actions":[{"Name":"AdjustPlayerCamera","Params":{}},{"Name":"FadeOutScreen","Params":{}}]}"#,
                r#"{"Type":"ParallelSelect","Id":44,"ParentNodeId":1}"#,
                r#"{"Type":"ChildQuest","Id":47,"ParentNodeId":44,"Condition":{"Type":"CheckCurrentRole","RoleId":5021,"Compare":"Ne"}}"#,
                r#"{"Type":"QuestFailed","Id":84,"ParentNodeId":44}"#,
                r#"{"Type":"Action","Id":50,"ParentNodeId":1,"Actions":[{"Name":"FadeInScreen","Params":{}},{"Name":"RestorePlayerCameraAdjustment","Params":{}}]}"#,
                r#"{"Type":"ChildQuest","Id":85,"ParentNodeId":1,"Condition":{"Type":"AwakeAndLoadEntity","EntityIds":[9001]}}"#,
            ],
        );
        // AwakeAndLoadEntity(85) runs before CheckCurrentRole(42) -> Action(43) -> ParallelSelect(44) -> Restore(50).
        // Make sure 42 links to 9001 so 85 -> 42 is structural, too:
        let ord_role = children_ids(&role_nodes, 1);
        let pr = |id: i32| ord_role.iter().position(|&x| x == id).unwrap();
        assert!(pr(42) < pr(43) && pr(43) < pr(44) && pr(44) < pr(50), "role bracket order: {ord_role:?}");

        let fade_nodes = build_and_normalize(
            999_001_062,
            &[
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                r#"{"Type":"Action","Id":10,"ParentNodeId":1,"Actions":[{"Name":"FadeOutScreen","Params":{}}]}"#,
                r#"{"Type":"Action","Id":20,"ParentNodeId":1,"Actions":[{"Name":"SetPlotMode","Params":{"Mode":"LevelA","DisableAutoFadeOut":true}},{"Name":"FadeInScreen","Params":{"ScreenType":"Black"}}]}"#,
            ],
        );
        assert_eq!(children_ids(&fade_nodes, 1), vec![20, 10]);
    }

    #[test]
    fn quest_sequence_overrides_and_phb_always_false_condition_selector() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "sonoro_seq_override_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let db_path = tmp_dir.join("assets.db");
        let ov_path = tmp_dir.join("quest_sequence_overrides.json");

        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "
                CREATE TABLE node_trees (kind INTEGER NOT NULL, owner_id INTEGER NOT NULL, seq INTEGER NOT NULL, data TEXT NOT NULL, PRIMARY KEY (kind, owner_id, seq));
                CREATE TABLE node_tree_twins (kind INTEGER NOT NULL, owner_id INTEGER NOT NULL, twin_owner_id INTEGER NOT NULL, PRIMARY KEY (kind, owner_id));
                CREATE TABLE plot_handbook_steps (quest_id INTEGER NOT NULL, step_idx INTEGER NOT NULL, tid_tip TEXT NOT NULL, flow_list TEXT NOT NULL, flow_id INTEGER NOT NULL, state_id INTEGER NOT NULL, PRIMARY KEY (quest_id, step_idx));
                ",
            )
            .unwrap();

            // Owner 501: ConditionSelector inline Slots[] must not steal TidTip from child 25,
            // and AlwaysFalse node 30 must propagate its child PHB rank up to ParallelSelect 29.
            for (seq, j) in [
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                r#"{"Type":"ParallelSelect","Id":29,"ParentNodeId":1}"#,
                r#"{"Type":"AlwaysFalse","Id":30,"ParentNodeId":29}"#,
                r#"{"Type":"ConditionSelector","Id":20,"ParentNodeId":1,"Slots":[{"Node":{"Type":"ChildQuest","Id":25,"ParentNodeId":20,"TidTip":"Quest_501_ChildQuestTip_1_2"}}]}"#,
                r#"{"Type":"ChildQuest","Id":40,"ParentNodeId":1,"TidTip":"Quest_501_ChildQuestTip_1_3"}"#,
                r#"{"Type":"ChildQuest","Id":25,"ParentNodeId":20,"TidTip":"Quest_501_ChildQuestTip_1_2"}"#,
                r#"{"Type":"ChildQuest","Id":31,"ParentNodeId":30,"TidTip":"Quest_501_ChildQuestTip_1_1"}"#,
                r#"{"Type":"QuestSucceed","Id":99,"ParentNodeId":1}"#,
            ]
            .into_iter()
            .enumerate()
            {
                conn.execute(
                    "INSERT INTO node_trees VALUES (0, 501, ?1, ?2)",
                    rusqlite::params![seq as i32, j],
                )
                .unwrap();
            }
            for (idx, tt) in [
                (0, "Quest_501_ChildQuestTip_1_1"),
                (1, "Quest_501_ChildQuestTip_1_3"),
                (2, "Quest_501_ChildQuestTip_1_2"),
            ] {
                conn.execute(
                    "INSERT INTO plot_handbook_steps VALUES (501, ?1, ?2, '', 0, 0)",
                    rusqlite::params![idx, tt],
                )
                .unwrap();
            }

            // Owner 502: external JSON override (sibling to assets.db) must win before heuristics.
            for (seq, j) in [
                r#"{"Type":"Sequence","Id":1,"ParentNodeId":0}"#,
                r#"{"Type":"ChildQuest","Id":10,"ParentNodeId":1,"TidTip":"Quest_502_ChildQuestTip_1_1"}"#,
                r#"{"Type":"ChildQuest","Id":20,"ParentNodeId":1,"TidTip":"Quest_502_ChildQuestTip_1_2"}"#,
                r#"{"Type":"ChildQuest","Id":30,"ParentNodeId":1,"TidTip":"Quest_502_ChildQuestTip_1_3"}"#,
                r#"{"Type":"QuestSucceed","Id":99,"ParentNodeId":1}"#,
            ]
            .into_iter()
            .enumerate()
            {
                conn.execute(
                    "INSERT INTO node_trees VALUES (0, 502, ?1, ?2)",
                    rusqlite::params![seq as i32, j],
                )
                .unwrap();
            }
        }

        std::fs::write(
            &ov_path,
            r#"{
              "quests": {
                "502": { "1": [30, 10, 20] }
              },
              "level_plays": {}
            }"#,
        )
        .unwrap();

        let db = AssetsDb::open(&db_path).unwrap();
        let store = LazyNodeStore::with_db(Arc::clone(&db), 0, "");

        let ord501 = children_ids(&store.get_owner_nodes(501).unwrap(), 1);
        assert_eq!(ord501, vec![29, 40, 20, 99]);

        let ord502 = children_ids(&store.get_owner_nodes(502).unwrap(), 1);
        assert_eq!(ord502, vec![30, 10, 20, 99]);

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn lp_146850007_146850008_and_quest_121000038_tidal_blight_order() {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let assets_db = manifest_dir.join("../../assets/assets.db");
        if !assets_db.exists() {
            return;
        }
        let db = AssetsDb::open(&assets_db).unwrap();
        let lps = LazyNodeStore::with_db(Arc::clone(&db), 1, "");
        let quests = LazyNodeStore::with_db(Arc::clone(&db), 0, "");

        let lp7 = lps.get_owner_nodes(146_850_007).unwrap();
        let seq7_1 = children_ids(&lp7, 1);
        assert_eq!(seq7_1, vec![191, 192, 193, 181, 172, 180]);
        assert_eq!(children_ids(&lp7, 183), vec![184, 186, 170, 171]);
        assert_eq!(children_ids(&lp7, 172), vec![173, 174, 175]);

        let lp8 = lps.get_owner_nodes(146_850_008).unwrap();
        assert_eq!(children_ids(&lp8, 1), vec![191, 192, 181, 172, 180]);
        assert_eq!(children_ids(&lp8, 190), vec![183, 185, 170, 171]);
        assert_eq!(children_ids(&lp8, 172), vec![173, 174, 175]);

        let q = quests.get_owner_nodes(121_000_038).unwrap();
        let s31 = children_ids(&q, 31);
        let s69 = children_ids(&q, 69);
        println!("s31 = {s31:?}");
        println!("s69 = {s69:?}");
        let p20 = s31.iter().position(|&x| x == 20).unwrap();
        let p210 = s31.iter().position(|&x| x == 210).unwrap();
        let p188 = s31.iter().position(|&x| x == 188).unwrap();
        let p26 = s31.iter().position(|&x| x == 26).unwrap();
        assert!(p20 < p210 && p210 < p188 && p188 < p26, "s31={s31:?}");
        let p212 = s69.iter().position(|&x| x == 212).unwrap();
        let p192 = s69.iter().position(|&x| x == 192).unwrap();
        let p54 = s69.iter().position(|&x| x == 54).unwrap();
        assert!(p212 < p192 && p192 < p54, "s69={s69:?}");
    }

    #[test]
    fn lp_131850000_parent43_order_and_ne_compare_entity_state() {
        // 1) Negated CompareEntityState (Compare: "Ne") must not record a positive
        //    check_entity_states dependency on the excluded state.
        let cond = serde_json::json!({
            "Type": 0,
            "Conditions": [{
                "Type": "CompareEntityState",
                "EntityId": 131_850_021,
                "Compare": "Ne",
                "State": "关卡.Common.状态.激活"
            }]
        });
        let mut sem = SlotSemantics::default();
        let mut cache = LookupCache::new(None);
        let mut vis = HashSet::new();
        sem.collect_condition(&cond["Conditions"][0], &mut cache, 131_850_000, &mut vis);
        assert!(
            sem.check_entity_states.is_empty(),
            "CompareEntityState(Ne, 激活) must not create positive check dep: {:?}",
            sem.check_entity_states
        );
        let mut sem2 = SlotSemantics::default();
        let wrapped = serde_json::json!({
            "Type": "CompareEntityState",
            "Conditions": [{
                "EntityId": 131_850_021,
                "Compare": "Ne",
                "State": "关卡.Common.状态.激活"
            }]
        });
        sem2.collect_condition(&wrapped, &mut cache, 131_850_000, &mut vis);
        assert!(
            sem2.check_entity_states.is_empty(),
            "wrapped CompareEntityState(Ne, 激活) must not create positive check dep: {:?}",
            sem2.check_entity_states
        );
        let mut term = SubtreeTermCausalInfo::default();
        scan_term_causal_cond(&cond, &mut term);
        assert!(
            term.wait_active_eids.is_empty(),
            "CompareEntityState(Ne, 激活) must not add wait_active_eids: {:?}",
            term.wait_active_eids
        );

        // 2) Verify LP 131850000 Sequence 43 order matches the drone spline & reboot chain.
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let assets_db = manifest_dir.join("../../assets/assets.db");
        if !assets_db.exists() {
            return;
        }
        let db = AssetsDb::open(&assets_db).unwrap();
        let lps = LazyNodeStore::with_db(Arc::clone(&db), 1, "");
        let lp = lps.get_owner_nodes(131_850_000).unwrap();
        let p43 = children_ids(&lp, 43);
        let p1 = children_ids(&lp, 1);
        let p40 = children_ids(&lp, 40);
        println!("LP 131850000 p1 = {p1:?}");
        println!("LP 131850000 p40 = {p40:?}");
        println!("LP 131850000 p43 = {p43:?}");
        assert_eq!(
            p1,
            vec![53, 5, 45, 6, 20, 26, 10, 11, 47, 40, 13, 14, 49, 51, 3]
        );
        assert_eq!(p40, vec![12, 52]);
        assert_eq!(p43, vec![38, 39, 42, 41, 15]);
    }

    #[test]
    fn audited_level_plays_order_and_do_interact_option_cond() {
        // 1) DoInteract AddOptions[].Option.Condition must record positive CompareEntityState deps.
        let do_interact = serde_json::json!({
            "Type": "DoInteract",
            "AddOptions": [{
                "EntityId": 151_000_089,
                "Option": {
                    "Condition": {
                        "Type": 0,
                        "Conditions": [{
                            "Type": "CompareEntityState",
                            "EntityId": 151_000_089,
                            "Compare": "Eq",
                            "State": "关卡.Common.状态.解锁"
                        }]
                    },
                    "Type": { "Type": "Actions", "Actions": [] }
                }
            }]
        });
        let mut sem = SlotSemantics::default();
        let mut cache = LookupCache::new(None);
        let mut vis = HashSet::new();
        sem.collect_condition(&do_interact, &mut cache, 151_850_015, &mut vis);
        assert_eq!(
            sem.check_entity_states,
            vec![(151_000_089, "关卡.Common.状态.解锁".to_string())]
        );

        // 2) Verify all 5 audited LevelPlay sequence orders against real assets.db.
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let assets_db = manifest_dir.join("../../assets/assets.db");
        if !assets_db.exists() {
            return;
        }
        let db = AssetsDb::open(&assets_db).unwrap();
        let lps = LazyNodeStore::with_db(Arc::clone(&db), 1, "");

        assert_eq!(
            children_ids(&lps.get_owner_nodes(122_000_359).unwrap(), 73),
            vec![122, 74, 129]
        );
        assert_eq!(
            children_ids(&lps.get_owner_nodes(142_900_082).unwrap(), 2),
            vec![3, 4, 8]
        );
        assert_eq!(
            children_ids(&lps.get_owner_nodes(151_850_015).unwrap(), 1),
            vec![4, 46, 54, 3]
        );
        assert_eq!(
            children_ids(&lps.get_owner_nodes(200_000_020).unwrap(), 42),
            vec![43, 26, 39, 27, 41, 33, 25, 45, 57, 29]
        );
        assert_eq!(
            children_ids(&lps.get_owner_nodes(242_750_000).unwrap(), 27),
            vec![44, 47, 30]
        );
    }
}
