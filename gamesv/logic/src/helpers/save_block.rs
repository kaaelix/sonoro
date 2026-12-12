//! Save blocks of a behavior tree.
//!
//! A node carrying `SaveConfig` defines a persistence boundary: progress made inside it is not
//! restored across login. Instead, login clears progress inside active save blocks so the tree
//! re-enters the block once the scene is ready, applying `PosRollbackCfg` if applicable.

use serde_json::Value;
use sonoro_gamesv_data::lazy_node_store::NodeEntry;

const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PosRollback {
    pub range_entity_id: i32,
    pub position_entity_id: i32,
    pub gravity_flip: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Discard {
    pub blocks: Vec<i32>,
    pub reenter: Vec<i32>,
    pub unfinish: Vec<i32>,
}

impl Discard {
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }
}

fn find_node(nodes: &[NodeEntry], node_id: i32) -> Option<&NodeEntry> {
    nodes.iter().find(|n| n.id == node_id)
}

pub fn save_config_of(node: &NodeEntry) -> Option<&serde_json::Map<String, Value>> {
    node.data.as_object()?.get("SaveConfig")?.as_object()
}

/// Innermost node carrying `SaveConfig` among `node_id` and its ancestors.
pub fn find_enclosing_save_node(nodes: &[NodeEntry], node_id: i32) -> Option<i32> {
    let mut cur = node_id;
    for _ in 0..MAX_DEPTH {
        if cur <= 0 {
            break;
        }
        let node = find_node(nodes, cur)?;
        if save_config_of(node).is_some() {
            return Some(cur);
        }
        cur = node.parent_id;
    }
    None
}

/// Returns true if `node_id` is `block_id` itself or one of its descendants.
pub fn is_in_block(nodes: &[NodeEntry], node_id: i32, block_id: i32) -> bool {
    let mut cur = node_id;
    for _ in 0..MAX_DEPTH {
        if cur <= 0 {
            break;
        }
        if cur == block_id {
            return true;
        }
        let Some(node) = find_node(nodes, cur) else {
            return false;
        };
        cur = node.parent_id;
    }
    false
}

/// Returns true if any paused node ID belongs to the subtree rooted at `subtree_root_id`.
pub fn has_paused_node_in_subtree(
    nodes: &[NodeEntry],
    subtree_root_id: i32,
    paused_ids: &[i32],
) -> bool {
    paused_ids
        .iter()
        .any(|&pid| is_in_block(nodes, pid, subtree_root_id))
}

/// Reads `SaveConfig.PosRollbackCfg` from a save node when a valid `PositionEntityId` exists.
/// `RangeEntityId` is optional (`0` means unconditional rollback to `PositionEntityId`).
pub fn pos_rollback_of(nodes: &[NodeEntry], block_id: i32) -> Option<PosRollback> {
    let node = find_node(nodes, block_id)?;
    let cfg = save_config_of(node)?;
    let pos_cfg = cfg.get("PosRollbackCfg")?.as_object()?;
    let range_entity_id = pos_cfg
        .get("RangeEntityId")
        .and_then(|v| v.as_i64())
        .and_then(|v| i32::try_from(v).ok())
        .unwrap_or(0);
    let position_entity_id = pos_cfg
        .get("PositionEntityId")
        .and_then(|v| v.as_i64())
        .and_then(|v| i32::try_from(v).ok())?;
    if position_entity_id <= 0 {
        return None;
    }
    let gravity_flip = pos_cfg
        .get("GravityFlip")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    Some(PosRollback {
        range_entity_id,
        position_entity_id,
        gravity_flip,
    })
}

/// Computes which active/finished nodes inside save blocks must be reset on login.
pub fn plan_login_discard(
    nodes: &[NodeEntry],
    active_nodes: &[i32],
    finished_nodes: &[i32],
) -> Discard {
    plan_login_discard_with_extra(nodes, active_nodes, finished_nodes, &[])
}

/// Returns true if any active or finished descendant of `block_id` exists in the tree state.
pub fn has_entered_descendant(
    nodes: &[NodeEntry],
    block_id: i32,
    active_nodes: &[i32],
    finished_nodes: &[i32],
) -> bool {
    active_nodes
        .iter()
        .chain(finished_nodes.iter())
        .any(|&nid| nid != block_id && is_in_block(nodes, nid, block_id))
}

