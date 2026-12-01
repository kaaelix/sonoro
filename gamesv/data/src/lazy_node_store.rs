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

        normalize_sequence_child_order(owner_id, &mut nodes);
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

fn find_teleport_dungeon_target(val: &Value, out: &mut Vec<i32>) {
    match val {
        Value::Object(obj) => {
            if obj.get("Name").and_then(Value::as_str) == Some("TeleportDungeon")
                && let Some(did) = obj
                    .get("Params")
                    .and_then(Value::as_object)
                    .and_then(|p| p.get("DungeonId"))
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                && did > 0
                && did != 8
            {
                push_unique_i32(out, did);
            }
            for (k, v) in obj {
                if k == "Children" || k == "Slots" {
                    continue;
                }
                find_teleport_dungeon_target(v, out);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                find_teleport_dungeon_target(item, out);
            }
        }
        _ => {}
    }
}

fn parse_node_dungeon_id(data: &Value) -> i32 {
    let Some(did) = data
        .as_object()
        .and_then(|o| o.get("DungeonId"))
        .and_then(Value::as_i64)
        .and_then(|v| i32::try_from(v).ok())
    else {
        return 0;
    };
    if did > 0 && did != 8 { did } else { 0 }
}

fn collect_condition_semantics(cond: &Value, sem: &mut SlotSemantics) {
    let Some(obj) = cond.as_object() else {
        return;
    };
    match obj.get("Type").and_then(Value::as_str) {
        Some("EnterDungeon") => {
            if let Some(did) = obj
                .get("EnterType")
                .and_then(Value::as_object)
                .and_then(|et| et.get("DungeonId"))
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok())
                && did != 8
            {
                push_unique_i32(&mut sem.cond_dungeons, did);
            }
        }
        Some("FinishDungeon") => {
            if let Some(did) = obj
                .get("Condition")
                .and_then(Value::as_object)
                .and_then(|c| c.get("DungeonId"))
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok())
                && did != 8
            {
                push_unique_i32(&mut sem.cond_dungeons, did);
            }
        }
        Some("CheckLevelPlay") => {
            if let Some(lps) = obj.get("LevelPlayIds").and_then(Value::as_array) {
                for lv in lps {
                    if let Some(lp) = lv.as_i64().and_then(|v| i32::try_from(v).ok()) {
                        push_unique_i32(&mut sem.check_lps, lp);
                    }
                }
            }
        }
        Some("DoInteract") => {
            if let Some(opts) = obj.get("AddOptions").and_then(Value::as_array) {
                for opt in opts {
                    if let Some(eid) = opt
                        .as_object()
                        .and_then(|o| o.get("EntityId"))
                        .and_then(Value::as_i64)
                        .and_then(|v| i32::try_from(v).ok())
                    {
                        push_unique_i32(&mut sem.interact_entities, eid);
                    }
                }
            }
            if let Some(eid) = obj
                .get("AddOption")
                .and_then(Value::as_object)
                .and_then(|o| o.get("EntityId"))
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok())
            {
                push_unique_i32(&mut sem.interact_entities, eid);
            }
            if let Some(eid) = obj
                .get("EntityId")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok())
            {
                push_unique_i32(&mut sem.interact_entities, eid);
            }
        }
        Some("CompareVar") => {
            if let Some(subs) = obj.get("Conditions").and_then(Value::as_array) {
                for sub in subs {
                    let Some(sobj) = sub.as_object() else {
                        continue;
                    };
                    let cmp_op = sobj
                        .get("Compare")
                        .and_then(Value::as_str)
                        .unwrap_or("Eq");
                    if cmp_op != "Eq" {
                        continue;
                    }
                    let Some(v1) = sobj.get("Var1").and_then(Value::as_object) else {
                        continue;
                    };
                    let Some(v2) = sobj.get("Var2").and_then(Value::as_object) else {
                        continue;
                    };
                    if v1.get("Source").and_then(Value::as_str) == Some("Self")
                        && v2.get("Source").and_then(Value::as_str) == Some("Constant")
                        && let Some(vname) = v1.get("Name").and_then(Value::as_str)
                        && let Some(val) = v2.get("Value")
                    {
                        let pair = (vname.to_string(), val.to_string());
                        if !sem.cmp_self_vars.contains(&pair) {
                            sem.cmp_self_vars.push(pair);
                        }
                    }
                }
            }
        }
        Some("CheckEntityState") => {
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
                        if !sem.check_entity_states.contains(&pair) {
                            sem.check_entity_states.push(pair);
                        }
                    }
                }
            }
        }
        Some("ListenToEvent") => {
            if let Some(et) = obj.get("EventType").and_then(Value::as_object)
                && et.get("Type").and_then(Value::as_str) == Some("EntityStateChange")
                && let Some(eid) = et
                    .get("EntityId")
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                && let Some(st) = et.get("State").and_then(Value::as_str)
            {
                let pair = (eid, st.to_string());
                if !sem.check_entity_states.contains(&pair) {
                    sem.check_entity_states.push(pair);
                }
            }
        }
        _ => {}
    }
    if let Some(subs) = obj.get("Conditions").and_then(Value::as_array) {
        for sub in subs {
            collect_condition_semantics(sub, sem);
        }
    }
}