/// Extracts a same-map `SetPlayerPos` / `ServerSetPlayerPos` target pose from `SaveConfig.EnterActions`
/// for pre-`JoinSceneNotify` positioning when a discarded save block lacks `PosRollbackCfg`.
pub fn enter_action_set_player_pos(
    nodes: &[NodeEntry],
    block_id: i32,
) -> Option<([f32; 3], Option<[f32; 3]>)> {
    let node = find_node(nodes, block_id)?;
    let enter_acts = save_config_of(node)?.get("EnterActions")?.as_array()?;
    let mut result = None;
    for act in enter_acts {
        let Some(obj) = act.as_object() else {
            continue;
        };
        if obj.get("Disabled").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let Some(name) = obj.get("Name").and_then(Value::as_str) else {
            continue;
        };
        if matches!(name, "TeleportDungeon" | "TeleportDungeonPos") {
            return None;
        }
        if !matches!(name, "SetPlayerPos" | "ServerSetPlayerPos") {
            continue;
        }
        let Some(params) = obj.get("Params").and_then(Value::as_object) else {
            continue;
        };
        let pos_obj = if let Some(tp_cfg) = params.get("TelePortConfig").and_then(Value::as_object) {
            let tp_type = tp_cfg.get("Type").and_then(Value::as_i64);
            if tp_type.is_none_or(|t| t == 0) {
                tp_cfg.get("TargetPos").and_then(Value::as_object)
            } else {
                None
            }
        } else {
            params.get("Pos").and_then(Value::as_object)
        };
        let Some(pobj) = pos_obj else {
            continue;
        };
        let (Some(x), Some(y), Some(z)) = (
            pobj.get("X").and_then(Value::as_f64).map(|v| v as f32),
            pobj.get("Y").and_then(Value::as_f64).map(|v| v as f32),
            pobj.get("Z").and_then(Value::as_f64).map(|v| v as f32),
        ) else {
            continue;
        };
        if !x.is_finite()
            || !y.is_finite()
            || !z.is_finite()
            || (x == 0.0 && y == 0.0 && z == 0.0)
        {
            continue;
        }
        let rot = pobj
            .get("A")
            .and_then(Value::as_f64)
            .map(|v| v as f32)
            .filter(|a| a.is_finite())
            .map(|a| [0.0, 0.0, a]);
        result = Some(([x, y, z], rot));
    }
    result
}