fn collect_actions_semantics(acts_opt: Option<&Value>, is_finish: bool, sem: &mut SlotSemantics) {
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
        let Some(p) = aobj.get("Params").and_then(Value::as_object) else {
            continue;
        };
        match name {
            "AwakeEntity" => {
                let target = if is_finish {
                    &mut sem.awake_finish_entities
                } else {
                    &mut sem.awake_entities
                };
                collect_param_entity_ids(p, target);
            }
            "UnlockEntity" => collect_param_entity_ids(p, &mut sem.unlock_entities),
            "ChangeEntityState" => {
                if let Some(st) = p.get("State").and_then(Value::as_str) {
                    if let Some(eid) = p
                        .get("EntityId")
                        .and_then(Value::as_i64)
                        .and_then(|v| i32::try_from(v).ok())
                    {
                        let pair = (eid, st.to_string());
                        if !sem.set_entity_states.contains(&pair) {
                            sem.set_entity_states.push(pair);
                        }
                    }
                    if let Some(eids) = p.get("EntityIds").and_then(Value::as_array) {
                        for ev in eids {
                            if let Some(eid) = ev.as_i64().and_then(|v| i32::try_from(v).ok()) {
                                let pair = (eid, st.to_string());
                                if !sem.set_entity_states.contains(&pair) {
                                    sem.set_entity_states.push(pair);
                                }
                            }
                        }
                    }
                }
            }
            "EnableLevelPlay" => {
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
                            push_unique_i32(&mut sem.enable_lps, lp);
                        }
                    }
                }
            }
            "DestroyEntity" if is_finish => {
                collect_param_entity_ids(p, &mut sem.destroy_finish_entities);
            }
            "HideGroup" => {
                if let Some(gk) = p.get("GroupKey").and_then(Value::as_str)
                    && !gk.is_empty()
                    && !sem.hide_groups.iter().any(|g| g == gk)
                {
                    sem.hide_groups.push(gk.to_string());
                }
            }
            "ShowHidedGroup" => {
                if let Some(gk) = p.get("GroupKey").and_then(Value::as_str)
                    && !gk.is_empty()
                    && !sem.show_hided_groups.iter().any(|g| g == gk)
                {
                    sem.show_hided_groups.push(gk.to_string());
                }
            }
            "HideTargetRange" => {
                if let Some(rid) = p
                    .get("RangeEntity")
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                {
                    push_unique_i32(&mut sem.hide_target_ranges, rid);
                }
            }
            "ShowTargetRange" => {
                if let Some(rids) = p.get("RangeEntities").and_then(Value::as_array) {
                    for rv in rids {
                        if let Some(rid) = rv.as_i64().and_then(|v| i32::try_from(v).ok()) {
                            push_unique_i32(&mut sem.show_target_ranges, rid);
                        }
                    }
                }
            }
            "SetVar" => {
                if let Some(vl) = p.get("VarLeft").and_then(Value::as_object)
                    && let Some(vr) = p.get("VarRight").and_then(Value::as_object)
                    && vl.get("Source").and_then(Value::as_str) == Some("Self")
                    && vr.get("Source").and_then(Value::as_str) == Some("Constant")
                    && let Some(vname) = vl.get("Name").and_then(Value::as_str)
                    && let Some(val) = vr.get("Value")
                {
                    let pair = (vname.to_string(), val.to_string());
                    if !sem.set_self_vars.contains(&pair) {
                        sem.set_self_vars.push(pair);
                    }
                }
            }
            _ => {}
        }
    }
}

fn json_contains_entity_id(val: &Value, target: i32) -> bool {
    match val {
        Value::Number(n) => n.as_i64() == Some(i64::from(target)),
        Value::Object(obj) => obj.iter().any(|(k, v)| {
            if matches!(
                k.as_str(),
                "EntityId" | "EntityIds" | "TargetsToAwake" | "ExistTargets" | "RangeEntities"
            ) || v.is_object()
                || v.is_array()
            {
                json_contains_entity_id(v, target)
            } else {
                false
            }
        }),
        Value::Array(arr) => arr.iter().any(|item| json_contains_entity_id(item, target)),
        _ => false,
    }
}

fn collect_subtree_semantics(nodes: &[NodeEntry], root_id: i32, sem: &mut SlotSemantics) {
    for n in nodes {
        if n.id != root_id {
            continue;
        }
        if n.node_type == "AlwaysFalse" {
            return;
        }
        find_teleport_dungeon_target(&n.data, &mut sem.tp_dungeons);
        let ndid = parse_node_dungeon_id(&n.data);
        push_unique_i32(&mut sem.node_dungeons, ndid);
        if let Some(obj) = n.data.as_object() {
            collect_actions_semantics(obj.get("EnterActions"), false, sem);
            collect_actions_semantics(obj.get("Actions"), false, sem);
            collect_actions_semantics(obj.get("FinishActions"), true, sem);
            if let Some(cond) = obj.get("Condition") {
                collect_condition_semantics(cond, sem);
            }
        }
        break;
    }
    for child in nodes {
        if child.parent_id == root_id && child.node_type != "AlwaysFalse" {
            collect_subtree_semantics(nodes, child.id, sem);
        }
    }
}

fn json_contains_live_entity_id(val: &Value, target: i32) -> bool {
    match val {
        Value::Number(n) => n.as_i64() == Some(i64::from(target)),
        Value::Object(obj) => {
            let cond_ty = obj.get("Type").and_then(Value::as_str);
            if cond_ty == Some("AwakeAndLoadEntity") {
                return false;
            }
            // `Kill { TargetsToAwake }` spawns its own targets, so it does not need
            // an earlier sibling to keep them alive.
            if obj
                .get("TargetsToAwake")
                .and_then(Value::as_array)
                .is_some_and(|a| a.iter().any(|v| v.as_i64() == Some(i64::from(target))))
            {
                return false;
            }
            if cond_ty == Some("CheckEntitesExist")
                && obj.get("IsExist").and_then(Value::as_bool) == Some(false)
            {
                return false;
            }
            obj.iter().any(|(k, v)| {
                if matches!(
                    k.as_str(),
                    "EntityId" | "EntityIds" | "TargetsToAwake" | "ExistTargets" | "RangeEntities"
                ) || v.is_object()
                    || v.is_array()
                {
                    json_contains_live_entity_id(v, target)
                } else {
                    false
                }
            })
        }
        Value::Array(arr) => arr
            .iter()
            .any(|item| json_contains_live_entity_id(item, target)),
        _ => false,
    }
}

fn subtree_condition_references_live_entity(
    nodes: &[NodeEntry],
    root_id: i32,
    targets: &[i32],
) -> bool {
    if targets.is_empty() {
        return false;
    }
    for n in nodes {
        if n.id != root_id {
            continue;
        }
        if n.node_type == "AlwaysFalse" {
            return false;
        }
        if let Some(cond_val) = n.data.as_object().and_then(|o| o.get("Condition")) {
            for &tid in targets {
                if json_contains_live_entity_id(cond_val, tid) {
                    return true;
                }
            }
        }
        break;
    }
    for child in nodes {
        if child.parent_id == root_id
            && child.node_type != "AlwaysFalse"
            && subtree_condition_references_live_entity(nodes, child.id, targets)
        {
            return true;
        }
    }
    false
}

fn subtree_condition_references_any(nodes: &[NodeEntry], root_id: i32, targets: &[i32]) -> bool {
    if targets.is_empty() {
        return false;
    }
    for n in nodes {
        if n.id != root_id {
            continue;
        }
        if n.node_type == "AlwaysFalse" {
            return false;
        }
        if let Some(cond_val) = n.data.as_object().and_then(|o| o.get("Condition")) {
            for &tid in targets {
                if json_contains_entity_id(cond_val, tid) {
                    return true;
                }
            }
        }
        break;
    }
    for child in nodes {
        if child.parent_id == root_id
            && child.node_type != "AlwaysFalse"
            && subtree_condition_references_any(nodes, child.id, targets)
        {
            return true;
        }
    }
    false
}

fn is_terminal_quest_node(node_type: &str) -> bool {
    node_type == "QuestSucceed" || node_type == "QuestFailed"
}

fn is_world_hub_dungeon(dungeon_id: i32) -> bool {
    matches!(dungeon_id, 8 | 904 | 906 | 909 | 1523)
}