/// Checks `SaveConfig.IsTemp` on a save node (`true` for temporary checkpoints).
pub fn is_temp_save_block(nodes: &[NodeEntry], block_id: i32) -> bool {
    find_node(nodes, block_id)
        .and_then(save_config_of)
        .and_then(|sc| sc.get("IsTemp"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// Checks `QuestFailed.ReturnTempSavePointFirst` (defaults to `true` when omitted).
pub fn should_allow_temp_checkpoint(fail_node: Option<&NodeEntry>) -> bool {
    fail_node
        .and_then(|n| n.data.get("ReturnTempSavePointFirst"))
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

/// Finds the innermost save node among `node_id` and its ancestors, optionally skipping `IsTemp: true`.
pub fn find_enclosing_checkpoint(
    nodes: &[NodeEntry],
    node_id: i32,
    allow_temp: bool,
) -> Option<i32> {
    let mut cur = node_id;
    for _ in 0..MAX_DEPTH {
        if cur <= 0 {
            break;
        }
        let node = find_node(nodes, cur)?;
        if let Some(sc) = save_config_of(node) {
            let is_temp = sc.get("IsTemp").and_then(Value::as_bool).unwrap_or(false);
            if allow_temp || !is_temp {
                return Some(cur);
            }
        }
        cur = node.parent_id;
    }
    None
}

pub fn rollback_while_switch_online_mode(nodes: &[NodeEntry], block_id: i32) -> bool {
    let mut cur = block_id;
    for _ in 0..MAX_DEPTH {
        if cur <= 0 {
            break;
        }
        let Some(node) = find_node(nodes, cur) else {
            break;
        };
        if let Some(flag) = save_config_of(node)
            .and_then(|sc| sc.get("EnableRollbackWhileSwitchOnlineMode"))
            .and_then(Value::as_bool)
        {
            return flag;
        }
        cur = node.parent_id;
    }
    false
}

pub fn disable_rollback_while_reconnect(nodes: &[NodeEntry], block_id: i32) -> bool {
    if is_temp_save_block(nodes, block_id) {
        return false;
    }
    let mut cur = block_id;
    for _ in 0..MAX_DEPTH {
        if cur <= 0 {
            break;
        }
        let Some(node) = find_node(nodes, cur) else {
            break;
        };
        if let Some(flag) = save_config_of(node)
            .and_then(|sc| sc.get("DisableRollbackWhileReconnect"))
            .and_then(Value::as_bool)
        {
            return flag;
        }
        cur = node.parent_id;
    }
    false
}

/// On cold login, rolls back active `SaveConfig` blocks to their outer non-`IsTemp` checkpoint.
pub fn plan_login_discard_with_extra(
    nodes: &[NodeEntry],
    active_nodes: &[i32],
    finished_nodes: &[i32],
    extra_paused_nodes: &[i32],
) -> Discard {
    plan_discard_filtered(
        nodes,
        active_nodes,
        finished_nodes,
        extra_paused_nodes,
        |_| true,
        false,
    )
}

/// Computes save-block discard on reconnect, skipping `DisableRollbackWhileReconnect=true` blocks.
pub fn plan_reconnect_discard_with_extra(
    nodes: &[NodeEntry],
    active_nodes: &[i32],
    finished_nodes: &[i32],
    extra_paused_nodes: &[i32],
) -> Discard {
    plan_discard_filtered(
        nodes,
        active_nodes,
        finished_nodes,
        extra_paused_nodes,
        |block_id| !disable_rollback_while_reconnect(nodes, block_id),
        false,
    )
}

/// Computes unconditional save-block discard (now identical to `plan_login_discard_with_extra`).
pub fn plan_force_login_discard_with_extra(
    nodes: &[NodeEntry],
    active_nodes: &[i32],
    finished_nodes: &[i32],
    extra_paused_nodes: &[i32],
) -> Discard {
    plan_login_discard_with_extra(nodes, active_nodes, finished_nodes, extra_paused_nodes)
}

/// Computes save blocks that must roll back when switching online/co-op mode.
pub fn plan_switch_online_mode_discard(
    nodes: &[NodeEntry],
    active_nodes: &[i32],
    finished_nodes: &[i32],
    extra_paused_nodes: &[i32],
) -> Discard {
    plan_discard_filtered(
        nodes,
        active_nodes,
        finished_nodes,
        extra_paused_nodes,
        |block_id| rollback_while_switch_online_mode(nodes, block_id),
        true,
    )
}

fn plan_discard_filtered<F>(
    nodes: &[NodeEntry],
    active_nodes: &[i32],
    finished_nodes: &[i32],
    extra_paused_nodes: &[i32],
    should_discard_block: F,
    allow_temp_anchor: bool,
) -> Discard
where
    F: Fn(i32) -> bool,
{
    let mut blocks = Vec::new();
    let mut reenter = Vec::new();

    for &node_id in active_nodes.iter().chain(extra_paused_nodes.iter()) {
        // On login (`allow_temp_anchor = false`), prefer an outer non-temp save block if one encloses a temp checkpoint.
        // Exception: when that outer block has `DisableRollbackWhileReconnect=true`, an inner `IsTemp: true` save
        // block must still discard across reconnect rather than locking in temporary checkpoint progress.
        let inner_save = find_enclosing_save_node(nodes, node_id);
        let mut block_opt = find_enclosing_checkpoint(nodes, node_id, allow_temp_anchor).or(inner_save);
        if let Some(outer_id) = block_opt
            && !should_discard_block(outer_id)
            && !allow_temp_anchor
            && let Some(inner_id) = inner_save
            && inner_id != outer_id
            && is_temp_save_block(nodes, inner_id)
        {
            let by_id: std::collections::HashMap<i32, &NodeEntry> =
                nodes.iter().map(|n| (n.id, n)).collect();
            let mut top_temp = inner_id;
            let mut cur = by_id.get(&inner_id).map_or(0, |n| n.parent_id);
            while cur != 0 && cur != outer_id {
                if let Some(node) = by_id.get(&cur) {
                    if matches!(node.node_type.as_str(), "SaveConfig" | "SaveBlock")
                        && is_temp_save_block(nodes, cur)
                    {
                        top_temp = cur;
                    }
                    cur = node.parent_id;
                } else {
                    break;
                }
            }
            block_opt = Some(top_temp);
        } else if block_opt.is_some_and(|b| !should_discard_block(b)) {
            continue;
        }
        let Some(block_id) = block_opt else {
            continue;
        };
        if !reenter.contains(&node_id) {
            reenter.push(node_id);
        }
        if !blocks.contains(&block_id) {
            blocks.push(block_id);
        }
    }
    if blocks.is_empty() {
        return Discard::default();
    }

    let mut unfinish = Vec::new();
    for &node_id in finished_nodes {
        if blocks
            .iter()
            .any(|&block_id| node_id != block_id && is_in_block(nodes, node_id, block_id))
        {
            unfinish.push(node_id);
        }
    }

    Discard {
        blocks,
        reenter,
        unfinish,
    }
}

/// Evaluates `ForceClosedRestriction` on `node_id` or its ancestors and resolves `FailedReturnPos`/`FailedReturnPosEntityId`
/// if the player must be returned on fail or force-close.
pub fn resolve_force_closed_return_pose(
    nodes: &[NodeEntry],
    node_id: i32,
    assets: &sonoro_gamesv_data::Assets,
    inst_id: i32,
    player_pos: Option<[f32; 3]>,
) -> Option<(i32, [f32; 3], Option<[f32; 3]>)> {
    let mut cur = node_id;
    let mut fcr_node: Option<&NodeEntry> = None;
    for _ in 0..MAX_DEPTH {
        if cur <= 0 {
            break;
        }
        let node = find_node(nodes, cur)?;
        if node
            .data
            .get("ForceClosedRestriction")
            .is_some_and(Value::is_object)
        {
            fcr_node = Some(node);
            break;
        }
        cur = node.parent_id;
    }
    let fcr_node = fcr_node?;
    let fcr = fcr_node.data.get("ForceClosedRestriction")?.as_object()?;
    if let Some(Value::Array(allowed)) = fcr.get("AllowDungeonList")
        && allowed.iter().any(|v| v.as_i64() == Some(i64::from(inst_id)))
    {
        return None;
    }

    // Check whether player is currently outside the allowed ForceClosedRestriction range.
    if let Some(ppos) = player_pos {
        let mut inside_range = false;
        let mut checked_any = false;
        if let Some(Value::Array(eids)) = fcr.get("RangeEntities")
            && !eids.is_empty()
        {
            checked_any = true;
            for v in eids {
                if let Some(eid) = v.as_i64()
                    && let Some(cfg) = assets.find_level_entity(inst_id, eid)
                    && let Some(center) = sonoro_gamesv_data::asset_indexes::entity_world_pos(&cfg)
                    && let Some(shape) = assets.merged_entity_range_shape(&cfg)
                {
                    let in_ent = if shape.Type.as_deref().is_some_and(|t| !t.is_empty())
                        || shape.Size.is_some()
                        || shape.CombinationShapes.is_some()
                    {
                        crate::helpers::condition::is_pos_inside_range_shape(
                            ppos,
                            center,
                            sonoro_gamesv_data::asset_indexes::entity_world_rot(&cfg),
                            &shape,
                            0.0,
                            0.0,
                        )
                    } else if let Some(radius) = shape.Radius {
                        let dx = ppos[0] - center[0];
                        let dy = ppos[1] - center[1];
                        let dz = ppos[2] - center[2];
                        dx * dx + dy * dy + dz * dz <= radius * radius
                    } else {
                        false
                    };
                    if in_ent {
                        inside_range = true;
                        break;
                    }
                }
            }
        }
        if !inside_range
            && let (Some(rc), Some(radius)) = (
                fcr.get("RangeCenter").and_then(Value::as_object),
                fcr.get("RangeRadius").and_then(Value::as_f64),
            )
            && radius > 0.0
        {
            checked_any = true;
            let cx = rc.get("X").and_then(Value::as_f64).unwrap_or(0.0) as f32;
            let cy = rc.get("Y").and_then(Value::as_f64).unwrap_or(0.0) as f32;
            let cz = rc.get("Z").and_then(Value::as_f64).unwrap_or(0.0) as f32;
            let dx = ppos[0] - cx;
            let dy = ppos[1] - cy;
            let dz = ppos[2] - cz;
            if (dx * dx + dy * dy + dz * dz) as f64 <= radius * radius {
                inside_range = true;
            }
        }
        if checked_any && inside_range {
            return None;
        }
    }

    if let Some(eid) = fcr.get("FailedReturnPosEntityId").and_then(Value::as_i64)
        && eid > 0
        && let Some(cfg) = assets.find_level_entity(inst_id, eid)
        && let Some(pos) = sonoro_gamesv_data::asset_indexes::entity_world_pos(&cfg)
    {
        let rot = sonoro_gamesv_data::asset_indexes::entity_world_rot(&cfg);
        return Some((fcr_node.id, pos, Some(rot)));
    }
    if let Some(rp) = fcr.get("FailedReturnPos").and_then(Value::as_object)
        && let (Some(x), Some(y), Some(z)) = (
            rp.get("X").and_then(Value::as_f64),
            rp.get("Y").and_then(Value::as_f64),
            rp.get("Z").and_then(Value::as_f64),
        )
    {
        let yaw = rp.get("A").and_then(Value::as_f64).unwrap_or(0.0) as f32;
        return Some((
            fcr_node.id,
            [x as f32, y as f32, z as f32],
            Some([0.0, 0.0, yaw]),
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(id: i32, parent_id: i32, data: Value) -> NodeEntry {
        NodeEntry {
            id,
            parent_id,
            node_type: String::new(),
            count: 0,
            reward_id: 0,
            data,
        }
    }

    fn sample_tree() -> Vec<NodeEntry> {
        let rollback_block = json!({
            "SaveConfig": {
                "DisableRollbackWhileReconnect": false,
                "PosRollbackCfg": {
                    "RangeEntityId": 12000000,
                    "PositionEntityId": 12000001
                }
            }
        });
        let persist_block = json!({
            "SaveConfig": {
                "DisableRollbackWhileReconnect": true,
                "PosRollbackCfg": {
                    "RangeEntityId": 12000002,
                    "PositionEntityId": 12000003
                }
            }
        });
        vec![
            node(1, 0, json!({})),
            node(111, 1, rollback_block),
            node(99, 111, json!({})),
            node(147, 111, json!({})),
            node(148, 147, json!({})),
            node(211, 1, persist_block),
            node(299, 211, json!({})),
            node(248, 299, json!({})),
            node(136, 1, json!({})),
            node(8, 136, json!({})),
            node(188, 136, json!({})),
            node(189, 188, json!({})),
            node(190, 189, json!({})),
        ]
    }

    #[test]
    fn resolves_innermost_save_node_and_ignores_outside_nodes() {
        let nodes = sample_tree();
        assert_eq!(find_enclosing_save_node(&nodes, 148), Some(111));
        assert_eq!(find_enclosing_save_node(&nodes, 111), Some(111));
        assert_eq!(find_enclosing_save_node(&nodes, 248), Some(211));
        assert_eq!(find_enclosing_save_node(&nodes, 190), None);
        assert_eq!(find_enclosing_save_node(&nodes, 1), None);
    }

    #[test]
    fn discards_progress_inside_save_block_and_keeps_outside() {
        let nodes = sample_tree();
        let discard = plan_login_discard(&nodes, &[99], &[136, 8, 148]);
        assert_eq!(discard.blocks, vec![111]);
        assert_eq!(discard.reenter, vec![99]);
        assert_eq!(discard.unfinish, vec![148]);

        let outside = plan_login_discard(&nodes, &[8, 190], &[111, 99, 148]);
        assert!(outside.is_empty());

        let login_persisted = plan_login_discard(&nodes, &[299], &[211, 248]);
        assert_eq!(login_persisted.blocks, vec![211]);
        assert_eq!(login_persisted.reenter, vec![299]);
        assert_eq!(login_persisted.unfinish, vec![248]);

        let reconnect_persisted =
            plan_reconnect_discard_with_extra(&nodes, &[299], &[211, 248], &[]);
        assert!(
            reconnect_persisted.is_empty(),
            "DisableRollbackWhileReconnect=true must preserve progress across silent reconnect"
        );
    }

    #[test]
    fn reads_pos_rollback_cfg() {
        let nodes = sample_tree();
        assert_eq!(
            pos_rollback_of(&nodes, 111),
            Some(PosRollback {
                range_entity_id: 12000000,
                position_entity_id: 12000001,
                gravity_flip: false,
            })
        );
        assert_eq!(pos_rollback_of(&nodes, 136), None);
    }

    #[test]
    fn reads_pos_rollback_cfg_without_range_and_inherits_nested_disable_rollback() {
        let nodes = vec![
            node(1, 0, json!({})),
            node(
                10,
                1,
                json!({
                    "SaveConfig": {
                        "DisableRollbackWhileReconnect": true,
                        "PosRollbackCfg": {
                            "PositionEntityId": 30850269
                        }
                    }
                }),
            ),
            node(
                11,
                10,
                json!({
                    "SaveConfig": {
                        "PosRollbackCfg": {
                            "PositionEntityId": 30850270,
                            "GravityFlip": true
                        }
                    }
                }),
            ),
            node(12, 11, json!({})),
        ];
        assert_eq!(
            pos_rollback_of(&nodes, 10),
            Some(PosRollback {
                range_entity_id: 0,
                position_entity_id: 30850269,
                gravity_flip: false,
            })
        );
        assert_eq!(
            pos_rollback_of(&nodes, 11),
            Some(PosRollback {
                range_entity_id: 0,
                position_entity_id: 30850270,
                gravity_flip: true,
            })
        );
        assert!(
            disable_rollback_while_reconnect(&nodes, 11),
            "nested SaveConfig without explicit flag must inherit enclosing DisableRollbackWhileReconnect=true"
        );
        assert!(
            plan_reconnect_discard_with_extra(&nodes, &[12], &[10, 11], &[]).is_empty(),
            "active node inside nested SaveConfig inheriting DisableRollbackWhileReconnect=true must preserve progress on silent reconnect"
        );
        let login_nested = plan_login_discard(&nodes, &[12], &[10, 11]);
        assert_eq!(
            login_nested.blocks,
            vec![11],
            "cold login must roll back nested non-temp DisableRollbackWhileReconnect=true block 11"
        );
    }

    #[test]
    fn temp_save_block_return_temp_first_switch_online_and_force_closed_restriction() {
        let nodes = vec![
            node(1, 0, json!({})),
            node(
                10,
                1,
                json!({
                    "SaveConfig": {
                        "DisableRollbackWhileReconnect": false,
                        "EnableRollbackWhileSwitchOnlineMode": true
                    }
                }),
            ),
            node(
                20,
                10,
                json!({
                    "SaveConfig": {
                        "IsTemp": true
                    },
                    "ForceClosedRestriction": {
                        "RangeCenter": {"X": 0.0, "Y": 0.0, "Z": 0.0},
                        "RangeRadius": 100.0,
                        "FailedReturnPos": {"X": 10.0, "Y": 20.0, "Z": 30.0, "A": 45.0}
                    }
                }),
            ),
            node(30, 20, json!({})),
        ];

        assert!(is_temp_save_block(&nodes, 20));
        assert!(!is_temp_save_block(&nodes, 10));
        assert_eq!(find_enclosing_checkpoint(&nodes, 30, true), Some(20));
        assert_eq!(find_enclosing_checkpoint(&nodes, 30, false), Some(10));
        let fail_no_temp = node(40, 1, json!({"ReturnTempSavePointFirst": false}));
        assert!(!should_allow_temp_checkpoint(Some(&fail_no_temp)));
        assert!(should_allow_temp_checkpoint(None));

        // Login discard prefers enclosing non-temp block 10 when 20 is IsTemp
        let login_discard = plan_login_discard(&nodes, &[30], &[10, 20]);
        assert_eq!(login_discard.blocks, vec![10]);
        assert_eq!(login_discard.unfinish, vec![20]);

        let switch_discard = plan_switch_online_mode_discard(&nodes, &[30], &[10, 20], &[]);
        assert_eq!(switch_discard.blocks, vec![20]);
    }

    #[test]
    fn extracts_enter_action_set_player_pos_and_skips_disabled_or_dungeon() {
        let nodes = vec![
            node(
                10,
                1,
                json!({
                    "SaveConfig": {
                        "EnterActions": [
                            {"Name": "SetPlayerPos", "Disabled": true, "Params": {"TelePortConfig": {"Type": 0, "TargetPos": {"X": 1.0, "Y": 2.0, "Z": 3.0}}}},
                            {"Name": "SetPlayerPos", "Params": {"TelePortConfig": {"Type": 0, "TargetPos": {"X": 43561.9, "Y": -54526.8, "Z": 67067.5, "A": -64.6}}}}
                        ]
                    }
                }),
            ),
            node(
                20,
                1,
                json!({
                    "SaveConfig": {
                        "EnterActions": [
                            {"Name": "TeleportDungeon", "Params": {"DungeonId": 900}},
                            {"Name": "SetPlayerPos", "Params": {"TelePortConfig": {"Type": 0, "TargetPos": {"X": 100.0, "Y": 200.0, "Z": 300.0}}}}
                        ]
                    }
                }),
            ),
        ];
        assert_eq!(
            enter_action_set_player_pos(&nodes, 10),
            Some(([43561.9, -54526.8, 67067.5], Some([0.0, 0.0, -64.6])))
        );
        assert_eq!(enter_action_set_player_pos(&nodes, 20), None);
    }
}