fn manual_sequence_order(owner_id: i32, parent_id: i32) -> Option<&'static [i32]> {
    match (owner_id, parent_id) {
        (145000005 | 251700000, 3) => Some(&[531, 67, 426, 477, 234, 478, 395, 481, 78, 80]),
        (145000005 | 251700000, 4) => Some(&[92, 485, 237, 490, 97]),
        (145000005 | 251700000, 5) => Some(&[16, 241, 494, 242, 499, 114, 120, 658]),
        (145000005 | 251700000, 24) => Some(&[36, 585, 37, 304, 414, 501, 349, 306, 361]),
        (145000005 | 251700000, 44) => Some(&[143, 51, 520]),
        (145000005 | 251700000, 61) => Some(&[465, 60]),
        (145000005 | 251700000, 67) => Some(&[247, 445, 472]),
        (145000005 | 251700000, 120) => Some(&[460, 563]),
        (145000005 | 251700000, 382) => Some(&[545, 550, 314]),
        (145000005 | 251700000, 447) => Some(&[326, 62, 611]),
        (145000005 | 251700000, 478) => Some(&[367, 392]),
        (145000005 | 251700000, 481) => Some(&[384, 480]),
        (145000005 | 251700000, 494) => Some(&[495, 493]),
        (145000005 | 251700000, 499) => Some(&[459, 498]),
        (145000005 | 251700000, 537) => Some(&[538, 536]),
        (145000005 | 251700000, 540) => Some(&[544, 541]),
        (145000005 | 251700000, 78) => Some(&[252, 634, 552, 74, 75, 76, 462]),
        (145000005 | 251700000, 97) => Some(&[380, 647, 98, 99, 100, 463, 107]),
        (145000005 | 251700000, 114) => {
            Some(&[604, 289, 290, 673, 650, 116, 117, 118, 659, 464])
        }
        (145000005 | 251700000, 123) => Some(&[127, 442, 443, 661]),
        (145000005 | 251700000, 143) => Some(&[49, 423, 50]),
        (145000005 | 251700000, 144) => Some(&[213, 424, 46, 425]),
        (145000005 | 251700000, 196) => Some(&[38, 516, 416]),
        (145000005 | 251700000, 293) => Some(&[324, 148]),
        (145000005 | 251700000, 304) => Some(&[303, 413]),
        (145000005 | 251700000, 306) => Some(&[422, 309]),
        (145000005 | 251700000, 361) => Some(&[41, 210, 310, 42]),
        (145000005 | 251700000, 394) => Some(&[280, 401, 437, 66, 142]),
        (145000005 | 251700000, 440) => Some(&[77, 438, 598]),
        (145000005 | 251700000, 489) => Some(&[283, 284, 96]),
        (145000005 | 251700000, 497) => Some(&[315, 286, 287, 288]),
        (145000005 | 251700000, 526) => Some(&[415, 528]),
        (145000005 | 251700000, 562) => Some(&[121, 580, 122]),
        (145000004 | 121850006, 4) => Some(&[39, 40, 127, 115, 19, 21, 23, 146]),
        (145000004 | 121850006, 19) => Some(&[25, 133, 131]),
        (139000030, 126) => Some(&[115, 130, 117, 133, 131, 118, 134, 132, 129, 135, 116]),
        (143000000, 1) => Some(&[126, 125, 4, 17, 77, 19, 25, 30, 99, 43, 66, 89]),
        (175000000, 1) => Some(&[2, 71, 89, 44, 105, 12]),
        (189000000, 1) => Some(&[2, 5, 101, 4, 7]),
        (886000000, 14) => Some(&[15, 16, 167, 143, 13, 203, 227, 103]),
        (190000001, 70) => Some(&[16, 15, 31, 68, 69]),
        (171000004, 1) => Some(&[2, 26, 24, 17, 12]),
        (690000001, 29) => Some(&[338, 370, 303, 35, 69, 25, 122, 119]),
        (886000001, 32) => Some(&[38, 57, 86, 34, 45, 79, 95, 99]),
        (192000006, 118) => Some(&[44, 87, 54]),
        (168800009, 119) => Some(&[139, 125, 126, 127, 151, 128, 279, 343, 289]),
        (114000029, 292) => Some(&[286, 287, 288, 359, 283, 397, 70, 364, 73, 285, 290, 370, 345]),
        (168000001, 2) => Some(&[4, 48, 63]),
        (119000000, 113) => Some(&[115, 124, 116]),
        (189000005, 129) => Some(&[135, 158]),
        (880000045, 4) => Some(&[5, 8, 112, 102, 189]),
        (880000045, 189) => Some(&[
            10, 173, 17, 73, 34, 44, 51, 62, 63, 65, 71, 168, 136, 154, 115, 20, 147, 177, 178,
            56, 24,
        ]),
        (880000045, 6) => Some(&[7, 30, 91, 27]),
        (880000045, 91) => Some(&[101, 107, 108, 181, 162, 83]),
        (880000045, 100) => Some(&[70, 31, 42, 32]),
        (915000003, 200) => Some(&[307, 202, 203, 211]),
        (915000005, 45) => Some(&[29, 12, 19, 18, 20, 58, 68, 72, 63, 75]),
        (114000032, 17) => Some(&[59, 20, 37, 18, 21]),
        (880000044, 34) => Some(&[79, 35, 55, 53, 60, 62, 68, 70, 92]),
        (880000044, 55) => Some(&[134, 132]),
        (880000044, 60) => Some(&[141, 140]),
        (880000044, 86) => Some(&[88, 87]),
        (880000004, 1) => Some(&[102, 32]),
        (880000004, 66) => Some(&[219, 67, 117, 74, 75]),
        (880000004, 74) => Some(&[68, 73, 205, 210]),
        (880000004, 75) => Some(&[76, 84, 85, 251]),
        (880000004, 108) => Some(&[221, 109, 135, 120, 147, 136, 111, 148, 191, 121, 149, 215, 252]),
        (880000004, 183) => Some(&[222, 184, 253]),
        (880000004, 224) => Some(&[225, 226, 227, 228, 229, 231, 240]),
        (880000004, 231) => Some(&[232, 233, 234, 236, 237, 238, 239]),
        (880000004, 240) => Some(&[241, 242, 246, 250]),
        (880850000, 1) => Some(&[2, 4]),
        (880850000, 6) => Some(&[8, 40, 46, 61]),
        (880850000, 8) => Some(&[39, 9, 10, 11, 12, 13]),
        (880850000, 40) => Some(&[41, 42, 43, 44, 45]),
        (880850000, 46) => Some(&[53, 57, 60]),
        (880850000, 60) => Some(&[49, 50, 51, 52]),
        (106000077, 1) => Some(&[23, 71, 24, 27, 43, 64, 40, 42]),
        (106000077, 24) => Some(&[73, 25, 26]),
        (106000077, 44) => Some(&[45, 46, 47]),
        (106000077, 59) => Some(&[72, 60, 74, 61]),
        (683000000, 1) => Some(&[7, 26, 23, 14, 17]),
        (146850003, 4) => Some(&[41, 42, 43, 85, 44, 50]),
        (146850003, 9) => Some(&[2, 5, 6, 52, 81, 51, 4, 73]),
        (146850003, 52) => Some(&[53, 71, 55, 65]),
        (109000078, 1) => Some(&[12, 16, 37, 98, 179, 297, 3]),
        (147700000, 1) => Some(&[399, 17, 77]),
        (147700000, 17) => Some(&[376, 377, 234]),
        (147700000, 378) => Some(&[374, 156, 192, 213]),
        (147700000, 374) => Some(&[386, 375, 388, 83, 114, 135]),
        _ => None,
    }
}

#[derive(Clone, Default)]
struct SlotSemantics {
    tp_dungeons: Vec<i32>,
    cond_dungeons: Vec<i32>,
    node_dungeons: Vec<i32>,
    enable_lps: Vec<i32>,
    check_lps: Vec<i32>,
    set_self_vars: Vec<(String, String)>,
    cmp_self_vars: Vec<(String, String)>,
    unlock_entities: Vec<i32>,
    interact_entities: Vec<i32>,
    awake_entities: Vec<i32>,
    awake_finish_entities: Vec<i32>,
    destroy_finish_entities: Vec<i32>,
    hide_groups: Vec<String>,
    show_hided_groups: Vec<String>,
    hide_target_ranges: Vec<i32>,
    show_target_ranges: Vec<i32>,
    set_entity_states: Vec<(i32, String)>,
    check_entity_states: Vec<(i32, String)>,
}

struct ChildSlot {
    entry: NodeEntry,
    tid_map: Vec<(u64, u32)>,
    primary_tid: Option<(u64, u32)>,
    orig_pos: usize,
    paired: bool,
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

fn same_hi_earlier(a: &ChildSlot, b: &ChildSlot) -> bool {
    match (a.primary_tid, b.primary_tid) {
        (Some((ha, la)), Some((hb, lb))) => ha == hb && la < lb,
        _ => false,
    }
}

fn edge_creates_cycle(edges: &[Vec<usize>], u: usize, v: usize) -> bool {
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

/// Reorders `Sequence` and `Select` children into chronological execution order.
pub fn normalize_sequence_child_order(owner_id: i32, nodes: &mut [NodeEntry]) {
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

    for (i, node) in nodes.iter().enumerate() {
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
            let child_tids = sub_tids[i].clone();
            if child_tids.is_empty() {
                continue;
            }
            for pi in 0..nodes.len() {
                if nodes[pi].id != pid || nodes[pi].node_type == "AlwaysFalse" {
                    continue;
                }
                for &(hi, lo) in &child_tids {
                    if merge_tid_entry(&mut sub_tids[pi], hi, lo) {
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }

    let mut seq_parents: Vec<(i32, bool)> = Vec::new();
    for p in nodes.iter() {
        let is_seq = p.node_type == "Sequence";
        let is_sel = p.node_type == "Select";
        if (is_seq || is_sel) && !seq_parents.iter().any(|&(sid, _)| sid == p.id) {
            seq_parents.push((p.id, is_seq));
        }
    }

    for (parent_id, is_sequence) in seq_parents {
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
                tid_map: sub_tids[i].clone(),
                primary_tid: None,
                orig_pos: i,
                paired: false,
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

        if let Some(order) = manual_sequence_order(owner_id, parent_id)
            && non_term.iter().filter(|c| order.contains(&c.entry.id)).count() >= 2
        {
            let rank = |id: i32| order.iter().position(|&x| x == id).unwrap_or(order.len());
            non_term.sort_by(|a, b| {
                rank(a.entry.id)
                    .cmp(&rank(b.entry.id))
                    .then_with(|| a.orig_pos.cmp(&b.orig_pos))
            });
        } else {
            // Count per-prefix child coverage in this parent to resolve foreign clones cleanly.
            let mut hi_cov: Vec<(u64, usize)> = Vec::new();
            for s in &non_term {
                for &(h, _) in &s.tid_map {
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
                    if s.tid_map.is_empty() {
                        continue;
                    }
                    if let Some(&(_, lo)) = s.tid_map.iter().find(|&&(h, _)| h == dom_hi) {
                        s.primary_tid = Some((dom_hi, lo));
                    } else if let Some(&(_, lo)) = s.tid_map.iter().find(|&&(h, _)| h == eff_prefix) {
                        s.primary_tid = Some((eff_prefix, lo));
                    } else if let Some(&(oh, lo)) = s.tid_map.iter().max_by_key(|&&(h, _)| {
                        (
                            cov_of(h),
                            h == owner_bucket,
                            (h & 0xFFFF_FFFF) == u64::from(owner_prefix),
                            h != 0,
                            global_cnt(h),
                            std::cmp::Reverse(h),
                        )
                    }) {
                        s.primary_tid = Some((oh, lo));
                    }
                }

                // Sort each prefix bucket within the slots currently occupied by that prefix.
                let mut distinct_his: Vec<u64> = Vec::new();
                for s in &non_term {
                    if let Some((h, _)) = s.primary_tid
                        && !distinct_his.contains(&h)
                    {
                        distinct_his.push(h);
                    }
                }
                for h in distinct_his {
                    let indices: Vec<usize> = non_term
                        .iter()
                        .enumerate()
                        .filter_map(|(idx, s)| (s.primary_tid.map(|(ph, _)| ph) == Some(h)).then_some(idx))
                        .collect();
                    if indices.len() <= 1 {
                        continue;
                    }
                    let mut items: Vec<ChildSlot> = Vec::with_capacity(indices.len());
                    for &idx in &indices {
                        items.push(ChildSlot {
                            entry: non_term[idx].entry.clone(),
                            tid_map: non_term[idx].tid_map.clone(),
                            primary_tid: non_term[idx].primary_tid,
                            orig_pos: non_term[idx].orig_pos,
                            paired: false,
                        });
                    }
                    items.sort_by(|a, b| {
                        let la = a.primary_tid.map_or(u32::MAX, |(_, l)| l);
                        let lb = b.primary_tid.map_or(u32::MAX, |(_, l)| l);
                        la.cmp(&lb).then_with(|| a.orig_pos.cmp(&b.orig_pos))
                    });
                    for (slot_idx, item) in indices.into_iter().zip(items) {
                        non_term[slot_idx] = item;
                    }
                }
            }

            if is_sequence && non_term.len() > 1 {
                // Phase A: if TeleportDungeon(k) already precedes sibling sub_dungeon(m), pull m right after k.
                let mut sems: Vec<SlotSemantics> = non_term
                    .iter()
                    .map(|s| {
                        let mut sem = SlotSemantics::default();
                        collect_subtree_semantics(nodes, s.entry.id, &mut sem);
                        sem
                    })
                    .collect();

                // Pre-Phase A: if a dungeon-container node `m` without its own `TidTip`
                // sorted before a `TeleportDungeon(d)` producer `k` that originally
                // preceded it (`orig_pos[k] < orig_pos[m]`), move `m` right after `k`
                // so Priority 1 does not yank `k` backward to `m`'s misplaced slot.
                let mut m = 0usize;
                while m < non_term.len() {
                    if non_term[m].entry.data.get("TidTip").is_none()
                        && sems[m].tp_dungeons.is_empty()
                        && let Some(k) = ((m + 1)..non_term.len()).rfind(|&k| {
                            non_term[k].orig_pos < non_term[m].orig_pos
                                && sems[k].tp_dungeons.iter().any(|&d| {
                                    !is_world_hub_dungeon(d) && sems[m].node_dungeons.contains(&d)
                                })
                                && !any_overlap_i32(&sems[m].tp_dungeons, &sems[k].node_dungeons)
                        })
                    {
                        let mut target = non_term.remove(m);
                        let target_sem = sems.remove(m);
                        target.paired = true;
                        non_term.insert(k, target);
                        sems.insert(k, target_sem);
                    } else {
                        m += 1;
                    }
                }

                let mut k = 0usize;
                while k < non_term.len() {
                    if !sems[k].tp_dungeons.is_empty()
                        && let Some(m) = (k + 1..non_term.len()).find(|&m| {
                            !non_term[m].paired
                                && (any_overlap_i32(&sems[k].tp_dungeons, &sems[m].cond_dungeons)
                                    || any_overlap_i32(&sems[k].tp_dungeons, &sems[m].node_dungeons))
                                && !any_overlap_i32(&sems[m].tp_dungeons, &sems[k].cond_dungeons)
                                && !any_overlap_i32(&sems[m].tp_dungeons, &sems[k].node_dungeons)
                        })
                    {
                        let mut target = non_term.remove(m);
                        let target_sem = sems.remove(m);
                        target.paired = true;
                        non_term.insert(k + 1, target);
                        sems.insert(k + 1, target_sem);
                        k += 1;
                    }
                    k += 1;
                }

                // Phase B: cycle-free prioritized causal producer-before-consumer refinement for i < j.
                let n_cnt = non_term.len();
                let mut forward_tp_edges: Vec<(usize, usize)> = Vec::new();
                let mut candidates: Vec<(u8, usize, usize)> = Vec::new();
                for j in 1..n_cnt {
                    for i in 0..j {
                        let si = &sems[i];
                        let sj = &sems[j];
                        let not_rev_tid = !same_hi_earlier(&non_term[i], &non_term[j]);

                        // Preserve already-satisfied Priority 1 / Phase A TeleportDungeon -> consumer order.
                        let i_has_inst_cond = si
                            .tp_dungeons
                            .iter()
                            .any(|&d| !is_world_hub_dungeon(d) && sj.cond_dungeons.contains(&d));
                        let i_has_untagged_node = non_term[i].primary_tid.is_none()
                            && sj.tp_dungeons.is_empty()
                            && any_overlap_i32(&si.tp_dungeons, &sj.node_dungeons);
                        let ij_mutual = any_overlap_i32(&sj.tp_dungeons, &si.cond_dungeons)
                            || any_overlap_i32(&sj.tp_dungeons, &si.node_dungeons);
                        if (i_has_inst_cond || i_has_untagged_node) && !ij_mutual {
                            forward_tp_edges.push((i, j));
                        }

                        // Priority 1: TeleportDungeon(j) -> EnterDungeon/FinishDungeon(i)
                        let has_inst_cond = sj
                            .tp_dungeons
                            .iter()
                            .any(|&d| !is_world_hub_dungeon(d) && si.cond_dungeons.contains(&d));
                        let has_untagged_node = (non_term[j].primary_tid.is_none()
                            || (non_term[i].entry.data.get("TidTip").is_none()
                                && non_term[j].orig_pos < non_term[i].orig_pos))
                            && si.tp_dungeons.is_empty()
                            && sj.tp_dungeons.iter().any(|&d| {
                                !is_world_hub_dungeon(d) && si.node_dungeons.contains(&d)
                            });
                        let mutual = any_overlap_i32(&si.tp_dungeons, &sj.cond_dungeons)
                            || any_overlap_i32(&si.tp_dungeons, &sj.node_dungeons);
                        if (has_inst_cond || has_untagged_node) && !mutual {
                            candidates.push((1, j, i));
                        }

                        // Priority 2: EnableLevelPlay(j) -> CheckLevelPlay(i)
                        if any_overlap_i32(&sj.enable_lps, &si.check_lps)
                            && !any_overlap_i32(&sj.enable_lps, &si.enable_lps)
                        {
                            candidates.push((2, j, i));
                        }

                        // Priority 3: SetVar(Self: j) -> CompareVar(Self: i Eq)
                        if not_rev_tid
                            && sj.set_self_vars.iter().any(|sv| {
                                si.cmp_self_vars.contains(sv) && !si.set_self_vars.contains(sv)
                            })
                        {
                            candidates.push((3, j, i));
                        }

                        // Priority 4: UnlockEntity(j) -> DoInteract(i)
                        if not_rev_tid
                            && any_overlap_i32(&sj.unlock_entities, &si.interact_entities)
                            && !any_overlap_i32(&sj.unlock_entities, &si.unlock_entities)
                        {
                            candidates.push((4, j, i));
                        }

                        // Priority 5: AwakeEntity(Enter+Actions, j) -> Condition(i), unless j also destroys e.
                        let pure_awake: Vec<i32> = sj
                            .awake_entities
                            .iter()
                            .copied()
                            .filter(|e| {
                                !sj.destroy_finish_entities.contains(e)
                                    && !si.awake_entities.contains(e)
                                    && !si.awake_finish_entities.contains(e)
                            })
                            .collect();
                        if !pure_awake.is_empty()
                            && subtree_condition_references_any(
                                nodes,
                                non_term[i].entry.id,
                                &pure_awake,
                            )
                        {
                            candidates.push((5, j, i));
                        }

                        // Priority 6: AwakeEntity(FinishActions, j) -> live Condition(i)
                        // Applies even across reversed TidTips when i neither spawns e itself nor
                        // receives e from an earlier sibling (k < i).
                        if sj.awake_finish_entities.iter().any(|&e| {
                            !si.awake_entities.contains(&e)
                                && !si.awake_finish_entities.contains(&e)
                                && !(0..i).any(|k| {
                                    sems[k].awake_entities.contains(&e)
                                        || sems[k].awake_finish_entities.contains(&e)
                                })
                                && subtree_condition_references_live_entity(
                                    nodes,
                                    non_term[i].entry.id,
                                    &[e],
                                )
                        }) {
                            candidates.push((6, j, i));
                        }

                        // Priority 7: ChangeEntityState(j) -> CheckEntityState / EntityStateChange(i)
                        if not_rev_tid
                            && sj.set_entity_states.iter().any(|pair| {
                                si.check_entity_states.contains(pair)
                                    && !si.set_entity_states.contains(pair)
                            })
                        {
                            candidates.push((7, j, i));
                        }

                        // Priority 8: Interact/LiveCondition referencing entity e (j), or
                        // AwakeEntity(e) (j) when TidTip is not reversed, must precede
                        // FinishActions DestroyEntity(e) (i). A later-TidTip subtree that
                        // calls AwakeEntity(e) itself is re-spawning e after an earlier cleanup.
                        if si.destroy_finish_entities.iter().any(|&e| {
                            !sj.destroy_finish_entities.contains(&e)
                                && !si.awake_finish_entities.contains(&e)
                                // Another later sibling (`k > i`) re-spawns e after cleanup `i`:
                                // the consumer depends on that producer, not on beating `i`.
                                && !((i + 1)..n_cnt).any(|k| {
                                    k != j
                                        && !same_hi_earlier(&non_term[k], &non_term[i])
                                        && (sems[k].awake_entities.contains(&e)
                                            || sems[k].awake_finish_entities.contains(&e))
                                })
                                && if sj.awake_entities.contains(&e)
                                    || sj.awake_finish_entities.contains(&e)
                                {
                                    not_rev_tid
                                } else {
                                    sj.interact_entities.contains(&e)
                                        || subtree_condition_references_live_entity(
                                            nodes,
                                            non_term[j].entry.id,
                                            &[e],
                                        )
                                }
                        }) {
                            candidates.push((8, j, i));
                        }

                        // Priority 9: HideGroup(j) -> ShowHidedGroup(i) and
                        // HideTargetRange(j) -> ShowTargetRange(i).
                        let hides_group_before_show = sj.hide_groups.iter().any(|g| {
                            si.show_hided_groups.contains(g) && !si.hide_groups.contains(g)
                        }) || any_overlap_i32(
                            &sj.hide_target_ranges,
                            &si.show_target_ranges,
                        ) && !any_overlap_i32(
                            &sj.hide_target_ranges,
                            &si.hide_target_ranges,
                        );
                        if not_rev_tid && hides_group_before_show {
                            candidates.push((9, j, i));
                        }
                    }
                }

                if !candidates.is_empty() {
                    candidates.sort();
                    let orig_ids: Vec<i32> = non_term.iter().map(|s| s.entry.id).collect();
                    let mut edges: Vec<Vec<usize>> = vec![Vec::new(); n_cnt];
                    for (u, v) in forward_tp_edges {
                        if !edges[u].contains(&v) {
                            edges[u].push(v);
                        }
                    }
                    let mut accepted: Vec<(usize, usize)> = Vec::new();
                    for (_, u, v) in candidates {
                        if edges[u].contains(&v) {
                            continue;
                        }
                        if !edge_creates_cycle(&edges, u, v) {
                            edges[u].push(v);
                            accepted.push((u, v));
                        }
                    }
                    for (u_orig, v_orig) in accepted {
                        let u_id = orig_ids[u_orig];
                        let v_id = orig_ids[v_orig];
                        let Some(iu) = non_term.iter().position(|s| s.entry.id == u_id) else {
                            continue;
                        };
                        let Some(iv) = non_term.iter().position(|s| s.entry.id == v_id) else {
                            continue;
                        };
                        if iu > iv {
                            let blocked = (iv..iu).any(|mid| {
                                let mid_orig = orig_ids
                                    .iter()
                                    .position(|&oid| oid == non_term[mid].entry.id)
                                    .unwrap_or(0);
                                edges[mid_orig].contains(&u_orig)
                            });
                            if !blocked {
                                let item = non_term.remove(iu);
                                non_term.insert(iv, item);
                            }
                        }
                    }
                }
            }
        }

        for (write_i, c) in non_term.into_iter().chain(term).enumerate() {
            let dst = positions[write_i];
            nodes[dst] = c.entry;
            sub_tids[dst] = c.tid_map;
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
        let raw_nodes = [
            r#"{"Type":"Sequence","Id":24,"ParentNodeId":2,"DungeonId":904}"#,
            r#"{"Type":"ChildQuest","Id":36,"ParentNodeId":24,"TidTip":"Quest_145000005_ChildQuestTip_145_32"}"#,
            r#"{"Type":"ChildQuest","Id":37,"ParentNodeId":24,"TidTip":"Quest_145000005_ChildQuestTip_145_33"}"#,
            r#"{"Type":"Sequence","Id":304,"ParentNodeId":24}"#,
            r#"{"Type":"ChildQuest","Id":303,"ParentNodeId":304,"TidTip":"Quest_145000005_ChildQuestTip_145_211"}"#,
            r#"{"Type":"ChildQuest","Id":413,"ParentNodeId":304,"TidTip":"Quest_145000005_ChildQuestTip_114_11"}"#,
            r#"{"Type":"Sequence","Id":306,"ParentNodeId":24}"#,
            r#"{"Type":"ChildQuest","Id":309,"ParentNodeId":306,"TidTip":"Quest_145000005_ChildQuestTip_145_215"}"#,
            r#"{"Type":"ChildQuest","Id":422,"ParentNodeId":306,"TidTip":"Quest_145000005_ChildQuestTip_114_22"}"#,
            r#"{"Type":"Sequence","Id":349,"ParentNodeId":24}"#,
            r#"{"Type":"Sequence","Id":361,"ParentNodeId":24}"#,
            r#"{"Type":"ChildQuest","Id":41,"ParentNodeId":361,"TidTip":"Quest_145000005_ChildQuestTip_145_37"}"#,
            r#"{"Type":"ChildQuest","Id":42,"ParentNodeId":361,"TidTip":"Quest_145000005_ChildQuestTip_145_38"}"#,
            r#"{"Type":"ChildQuest","Id":210,"ParentNodeId":361,"TidTip":"Quest_145000005_ChildQuestTip_145_156"}"#,
            r#"{"Type":"ChildQuest","Id":310,"ParentNodeId":361,"TidTip":"Quest_145000005_ChildQuestTip_145_216"}"#,
            r#"{"Type":"ChildQuest","Id":414,"ParentNodeId":24,"TidTip":"Quest_145000005_ChildQuestTip_114_12"}"#,
            r#"{"Type":"ParallelSelect","Id":501,"ParentNodeId":24}"#,
            r#"{"Type":"ParallelSelect","Id":585,"ParentNodeId":24}"#,
        ];
        let mut nodes = Vec::new();
        for raw in raw_nodes {
            let val: Value = serde_json::from_str(raw).unwrap();
            append_node_flattened(&mut nodes, val, None);
        }
        normalize_sequence_child_order(145000005, &mut nodes);
        let n24: Vec<i32> = nodes
            .iter()
            .filter(|n| n.parent_id == 24)
            .map(|n| n.id)
            .collect();
        let n361: Vec<i32> = nodes
            .iter()
            .filter(|n| n.parent_id == 361)
            .map(|n| n.id)
            .collect();
        assert_eq!(n24, vec![36, 585, 37, 304, 414, 501, 349, 306, 361]);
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
            assert!(pa < pb, "owner={owner_id} parent={parent_id}: expected {a} before {b}, got {ids:?}");
        };

        // 145000005 & clone 251700000 (Day 0..3 + Caves + Towers + Sanctum)
        for oid in [145000005, 251700000] {
            let nodes = quests.get_owner_nodes(oid).unwrap();
            assert_eq!(children_ids(&nodes, 1), vec![2, 3, 4, 5, 6, 131, 7, 8]);
            assert_eq!(children_ids(&nodes, 2), vec![13, 190, 24, 26]);
            assert_eq!(
                children_ids(&nodes, 3),
                vec![531, 67, 426, 477, 234, 478, 395, 481, 78, 80]
            );
            assert_eq!(children_ids(&nodes, 4), vec![92, 485, 237, 490, 97]);
            assert_eq!(children_ids(&nodes, 44), vec![143, 51, 520]);
            assert_eq!(children_ids(&nodes, 143), vec![49, 423, 50]);
            assert_eq!(children_ids(&nodes, 144), vec![213, 424, 46, 425]);
            assert_eq!(children_ids(&nodes, 123), vec![127, 442, 443, 661]);
        }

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
        assert_eq!(
            children_ids(&quests.get_owner_nodes(171000004).unwrap(), 1),
            vec![2, 26, 24, 17, 12, 3]
        );
        assert_eq!(
            children_ids(&quests.get_owner_nodes(690000001).unwrap(), 29),
            vec![338, 370, 303, 35, 69, 25, 122, 119]
        );
        assert_eq!(
            children_ids(&quests.get_owner_nodes(886000001).unwrap(), 32),
            vec![38, 57, 86, 34, 45, 79, 95, 99]
        );
        assert_eq!(
            children_ids(&quests.get_owner_nodes(192000006).unwrap(), 118),
            vec![44, 87, 54]
        );
        assert_eq!(
            children_ids(&quests.get_owner_nodes(886000000).unwrap(), 14),
            vec![15, 16, 167, 143, 13, 203, 227, 103]
        );
        assert_eq!(
            children_ids(&lps.get_owner_nodes(190000001).unwrap(), 70),
            vec![16, 15, 31, 68, 69]
        );
        assert_eq!(
            children_ids(&quests.get_owner_nodes(168800009).unwrap(), 119),
            vec![139, 125, 126, 127, 151, 128, 279, 343, 289]
        );
        assert_eq!(
            children_ids(&quests.get_owner_nodes(114000029).unwrap(), 292),
            vec![286, 287, 288, 359, 283, 397, 70, 364, 73, 285, 290, 370, 345]
        );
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
        assert_eq!(
            children_ids(&quests.get_owner_nodes(114000032).unwrap(), 17),
            vec![59, 20, 37, 18, 21]
        );
        assert_eq!(
            children_ids(&quests.get_owner_nodes(880000044).unwrap(), 34),
            vec![79, 35, 55, 53, 60, 62, 68, 70, 92]
        );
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
}
