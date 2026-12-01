use std::collections::HashMap;

use serde_json::Value;
use sonoro_gamesv_data::asset_indexes::entity_world_pos;
use sonoro_gamesv_data::lazy_node_store::NodeEntry;
use sonoro_gamesv_logic::event_queue::EventQueue;
use sonoro_gamesv_logic::helpers::quest_actions;
use sonoro_gamesv_logic::helpers::quest_engine::{self, events as qevents, tree as qtree};
use sonoro_gamesv_logic::helpers::quest_types::json_str;

use crate::network::connection::drain_event_queue_best_effort;

use super::TestHarness;

fn find_node(nodes: &[NodeEntry], id: i32) -> Option<&NodeEntry> {
    nodes.iter().find(|n| n.id == id)
}

fn json_collect_var_names(val: &Value, out: &mut Vec<String>) {
    match val {
        Value::Object(map) => {
            if let Some(kw) = json_str(map.get("Keyword")).filter(|s| !s.is_empty()) {
                out.push(kw.to_string());
            } else if let Some(nm) = json_str(map.get("Name")).filter(|s| !s.is_empty())
                && map.contains_key("Source")
            {
                out.push(nm.to_string());
            }
            for v in map.values() {
                json_collect_var_names(v, out);
            }
        }
        Value::Array(arr) => {
            for v in arr {
                json_collect_var_names(v, out);
            }
        }
        _ => {}
    }
}

fn is_failure_monitor_node(nodes: &[NodeEntry], node: &NodeEntry) -> bool {
    let mut cur_id = node.id;
    let mut under_always_false = false;
    while let Some(cur) = find_node(nodes, cur_id) {
        if cur.node_type == "AlwaysFalse" {
            under_always_false = true;
        }
        let pid = cur.parent_id;
        if pid <= 0 {
            break;
        }
        if let Some(parent) = find_node(nodes, pid)
            && parent.node_type == "Sequence"
        {
            let mut seen_cur = false;
            for ch in nodes {
                if ch.parent_id != pid {
                    continue;
                }
                if ch.id == cur_id {
                    seen_cur = true;
                } else if seen_cur && ch.node_type == "QuestFailed" {
                    return true;
                }
            }
        }
        cur_id = pid;
    }
    if under_always_false
        && let Some(acts) = node.data.get("FinishActions").and_then(Value::as_array)
    {
        let mut set_vars = Vec::new();
        for a in acts {
            if json_str(a.get("Name")) == Some("SetVar")
                && let Some(vl) = a.get("Params").and_then(|p| p.get("VarLeft"))
            {
                json_collect_var_names(vl, &mut set_vars);
            }
        }
        if !set_vars.is_empty() {
            for qf in nodes {
                if qf.node_type == "QuestFailed"
                    && let Some(fc) = qf.data.get("FailedCondition")
                {
                    let mut fc_vars = Vec::new();
                    json_collect_var_names(fc, &mut fc_vars);
                    if set_vars.iter().any(|v| fc_vars.contains(v)) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn json_i32(v: Option<&Value>) -> Option<i32> {
    v.and_then(|val| val.as_i64())
        .and_then(|n| i32::try_from(n).ok())
}

fn json_f32(v: Option<&Value>) -> Option<f32> {
    v.and_then(|val| val.as_f64()).map(|n| n as f32)
}

fn parse_pos_obj(v: Option<&Value>) -> Option<[f32; 3]> {
    let obj = v?.as_object()?;
    let x = json_f32(obj.get("X"))?;
    let y = json_f32(obj.get("Y"))?;
    let z = json_f32(obj.get("Z"))?;
    Some([x, y, z])
}

fn resolve_target_pos_for_node(
    assets: &sonoro_gamesv_data::Assets,
    inst_id: i32,
    node: &NodeEntry,
) -> Option<[f32; 3]> {
    let cond = node.data.get("Condition").and_then(|v| v.as_object());
    if let Some(c) = cond {
        if let Some(arr) = c.get("PreConditions")
            .and_then(|v| v.get("Conditions"))
            .and_then(|v| v.as_array())
        {
            for sc in arr {
                if let Some(p) = parse_pos_obj(sc.get("Center")).or_else(|| parse_pos_obj(sc.get("Pos"))) {
                    return Some(p);
                }
                if let Some(eid) = sc.get("RangeEntityId").and_then(|v| v.as_i64())
                    && let Some(cfg) = assets.find_level_entity(inst_id, eid)
                    && let Some(p) = entity_world_pos(&cfg)
                {
                    return Some(p);
                }
                if let Some(re_arr) = sc.get("RangeEntities").and_then(|v| v.as_array())
                    && let Some(eid) = re_arr.first().and_then(|v| v.as_i64())
                    && let Some(cfg) = assets.find_level_entity(inst_id, eid)
                    && let Some(p) = entity_world_pos(&cfg)
                {
                    return Some(p);
                }
            }
        }
        if let Some(eid) = c.get("RangeEntityId").and_then(|v| v.as_i64())
            && let Some(cfg) = assets.find_level_entity(inst_id, eid)
            && let Some(p) = entity_world_pos(&cfg)
        {
            return Some(p);
        }
        if let Some(arr) = c.get("RangeEntities").and_then(|v| v.as_array())
            && let Some(eid) = arr.first().and_then(|v| v.as_i64())
            && let Some(cfg) = assets.find_level_entity(inst_id, eid)
            && let Some(p) = entity_world_pos(&cfg)
        {
            return Some(p);
        }
        if let Some(p) = parse_pos_obj(c.get("Pos"))
            .or_else(|| parse_pos_obj(c.get("Center")))
            .or_else(|| c.get("Locations").and_then(|v| v.as_array()).and_then(|a| parse_pos_obj(a.first())))
            .filter(|p| p[0] != 0.0 || p[1] != 0.0 || p[2] != 0.0)
        {
            return Some(p);
        }
        if let Some(eid) = c.get("EntityId").and_then(|v| v.as_i64())
            && let Some(cfg) = assets.find_level_entity(inst_id, eid)
            && let Some(p) = entity_world_pos(&cfg)
        {
            return Some(p);
        }
        if let Some(inner) = c.get("Condition").and_then(|v| v.get("Conditions")).and_then(|v| v.as_array()) {
            for sc in inner {
                if let Some(arr) = sc.get("RangeEntities").and_then(|v| v.as_array())
                    && let Some(eid) = arr.first().and_then(|v| v.as_i64())
                    && let Some(cfg) = assets.find_level_entity(inst_id, eid)
                    && let Some(p) = entity_world_pos(&cfg)
                {
                    return Some(p);
                }
            }
        }
    }
    if let Some(tt) = node.data.get("TrackTarget").and_then(|v| v.get("TrackType")) {
        if let Some(locs) = tt.get("Locations").and_then(|v| v.as_array())
            && let Some(p) = parse_pos_obj(locs.first())
        {
            return Some(p);
        }
        if let Some(eids) = tt.get("EntityIds").and_then(|v| v.as_array())
            && let Some(eid) = eids.first().and_then(|v| v.as_i64())
            && let Some(cfg) = assets.find_level_entity(inst_id, eid)
            && let Some(p) = entity_world_pos(&cfg)
        {
            return Some(p);
        }
    }
    for eid in quest_engine::extract_node_target_entity_ids(node) {
        if let Some(cfg) = assets.find_level_entity(inst_id, i64::from(eid))
            && let Some(p) = entity_world_pos(&cfg)
        {
            return Some(p);
        }
    }
    None
}

/// Mirrors the client `MovePackagePush` path: store the player location on the
/// scene (read by `CheckInRange`/auto `ReachArea`) and fire quest move events.
fn sim_player_move(h: &mut TestHarness, events: &mut EventQueue, pos: [f32; 3]) {
    let mut veh_cfgs = Vec::new();
    let cur_vid = i32::try_from(h.state.player_components.progress.info.get_key_int("vehicle:cur"))
        .unwrap_or(0);
    if let Some(sc) = h.state.scene.as_mut() {
        if let Some(p) = sc.instance.players.first_mut() {
            p.location = pos;
        }
        sc.last_spatial_check_loc = pos;
        for ent in &mut sc.entities {
            if ent.vehicle.as_ref().is_some_and(|v| v.occupied)
                || (cur_vid > 0 && ent.config.config_id == cur_vid)
            {
                if let Some(ep) = ent.position.as_mut() {
                    ep.location = pos;
                }
                if ent.config.config_id > 0 && !veh_cfgs.contains(&ent.config.config_id) {
                    veh_cfgs.push(ent.config.config_id);
                }
            }
        }
    }
    let mut qctx = h.state.quest_context(events);
    let _ = qevents::on_player_move(&mut qctx, pos[0], pos[1], pos[2]);
    if !veh_cfgs.is_empty() {
        let _ = qevents::on_non_player_entity_moves(&mut qctx, &veh_cfgs);
    }
    let _ = qevents::on_condition_state_changed(&mut qctx);

    if let Some((cur_inst, cr)) = h.state.scene.as_ref().and_then(|sc| {
        sonoro_gamesv_data::asset_indexes::spatial_cell_range(pos[0], pos[1], 10_000.0)
            .map(|cr| (sc.instance_id, cr))
    }) {
        let mut nearby_triggers = Vec::new();
        for cx in cr.min_x..=cr.max_x {
            for cy in cr.min_y..=cr.max_y {
                for &cfg_idx in h
                    .state
                    .assets
                    .indexes
                    .spawnable_indices_for_map_cell(cur_inst, cx, cy)
                {
                    let Some(meta) = h.state.assets.indexes.quick_entity_meta(cfg_idx) else {
                        continue;
                    };
                    let Ok(eid) = i32::try_from(meta.entity_id) else {
                        continue;
                    };
                    if eid <= 0
                        || h.state
                            .scene
                            .as_ref()
                            .and_then(|sc| sc.find_entity_net_id_by_config_id(eid))
                            .is_some()
                    {
                        continue;
                    }
                    let Some(le) = h.state.assets.find_level_entity(cur_inst, meta.entity_id) else {
                        continue;
                    };
                    if le.InSleep || le.IsHidden {
                        continue;
                    }
                    let mut comps = le.ComponentsData.clone();
                    if let Some(tpl) = h.state.assets.find_template_config(&le.BlueprintType) {
                        tpl.ComponentsData.merge_into(&mut comps);
                    }
                    if comps
                        .TriggerComponent
                        .as_ref()
                        .is_some_and(|t| !t.Disabled.unwrap_or(false))
                        && !h.state.player_components.quest.info.is_entity_hidden_in_map(
                            cur_inst,
                            eid,
                            sonoro_gamesv_logic::helpers::quest_actions::is_multi_map_entity(
                                &h.state.assets,
                                meta.entity_id,
                            ),
                        )
                    {
                        nearby_triggers.push(eid);
                    }
                }
            }
        }
        if !nearby_triggers.is_empty() {
            let mut qctx = h.state.quest_context(events);
            for eid in nearby_triggers {
                sonoro_gamesv_logic::helpers::quest_actions::ensure_quest_entity_spawned(
                    &mut qctx,
                    eid,
                );
            }
        }
    }

    let trigger_nids: Vec<i64> = h
        .state
        .scene
        .as_ref()
        .map(|sc| {
            let cur_inst = sc.instance_id;
            sc.entities
                .iter()
                .filter_map(|ent| {
                    let cfg_id = ent.config.config_id;
                    if cfg_id <= 0
                        || sc
                            .player_range_states
                            .get(&ent.net_id)
                            .is_some_and(|st| st.in_range)
                    {
                        return None;
                    }
                    let lcfg = h.state.assets.find_level_entity(cur_inst, i64::from(cfg_id))?;
                    let mut comps = lcfg.ComponentsData.clone();
                    if let Some(tpl) = h.state.assets.find_template_config(&lcfg.BlueprintType) {
                        tpl.ComponentsData.merge_into(&mut comps);
                    }
                    let trig = comps.TriggerComponent.as_ref()?;
                    if trig.Disabled.unwrap_or(false) {
                        return None;
                    }
                    let shape = comps.RangeComponent.as_ref()?.Shape.as_ref()?;
                    let ent_pos = ent.position.map(|p| p.location).or_else(|| entity_world_pos(&lcfg))?;
                    let ent_rot = ent
                        .position
                        .map(|p| p.rotation)
                        .unwrap_or_else(|| sonoro_gamesv_data::asset_indexes::entity_world_rot(&lcfg));
                    sonoro_gamesv_logic::helpers::condition::is_pos_inside_range_shape(
                        pos, ent_pos, ent_rot, shape, 0.0, 0.0,
                    )
                    .then_some(ent.net_id)
                })
                .collect()
        })
        .unwrap_or_default();
    for nid in trigger_nids {
        let _ = crate::network::handlers::map::handle_player_access_range_request(
            &mut h.state,
            events,
            sonoro_proto::pb::PlayerAccessRangeRequest {
                RangeEntityId: nid,
                AccessRangeType: Some(sonoro_proto::enums::AccessRangeType::RangeEnter),
            },
        );
    }
}

fn sim_entity_pos(
    h: &TestHarness,
    assets: &sonoro_gamesv_data::Assets,
    inst_id: i32,
    eid: i32,
) -> Option<[f32; 3]> {
    if let Some(sc) = h.state.scene.as_ref()
        && let Some(p) = sc
            .entities
            .iter()
            .find(|e| e.config.config_id == eid)
            .and_then(|e| e.position.map(|p| p.location))
    {
        return Some(p);
    }
    assets
        .find_level_entity(inst_id, i64::from(eid))
        .and_then(|c| entity_world_pos(&c))
}

fn sim_flow_options(
    assets: &sonoro_gamesv_data::Assets,
    h: &TestHarness,
    flow_inc_id: i64,
) -> std::collections::BTreeMap<i32, sonoro_proto::pb::FlowOptionInfoList> {
    use sonoro_proto::pb::{FlowOptionInfo, FlowOptionInfoList};
    let mut map = std::collections::BTreeMap::new();
    let Some(sc) = h.state.scene.as_ref() else {
        return map;
    };
    let (fname, fid, sid) = if sc.active_flow_inc_id == flow_inc_id && flow_inc_id != 0 {
        (
            sc.active_flow_list_name.clone(),
            sc.active_flow_id,
            sc.active_flow_state_id,
        )
    } else if let Some(af) = sc.async_flows.iter().find(|f| f.inc_id == flow_inc_id) {
        (af.flow_list_name.clone(), af.flow_id, af.state_id)
    } else {
        return map;
    };
    let Ok(Some(state_val)) = assets.flow_states.get_flow_state(&fname, fid, sid) else {
        return map;
    };
    let Some(acts) = state_val.get("Actions").and_then(Value::as_array) else {
        return map;
    };
    for act in acts {
        if json_str(act.get("Name")) != Some("ShowTalk") {
            continue;
        }
        let st_aid = json_i32(act.get("ActionId")).unwrap_or(0);
        let Some(tis) = act
            .get("Params")
            .and_then(|p| p.get("TalkItems"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        let mut chosen = Vec::new();
        for ti in tis {
            let tid = json_i32(ti.get("Id")).unwrap_or(0);
            let Some(opts) = ti.get("Options").and_then(Value::as_array) else {
                continue;
            };
            if opts.is_empty() {
                continue;
            }
            // Prefer an option containing FinishDoInteract (so manual-finish quests complete),
            // otherwise pick the first non-hidden option.
            let idx = opts
                .iter()
                .position(|o| {
                    o.get("HiddenOption").and_then(Value::as_bool) != Some(true)
                        && o.get("Actions")
                            .and_then(Value::as_array)
                            .is_some_and(|oa| {
                                oa.iter()
                                    .any(|a| json_str(a.get("Name")) == Some("FinishDoInteract"))
                            })
                })
                .or_else(|| {
                    opts.iter()
                        .position(|o| o.get("HiddenOption").and_then(Value::as_bool) != Some(true))
                });
            if let Some(i) = idx {
                chosen.push(FlowOptionInfo {
                    TalkId: tid,
                    OptionIndex: i as i32,
                });
            }
        }
        if !chosen.is_empty() {
            map.insert(
                st_aid,
                FlowOptionInfoList {
                    OptionIndexList: chosen,
                },
            );
        }
    }
    map
}

fn sim_net_id(h: &mut TestHarness, events: &mut EventQueue, eid: i32) -> i64 {
    let mut qctx = h.state.quest_context(events);
    quest_actions::ensure_quest_entity_spawned(&mut qctx, eid);
    qctx.scene
        .as_deref()
        .and_then(|s| s.find_entity_net_id_by_config_id(eid))
        .unwrap_or(i64::from(eid))
}

fn sim_enter_scene(h: &mut TestHarness, events: &mut EventQueue, inst_id: i32) {
    if std::env::var_os("QUEST_RUNNER_VERBOSE").is_some() {
        println!("    [sim_enter_scene] -> inst={inst_id}");
    }
    let mut join_loc: Option<[f32; 3]> = None;
    let mut join_rot: Option<[f32; 3]> = None;
    let mut kept = Vec::new();
    while let Some(ev) = events.dequeue() {
        if let sonoro_gamesv_logic::events::Event::InitialSceneJoin {
            instance_id,
            location,
            rotation,
            ..
        } = &ev
            && *instance_id == inst_id
        {
            if let Some(l) = location {
                join_loc = Some(*l);
            }
            if let Some(r) = rotation {
                join_rot = Some(*r);
            }
            continue;
        }
        kept.push(ev);
    }
    for ev in kept {
        events.enqueue(ev);
    }
    let mut new_scene = sonoro_gamesv_logic::scene::Scene::init(&h.state.fs, 1, inst_id)
        .expect("init sim scene");
    new_scene.join_scene_pushed = true;
    new_scene.scene_loading_finished = true;
    new_scene.deferred_join_sync_pending = false;
    new_scene.prologue_flow_started = true;
    new_scene.instance.players.push(sonoro_gamesv_fs::scene_instance::ScenePlayer {
        id: 1,
        group_type: 1,
        location: join_loc.unwrap_or([0.0, 0.0, 0.0]),
        rotation: join_rot.unwrap_or([0.0, 0.0, 0.0]),
    });
    h.state.scene = Some(new_scene);
    let mut qctx = h.state.quest_context(events);
    if inst_id != 8
        && let Some(mut lp_ctx) =
            sonoro_gamesv_logic::helpers::level_play::LevelPlayContext::from_quest_ctx(&mut qctx)
    {
        let _ = sonoro_gamesv_logic::helpers::level_play::sync_dungeon_level_plays(&mut lp_ctx);
    }
    let _ = quest_engine::on_scene_loading_finish(&mut qctx);
    if inst_id != 8 {
        let _ = qevents::on_dungeon_event(&mut qctx, inst_id, false);
    }
}

/// Produces the client-authoritative signals a real player would send for the
/// sub-conditions of a `CheckConditionGroup` / `PreConditions` block, using the
/// real network handlers where they exist. Server-produced state (entity
/// states, vars, LevelPlays) is intentionally NOT faked here.
fn sim_client_conditions(
    h: &mut TestHarness,
    events: &mut EventQueue,
    assets: &sonoro_gamesv_data::Assets,
    cond: &Value,
    allow_branch_switch: bool,
    verbose: bool,
    visited_quests: &mut Vec<i32>,
) {
    use crate::network::handlers::{motor, scene as scene_h, world_puzzle};
    use sonoro_proto::pb::{
        ElevatorStateChangeRequest, EntityInteractRequest, HookLockPointRequest,
        MotorSummonAndRidePush, VehicleRequest,
    };
    let Some(obj) = cond.as_object() else {
        return;
    };
    let obj_type = json_str(obj.get("Type"));
    if !matches!(obj_type, Some("CheckEntityState" | "CompareVar"))
        && let Some(arr) = obj.get("Conditions").and_then(Value::as_array)
    {
        for c in arr {
            sim_client_conditions(h, events, assets, c, allow_branch_switch, verbose, visited_quests);
        }
        return;
    }
    let cur_inst = h.state.scene.as_ref().map_or(8, |s| s.instance_id);
    match json_str(obj.get("Type")).unwrap_or("") {
        "CheckConditionGroup" | "CheckClientConditionGroup" | "CheckVehicleCondition" => {
            if let Some(sub) = obj.get("Condition") {
                sim_client_conditions(h, events, assets, sub, allow_branch_switch, verbose, visited_quests);
            }
        }
        "CheckInRange" | "CheckInRangeProperly" => {
            let want_in = obj.get("InRange").and_then(Value::as_bool).unwrap_or(true);
            if let Some(eid) = obj
                .get("RangeEntities")
                .and_then(Value::as_array)
                .and_then(|a| json_i32(a.first()))
                && let Some(p) = sim_entity_pos(h, assets, cur_inst, eid)
            {
                let cur_p = h
                    .state
                    .scene
                    .as_ref()
                    .and_then(|s| s.instance.players.first())
                    .map(|pl| pl.location)
                    .unwrap_or(p);
                let target = if want_in {
                    p
                } else if let Some(le) = assets.find_level_entity(cur_inst, i64::from(eid))
                    && let Some(sh) = le.ComponentsData.RangeComponent.as_ref().and_then(|rc| rc.Shape.as_ref())
                {
                    let erot = sonoro_gamesv_data::asset_indexes::entity_world_rot(&le);
                    let d = if let Some(sz) = &sh.Size {
                        sz.X.unwrap_or(1000.0)
                            .max(sz.Y.unwrap_or(1000.0))
                            .max(sz.Z.unwrap_or(1000.0))
                            + 300.0
                    } else if let Some(rad) = sh.Radius.filter(|&v| v > 0.0) {
                        rad + 300.0
                    } else {
                        5_000.0
                    };
                    [
                        [p[0] - d, p[1], p[2]],
                        [p[0] + d, p[1], p[2]],
                        [p[0], p[1] - d, p[2]],
                        [p[0], p[1] + d, p[2]],
                        [p[0], p[1], p[2] - d],
                        [p[0], p[1], p[2] + d],
                    ]
                    .into_iter()
                    .filter(|cand| !sonoro_gamesv_logic::helpers::condition::is_pos_inside_range_shape(*cand, p, erot, sh, 0.0, 0.0))
                    .min_by(|a, b| {
                        let da = (a[0] - cur_p[0]).powi(2) + (a[1] - cur_p[1]).powi(2) + (a[2] - cur_p[2]).powi(2);
                        let db = (b[0] - cur_p[0]).powi(2) + (b[1] - cur_p[1]).powi(2) + (b[2] - cur_p[2]).powi(2);
                        da.total_cmp(&db)
                    })
                    .unwrap_or([p[0] + d, p[1] + d, p[2]])
                } else {
                    [p[0] + 10_000.0, p[1], p[2]]
                };
                sim_player_move(h, events, target);
            }
        }
        "UsingVehicle" => {
            let want = obj.get("CheckIsBeingUsed").and_then(Value::as_bool).unwrap_or(true);
            let mut vid = json_i32(obj.get("TargetVehicle")).unwrap_or(0);
            if vid == 0
                && let Some(tv) = obj.get("TargetVehicle").and_then(Value::as_object)
            {
                vid = json_i32(tv.get("VehicleId"))
                    .or_else(|| json_i32(tv.get("EntityId")))
                    .unwrap_or(0);
            }
            let seat = json_i32(obj.get("Seat")).unwrap_or(0);
            if want && vid > 0 {
                let net = sim_net_id(h, events, vid);
                if std::env::var("QUEST_RUNNER_VERBOSE").is_ok() {
                    let inst = h.state.scene.as_ref().map_or(0, |s| s.instance_id);
                    let in_sc = h.state.scene.as_ref().is_some_and(|s| s.find_entity_net_id_by_config_id(vid).is_some());
                    let hid = h.state.player_components.quest.info.is_entity_hidden_in_map(inst, vid, false);
                    let has_lcfg = assets.find_level_entity(inst, i64::from(vid)).is_some();
                    println!("    [veh-dbg] vid={vid} inst={inst} in_sc={in_sc} hid={hid} has_lcfg={has_lcfg} net={net}");
                }
                let resp = scene_h::handle_vehicle_request(
                    &mut h.state,
                    events,
                    VehicleRequest {
                        EntityId: net,
                        IsGetOn: true,
                        SeatId: if (0..999).contains(&seat) { seat } else { 0 },
                        ..Default::default()
                    },
                );
                if std::env::var("QUEST_RUNNER_VERBOSE").is_ok() {
                    println!("    [veh] mount vid={vid} net={net} resp={resp:?}");
                }
            } else if !want {
                let cur_vid = h.state.player_components.progress.info.get_key_int("vehicle:cur");
                if cur_vid > 0 && (vid <= 0 || cur_vid == i64::from(vid)) {
                    let net = sim_net_id(h, events, cur_vid as i32);
                    let _ = scene_h::handle_vehicle_request(
                        &mut h.state,
                        events,
                        VehicleRequest {
                            EntityId: net,
                            IsGetOn: false,
                            SeatId: -1,
                            ..Default::default()
                        },
                    );
                }
            }
        }
        "PlayerInVehicle" => {
            let want = obj.get("CheckType").and_then(Value::as_bool).unwrap_or(true);
            if json_str(obj.get("VehicleType")) == Some("Motorcycle") {
                if want {
                    let _ = motor::handle_motor_summon_and_ride_push(
                        &mut h.state,
                        events,
                        MotorSummonAndRidePush::default(),
                    );
                } else {
                    h.state.player_components.progress.info.set_key_int("motor:riding", 0);
                    let cur_vid = h.state.player_components.progress.info.get_key_int("vehicle:cur");
                    if cur_vid > 0 {
                        let net = sim_net_id(h, events, cur_vid as i32);
                        let _ = scene_h::handle_vehicle_request(
                            &mut h.state,
                            events,
                            VehicleRequest {
                                EntityId: net,
                                IsGetOn: false,
                                SeatId: -1,
                                ..Default::default()
                            },
                        );
                    }
                    let occ_nets: Vec<i64> = h
                        .state
                        .scene
                        .as_ref()
                        .map(|sc| {
                            sc.entities
                                .iter()
                                .filter(|e| e.vehicle.is_some_and(|v| v.occupied))
                                .map(|e| e.net_id)
                                .collect()
                        })
                        .unwrap_or_default();
                    for net in occ_nets {
                        let _ = scene_h::handle_vehicle_request(
                            &mut h.state,
                            events,
                            VehicleRequest {
                                EntityId: net,
                                IsGetOn: false,
                                SeatId: -1,
                                ..Default::default()
                            },
                        );
                    }
                }
            }
        }
        "CompareEntityState" => {
            let cmp = json_str(obj.get("Compare")).unwrap_or("Eq");
            if let Some(eid) = json_i32(obj.get("EntityId")).filter(|&id| id > 0) {
                if cmp == "Eq" {
                    let want_state = json_str(obj.get("State")).unwrap_or("");
                    sim_satisfy_entity_state(h, events, assets, cur_inst, eid, want_state, Some(cond));
                } else if cmp == "Ne"
                    && !sonoro_gamesv_logic::helpers::condition::eval_single_inline_condition(
                        &h.state.eval_context(),
                        cond,
                    )
                {
                    sim_satisfy_entity_state(h, events, assets, cur_inst, eid, "", Some(cond));
                }
            }
        }
        "CheckEntityState" => {
            if let Some(conds) = obj.get("Conditions").and_then(Value::as_array) {
                for ce in conds {
                    if let Some(eid) = json_i32(ce.get("EntityId")).filter(|&id| id > 0) {
                        let want_state = json_str(ce.get("State")).unwrap_or("");
                        sim_satisfy_entity_state(
                            h,
                            events,
                            assets,
                            cur_inst,
                            eid,
                            want_state,
                            Some(ce),
                        );
                    }
                }
            }
        }
        "CheckHookLockPoint" => {
            let ids: Vec<i32> = obj
                .get("EntityIds")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|v| json_i32(Some(v))).collect())
                .unwrap_or_default();
            for eid in ids {
                let net = sim_net_id(h, events, eid);
                let _ = world_puzzle::handle_hook_lock_point_request(
                    &mut h.state,
                    HookLockPointRequest { EntityId: net },
                );
            }
        }
        "CompareLift" => {
            if let (Some(eid), Some(loc)) = (json_i32(obj.get("EntityId")), json_i32(obj.get("Location"))) {
                let net = sim_net_id(h, events, eid);
                let _ = world_puzzle::handle_elevator_state_change_request(
                    &mut h.state,
                    ElevatorStateChangeRequest {
                        State: None,
                        EntityId: net,
                        TagState: loc,
                    },
                );
            }
        }
        "ComparePlayerMotionState" | "ComparePlayerMotionState2" => {
            if json_str(obj.get("MotionState")) == Some("Ground")
                && json_str(obj.get("Compare")).unwrap_or("Eq") == "Eq"
                && let Some(sc) = h.state.scene.as_mut()
            {
                let role = sc.current_role_entity_id();
                if let Some(&idx) = sc.net_id_map.get(&role)
                    && let Some(ent) = sc.entities.get_mut(idx)
                {
                    ent.logic_state = Some(
                        sonoro_gamesv_logic::component::entity::LogicStateComponent {
                            position_state: 0,
                            move_state: 0,
                            direction_state: 0,
                            position_sub_state: 0,
                        },
                    );
                }
                sc.has_player_motion = true;
            }
        }
        "HourToHour" => {
            let start = obj.get("Start").and_then(Value::as_object);
            let hour = start.and_then(|s| json_i32(s.get("Hour"))).unwrap_or(0);
            let min = start.and_then(|s| json_i32(s.get("Min"))).unwrap_or(0);
            if let Some(sc) = h.state.scene.as_mut() {
                sc.instance.map_time.hour = hour;
                sc.instance.map_time.minute = min;
            }
            let env = &mut h.state.player_components.quest.info.env;
            if env.time_locked {
                env.time_lock_hour = hour;
                env.time_lock_minute = min;
            }
        }
        "CompareDungeonId" => {
            if let Some(did) = json_i32(obj.get("DungeonId"))
                && did > 0
                && json_str(obj.get("Compare")).unwrap_or("Eq") == "Eq"
                && did != cur_inst
            {
                sim_enter_scene(h, events, did);
            }
        }
        "CheckEntityGravityDirection" => {
            if let Some(gd) = obj.get("GravityDirection").and_then(Value::as_object)
                && json_str(gd.get("Type")) == Some("WorldAxis")
                && let Some(axis) = json_str(gd.get("WorldAxis"))
                && let Some(vec) = match axis {
                    "PositiveX" => Some([1.0f32, 0.0, 0.0]),
                    "NegativeX" => Some([-1.0, 0.0, 0.0]),
                    "PositiveY" => Some([0.0, 1.0, 0.0]),
                    "NegativeY" => Some([0.0, -1.0, 0.0]),
                    "PositiveZ" => Some([0.0, 0.0, 1.0]),
                    "NegativeZ" => Some([0.0, 0.0, -1.0]),
                    _ => None,
                }
                && let Some(sc) = h.state.scene.as_mut()
            {
                sc.set_current_role_gravity(vec);
                let mut qctx = h.state.quest_context(events);
                let _ = quest_engine::on_condition_state_changed(&mut qctx);
                drain_events_simple(events, h);
            }
        }
        "CompareVar" => {
            let mut compare_items: Vec<&serde_json::Map<String, Value>> = Vec::new();
            if obj.get("Var1").is_some() {
                compare_items.push(obj);
            }
            if let Some(arr) = obj.get("Conditions").and_then(Value::as_array) {
                for item in arr {
                    if let Some(m) = item.as_object() {
                        compare_items.push(m);
                    }
                }
            }
            for obj in compare_items {
            if let Some(v1) = obj.get("Var1").and_then(Value::as_object) {
                if json_str(v1.get("Source")) == Some("System")
                    && let Some(vinfo) = v1.get("Var").and_then(Value::as_object)
                    && json_str(vinfo.get("Type")) == Some("QuestBranchPageId")
                    && let Some(page_id) = json_i32(vinfo.get("QuestBranchPageId"))
                    && let Some(branch_id) = obj
                        .get("Var2")
                        .and_then(|v2| json_i32(v2.get("Value")))
                {
                    let cur_branch = h
                        .state
                        .player_components
                        .quest
                        .info
                        .progress
                        .quest_branches
                        .iter()
                        .find(|b| b.page_id == page_id)
                        .map_or(0, |b| b.cur_branch);
                    if cur_branch == 0 || (allow_branch_switch && cur_branch != branch_id) {
                        let _ = crate::network::handlers::quest::handle_quest_branch_select_request(
                            &mut h.state,
                            events,
                            sonoro_proto::pb::QuestBranchSelectRequest {
                                BranchPageId: page_id,
                                BranchId: branch_id,
                            },
                        );
                    }
                } else if json_str(v1.get("Source")) == Some("Other")
                    && json_str(v1.get("RefType")) == Some("Entity")
                    && let Some(eid) = json_i32(v1.get("RefId")).filter(|&id| id > 0)
                {
                    let mut related_vars: Vec<(String, i32, String)> = Vec::new();
                    if let Some(pos) = sim_entity_pos(h, assets, cur_inst, eid) {
                        sim_player_move(h, events, pos);
                    }
                    let net = sim_net_id(h, events, eid);
                    if let Some(le) = assets.find_level_entity(cur_inst, i64::from(eid)) {
                        let mut comps = le.ComponentsData.clone();
                        if let Some(tpl) = assets.find_template_config(&le.BlueprintType) {
                            tpl.ComponentsData.merge_into(&mut comps);
                        }
                        if let Some(ic) = comps.InteractComponent.as_ref() {
                            for opt in &ic.Options {
                                if let Some(t) = opt.Type.as_ref() {
                                    for act in &t.Actions {
                                        if matches!(act.Name.as_str(), "SetVar" | "CalculateVar")
                                            && let Some(raw) = act.Raw.as_ref()
                                            && let Some(params) = raw.get("Params").and_then(Value::as_object)
                                        {
                                            let target = params
                                                .get(if act.Name == "CalculateVar" { "Result" } else { "VarLeft" })
                                                .and_then(Value::as_object);
                                            if let Some(to) = target
                                                && let Some(nm) = json_str(to.get("Name"))
                                            {
                                                let rt = json_str(to.get("RefType")).unwrap_or("Self").to_string();
                                                let rid = json_i32(to.get("RefId")).unwrap_or(0);
                                                let key = (rt, rid, nm.to_string());
                                                if !related_vars.contains(&key) {
                                                    related_vars.push(key);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            let opt_cnt = ic.Options.len().max(1);
                            for idx in 0..opt_cnt {
                                let _ = scene_h::handle_entity_interact_request(
                                    &mut h.state,
                                    events,
                                    EntityInteractRequest {
                                        EntityId: net,
                                        OptionIndex: idx as i32,
                                        VisionEntityId: 0,
                                    },
                                );
                                drain_events_simple(events, h);
                            }
                        }
                    }
                    // Some CompareVar puzzles wait on Entity var driven by an aggregate LevelPlay/Entity
                    // counter incremented by multiple awakened entities (e.g. helmets in LP 146850007).
                    if !related_vars.is_empty()
                        && !sonoro_gamesv_logic::helpers::condition::eval_single_inline_condition(
                            &h.state.eval_context(),
                            cond,
                        )
                    {
                        let sibling_eids: Vec<(i32, i64, usize)> = h
                            .state
                            .scene
                            .as_ref()
                            .map(|sc| {
                                let mut out = Vec::new();
                                for ent in &sc.entities {
                                    let cfg_id = ent.config.config_id;
                                    if cfg_id <= 0 || cfg_id == eid || !ent.visible {
                                        continue;
                                    }
                                    let Some(le) = assets.find_level_entity(cur_inst, i64::from(cfg_id)) else {
                                        continue;
                                    };
                                    let mut comps = le.ComponentsData.clone();
                                    if let Some(tpl) = assets.find_template_config(&le.BlueprintType) {
                                        tpl.ComponentsData.merge_into(&mut comps);
                                    }
                                    let Some(ic) = comps.InteractComponent.as_ref() else {
                                        continue;
                                    };
                                    for (idx, opt) in ic.Options.iter().enumerate() {
                                        let shares_var = opt.Type.as_ref().is_some_and(|t| {
                                            t.Actions.iter().any(|act| {
                                                matches!(act.Name.as_str(), "SetVar" | "CalculateVar")
                                                    && act
                                                        .Raw
                                                        .as_ref()
                                                        .and_then(|r| r.get("Params"))
                                                        .and_then(|p| {
                                                            p.get(if act.Name == "CalculateVar" {
                                                                "Result"
                                                            } else {
                                                                "VarLeft"
                                                            })
                                                        })
                                                        .and_then(Value::as_object)
                                                        .is_some_and(|to| {
                                                            let rt = json_str(to.get("RefType")).unwrap_or("Self");
                                                            let rid = json_i32(to.get("RefId")).unwrap_or(0);
                                                            let nm = json_str(to.get("Name")).unwrap_or("");
                                                            related_vars.iter().any(|(rrt, rrid, rnm)| {
                                                                rrt == rt && *rrid == rid && rnm == nm
                                                            })
                                                        })
                                            })
                                        });
                                        if shares_var {
                                            out.push((cfg_id, ent.net_id, idx));
                                        }
                                    }
                                }
                                out
                            })
                            .unwrap_or_default();
                        for (seid, snet, sidx) in sibling_eids {
                            if let Some(p) = sim_entity_pos(h, assets, cur_inst, seid) {
                                sim_player_move(h, events, p);
                            }
                            let _ = scene_h::handle_entity_interact_request(
                                &mut h.state,
                                events,
                                EntityInteractRequest {
                                    EntityId: snet,
                                    OptionIndex: sidx as i32,
                                    VisionEntityId: 0,
                                },
                            );
                            drain_events_simple(events, h);
                            if sonoro_gamesv_logic::helpers::condition::eval_single_inline_condition(
                                &h.state.eval_context(),
                                cond,
                            ) {
                                break;
                            }
                        }
                    }
                } else if let Some(var_name) = json_str(v1.get("Name")) {
                    let matching_eids: Vec<(i32, i64, usize)> = h
                        .state
                        .scene
                        .as_ref()
                        .map(|sc| {
                            let mut out = Vec::new();
                            for ent in &sc.entities {
                                let cfg_id = ent.config.config_id;
                                if cfg_id <= 0 || !ent.visible {
                                    continue;
                                }
                                let Some(le) = assets.find_level_entity(cur_inst, i64::from(cfg_id))
                                else {
                                    continue;
                                };
                                let mut comps = le.ComponentsData.clone();
                                if let Some(tpl) = assets.find_template_config(&le.BlueprintType) {
                                    tpl.ComponentsData.merge_into(&mut comps);
                                }
                                let Some(ic) = comps.InteractComponent.as_ref() else {
                                    continue;
                                };
                                for (idx, opt) in ic.Options.iter().enumerate() {
                                    let matches_var = opt
                                        .Type
                                        .as_ref()
                                        .is_some_and(|t| {
                                            t.Actions.iter().any(|act| {
                                                act.Name == "SetVar"
                                                    && act
                                                        .Raw
                                                        .as_ref()
                                                        .and_then(|r| r.get("Params"))
                                                        .and_then(|p| p.get("VarLeft"))
                                                        .and_then(|vl| vl.get("Name"))
                                                        .and_then(Value::as_str)
                                                        == Some(var_name)
                                            })
                                        });
                                    if matches_var {
                                        out.push((cfg_id, ent.net_id, idx));
                                    }
                                }
                            }
                            out
                        })
                        .unwrap_or_default();
                    for (eid, net, opt_idx) in matching_eids {
                        if let Some(p) = sim_entity_pos(h, assets, cur_inst, eid) {
                            sim_player_move(h, events, p);
                        }
                        let _ = scene_h::handle_entity_interact_request(
                            &mut h.state,
                            events,
                            EntityInteractRequest {
                                EntityId: net,
                                OptionIndex: opt_idx as i32,
                                VisionEntityId: 0,
                            },
                        );
                        drain_events_simple(events, h);
                    }
                }
            }
            }
        }
        "CheckDungeonFinish" => {
            if let Some(did) = json_i32(obj.get("DungeonId"))
                && obj.get("IsFinished").and_then(Value::as_bool).unwrap_or(true)
            {
                h.state.player_components.quest.info.mark_dungeon_completed(did);
            }
        }
        "CheckHonamiStoryActivateTalent" => {
            if obj.get("IsActivated").and_then(Value::as_bool).unwrap_or(true)
                && let Some(tid) = json_i32(obj.get("TalentId")).filter(|&t| t > 0)
            {
                let _ = crate::network::handlers::events_major::handle_honami_story_activate_talent_request(
                    &mut h.state,
                    sonoro_proto::pb::HonamiStoryActivateTalentRequest { TalentId: tid },
                );
                drain_events_simple(events, h);
            }
        }
        "CheckEntitesExist" => {
            if let Some(arr) = obj.get("EntityIds").and_then(Value::as_array) {
                let want_exist = obj.get("IsExist").and_then(Value::as_bool).unwrap_or(true);
                for v in arr {
                    let Some(eid) = json_i32(Some(v)).filter(|&id| id > 0) else {
                        continue;
                    };
                    if want_exist {
                        if let Some(pos) = sim_entity_pos(h, assets, cur_inst, eid) {
                            sim_player_move(h, events, pos);
                        }
                        let _ = sim_net_id(h, events, eid);
                        drain_events_simple(events, h);
                    } else {
                        sim_kill_entity_if_monster(h, events, eid);
                        sim_destroy_or_complete_non_monster(h, events, assets, cur_inst, eid);
                    }
                }
            }
        }
        "CompareQuestState" | "CheckQuestState" => {
            if json_str(obj.get("Compare")).unwrap_or("Eq") == "Eq"
                && json_i32(obj.get("State")) == Some(3)
                && let Some(req_qid) = json_i32(obj.get("QuestId")).filter(|&q| q > 0)
                && !h.state.player_components.quest.info.has_finished_quest(req_qid)
                && !visited_quests.contains(&req_qid)
                && visited_quests.len() < 8
                && assets.quest_nodes.has_owner(req_qid)
            {
                let saved_tracked = h.state.player_components.quest.info.tracked_quest_id;
                let saved_inst = h.state.scene.as_ref().map_or(8, |s| s.instance_id);
                let req_dungeon = assets
                    .tables
                    .quest_data
                    .get_data_by_id(&req_qid)
                    .map_or(8, |q| if q.Data.DungeonId > 0 { q.Data.DungeonId } else { 8 });
                if req_dungeon != saved_inst
                    && assets
                        .tables
                        .instance_dungeon
                        .get_data_by_id(&req_dungeon)
                        .is_some_and(|inst| inst.InstType == 1)
                {
                    sim_enter_scene(h, events, req_dungeon);
                    drain_events_simple(events, h);
                }
                let sub_start = h.state.scene.as_ref().map_or(8, |s| s.instance_id);
                if verbose {
                    println!("    [prereq-quest] running req_qid={req_qid} from inst={sub_start}");
                }
                run_single_quest_loop(h, events, assets, req_qid, sub_start, verbose, visited_quests);
                h.state.player_components.quest.info.tracked_quest_id = saved_tracked;
                if h.state.scene.as_ref().map_or(8, |s| s.instance_id) != saved_inst {
                    sim_enter_scene(h, events, saved_inst);
                }
                let mut qctx = h.state.quest_context(events);
                let _ = qevents::on_condition_state_changed(&mut qctx);
                drain_events_simple(events, h);
            }
        }
        "CheckCurrentRole" => {
            if json_str(obj.get("Compare")).unwrap_or("Eq") == "Eq"
                && let Some(rid) = json_i32(obj.get("RoleId")).filter(|&r| r > 0)
            {
                let _ = crate::network::handlers::role::handle_switch_role_request(
                    &mut h.state,
                    sonoro_proto::pb::SwitchRoleRequest { RoleId: rid, ..Default::default() },
                );
                drain_events_simple(events, h);
            }
        }
        _ => {}
    }
    let mut qctx = h.state.quest_context(events);
    let _ = qevents::on_condition_state_changed(&mut qctx);
}

fn sim_satisfy_entity_state(
    h: &mut TestHarness,
    events: &mut EventQueue,
    assets: &sonoro_gamesv_data::Assets,
    cur_inst: i32,
    eid: i32,
    want_state: &str,
    cond_opt: Option<&Value>,
) {
    use crate::network::handlers::{combat_sync, scene as scene_h, world_puzzle};
    use sonoro_gamesv_data::tables::entity_components::ExtraKind;
    use sonoro_proto::pb::{
        EntityInteractRequest, HookLockPointRequest, SitChairRequest, TargetGearHitRequest,
    };
    let is_satisfied = |h: &mut TestHarness| -> bool {
        if let Some(c) = cond_opt
            && c.get("Type").is_some()
        {
            return sonoro_gamesv_logic::helpers::condition::eval_single_inline_condition(
                &h.state.eval_context(),
                c,
            );
        }
        let check_state = if want_state.is_empty() {
            cond_opt.and_then(|c| json_str(c.get("State"))).unwrap_or("")
        } else {
            want_state
        };
        if check_state.is_empty() {
            return false;
        }
        let mut ev = EventQueue::new();
        let qctx = h.state.quest_context(&mut ev);
        let has_tag = qtree::entity_has_state_tag(&qctx, eid, check_state);
        if want_state.is_empty()
            && cond_opt.is_some_and(|c| json_str(c.get("Compare")) == Some("Ne"))
        {
            !has_tag
        } else {
            has_tag
        }
    };
    if is_satisfied(h) {
        return;
    }
    let net = sim_net_id(h, events, eid);
    let le_opt = assets.find_level_entity(cur_inst, i64::from(eid));
    let mut comps = le_opt.as_ref().map(|l| l.ComponentsData.clone());
    if let (Some(le), Some(c)) = (&le_opt, &mut comps)
        && let Some(tpl) = assets.find_template_config(&le.BlueprintType)
    {
        tpl.ComponentsData.merge_into(c);
    }
    let is_hook = comps
        .as_ref()
        .is_some_and(|c| c.find_extra_entry(ExtraKind::HookLockPoint).is_some());
    let has_active_lp_range_limiting = is_hook
        && h.state
            .player_components
            .quest
            .info
            .progress
            .entered_level_plays
            .iter()
            .filter(|id| {
                !h.state
                    .player_components
                    .quest
                    .info
                    .completed_level_plays
                    .contains(id)
            })
            .any(|&lpid| {
                assets.level_play_nodes.get_owner_nodes(lpid).is_ok_and(|lpn| {
                    lpn.iter().any(|n| {
                        n.node_type == "QuestFailed"
                            && sonoro_gamesv_logic::helpers::level_play::is_lp_node_active_pub(
                                Some(&h.state.player_components.progress),
                                lpid,
                                n.id,
                            )
                            && n.data
                                .get("FailedCondition")
                                .and_then(|fc| fc.get("RangeLimiting"))
                                .is_some()
                    })
                })
            });
    let is_explore_skill = comps
        .as_ref()
        .is_some_and(|c| c.find_extra_entry(ExtraKind::ExploreSkillInteractComponent).is_some());
    if !has_active_lp_range_limiting
        && let Some(pos) = sim_entity_pos(h, assets, cur_inst, eid)
        && !(is_explore_skill && is_pos_in_active_lp_fail_hazard(h, assets, cur_inst, pos))
    {
        sim_player_move(h, events, pos);
    }
    let is_chair = want_state == "关卡.Common.状态.场景物件交互中"
        && le_opt.as_ref().is_some_and(|l| {
            l.BlueprintType.contains("Chair") || l.BlueprintType.contains("SceneObj")
        });
    let tg_cycles = comps.as_ref().and_then(|c| {
        let (ent_e, tpl_e) = c.find_extra_entry_pair(ExtraKind::TargetGearComponent);
        if ent_e.is_none() && tpl_e.is_none() {
            return None;
        }
        let ent_len = match ent_e {
            Some(sonoro_gamesv_data::tables::entity_components::ExtraEntry::TargetGearComponent(tg)) => {
                tg.CycleStates.as_ref().map_or(0, |cs| cs.len())
            }
            _ => 0,
        };
        let tpl_len = match tpl_e {
            Some(sonoro_gamesv_data::tables::entity_components::ExtraEntry::TargetGearComponent(tg)) => {
                tg.CycleStates.as_ref().map_or(0, |cs| cs.len())
            }
            _ => 0,
        };
        Some(ent_len.max(tpl_len).max(2))
    });
    if is_chair {
        let _ = world_puzzle::handle_sit_chair_request(
            &mut h.state,
            SitChairRequest {
                EntityId: net,
                IsSitDown: true,
                ..Default::default()
            },
        );
        drain_events_simple(events, h);
    } else if is_hook {
        // Set Soaring motion state before handle_hook_lock_point_request so synchronous
        // HookActions -> StateChangeBehaviors -> node advancement sees Soaring immediately.
        let has_soar_hook = comps.as_ref().is_some_and(|c| {
            c.extra
                .iter()
                .chain(c.template_extra.iter())
                .any(|entry| {
                    let sonoro_gamesv_data::tables::entity_components::ExtraEntry::HookLockPoint(hlp) = entry else {
                        return false;
                    };
                    let Some(cfg) = hlp.HookInteractConfig.as_ref() else {
                        return false;
                    };
                    cfg.HookActions
                        .iter()
                        .flatten()
                        .chain(cfg.FinishActions.iter().flatten())
                        .any(|act| {
                            json_str(act.get("Name")) == Some("LeisureInteract")
                                && act
                                    .get("Params")
                                    .and_then(|p| p.get("Option"))
                                    .and_then(|o| json_str(o.get("Type")))
                                    == Some("Soar")
                        })
                })
        });
        if has_soar_hook && let Some(sc) = h.state.scene.as_mut() {
            let role = sc.current_role_entity_id();
            if let Some(&idx) = sc.net_id_map.get(&role)
                && let Some(ent) = sc.entities.get_mut(idx)
            {
                ent.logic_state = Some(sonoro_gamesv_logic::component::entity::LogicStateComponent {
                    position_state: 2,
                    move_state: 28,
                    direction_state: 0,
                    position_sub_state: 0,
                });
            }
            sc.has_player_motion = true;
        }
        let _ = world_puzzle::handle_hook_lock_point_request(
            &mut h.state,
            HookLockPointRequest { EntityId: net },
        );
        drain_events_simple(events, h);
    } else if is_explore_skill {
        let _ = world_puzzle::handle_explore_skill_custom_request(
            &mut h.state,
            sonoro_proto::pb::ExploreSkillCustomRequest { EntityId: net },
        );
        drain_events_simple(events, h);
    } else if let Some(max_hits) = tg_cycles {
        for _hit_idx in 0..max_hits {
            if is_satisfied(h) {
                break;
            }
            let _ = combat_sync::handle_target_gear_hit_request(
                &mut h.state,
                events,
                TargetGearHitRequest {
                    EntityId: net,
                    ..Default::default()
                },
            );
            drain_events_simple(events, h);
        }
    } else if let Some(self_evs) = comps
        .as_ref()
        .and_then(|c| c.ConditionListenerComponent.as_ref())
        .map(|cl| {
            let mut evs = Vec::new();
            if let Some(listeners) = cl.Listeners.as_array() {
                for l in listeners {
                    let Some(acts) = l.get("Actions").and_then(Value::as_array) else {
                        continue;
                    };
                    let matches_state = want_state.is_empty()
                        || acts.iter().any(|act| {
                            let Some(name) = json_str(act.get("Name")) else {
                                return false;
                            };
                            let p = act.get("Params").and_then(Value::as_object);
                            match name {
                                "ChangeSelfEntityState" => {
                                    p.and_then(|m| json_str(m.get("EntityState"))) == Some(want_state)
                                }
                                "ChangeEntityState" => {
                                    p.and_then(|m| json_str(m.get("State"))) == Some(want_state)
                                }
                                _ => false,
                            }
                        });
                    if !matches_state {
                        continue;
                    }
                    let Some(cond_obj) = l.get("Condition") else {
                        continue;
                    };
                    let collect_ev = |item: &Value, out: &mut Vec<String>| {
                        if json_str(item.get("Type")) == Some("ListenEntitySelfEvent")
                            && let Some(k) = json_str(item.get("EventKey")).filter(|s| !s.is_empty())
                            && !out.iter().any(|x| x == k)
                        {
                            out.push(k.to_string());
                        }
                    };
                    if let Some(arr) = cond_obj.get("Conditions").and_then(Value::as_array) {
                        for item in arr {
                            collect_ev(item, &mut evs);
                        }
                    } else {
                        collect_ev(cond_obj, &mut evs);
                    }
                }
            }
            evs
        })
        .filter(|v| !v.is_empty())
    {
        for ev_key in self_evs {
            let _ = world_puzzle::handle_entity_send_event_request(
                &mut h.state,
                sonoro_proto::pb::EntitySendEventRequest {
                    EntityId: net,
                    EventKey: ev_key.into_bytes(),
                },
            );
            drain_events_simple(events, h);
        }
    } else if want_state.is_empty()
        && let Some(esc) = comps.as_ref().and_then(|c| c.EntityStateComponent.as_ref())
    {
        let avoid_state = cond_opt.and_then(|c| json_str(c.get("State"))).unwrap_or("");
        for beh in &esc.StateChangeBehaviors {
            let Some(st) = beh.get("State").and_then(Value::as_str) else {
                continue;
            };
            if st == avoid_state {
                continue;
            }
            if let Some(tag_id) = sonoro_gamesv_logic::helpers::gameplay_tags::id_from_name(
                &assets.tables.gameplay_tag_remap,
                st,
            ) {
                let _ = world_puzzle::handle_change_entity_state_request(
                    &mut h.state,
                    sonoro_proto::pb::ChangeEntityStateRequest {
                        EntityId: eid,
                        StateTagId: tag_id,
                    },
                );
                drain_events_simple(events, h);
                if is_satisfied(h) {
                    break;
                }
            }
        }
    } else if let Some(ic) = comps.as_ref().and_then(|c| c.InteractComponent.as_ref()) {
        for opt in &ic.Options {
            if let Some(cond) = opt.Condition.as_ref() {
                if let Some(arr) = cond.get("Conditions").and_then(Value::as_array) {
                    for sub in arr {
                        if json_str(sub.get("Type")) == Some("CheckCurrentRole")
                            && json_str(sub.get("Compare")).unwrap_or("Eq") == "Eq"
                            && let Some(rid) = json_i32(sub.get("RoleId")).filter(|&r| r > 0)
                        {
                            let resp = crate::network::handlers::role::handle_switch_role_request(
                                &mut h.state,
                                sonoro_proto::pb::SwitchRoleRequest { RoleId: rid, ..Default::default() },
                            );
                            if resp.ErrorCode == Some(sonoro_proto::enums::ErrorCode::Success) {
                                break;
                            }
                        }
                    }
                } else if json_str(cond.get("Type")) == Some("CheckCurrentRole")
                    && json_str(cond.get("Compare")).unwrap_or("Eq") == "Eq"
                    && let Some(rid) = json_i32(cond.get("RoleId")).filter(|&r| r > 0)
                {
                    let _ = crate::network::handlers::role::handle_switch_role_request(
                        &mut h.state,
                        sonoro_proto::pb::SwitchRoleRequest { RoleId: rid, ..Default::default() },
                    );
                }
            }
        }
        let opt_cnt = ic.Options.len().max(1);
        for idx in 0..opt_cnt {
            if is_satisfied(h) {
                break;
            }
            let _ = scene_h::handle_entity_interact_request(
                &mut h.state,
                events,
                EntityInteractRequest {
                    EntityId: net,
                    OptionIndex: idx as i32,
                    VisionEntityId: 0,
                },
            );
            drain_events_simple(events, h);
        }
    }
    if !want_state.is_empty()
        && !is_satisfied(h)
        && comps
            .as_ref()
            .is_some_and(|c| c.find_extra_entry(ExtraKind::SceneActorRefComponent).is_some())
        && let Some(tag_id) = sonoro_gamesv_logic::helpers::gameplay_tags::id_from_name(
            &assets.tables.gameplay_tag_remap,
            want_state,
        )
    {
        let _ = world_puzzle::handle_change_entity_state_request(
            &mut h.state,
            sonoro_proto::pb::ChangeEntityStateRequest {
                EntityId: eid,
                StateTagId: tag_id,
            },
        );
        drain_events_simple(events, h);
    }
}

fn sim_destroy_or_complete_non_monster(
    h: &mut TestHarness,
    events: &mut EventQueue,
    assets: &sonoro_gamesv_data::Assets,
    cur_inst: i32,
    eid: i32,
) {
    use crate::network::handlers::{combat_sync, scene as scene_h, world_puzzle};
    use sonoro_gamesv_data::tables::entity_components::ExtraKind;
    use sonoro_proto::pb::{EntityInteractRequest, TargetGearHitRequest};
    let present = h
        .state
        .scene
        .as_ref()
        .is_some_and(|s| s.entities.iter().any(|e| e.config.config_id == eid && e.visible));
    if !present {
        return;
    }
    let Some(le) = assets
        .find_level_entity(cur_inst, i64::from(eid))
        .or_else(|| assets.find_level_entity_any_map(i64::from(eid)))
    else {
        return;
    };
    let mut comps = le.ComponentsData.clone();
    if let Some(tpl) = assets.find_template_config(&le.BlueprintType) {
        tpl.ComponentsData.merge_into(&mut comps);
    }
    if let Some(pos) = entity_world_pos(&le) {
        sim_player_move(h, events, pos);
    }
    let net = sim_net_id(h, events, eid);
    if comps
        .find_extra_entry(ExtraKind::ExploreSkillInteractComponent)
        .is_some()
    {
        let _ = world_puzzle::handle_explore_skill_custom_request(
            &mut h.state,
            sonoro_proto::pb::ExploreSkillCustomRequest { EntityId: net },
        );
        drain_events_simple(events, h);
        return;
    }
    if comps
        .find_extra_entry(ExtraKind::ProgressBarControlComponent)
        .is_some()
    {
        let _ = world_puzzle::handle_progress_bar_finish_request(
            &mut h.state,
            sonoro_proto::pb::ProgressBarFinishRequest { EntityId: net },
        );
    }
    if let Some(esc) = comps.EntityStateComponent.as_ref() {
        for beh in &esc.StateChangeBehaviors {
            let Some(st) = beh.get("State").and_then(Value::as_str) else {
                continue;
            };
            let has_destroy = beh.get("Action").and_then(Value::as_array).is_some_and(|acts| {
                acts.iter().any(|a| json_str(a.get("Name")) == Some("DestroySelf"))
            });
            if has_destroy
                && let Some(tag_id) = sonoro_gamesv_logic::helpers::gameplay_tags::id_from_name(
                    &assets.tables.gameplay_tag_remap,
                    st,
                )
            {
                let _ = world_puzzle::handle_change_entity_state_request(
                    &mut h.state,
                    sonoro_proto::pb::ChangeEntityStateRequest {
                        EntityId: eid,
                        StateTagId: tag_id,
                    },
                );
                drain_events_simple(events, h);
                return;
            }
        }
    }
    if comps.find_extra_entry(ExtraKind::TargetGearComponent).is_some() {
        for _ in 0..3 {
            let still_here = h
                .state
                .scene
                .as_ref()
                .is_some_and(|s| s.entities.iter().any(|e| e.config.config_id == eid && e.visible));
            if !still_here {
                break;
            }
            let _ = combat_sync::handle_target_gear_hit_request(
                &mut h.state,
                events,
                TargetGearHitRequest {
                    EntityId: net,
                    ..Default::default()
                },
            );
            drain_events_simple(events, h);
        }
    }
    if let Some(ic) = comps.InteractComponent.as_ref() {
        for idx in 0..ic.Options.len() {
            let _ = scene_h::handle_entity_interact_request(
                &mut h.state,
                events,
                EntityInteractRequest {
                    EntityId: net,
                    OptionIndex: idx as i32,
                    VisionEntityId: 0,
                },
            );
            drain_events_simple(events, h);
        }
    }
}

fn sim_kill_entity_if_monster(h: &mut TestHarness, events: &mut EventQueue, cfg_id: i32) -> bool {
    use sonoro_gamesv_logic::helpers::level_play;
    let monster_net = h.state.scene.as_ref().and_then(|s| {
        s.entities.iter().find_map(|e| {
            (e.config.config_id == cfg_id
                && e.visible
                && e.config.entity_type == sonoro_gamesv_logic::component::entity::EntityType::Monster)
                .then_some(e.net_id)
        })
    });
    let Some(net_id) = monster_net else {
        return false;
    };
    {
        let mut qctx = h.state.quest_context(events);
        let _ = qevents::on_entity_killed(&mut qctx, net_id, Some(cfg_id));
        if let Some(mut lp_ctx) = level_play::LevelPlayContext::from_quest_ctx(&mut qctx) {
            let _ = level_play::on_entity_killed_with_conditions(&mut lp_ctx, net_id, Some(cfg_id));
        }
    }
    if let Some(sc) = h.state.scene.as_mut() {
        sc.queue_killed_monster_removal_at(net_id, 0);
        let mut removals = Vec::new();
        sc.flush_due_killed_removals(
            &h.state.fs,
            sonoro_gamesv_logic::scene::now_millis() + 10_000,
            &mut removals,
        );
    }
    {
        let mut qctx = h.state.quest_context(events);
        let _ = qevents::on_condition_state_changed(&mut qctx);
        if let Some(mut lp_ctx) = level_play::LevelPlayContext::from_quest_ctx(&mut qctx) {
            let _ = level_play::on_condition_state_changed(&mut lp_ctx);
        }
    }
    drain_events_simple(events, h);
    true
}

fn sim_pending_level_sequences(
    h: &mut TestHarness,
    events: &mut EventQueue,
    assets: &sonoro_gamesv_data::Assets,
) {
    use sonoro_gamesv_data::tables::entity_components::extra::{ExtraEntry, ExtraKind};
    let Some(cur_inst) = h.state.scene.as_ref().map(|s| s.instance_id) else {
        return;
    };
    let cur_map_id = assets.resolve_map_config_id(cur_inst);
    let snaps: Vec<(i64, i32)> = h
        .state
        .scene
        .as_ref()
        .map(|s| {
            s.entities
                .iter()
                .filter_map(|e| (e.config.config_id > 0).then_some((e.net_id, e.config.config_id)))
                .collect()
        })
        .unwrap_or_default();
    for (net_id, cfg_id) in snaps {
        let Some(le) = assets.find_level_entity(cur_map_id, i64::from(cfg_id)) else {
            continue;
        };
        let mut comps = le.ComponentsData.clone();
        if let Some(tpl) = assets.find_template_config(&le.BlueprintType) {
            tpl.ComponentsData.merge_into(&mut comps);
        }
        let Some(ExtraEntry::LevelSequenceFrameEventComponent(comp)) =
            comps.find_extra_entry(ExtraKind::LevelSequenceFrameEventComponent)
        else {
            continue;
        };
        if comp.Disabled.unwrap_or(false) || comp.ForwardSections.is_empty() {
            continue;
        }
        let mark_idx = {
            let mut ev = EventQueue::new();
            let qctx = h.state.quest_context(&mut ev);
            comp.ForwardSections.iter().enumerate().rev().find_map(|(idx, sec)| {
                if sec.Type == "Mark"
                    && let Some(st) = sec.State.as_deref().filter(|s| !s.is_empty())
                    && qtree::entity_has_state_tag(&qctx, cfg_id, st)
                {
                    Some(idx)
                } else {
                    None
                }
            })
        };
        let Some(max_idx) = mark_idx else {
            continue;
        };
        let extract_lp_bool_setvar = |action_list: &[Value]| -> Vec<(i32, String, bool)> {
            let mut out = Vec::new();
            for act in action_list {
                if json_str(act.get("Name")) != Some("SetVar") {
                    continue;
                }
                let Some(params) = act.get("Params").and_then(Value::as_object) else {
                    continue;
                };
                let Some(vl) = params.get("VarLeft").and_then(Value::as_object) else {
                    continue;
                };
                if json_str(vl.get("Source")) != Some("Other")
                    || json_str(vl.get("RefType")) != Some("LevelPlay")
                {
                    continue;
                }
                let Some(lp_id) = json_i32(vl.get("RefId")).filter(|&id| id > 0) else {
                    continue;
                };
                let Some(vname) = json_str(vl.get("Name")) else {
                    continue;
                };
                let is_true = params
                    .get("VarRight")
                    .and_then(|vr| vr.get("Value"))
                    .is_some_and(|v| {
                        v.as_bool() == Some(true)
                            || v.as_i64().is_some_and(|n| n != 0)
                    });
                out.push((lp_id, vname.to_string(), is_true));
            }
            out
        };
        for (sec_idx, sec) in comp.ForwardSections[..=max_idx].iter().enumerate() {
            if sec.Key.is_empty() || sec.ActionList.is_empty() {
                continue;
            }
            let mut resets_unready_lp_var = false;
            if sec.Type == "EventMark" {
                let sets = extract_lp_bool_setvar(&sec.ActionList);
                let has_active_false_waiter = |lp_id: i32, vname: &str| -> bool {
                    h.state
                        .assets
                        .level_play_nodes
                        .get_owner_nodes(lp_id)
                        .is_ok_and(|lpn| {
                            lpn.iter().any(|n| {
                                n.node_type == "ChildQuest"
                                    && sonoro_gamesv_logic::helpers::level_play::is_lp_node_active_pub(
                                        Some(&h.state.player_components.progress),
                                        lp_id,
                                        n.id,
                                    )
                                    && !is_failure_monitor_node(&lpn, n)
                                    && n.data
                                        .get("Condition")
                                        .and_then(|c| c.get("Conditions"))
                                        .and_then(Value::as_array)
                                        .is_some_and(|arr| {
                                            arr.iter().any(|cond| {
                                                json_str(cond.get("Var1").and_then(|v| v.get("Name")))
                                                    == Some(vname)
                                                    && json_str(cond.get("Compare")).unwrap_or("Eq")
                                                        == "Eq"
                                                    && cond
                                                        .get("Var2")
                                                        .and_then(|v| v.get("Value"))
                                                        .is_some_and(|b| {
                                                            b.as_bool() == Some(false)
                                                                || b.as_i64() == Some(0)
                                                        })
                                            })
                                        })
                            })
                        })
                };
                let has_active_true_selector = |lp_id: i32, vname: &str| -> bool {
                    h.state
                        .assets
                        .level_play_nodes
                        .get_owner_nodes(lp_id)
                        .is_ok_and(|lpn| {
                            lpn.iter().any(|n| {
                                n.node_type == "ConditionSelector"
                                    && sonoro_gamesv_logic::helpers::level_play::is_lp_node_active_pub(
                                        Some(&h.state.player_components.progress),
                                        lp_id,
                                        n.parent_id,
                                    )
                                    && {
                                        let mut vns = Vec::new();
                                        json_collect_var_names(&n.data, &mut vns);
                                        vns.iter().any(|v| v == vname)
                                    }
                            })
                        })
                };
                let closes_active_lp = sets.iter().any(|(lp_id, vname, val)| {
                    !*val
                        && !h
                            .state
                            .player_components
                            .quest
                            .info
                            .completed_level_plays
                            .contains(lp_id)
                        && comp.ForwardSections[..sec_idx].iter().any(|prev| {
                            extract_lp_bool_setvar(&prev.ActionList)
                                .iter()
                                .any(|(plp, pnm, pval)| *pval && plp == lp_id && pnm == vname)
                        })
                        && !has_active_false_waiter(*lp_id, vname)
                });
                if closes_active_lp {
                    continue;
                }
                resets_unready_lp_var = sets.iter().any(|(lp_id, vname, val)| {
                    !h.state
                        .player_components
                        .quest
                        .info
                        .completed_level_plays
                        .contains(lp_id)
                        && h.state
                            .player_components
                            .quest
                            .info
                            .progress
                            .entered_level_plays
                            .contains(lp_id)
                        && if *val {
                            !h.state
                                .player_components
                                .quest
                                .info
                                .get_var_bool(&format!("LpSelf:{lp_id}:{vname}"))
                                && !has_active_false_waiter(*lp_id, vname)
                                && has_active_true_selector(*lp_id, vname)
                        } else {
                            h.state
                                .player_components
                                .quest
                                .info
                                .get_var_bool(&format!("LpSelf:{lp_id}:{vname}"))
                                && has_active_false_waiter(*lp_id, vname)
                        }
                });
            }
            let claim = format!("sim_lseq:{cfg_id}:{}", sec.Key);
            if !resets_unready_lp_var && h.state.player_components.progress.info.has_claim(&claim) {
                continue;
            }
            h.state.player_components.progress.info.mark_claim(&claim);
            let _ = crate::network::handlers::world_puzzle::handle_level_sequence_frame_event_action_request(
                &mut h.state,
                sonoro_proto::pb::LevelSequenceFrameEventActionRequest {
                    EntityId: net_id,
                    HostPlayerId: 0,
                    Key: sec.Key.as_bytes().to_vec(),
                },
            );
            drain_events_simple(events, h);
        }
    }
}

/// Moves to and triggers `InteractComponent` options on any entity listed in `node`'s
/// `TrackTarget.TrackType.EntityIds` (used when a quest/LevelPlay waits on an interactable
/// chest/device var change).
fn sim_interact_track_targets(
    h: &mut TestHarness,
    events: &mut EventQueue,
    assets: &sonoro_gamesv_data::Assets,
    cur_inst: i32,
    node: &sonoro_gamesv_data::lazy_node_store::NodeEntry,
) {
    let mut eids: Vec<i32> = Vec::new();
    if let Some(arr) = node
        .data
        .get("TrackTarget")
        .and_then(|tt| tt.get("TrackType"))
        .and_then(|tp| tp.get("EntityIds"))
        .and_then(Value::as_array)
    {
        for v in arr {
            if let Some(id) = json_i32(Some(v)).filter(|&id| id > 0)
                && !eids.contains(&id)
            {
                eids.push(id);
            }
        }
    }
    if let Some(conds) = node
        .data
        .get("Condition")
        .and_then(|c| c.get("Conditions"))
        .and_then(Value::as_array)
    {
        for c in conds {
            for vk in ["Var1", "Var2"] {
                if let Some(vo) = c.get(vk).and_then(Value::as_object)
                    && json_str(vo.get("Source")) == Some("Other")
                    && matches!(json_str(vo.get("RefType")), None | Some("Entity" | ""))
                    && let Some(id) = json_i32(vo.get("RefId")).filter(|&id| id > 0)
                    && !eids.contains(&id)
                {
                    eids.push(id);
                }
            }
        }
    }
    for teid in eids {
        let Some(le) = assets.find_level_entity(cur_inst, i64::from(teid)) else {
            continue;
        };
        let mut comps = le.ComponentsData.clone();
        if let Some(tpl) = assets.find_template_config(&le.BlueprintType) {
            tpl.ComponentsData.merge_into(&mut comps);
        }
        let Some(ic) = comps.InteractComponent.as_ref() else {
            continue;
        };
        if ic.Options.is_empty() {
            continue;
        }
        if let Some(p) = entity_world_pos(&le) {
            sim_player_move(h, events, p);
        }
        let net = sim_net_id(h, events, teid);
        for idx in 0..ic.Options.len() {
            let _ = crate::network::handlers::scene::handle_entity_interact_request(
                &mut h.state,
                events,
                sonoro_proto::pb::EntityInteractRequest {
                    EntityId: net,
                    OptionIndex: idx as i32,
                    VisionEntityId: 0,
                },
            );
            drain_events_simple(events, h);
        }
    }
}

fn collect_lp_failed_watched_eids(
    nodes: &[sonoro_gamesv_data::lazy_node_store::NodeEntry],
    active_lpid: Option<i32>,
    progress: Option<&sonoro_gamesv_logic::component::player::PlayerProgressComponent>,
) -> std::collections::HashSet<i32> {
    let mut out = std::collections::HashSet::new();
    for n in nodes {
        if n.node_type != "QuestFailed" {
            continue;
        }
        if let Some(lpid) = active_lpid
            && !sonoro_gamesv_logic::helpers::level_play::is_lp_node_active_pub(progress, lpid, n.id)
        {
            continue;
        }
        if let Some(arr) = n
            .data
            .get("FailedCondition")
            .and_then(|fc| fc.get("EntityStateCondition"))
            .and_then(|esc| esc.get("Conditions"))
            .and_then(Value::as_array)
        {
            for item in arr {
                if let Some(eid) = item
                    .get("EntityId")
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                    && eid > 0
                {
                    out.insert(eid);
                }
            }
        }
        if let Some(arr) = n
            .data
            .get("FailedCondition")
            .and_then(|fc| fc.get("CompareVar"))
            .and_then(|cv| cv.get("Conditions"))
            .and_then(Value::as_array)
        {
            for item in arr {
                if let Some(v1) = item.get("Var1").and_then(Value::as_object)
                    && json_str(v1.get("RefType")) == Some("Entity")
                    && let Some(eid) = json_i32(v1.get("RefId")).filter(|&e| e > 0)
                {
                    out.insert(eid);
                }
            }
        }
    }
    out
}

fn resolve_lp_failed_hazard_shapes(
    assets: &sonoro_gamesv_data::Assets,
    cur_inst: i32,
    failed_watched_eids: &std::collections::HashSet<i32>,
) -> Vec<(
    [f32; 3],
    [f32; 3],
    sonoro_gamesv_data::tables::entity_components::range::ShapeConfig,
)> {
    failed_watched_eids
        .iter()
        .filter_map(|&feid| {
            let le = assets.find_level_entity(cur_inst, i64::from(feid))?;
            let fpos = entity_world_pos(&le)?;
            let frot = sonoro_gamesv_data::asset_indexes::entity_world_rot(&le);
            let mut comps = le.ComponentsData.clone();
            if let Some(tpl) = assets.find_template_config(&le.BlueprintType) {
                tpl.ComponentsData.merge_into(&mut comps);
            }
            let sh = comps.RangeComponent.as_ref()?.Shape.as_ref()?.clone();
            Some((fpos, frot, sh))
        })
        .collect()
}

fn is_pos_in_active_lp_fail_hazard(
    h: &TestHarness,
    assets: &sonoro_gamesv_data::Assets,
    cur_inst: i32,
    pos: [f32; 3],
) -> bool {
    let qi = &h.state.player_components.quest.info;
    for &lpid in &qi.progress.entered_level_plays {
        if qi.completed_level_plays.contains(&lpid) {
            continue;
        }
        let Ok(nodes) = assets.level_play_nodes.get_owner_nodes(lpid) else {
            continue;
        };
        let eids = collect_lp_failed_watched_eids(
            &nodes,
            Some(lpid),
            Some(&h.state.player_components.progress),
        );
        if eids.is_empty() {
            continue;
        }
        let shapes = resolve_lp_failed_hazard_shapes(assets, cur_inst, &eids);
        if shapes.iter().any(|(fp, frot, fsh)| {
            sonoro_gamesv_logic::helpers::condition::is_pos_inside_range_shape(
                pos, *fp, *frot, fsh, 0.0, 0.0,
            )
        }) {
            return true;
        }
    }
    false
}

fn sim_run_level_play(
    h: &mut TestHarness,
    events: &mut EventQueue,
    assets: &sonoro_gamesv_data::Assets,
    lpid: i32,
    verbose: bool,
    visited_quests: &mut Vec<i32>,
) {
    use sonoro_gamesv_logic::helpers::level_play;
    if h.state.player_components.quest.info.completed_level_plays.contains(&lpid) {
        return;
    }
    let nodes = assets.level_play_nodes.get_owner_nodes(lpid).unwrap_or_default();
    let cur_inst = h.state.scene.as_ref().map_or(8, |s| s.instance_id);
    let cur_map_id = assets.resolve_map_config_id(cur_inst);
    let lp_data = assets
        .tables
        .level_play_data
        .get_data_by_id(&lpid)
        .map(|d| d.into_owned());
    let matches_inst = lp_data
        .as_ref()
        .is_some_and(|lp| lp.Data.LevelId == 0 || lp.Data.LevelId == cur_inst || lp.Data.LevelId == cur_map_id);
    if !matches_inst {
        return;
    }
    if nodes.is_empty() {
        let mut qctx = h.state.quest_context(events);
        let _ = qevents::on_level_play_completed(&mut qctx, lpid);
        drain_events_simple(events, h);
        return;
    }

    {
        let mut qctx = h.state.quest_context(events);
        if let Some(mut lp_ctx) = level_play::LevelPlayContext::from_quest_ctx(&mut qctx) {
            let _ = level_play::on_level_play_enabled(&mut lp_ctx, lpid, true);
        }
    }
    drain_events_simple(events, h);
    sim_pending_level_sequences(h, events, assets);

    let ref_eids: Vec<i32> = lp_data
        .as_ref()
        .map(|lp| {
            lp.Data
                .Reference
                .iter()
                .filter_map(|r| r.rsplit('_').next().and_then(|s| s.parse::<i32>().ok()))
                .collect()
        })
        .unwrap_or_default();
    let failed_watched_eids = collect_lp_failed_watched_eids(&nodes, None, None);

    let mut sim_now_ms = sonoro_gamesv_logic::scene::now_millis();
    let mut last_lp_sig: Vec<i32> = Vec::new();
    let mut lp_no_prog = 0u32;
    let mut attempted_child_lps: std::collections::HashSet<i32> = std::collections::HashSet::new();
    for _step in 0..60 {
        if h.state.player_components.quest.info.completed_level_plays.contains(&lpid)
            || h.state.scene.as_ref().map_or(8, |s| s.instance_id) != cur_inst
        {
            break;
        }
        let af_inc = h.state.scene.as_ref().map_or(0, |s| s.active_flow_inc_id);
        if af_inc != 0 {
            if verbose {
                println!("    [lp={lpid} step={_step}] af_inc={af_inc}");
            }
            let opts = sim_flow_options(assets, h, af_inc);
            let mut qctx = h.state.quest_context(events);
            let _ = qevents::on_flow_end_with_options(&mut qctx, af_inc, &opts, false);
            drain_events_simple(events, h);
            sim_pending_level_sequences(h, events, assets);
            continue;
        }
        let has_timer = h.state.scene.as_ref().is_some_and(|s| {
            !s.quest_timers.entries().is_empty()
                || !s.lp_timers.entries().is_empty()
                || !s.pending_deferred_actions.is_empty()
                || !s.pending_delayed_actions.is_empty()
                || !s.pending_state_changes.is_empty()
                || !s.lp_repeater_cooldowns.is_empty()
        });
        if has_timer {
            let has_fail_timer = h
                .state
                .scene
                .as_ref()
                .is_some_and(|s| !s.lp_fail_timers.entries().is_empty());
            sim_now_ms = sim_now_ms.max(sonoro_gamesv_logic::scene::now_millis())
                + if has_fail_timer { 10_000 } else { 30_000 };
            let mut qctx = h.state.quest_context(events);
            let _ = qtree::on_timers_due(&mut qctx, sim_now_ms);
            drain_events_simple(events, h);
            sim_pending_level_sequences(h, events, assets);
            if h.state.scene.as_ref().is_some_and(|s| s.active_flow_inc_id != 0) {
                continue;
            }
        }

        // Trigger awake LevelPlay TriggerComponent entities by walking into their range,
        // avoiding any position inside a QuestFailed-watched hazard trigger volume.
        let failed_ranges = resolve_lp_failed_hazard_shapes(assets, cur_inst, &failed_watched_eids);
        let mut stay_inside_shapes: Vec<(
            [f32; 3],
            [f32; 3],
            sonoro_gamesv_data::tables::entity_components::range::ShapeConfig,
        )> = Vec::new();
        let mut stay_inside_radii: Vec<([f32; 3], f32)> = Vec::new();
        for n in nodes.iter() {
            if n.node_type != "QuestFailed"
                || !level_play::is_lp_node_active_pub(Some(&h.state.player_components.progress), lpid, n.id)
            {
                continue;
            }
            let Some(rl) = n.data.get("FailedCondition").and_then(|fc| fc.get("RangeLimiting")) else {
                continue;
            };
            if let Some(reids) = rl.get("RangeEntities").and_then(Value::as_array)
                && !reids.is_empty()
            {
                for eid in reids.iter().filter_map(|v| json_i32(Some(v))) {
                    if let Some(le) = assets.find_level_entity(cur_inst, i64::from(eid))
                        && let Some(pos) = entity_world_pos(&le)
                    {
                        let rot = sonoro_gamesv_data::asset_indexes::entity_world_rot(&le);
                        let mut comps = le.ComponentsData.clone();
                        if let Some(tpl) = assets.find_template_config(&le.BlueprintType) {
                            tpl.ComponentsData.merge_into(&mut comps);
                        }
                        if let Some(sh) = comps.RangeComponent.as_ref().and_then(|r| r.Shape.as_ref()) {
                            stay_inside_shapes.push((pos, rot, sh.clone()));
                        }
                    }
                }
            } else if let Some(pt) = parse_pos_obj(rl.get("Point"))
                && let Some(rng) = rl.get("Range").and_then(Value::as_f64).map(|v| v as f32)
                && rng > 0.0
            {
                stay_inside_radii.push((pt, rng));
            }
        }
        let trigger_pos_list: Vec<[f32; 3]> = h
            .state
            .scene
            .as_ref()
            .map(|sc| {
                let mut out = Vec::new();
                for ent in &sc.entities {
                    let cid = ent.config.config_id;
                    if cid <= 0
                        || !ent.visible
                        || !ref_eids.contains(&cid)
                        || failed_watched_eids.contains(&cid)
                    {
                        continue;
                    }
                    if sc.player_range_states.get(&ent.net_id).is_some_and(|st| st.in_range) {
                        continue;
                    }
                    let Some(le) = assets.find_level_entity(sc.instance_id, i64::from(cid)) else {
                        continue;
                    };
                    let mut comps = le.ComponentsData.clone();
                    if let Some(tpl) = assets.find_template_config(&le.BlueprintType) {
                        tpl.ComponentsData.merge_into(&mut comps);
                    }
                    if let Some(tc) = comps.TriggerComponent.as_ref()
                        && !tc.Disabled.unwrap_or(false)
                    {
                        let hits_fail_entity = tc.Actions.as_array().is_some_and(|acts| {
                            acts.iter().any(|act| {
                                act.get("Params")
                                    .and_then(|p| p.get("EntityId"))
                                    .and_then(Value::as_i64)
                                    .and_then(|v| i32::try_from(v).ok())
                                    .is_some_and(|eid| failed_watched_eids.contains(&eid))
                            })
                        });
                        if !hits_fail_entity
                            && let Some(p) = ent.position.map(|p| p.location).or_else(|| entity_world_pos(&le))
                            && !failed_ranges.iter().any(|(fp, frot, fsh)| {
                                sonoro_gamesv_logic::helpers::condition::is_pos_inside_range_shape(
                                    p, *fp, *frot, fsh, 0.0, 0.0,
                                )
                            })
                            && stay_inside_shapes.iter().all(|(sp, srot, ssh)| {
                                sonoro_gamesv_logic::helpers::condition::is_pos_inside_range_shape(
                                    p, *sp, *srot, ssh, 0.0, 0.0,
                                )
                            })
                            && stay_inside_radii.iter().all(|(sp, r)| {
                                let dx = p[0] - sp[0];
                                let dy = p[1] - sp[1];
                                let dz = p[2] - sp[2];
                                dx * dx + dy * dy + dz * dz < r * r
                            })
                        {
                            out.push(p);
                        }
                    }
                }
                out
            })
            .unwrap_or_default();
        let prev_rollback = h.state.scene.as_ref().map(|s| s.last_lp_rollback);
        for pos in trigger_pos_list {
            if h.state.player_components.quest.info.completed_level_plays.contains(&lpid)
                || h.state.scene.as_ref().map_or(8, |s| s.instance_id) != cur_inst
            {
                break;
            }
            sim_player_move(h, events, pos);
            drain_events_simple(events, h);
            sim_pending_level_sequences(h, events, assets);
            if h.state.scene.as_ref().is_some_and(|s| {
                Some(s.last_lp_rollback) != prev_rollback || s.active_flow_inc_id != 0
            }) {
                break;
            }
        }
        if h.state.scene.as_ref().is_some_and(|s| s.active_flow_inc_id != 0) {
            continue;
        }

        let active_lp_nodes: Vec<i32> = nodes
            .iter()
            .filter(|n| level_play::is_lp_node_active_pub(Some(&h.state.player_components.progress), lpid, n.id))
            .map(|n| n.id)
            .collect();
        if verbose {
            println!("    [lp={lpid} step={_step}] active_lp_nodes={active_lp_nodes:?}");
        }
        if active_lp_nodes.is_empty() {
            break;
        }
        if active_lp_nodes == last_lp_sig && !has_timer {
            lp_no_prog += 1;
            if lp_no_prog >= 2 {
                break;
            }
        } else {
            lp_no_prog = 0;
            last_lp_sig = active_lp_nodes.clone();
        }
        let mut progressed = false;
        let is_lp_always_false = |id: i32| -> bool {
            let mut cur = id;
            for _ in 0..16 {
                let Some(cn) = find_node(&nodes, cur) else { break };
                if cn.node_type == "AlwaysFalse" {
                    return true;
                }
                if cn.parent_id <= 0 {
                    break;
                }
                cur = cn.parent_id;
            }
            false
        };
        let has_normal_lp = active_lp_nodes.iter().any(|&nid| {
            !is_lp_always_false(nid)
                && find_node(&nodes, nid).is_some_and(|n| !is_failure_monitor_node(&nodes, n))
        });
        for nid in active_lp_nodes {
            if h.state.player_components.quest.info.completed_level_plays.contains(&lpid)
                || h.state.scene.as_ref().map_or(8, |s| s.instance_id) != cur_inst
            {
                break;
            }
            let Some(node) = find_node(&nodes, nid).cloned() else {
                continue;
            };
            if has_normal_lp
                && (is_lp_always_false(nid) || is_failure_monitor_node(&nodes, &node))
            {
                continue;
            }
            if let Some(enter_acts) = node.data.get("EnterActions").and_then(Value::as_array) {
                for act in enter_acts {
                    if json_str(act.get("Name")) == Some("EnableLevelPlay")
                        && let Some(cfgs) = act
                            .get("Params")
                            .and_then(|p| p.get("Configs"))
                            .and_then(Value::as_array)
                    {
                        for cfg in cfgs {
                            let enable = cfg.get("Enable").and_then(Value::as_bool).unwrap_or(true);
                            if enable
                                && let Some(sub_lp) = json_i32(cfg.get("LevelPlayId")).filter(|&id| id > 0 && id != lpid)
                                && !h.state.player_components.quest.info.completed_level_plays.contains(&sub_lp)
                                && attempted_child_lps.insert(sub_lp)
                            {
                                if let Some(lp_row) = assets.tables.level_play_data.get_data_by_id(&sub_lp)
                                    && lp_row.Data.LevelPlayEntityId > 0
                                    && let Some(p) = sim_entity_pos(h, assets, cur_inst, lp_row.Data.LevelPlayEntityId)
                                {
                                    sim_player_move(h, events, p);
                                    drain_events_simple(events, h);
                                }
                                sim_run_level_play(h, events, assets, sub_lp, verbose, visited_quests);
                                lp_no_prog = 0;
                            }
                        }
                    }
                }
            }
            {
                let mut cur_anc = node.parent_id;
                for _ in 0..8 {
                    let Some(anc) = find_node(&nodes, cur_anc) else {
                        break;
                    };
                    if anc.node_type == "Repeater"
                        && let Some(exit_cond) = anc.data.get("ExitCondition")
                    {
                        sim_client_conditions(h, events, assets, exit_cond, false, verbose, visited_quests);
                    }
                    if anc.parent_id <= 0 {
                        break;
                    }
                    cur_anc = anc.parent_id;
                }
            }
            let cond_opt = node.data.get("Condition").and_then(|v| v.as_object());
            let cond_type = cond_opt.and_then(|c| json_str(c.get("Type"))).unwrap_or("");
            match cond_type {
                "CheckConditionGroup" | "CheckInRange" => {
                    if let Some(c) = node.data.get("Condition") {
                        sim_client_conditions(h, events, assets, c, false, verbose, visited_quests);
                    }
                    if let Some(pos) = resolve_target_pos_for_node(assets, cur_inst, &node) {
                        sim_player_move(h, events, pos);
                    }
                    let mut qctx = h.state.quest_context(events);
                    if let Some(mut lp_ctx) = level_play::LevelPlayContext::from_quest_ctx(&mut qctx) {
                        let _ = level_play::on_submit_level_play_node(&mut lp_ctx, lpid, i64::from(lpid), nid);
                    }
                    progressed = true;
                }
                "UseSkill" => {
                    sim_pending_level_sequences(h, events, assets);
                    if let Some(sid) = cond_opt
                        .and_then(|c| {
                            json_i32(c.get("SkillId")).or_else(|| {
                                c.get("Check").and_then(|chk| json_i32(chk.get("SkillId")))
                            })
                        })
                        .filter(|&s| s > 0)
                    {
                        let mut qctx = h.state.quest_context(events);
                        let _ = qevents::on_skill_used(&mut qctx, sid);
                    }
                    let mut qctx = h.state.quest_context(events);
                    if let Some(mut lp_ctx) = level_play::LevelPlayContext::from_quest_ctx(&mut qctx) {
                        let _ = level_play::on_submit_level_play_node(&mut lp_ctx, lpid, i64::from(lpid), nid);
                    }
                    progressed = true;
                }
                "ReachArea" => {
                    if let Some(c) = cond_opt
                        && let Some(teid) = json_i32(c.get("EntityId")).filter(|&e| e > 0)
                        && let Some(pos) = parse_pos_obj(c.get("Pos"))
                    {
                        let net = sim_net_id(h, events, teid);
                        let _ = crate::network::handlers::scene::handle_move_package_push(
                            &mut h.state,
                            events,
                            sonoro_proto::pb::MovePackagePush {
                                MovingEntities: vec![sonoro_proto::pb::MovingEntityData {
                                    EntityId: net,
                                    MoveInfos: vec![sonoro_proto::pb::MoveReplaySample {
                                        Location: Some(sonoro_proto::pb::Vector {
                                            X: pos[0],
                                            Y: pos[1],
                                            Z: pos[2],
                                        }),
                                        ..Default::default()
                                    }],
                                    ..Default::default()
                                }],
                                ..Default::default()
                            },
                        );
                        drain_events_simple(events, h);
                    }
                    if let Some(pos) = resolve_target_pos_for_node(assets, cur_inst, &node) {
                        sim_player_move(h, events, pos);
                    }
                    progressed = true;
                }
                "Kill" | "MonsterCreator" => {
                    if let Some(c) = cond_opt {
                        let mut any_killed = false;
                        for _wave in 0..8 {
                            let mut wave_killed = false;
                            for tid in quest_engine::resolve_kill_targets_for_condition(assets, cur_inst, c) {
                                if sim_kill_entity_if_monster(h, events, tid) {
                                    wave_killed = true;
                                    any_killed = true;
                                }
                            }
                            if !wave_killed {
                                break;
                            }
                        }
                        if any_killed {
                            lp_no_prog = 0;
                        }
                    }
                    progressed = true;
                }
                "CheckLevelPlay" | "CheckLevelPlayState" => {
                    if let Some(c) = cond_opt {
                        let mut sub_lps = Vec::new();
                        if let Some(arr) = c.get("LevelPlayIds").and_then(Value::as_array) {
                            for v in arr {
                                if let Some(id) = json_i32(Some(v)).filter(|&id| id > 0) {
                                    sub_lps.push(id);
                                }
                            }
                        }
                        if let Some(id) = json_i32(c.get("LevelPlayId")).filter(|&id| id > 0)
                            && !sub_lps.contains(&id)
                        {
                            sub_lps.push(id);
                        }
                        for sub_lp in sub_lps {
                            if sub_lp != lpid
                                && !h.state.player_components.quest.info.completed_level_plays.contains(&sub_lp)
                                && attempted_child_lps.insert(sub_lp)
                            {
                                if let Some(lp_row) = assets.tables.level_play_data.get_data_by_id(&sub_lp)
                                    && lp_row.Data.LevelPlayEntityId > 0
                                    && let Some(p) = sim_entity_pos(h, assets, cur_inst, lp_row.Data.LevelPlayEntityId)
                                {
                                    sim_player_move(h, events, p);
                                    drain_events_simple(events, h);
                                }
                                sim_run_level_play(h, events, assets, sub_lp, verbose, visited_quests);
                                lp_no_prog = 0;
                            }
                        }
                    }
                    progressed = true;
                }
                "DoInteract" => {
                    if let Some(c) = cond_opt
                        && let Some(opts) = c.get("AddOptions").and_then(Value::as_array)
                    {
                        for o in opts {
                            if let Some(eid) = json_i32(o.get("EntityId")).filter(|&e| e > 0) {
                                if let Some(pos) = sim_entity_pos(h, assets, cur_inst, eid) {
                                    sim_player_move(h, events, pos);
                                }
                                let net = sim_net_id(h, events, eid);
                                let mut qctx = h.state.quest_context(events);
                                if let Some(mut lp_ctx) = level_play::LevelPlayContext::from_quest_ctx(&mut qctx) {
                                    let _ = level_play::on_dynamic_interact(&mut lp_ctx, lpid, nid, net);
                                }
                            }
                        }
                    }
                    progressed = true;
                }
                "CompareVar" => {
                    sim_pending_level_sequences(h, events, assets);
                    sim_interact_track_targets(h, events, assets, cur_inst, &node);
                    if let Some(c) = node.data.get("Condition") {
                        sim_client_conditions(h, events, assets, c, false, verbose, visited_quests);
                    }
                    let mut qctx = h.state.quest_context(events);
                    if let Some(mut lp_ctx) = level_play::LevelPlayContext::from_quest_ctx(&mut qctx) {
                        let _ = level_play::on_submit_level_play_node(&mut lp_ctx, lpid, i64::from(lpid), nid);
                    }
                    progressed = true;
                }
                "CheckEntityState" | "CompareEntityState" => {
                    if let Some(c) = node.data.get("Condition") {
                        sim_client_conditions(h, events, assets, c, false, verbose, visited_quests);
                    }
                    let mut qctx = h.state.quest_context(events);
                    if let Some(mut lp_ctx) = level_play::LevelPlayContext::from_quest_ctx(&mut qctx) {
                        let _ = level_play::on_submit_level_play_node(&mut lp_ctx, lpid, i64::from(lpid), nid);
                    }
                    progressed = true;
                }
                "CheckTargetBattleAttribute" => {
                    if let Some(c) = cond_opt
                        && let Some(opts) = c.get("Option").and_then(Value::as_array)
                    {
                        for opt in opts {
                            if let Some(eids) = opt.get("EntityIds").and_then(Value::as_array) {
                                for eid in eids.iter().filter_map(|v| json_i32(Some(v))) {
                                    sim_kill_entity_if_monster(h, events, eid);
                                }
                            }
                        }
                    }
                    let mut qctx = h.state.quest_context(events);
                    if let Some(mut lp_ctx) = level_play::LevelPlayContext::from_quest_ctx(&mut qctx) {
                        let _ = level_play::on_submit_level_play_node(&mut lp_ctx, lpid, i64::from(lpid), nid);
                    }
                    progressed = true;
                }
                "WaitTime" => {
                    progressed = true;
                }
                "FinishTetris" => {
                    let origin_eid = cond_opt
                        .and_then(|c| json_i32(c.get("OriginPosEntityId")))
                        .filter(|&e| e > 0)
                        .unwrap_or(0);
                    let net_id = if origin_eid > 0 {
                        sim_net_id(h, events, origin_eid)
                    } else {
                        0
                    };
                    let _ = crate::network::handlers::events_misc::handle_tetris_finish_request(
                        &mut h.state,
                        sonoro_proto::pb::TetrisFinishRequest {
                            EntityId: net_id,
                            HostPlayerId: 0,
                            Score: 1000,
                        },
                    );
                    drain_events_simple(events, h);
                    progressed = true;
                }
                _ => {
                    let mut qctx = h.state.quest_context(events);
                    if let Some(mut lp_ctx) = level_play::LevelPlayContext::from_quest_ctx(&mut qctx) {
                        let _ = level_play::on_submit_level_play_node(&mut lp_ctx, lpid, i64::from(lpid), nid);
                    }
                    progressed = true;
                }
            }
            drain_events_simple(events, h);
            sim_pending_level_sequences(h, events, assets);
            if h.state.scene.as_ref().is_some_and(|s| s.active_flow_inc_id != 0) {
                break;
            }
        }
        if !progressed {
            break;
        }
    }
}

fn drain_events_simple(events: &mut EventQueue, h: &mut TestHarness) {
    drain_event_queue_best_effort(events, &mut h.state);
    for _ in 0..4 {
        let needs_finish = h
            .state
            .scene
            .as_ref()
            .is_some_and(|s| !s.scene_loading_finished);
        if !needs_finish {
            break;
        }
        let inst_id = {
            let sc = h.state.scene.as_mut().unwrap();
            sc.join_scene_pushed = true;
            sc.scene_loading_finished = true;
            sc.deferred_join_sync_pending = false;
            sc.prologue_flow_started = true;
            if sc.instance.players.is_empty() {
                sc.instance.players.push(sonoro_gamesv_fs::scene_instance::ScenePlayer {
                    id: 1,
                    group_type: 1,
                    location: [0.0, 0.0, 0.0],
                    rotation: [0.0, 0.0, 0.0],
                });
            }
            sc.instance_id
        };
        let mut qctx = h.state.quest_context(events);
        if inst_id != 8
            && let Some(mut lp_ctx) =
                sonoro_gamesv_logic::helpers::level_play::LevelPlayContext::from_quest_ctx(&mut qctx)
        {
            let _ = sonoro_gamesv_logic::helpers::level_play::sync_dungeon_level_plays(&mut lp_ctx);
        }
        let _ = quest_engine::on_scene_loading_finish(&mut qctx);
        if inst_id != 8 {
            let _ = qevents::on_dungeon_event(&mut qctx, inst_id, false);
        }
        drain_event_queue_best_effort(events, &mut h.state);
    }
}

fn run_single_quest_loop(
    h: &mut TestHarness,
    events: &mut EventQueue,
    assets: &sonoro_gamesv_data::Assets,
    quest_id: i32,
    start_inst: i32,
    verbose: bool,
    visited_quests: &mut Vec<i32>,
) {
    let Ok(nodes) = assets.quest_nodes.get_owner_nodes(quest_id) else {
        return;
    };
    if nodes.is_empty() {
        return;
    }
    visited_quests.push(quest_id);
    {
        h.state.player_components.quest.info.tracked_quest_id = quest_id;
        let mut qctx = h.state.quest_context(events);
        let _ = qtree::activate_quest(&mut qctx, quest_id, true);
        let _ = qtree::finalize_progression(&mut qctx);
        let _ = quest_engine::on_scene_loading_finish(&mut qctx);
    }
    drain_events_simple(events, h);

    let mut sim_now_ms = sonoro_gamesv_logic::scene::now_millis();
    let mut last_sig: (Vec<i32>, usize, Vec<(i32, Vec<i32>)>, usize) = (Vec::new(), 0, Vec::new(), 0);
    let mut no_progress_ticks = 0usize;
    let mut stalled_ambient_lps: std::collections::HashSet<i32> = std::collections::HashSet::new();
    let mut last_ambient_inst = 0i32;
    let mut last_ambient_fin_len = usize::MAX;

    for _tick in 0..250 {
        h.drain_count();
        if h.state.player_components.quest.info.has_finished_quest(quest_id) {
            break;
        }
        if !h.state.player_components.quest.info.has_active_quest(quest_id) {
            break;
        }

        // 1. Handle scene transitions requested by TeleportDungeon actions
        let pending_inst = h
            .state
            .scene
            .as_mut()
            .and_then(|s| s.pending_transition_instance_id.take());
        if let Some(new_inst) = pending_inst {
            if verbose {
                println!("  [q={quest_id} tick={_tick}] pending_transition -> inst={new_inst}");
            }
            sim_enter_scene(h, events, new_inst);
            drain_events_simple(events, h);
            continue;
        }

        // 2. Clear active blocking PlayFlow or pending async flow
        let active_flow_inc = h.state.scene.as_ref().map_or(0, |s| s.active_flow_inc_id);
        if active_flow_inc != 0 {
            if verbose {
                let fname = h.state.scene.as_ref().map(|s| format!("{}:{}:{}", s.active_flow_list_name, s.active_flow_id, s.active_flow_state_id)).unwrap_or_default();
                let cur_act = h.state.player_components.quest.info.find_active_quest(quest_id).map(|a| a.active_nodes.clone()).unwrap_or_default();
                println!("  [q={quest_id} tick={_tick}] end_flow inc={active_flow_inc} ({fname}) act={cur_act:?}");
            }
            let opts = sim_flow_options(assets, h, active_flow_inc);
            let mut qctx = h.state.quest_context(events);
            let _ = qevents::on_flow_end_with_options(&mut qctx, active_flow_inc, &opts, false);
            drain_events_simple(events, h);
            continue;
        }
        let async_flow_inc = h
            .state
            .scene
            .as_ref()
            .and_then(|s| s.async_flows.first().map(|af| af.inc_id));
        if let Some(af_inc) = async_flow_inc {
            if verbose {
                let fname = h.state.scene.as_ref().and_then(|s| s.async_flows.first()).map(|f| format!("{}:{}:{}", f.flow_list_name, f.flow_id, f.state_id)).unwrap_or_default();
                let cur_act = h.state.player_components.quest.info.find_active_quest(quest_id).map(|a| a.active_nodes.clone()).unwrap_or_default();
                println!("  [q={quest_id} tick={_tick}] end_async inc={af_inc} ({fname}) act={cur_act:?}");
            }
            let opts = sim_flow_options(assets, h, af_inc);
            let mut qctx = h.state.quest_context(events);
            let _ = qevents::on_flow_end_with_options(&mut qctx, af_inc, &opts, false);
            drain_events_simple(events, h);
            continue;
        }

        // 3. Flush quest timers & delayed wait actions without expiring challenge fail_timers
        let has_active_quest_timer = h.state.scene.as_ref().is_some_and(|s| {
            !s.quest_timers.entries().is_empty()
                || !s.pending_deferred_actions.is_empty()
                || !s.pending_delayed_actions.is_empty()
                || !s.pending_state_changes.is_empty()
                || !s.lp_repeater_cooldowns.is_empty()
        });
        if has_active_quest_timer {
            sim_now_ms = sim_now_ms.max(sonoro_gamesv_logic::scene::now_millis()) + 15_000;
            let mut qctx = h.state.quest_context(events);
            let _ = qtree::on_timers_due(&mut qctx, sim_now_ms);
        }
        let bt_timers: Vec<_> = h
            .state
            .scene
            .as_ref()
            .map(|s| s.bt_timers.clone())
            .unwrap_or_default();
        for t in bt_timers {
            let mut qctx = h.state.quest_context(events);
            let _ = qevents::on_bt_timer_end(&mut qctx, t.owner_id, t.inc_id, &t.timer_type);
        }
        drain_events_simple(events, h);

        // 4. Snapshot current active nodes and try simulating client action for each
        let active_nodes = h
            .state
            .player_components
            .quest
            .info
            .find_active_quest(quest_id)
            .map(|aq| aq.active_nodes.clone())
            .unwrap_or_default();
        let fin_len = h
            .state
            .player_components
            .quest
            .info
            .find_active_quest(quest_id)
            .map_or(0, |aq| aq.finished_nodes.len());
        let cur_lp_sig: Vec<(i32, Vec<i32>)> = {
            let info = &h.state.player_components.quest.info;
            let prog = &h.state.player_components.progress;
            let mut out: Vec<(i32, Vec<i32>)> = info
                .progress
                .entered_level_plays
                .iter()
                .filter(|id| !info.completed_level_plays.contains(id))
                .filter_map(|&lpid| {
                    assets.level_play_nodes.get_owner_nodes(lpid).ok().map(|lpn| {
                        let act: Vec<i32> = lpn
                            .iter()
                            .filter(|n| {
                                sonoro_gamesv_logic::helpers::level_play::is_lp_node_active_pub(
                                    Some(prog),
                                    lpid,
                                    n.id,
                                )
                            })
                            .map(|n| n.id)
                            .collect();
                        (lpid, act)
                    })
                })
                .collect();
            out.sort_by_key(|(id, _)| *id);
            out
        };
        let lp_done_len = h.state.player_components.quest.info.completed_level_plays.len();
        let cur_sig = (active_nodes.clone(), fin_len, cur_lp_sig, lp_done_len);
        if verbose {
            let p0 = h.state.scene.as_ref().and_then(|s| s.instance.players.first()).map(|p| p.location);
            let dbg_inst = h.state.scene.as_ref().map_or(0, |s| s.instance_id);
            println!("  [q={quest_id} tick={_tick}] active={active_nodes:?} finished={fin_len} inst={dbg_inst} p0={p0:?}");
        }
        if cur_sig == last_sig {
            no_progress_ticks += 1;
        } else {
            no_progress_ticks = 0;
            last_sig = cur_sig;
        }
        let max_no_progress = if has_active_quest_timer { 12 } else { 4 };
        if no_progress_ticks >= max_no_progress {
            break;
        }

        let allow_branch_switch = no_progress_ticks == 1;
        let cur_inst = h.state.scene.as_ref().map_or(8, |s| s.instance_id);
        let is_under_always_false = |nid: i32| -> bool {
            let mut cur = nid;
            for _ in 0..16 {
                let Some(cn) = find_node(&nodes, cur) else { break };
                if cn.node_type == "AlwaysFalse" {
                    return true;
                }
                if cn.parent_id <= 0 {
                    break;
                }
                cur = cn.parent_id;
            }
            false
        };
        let has_normal_active = active_nodes.iter().any(|&nid| {
            !is_under_always_false(nid)
                && find_node(&nodes, nid).is_some_and(|n| !is_failure_monitor_node(&nodes, n))
        });
        let entered_lps_now: Vec<i32> = h
            .state
            .player_components
            .quest
            .info
            .progress
            .entered_level_plays
            .iter()
            .copied()
            .filter(|lpid| {
                !h.state
                    .player_components
                    .quest
                    .info
                    .completed_level_plays
                    .contains(lpid)
                    && assets.level_play_nodes.has_owner(*lpid)
            })
            .collect();
        let mut ref_lp_ids: Vec<i32> = Vec::new();
        for &aid in &active_nodes {
            if let Some(anode) = find_node(&nodes, aid)
                && let Some(c) = anode.data.get("Condition")
            {
                if let Some(id) = json_i32(c.get("LevelPlayId")).or_else(|| json_i32(c.get("LevelId"))) {
                    ref_lp_ids.push(id);
                }
                if let Some(arr) = c.get("LevelPlayIds").and_then(Value::as_array) {
                    for v in arr {
                        if let Some(id) = json_i32(Some(v)) {
                            ref_lp_ids.push(id);
                        }
                    }
                }
            }
        }
        if cur_inst != last_ambient_inst || fin_len != last_ambient_fin_len {
            stalled_ambient_lps.clear();
            last_ambient_inst = cur_inst;
            last_ambient_fin_len = fin_len;
        }
        if !entered_lps_now.is_empty() {
            let cur_map_id = assets.resolve_map_config_id(cur_inst);
            let is_dungeon_inst = assets
                .tables
                .instance_dungeon
                .get_data_by_id(&cur_inst)
                .is_some_and(|d| d.InstSubType == 2);
            for lpid in entered_lps_now {
                if h.state.scene.as_ref().map_or(8, |s| s.instance_id) != cur_inst {
                    break;
                }
                if !ref_lp_ids.contains(&lpid)
                    && (!is_dungeon_inst || stalled_ambient_lps.contains(&lpid))
                {
                    continue;
                }
                let matches = assets
                    .tables
                    .level_play_data
                    .get_data_by_id(&lpid)
                    .is_some_and(|lp| {
                        let ref_lp = ref_lp_ids.contains(&lpid);
                        if !ref_lp
                            && (lp.Data.Type == "HighSpeedMovement"
                                || (is_dungeon_inst
                                    && lp.Data.LevelId > 0
                                    && lp.Data.LevelId != cur_inst
                                    && lp.Data.Type != "Dungeon"))
                        {
                            return false;
                        }
                        lp.Data.LevelId == 0
                            || lp.Data.LevelId == cur_inst
                            || lp.Data.LevelId == cur_map_id
                    });
                if matches {
                    let before_done = h.state.player_components.quest.info.completed_level_plays.contains(&lpid);
                    let lp_nodes_list = assets.level_play_nodes.get_owner_nodes(lpid).unwrap_or_default();
                    let before_lp_active: Vec<i32> = lp_nodes_list
                        .iter()
                        .filter(|n| sonoro_gamesv_logic::helpers::level_play::is_lp_node_active_pub(Some(&h.state.player_components.progress), lpid, n.id))
                        .map(|n| n.id)
                        .collect();
                    sim_run_level_play(h, events, assets, lpid, verbose, visited_quests);
                    let after_done = h.state.player_components.quest.info.completed_level_plays.contains(&lpid);
                    let after_lp_active: Vec<i32> = lp_nodes_list
                        .iter()
                        .filter(|n| sonoro_gamesv_logic::helpers::level_play::is_lp_node_active_pub(Some(&h.state.player_components.progress), lpid, n.id))
                        .map(|n| n.id)
                        .collect();
                    let no_active_flows = h
                        .state
                        .scene
                        .as_ref()
                        .is_some_and(|s| s.active_flow_inc_id == 0 && s.async_flows.is_empty());
                    if !before_done
                        && !after_done
                        && !ref_lp_ids.contains(&lpid)
                        && before_lp_active == after_lp_active
                        && no_active_flows
                    {
                        stalled_ambient_lps.insert(lpid);
                    }
                }
            }
            if h.state.player_components.quest.info.has_finished_quest(quest_id) {
                break;
            }
        }
        let mut ordered_active_nodes = active_nodes;
        ordered_active_nodes.sort_by_key(|&nid| {
            let under_always_false = is_under_always_false(nid);
            let cty = find_node(&nodes, nid)
                .and_then(|n| n.data.get("Condition"))
                .and_then(|c| json_str(c.get("Type")))
                .unwrap_or("");
            let base = match cty {
                "Kill" | "MonsterCreator" | "CheckEntityState" => 0u8,
                "ReachArea" => 2u8,
                _ => 1u8,
            };
            if under_always_false { base + 10 } else { base }
        });
        let active_fail_ranges: Vec<(i32, [f32; 3], f32)> = {
            let mut out = Vec::new();
            if ordered_active_nodes.len() > 1 {
                for fn_node in nodes.iter() {
                    if fn_node.node_type != "QuestFailed" {
                        continue;
                    }
                    // Only enforce active monitors whose sibling non-monitor nodes are currently active.
                    let parent_id = fn_node.parent_id;
                    let is_live_monitor = ordered_active_nodes.iter().any(|&aid| {
                        let mut cur = aid;
                        for _ in 0..8 {
                            let Some(cn) = find_node(&nodes, cur) else { break };
                            if cn.parent_id == parent_id {
                                return true;
                            }
                            if cn.parent_id <= 0 {
                                break;
                            }
                            cur = cn.parent_id;
                        }
                        false
                    });
                    if !is_live_monitor {
                        continue;
                    }
                    if let Some(rl) = fn_node
                        .data
                        .get("FailedCondition")
                        .and_then(|fc| fc.get("RangeLimiting"))
                        && let Some(r) = json_f32(rl.get("Range")).filter(|&v| v > 0.0)
                        && let Some(pt) = parse_pos_obj(rl.get("Point"))
                            .filter(|p| p[0] != 0.0 || p[1] != 0.0 || p[2] != 0.0)
                    {
                        out.push((parent_id, pt, r));
                    }
                }
            }
            out
        };
        let multi_active = ordered_active_nodes.len() > 1;
        for nid in ordered_active_nodes {
            let still_active = h
                .state
                .player_components
                .quest
                .info
                .find_active_quest(quest_id)
                .is_some_and(|aq| aq.active_nodes.contains(&nid));
            if !still_active {
                continue;
            }
            if h.state.scene.as_ref().map_or(8, |s| s.instance_id) != cur_inst {
                break;
            }
            let Some(node) = find_node(&nodes, nid).cloned() else {
                continue;
            };
            if is_failure_monitor_node(&nodes, &node) {
                continue;
            }
            if has_normal_active && is_under_always_false(nid) && no_progress_ticks < 2 {
                continue;
            }
            if h.state.scene.as_ref().is_some_and(|s| {
                s.pending_transition_instance_id.is_some()
                    || s.active_flow_inc_id != 0
                    || !s.async_flows.is_empty()
            }) {
                break;
            }
            let cond_opt = node.data.get("Condition").and_then(|v| v.as_object());
            let cond_type = cond_opt
                .and_then(|c| json_str(c.get("Type")))
                .unwrap_or("");
            if cond_type == "ReachArea"
                && !active_fail_ranges.is_empty()
                && let Some(pos) = resolve_target_pos_for_node(assets, cur_inst, &node)
            {
                let violates_other_monitor = active_fail_ranges.iter().any(|&(mon_parent, pt, r)| {
                    let mut inside_mon = false;
                    let mut cur = nid;
                    for _ in 0..8 {
                        let Some(cn) = find_node(&nodes, cur) else { break };
                        if cn.parent_id == mon_parent {
                            inside_mon = true;
                            break;
                        }
                        if cn.parent_id <= 0 {
                            break;
                        }
                        cur = cn.parent_id;
                    }
                    if inside_mon {
                        return false;
                    }
                    let dx = pos[0] - pt[0];
                    let dy = pos[1] - pt[1];
                    let dz = pos[2] - pt[2];
                    dx * dx + dy * dy + dz * dz > r * r
                });
                if violates_other_monitor {
                    continue;
                }
            }
            if cur_inst != start_inst
                && assets
                    .tables
                    .instance_dungeon
                    .get_data_by_id(&cur_inst)
                    .is_some_and(|inst| inst.InstType == 1 && inst.InstSubType == 13)
                && !matches!(cond_type, "FinishDungeon" | "LeaveDungeon" | "EnterDungeon")
            {
                let mut target_eids = quest_engine::extract_node_target_entity_ids(&node);
                if let Some(arr) = node
                    .data
                    .get("TrackTarget")
                    .and_then(|tt| tt.get("TrackType"))
                    .and_then(|tp| tp.get("EntityIds"))
                    .and_then(Value::as_array)
                {
                    for v in arr {
                        if let Some(eid) = json_i32(Some(v))
                            && eid > 0
                            && !target_eids.contains(&eid)
                        {
                            target_eids.push(eid);
                        }
                    }
                }
                let targets_home_world = !target_eids.is_empty()
                    && target_eids.iter().all(|&eid| {
                        assets.find_level_entity(cur_inst, i64::from(eid)).is_none()
                            && assets.find_level_entity(start_inst, i64::from(eid)).is_some()
                    });
                if targets_home_world {
                    sim_enter_scene(h, events, start_inst);
                    drain_events_simple(events, h);
                    break;
                }
            }

            match cond_type {
                "ReachArea" => {
                    let c = cond_opt.cloned().unwrap_or_default();
                    if let Some(pre) = c.get("PreConditions") {
                        sim_client_conditions(h, events, assets, pre, allow_branch_switch, verbose, visited_quests);
                    }
                    let target = resolve_target_pos_for_node(assets, cur_inst, &node).or_else(|| {
                        parse_pos_obj(c.get("Pos"))
                            .filter(|p| p[0] != 0.0 || p[1] != 0.0 || p[2] != 0.0)
                    });
                    // `EntityId` means an escorted NPC (not the player) must reach the
                    // area; the client reports that NPC's movement via MovePackagePush.
                    if let Some(neid) = json_i32(c.get("EntityId")).filter(|&e| e > 0)
                        && let Some(pos) = target
                    {
                        let _ = sim_net_id(h, events, neid);
                        if let Some(sc) = h.state.scene.as_mut()
                            && let Some(ent) =
                                sc.entities.iter_mut().find(|e| e.config.config_id == neid)
                        {
                            if let Some(p) = ent.position.as_mut() {
                                p.location = pos;
                            } else {
                                ent.position = Some(sonoro_gamesv_logic::component::entity::PositionComponent {
                                    location: pos,
                                    rotation: [0.0, 0.0, 0.0],
                                });
                            }
                        }
                        let mut qctx = h.state.quest_context(events);
                        let _ = qevents::on_non_player_entity_moves(&mut qctx, &[neid]);
                    }
                    if let Some(pos) = target {
                        sim_player_move(h, events, pos);
                    } else {
                        let mut qctx = h.state.quest_context(events);
                        let _ = qevents::on_submit_node(&mut qctx, quest_id, i64::from(quest_id), nid);
                    }
                }
                "CheckConditionGroup" | "CheckInRange" => {
                    if let Some(c) = node.data.get("Condition") {
                        sim_client_conditions(h, events, assets, c, allow_branch_switch, verbose, visited_quests);
                    }
                    let still_active = h
                        .state
                        .player_components
                        .quest
                        .info
                        .find_active_quest(quest_id)
                        .is_some_and(|aq| aq.active_nodes.contains(&nid));
                    if still_active
                        && let Some(pos) = resolve_target_pos_for_node(assets, cur_inst, &node)
                    {
                        sim_player_move(h, events, pos);
                    } else if still_active && cond_type == "CheckInRange" {
                        let mut qctx = h.state.quest_context(events);
                        let _ = qevents::on_submit_node(&mut qctx, quest_id, i64::from(quest_id), nid);
                    }
                    if h.state
                        .player_components
                        .quest
                        .info
                        .find_active_quest(quest_id)
                        .is_some_and(|aq| aq.active_nodes.contains(&nid))
                    {
                        sim_interact_track_targets(h, events, assets, cur_inst, &node);
                    }
                    if verbose {
                        let eval_ctx = h.state.eval_context();
                        if let Some(sub) = node.data.get("Condition").and_then(|c| c.get("Condition")) {
                            let res = sonoro_gamesv_logic::helpers::condition::eval_inline_condition_block(&eval_ctx, sub);
                            let p0 = h.state.scene.as_ref().and_then(|s| s.instance.players.first()).map(|p| p.location);
                            let vcur = h.state.player_components.progress.info.get_key_int("vehicle:cur");
                            println!("    [q={quest_id} nid={nid}] CheckConditionGroup eval={res} p0={p0:?} veh={vcur} sub={}", serde_json::to_string(sub).unwrap_or_default());
                        }
                    }
                }
                "WaitUntilLevelSequenceReachMark" => {
                    if let Some(c) = cond_opt
                        && let Some(eid) = json_i32(c.get("EntityId"))
                        && let Some(mark) = json_str(c.get("Mark"))
                    {
                        let mark = mark.to_string();
                        let mut qctx = h.state.quest_context(events);
                        let _ = qevents::on_level_sequence_mark_reached(&mut qctx, eid, &mark);
                    }
                }
                "DoInteract" => {
                    let mut interact_eids = Vec::new();
                    if let Some(c) = cond_opt {
                        if let Some(opts) = c.get("AddOptions").and_then(|v| v.as_array()) {
                            for o in opts {
                                if let Some(eid) = json_i32(o.get("EntityId"))
                                    && !interact_eids.contains(&eid)
                                {
                                    interact_eids.push(eid);
                                }
                            }
                        } else if let Some(opt) = c.get("AddOption").and_then(|v| v.as_object())
                            && let Some(eid) = json_i32(opt.get("EntityId"))
                        {
                            interact_eids.push(eid);
                        }
                    }
                    for interact_eid in interact_eids {
                        if interact_eid <= 0 {
                            continue;
                        }
                        let claim = format!("interact_done:{quest_id}:{nid}:{interact_eid}");
                        if h.state.player_components.progress.info.has_claim(&claim) {
                            continue;
                        }
                        if let Some(cfg) = assets.find_level_entity(cur_inst, i64::from(interact_eid))
                            && let Some(p) = entity_world_pos(&cfg)
                        {
                            sim_player_move(h, events, p);
                        }
                        let (net_id, opt_idx) = {
                            let mut qctx = h.state.quest_context(events);
                            quest_actions::ensure_quest_entity_spawned(&mut qctx, interact_eid);
                            let net_id = qctx
                                .scene
                                .as_deref()
                                .and_then(|s| s.find_entity_net_id_by_config_id(interact_eid))
                                .unwrap_or(i64::from(interact_eid));
                            let dyn_idx = assets
                                .find_level_entity(cur_inst, i64::from(interact_eid))
                                .map(|lcfg| {
                                    let mut comps = lcfg.ComponentsData.clone();
                                    if let Some(tpl) = assets.find_template_config(&lcfg.BlueprintType) {
                                        tpl.ComponentsData.merge_into(&mut comps);
                                    }
                                    comps
                                        .InteractComponent
                                        .filter(|c| !c.Disabled.unwrap_or(false))
                                        .map_or(0, |c| c.Options.len() as i32)
                                })
                                .unwrap_or(0);
                            (net_id, dyn_idx)
                        };
                        let mut qctx = h.state.quest_context(events);
                        let res = qevents::on_interact_handled(&mut qctx, net_id, opt_idx);
                        if verbose {
                            let af = h.state.scene.as_ref().map_or(0, |s| s.active_flow_inc_id);
                            let asf = h.state.scene.as_ref().map_or(0, |s| s.async_flows.len());
                            let dyn_len = h.state.scene.as_ref().map_or(0, |s| s.dynamic_interact_options.len());
                            println!("    [q={quest_id} nid={nid}] interact eid={interact_eid} net={net_id} idx={opt_idx} res={res:?} af={af} asf={asf} dyn={dyn_len}");
                        }
                        if h.state
                            .scene
                            .as_ref()
                            .is_some_and(|s| s.active_flow_inc_id != 0 || !s.async_flows.is_empty())
                        {
                            break;
                        }
                    }
                }
                "HandInItems" => {
                    if let Some(c) = cond_opt {
                        let mut req_eid = 0i32;
                        if let Some(opt) = c.get("AddOption").and_then(|v| v.as_object()) {
                            req_eid = json_i32(opt.get("EntityId")).unwrap_or(0);
                        }
                        if let Some(items) = c
                            .get("HandInItems")
                            .and_then(|v| v.get("Items"))
                            .and_then(|v| v.as_array())
                        {
                            for it in items {
                                let cnt = json_i32(it.get("Count")).unwrap_or(1).max(1);
                                if let Some(iids) = it.get("ItemIds").and_then(|v| v.as_array()) {
                                    for iid in iids {
                                        if let Some(id) = iid.as_i64().and_then(|x| i32::try_from(x).ok()) {
                                            let _ = h.state.player_components.inventory.info.add_normal_item(id, cnt);
                                        }
                                    }
                                }
                            }
                        }
                        if req_eid > 0 {
                            let net_id = {
                                let mut qctx = h.state.quest_context(events);
                                quest_actions::ensure_quest_entity_spawned(&mut qctx, req_eid);
                                qctx.scene
                                    .as_deref()
                                    .and_then(|s| s.find_entity_net_id_by_config_id(req_eid))
                                    .unwrap_or(i64::from(req_eid))
                            };
                            let mut qctx = h.state.quest_context(events);
                            let _ = qevents::on_interact_handled(&mut qctx, net_id, 0);
                        } else {
                            let mut qctx = h.state.quest_context(events);
                            let _ = qevents::on_submit_node(&mut qctx, quest_id, i64::from(quest_id), nid);
                        }
                    }
                }
                "Kill" | "MonsterCreator" => {
                    let targets = cond_opt
                        .map(|c| {
                            quest_engine::resolve_kill_targets_for_condition(
                                assets,
                                cur_inst,
                                c,
                            )
                        })
                        .unwrap_or_default();
                    if !targets.is_empty() {
                        for tid in targets {
                            let net_id = {
                                let mut qctx = h.state.quest_context(events);
                                quest_actions::ensure_quest_entity_spawned(&mut qctx, tid);
                                qctx.scene
                                    .as_deref()
                                    .and_then(|s| s.find_entity_net_id_by_config_id(tid))
                                    .unwrap_or(0)
                            };
                            let mut qctx = h.state.quest_context(events);
                            let _ = qevents::on_entity_killed(&mut qctx, net_id, Some(tid));
                        }
                    } else {
                        for tid in quest_engine::extract_node_target_entity_ids(&node) {
                            let net_id = {
                                let mut qctx = h.state.quest_context(events);
                                quest_actions::ensure_quest_entity_spawned(&mut qctx, tid);
                                qctx.scene
                                    .as_deref()
                                    .and_then(|s| s.find_entity_net_id_by_config_id(tid))
                                    .unwrap_or(0)
                            };
                            let mut qctx = h.state.quest_context(events);
                            let _ = qevents::on_entity_killed(&mut qctx, net_id, Some(tid));
                        }
                    }
                }
                "CheckEntityState" => {
                    if let Some(conds) = cond_opt.and_then(|c| c.get("Conditions")).and_then(|v| v.as_array()) {
                        for ce in conds {
                            if let (Some(eid), Some(st)) = (
                                json_i32(ce.get("EntityId")),
                                json_str(ce.get("State")),
                            ) {
                                sim_satisfy_entity_state(h, events, assets, cur_inst, eid, st, Some(ce));
                                let now_ok = {
                                    let mut ev = EventQueue::new();
                                    let qctx = h.state.quest_context(&mut ev);
                                    sonoro_gamesv_logic::helpers::quest_engine::tree::entity_has_state_tag(&qctx, eid, st)
                                };
                                if !now_ok {
                                    let mut qctx = h.state.quest_context(events);
                                    let mut cbs = quest_engine::action_callbacks();
                                    let _ = quest_actions::apply_entity_state_change(&mut qctx, &mut cbs, eid, st);
                                }
                            }
                        }
                    }
                    let mut qctx = h.state.quest_context(events);
                    let _ = qevents::on_condition_state_changed(&mut qctx);
                }
                "FinishDungeon" => {
                    let did = cond_opt
                        .and_then(|c| {
                            json_i32(c.get("DungeonId")).or_else(|| {
                                c.get("Condition")
                                    .and_then(|cc| json_i32(cc.get("DungeonId")))
                            })
                        })
                        .filter(|&d| d > 0)
                        .unwrap_or(cur_inst);
                    let requires_exit = cond_opt.is_some_and(
                        sonoro_gamesv_logic::helpers::quest_engine::triggers::finish_dungeon_requires_exit,
                    );
                    let explicit_no_exit = cond_opt
                        .and_then(|c| c.get("Condition"))
                        .and_then(|cc| cc.get("IsExitDungeon"))
                        .and_then(Value::as_bool)
                        == Some(false);
                    {
                        let mut qctx = h.state.quest_context(events);
                        let _ = qevents::on_dungeon_event(&mut qctx, did, true);
                    }
                    drain_events_simple(events, h);
                    let node_done = !h
                        .state
                        .player_components
                        .quest
                        .info
                        .find_active_quest(quest_id)
                        .is_some_and(|aq| aq.active_nodes.contains(&nid));
                    let later_needs_did = {
                        let needle = did.to_string();
                        nodes.iter().any(|n| {
                            n.id != nid
                                && !h
                                    .state
                                    .player_components
                                    .quest
                                    .info
                                    .find_active_quest(quest_id)
                                    .is_some_and(|aq| aq.is_node_finished(n.id))
                                && n.data.to_string().contains(&needle)
                        })
                    };
                    if (requires_exit || (!explicit_no_exit && node_done && !later_needs_did))
                        && h.state.scene.as_ref().is_some_and(|s| s.instance_id != start_inst)
                    {
                        sim_enter_scene(h, events, start_inst);
                    }
                }
                "LeaveDungeon" => {
                    if cur_inst != start_inst {
                        sim_enter_scene(h, events, start_inst);
                    } else {
                        let mut qctx = h.state.quest_context(events);
                        let _ = quest_engine::on_scene_loading_finish(&mut qctx);
                        let _ = qevents::on_dungeon_event(&mut qctx, start_inst, false);
                    }
                }
                "EnterDungeon" => {
                    let did = cond_opt
                        .and_then(|c| {
                            json_i32(c.get("DungeonId")).or_else(|| {
                                c.get("EnterType")
                                    .and_then(|et| json_i32(et.get("DungeonId")))
                            })
                        })
                        .filter(|&d| d > 0)
                        .unwrap_or(cur_inst);
                    if did != cur_inst {
                        let mut new_scene =
                            sonoro_gamesv_logic::scene::Scene::init(&h.state.fs, 1, did)
                                .expect("init enter dungeon scene");
                        new_scene.join_scene_pushed = true;
                        new_scene.scene_loading_finished = true;
                        new_scene.deferred_join_sync_pending = false;
                        new_scene.prologue_flow_started = true;
                        new_scene.instance.players.push(sonoro_gamesv_fs::scene_instance::ScenePlayer {
                            id: 1,
                            group_type: 1,
                            location: [0.0, 0.0, 0.0],
                            rotation: [0.0, 0.0, 0.0],
                        });
                        h.state.scene = Some(new_scene);
                    }
                    let mut qctx = h.state.quest_context(events);
                    let _ = qevents::on_dungeon_event(&mut qctx, did, false);
                }
                "UseSkill" => {
                    if let Some(pos) = resolve_target_pos_for_node(assets, cur_inst, &node) {
                        sim_player_move(h, events, pos);
                    }
                    let sid = cond_opt
                        .and_then(|c| {
                            json_i32(c.get("SkillId")).or_else(|| {
                                c.get("Check").and_then(|chk| json_i32(chk.get("SkillId")))
                            })
                        })
                        .unwrap_or(0);
                    let mut qctx = h.state.quest_context(events);
                    let _ = qevents::on_skill_used(&mut qctx, sid);
                }
                "CheckLevelPlayState" | "CheckLevelPlay" => {
                    if let Some(c) = cond_opt {
                        let mut lpids = Vec::new();
                        if let Some(lpid) = json_i32(c.get("LevelPlayId")).or_else(|| json_i32(c.get("LevelId"))) {
                            lpids.push(lpid);
                        }
                        if let Some(arr) = c.get("LevelPlayIds").and_then(Value::as_array) {
                            for v in arr {
                                if let Some(id) = json_i32(Some(v)) {
                                    lpids.push(id);
                                }
                            }
                        }
                        let mut seq_dungeon_id = 0i32;
                        let mut anc_id = node.parent_id;
                        for _ in 0..12 {
                            let Some(anc) = find_node(&nodes, anc_id) else {
                                break;
                            };
                            if let Some(did) = json_i32(anc.data.get("DungeonId")).filter(|&d| d > 0) {
                                seq_dungeon_id = did;
                                break;
                            }
                            if anc.parent_id <= 0 {
                                break;
                            }
                            anc_id = anc.parent_id;
                        }
                        for lpid in lpids {
                            let now_inst = h.state.scene.as_ref().map_or(8, |s| s.instance_id);
                            if seq_dungeon_id > 0 {
                                if now_inst != seq_dungeon_id
                                    && let Some(lp) = assets.tables.level_play_data.get_data_by_id(&lpid)
                                    && (lp.Data.LevelId == 0
                                        || lp.Data.LevelId == seq_dungeon_id
                                        || lp.Data.InstanceId == seq_dungeon_id
                                        || assets.resolve_map_config_id(seq_dungeon_id) == lp.Data.LevelId)
                                {
                                    sim_enter_scene(h, events, seq_dungeon_id);
                                    drain_events_simple(events, h);
                                }
                            } else if let Some(lp) = assets.tables.level_play_data.get_data_by_id(&lpid)
                                && lp.Data.LevelId > 0
                                && assets.resolve_map_config_id(now_inst) != lp.Data.LevelId
                                && assets.tables.instance_dungeon.get_data_by_id(&lp.Data.LevelId).is_some()
                            {
                                sim_enter_scene(h, events, lp.Data.LevelId);
                                drain_events_simple(events, h);
                            }
                            sim_run_level_play(h, events, assets, lpid, verbose, visited_quests);
                        }
                    }
                }
                "PlayFlow" => {
                    let af = h.state.scene.as_ref().map_or(0, |s| s.active_flow_inc_id);
                    let mut qctx = h.state.quest_context(events);
                    if af != 0 {
                        let res_end = qevents::on_flow_end(&mut qctx, af);
            if let Err(ref e) = res_end {
                println!("    ERR end_flow: {e:?}");
            }
                    } else {
                        let _ = qevents::on_submit_node(&mut qctx, quest_id, i64::from(quest_id), nid);
                    }
                }
                _ => {
                    let skip_parallel_branch_gate = cond_type == "CompareVar"
                        && nodes
                            .iter()
                            .find(|n| n.id == node.parent_id)
                            .is_some_and(|p| p.node_type == "ParallelSelect")
                        && h.state
                            .player_components
                            .quest
                            .info
                            .find_active_quest(quest_id)
                            .is_some_and(|aq| {
                                aq.active_nodes.iter().any(|&aid| {
                                    if aid == nid {
                                        return false;
                                    }
                                    let Some(sib) = nodes.iter().find(|n| n.id == aid) else {
                                        return false;
                                    };
                                    if !sib.data.to_string().contains("QuestBranchPageId") {
                                        return false;
                                    }
                                    let mut cur = sib.parent_id;
                                    let mut depth = 0;
                                    while cur > 0 && depth < 16 {
                                        if cur == node.parent_id {
                                            return true;
                                        }
                                        cur = nodes
                                            .iter()
                                            .find(|n| n.id == cur)
                                            .map_or(0, |n| n.parent_id);
                                        depth += 1;
                                    }
                                    false
                                })
                            });
                    let mut qctx = h.state.quest_context(events);
                    if !skip_parallel_branch_gate {
                        let _ =
                            qevents::on_submit_node(&mut qctx, quest_id, i64::from(quest_id), nid);
                    }
                    let _ = qevents::on_condition_state_changed(&mut qctx);
                }
            }
            drain_events_simple(events, h);
            if h.state
                .scene
                .as_ref()
                .is_some_and(|s| !s.movement.motions.is_empty())
            {
                {
                    let mut qctx = h.state.quest_context(events);
                    let _ = sonoro_gamesv_logic::helpers::entity_motion::fast_forward_active_motions_for_sim(
                        &mut qctx,
                        64,
                    );
                }
                drain_events_simple(events, h);
            }
            if multi_active
                && !h
                    .state
                    .player_components
                    .quest
                    .info
                    .find_active_quest(quest_id)
                    .is_some_and(|aq| aq.active_nodes.contains(&nid))
            {
                break;
            }
        }
    }

    visited_quests.pop();
}

#[test]
#[ignore = "Diagnostic runner across all 85 Main Quests (Type == 1); run with --ignored --nocapture"]
fn quest_auto_runner_all_main_quests() {
    let assets = super::shared_assets();
    let mut main_quests: Vec<_> = assets
        .tables
        .quest_data
        .items
        .iter()
        .filter(|q| q.Data.Type == 1)
        .map(|q| (q.QuestId, q.Data.ChapterId, q.Data.DungeonId))
        .collect();
    main_quests.sort_by_key(|x| (x.1, x.0));
    let only: Vec<i32> = std::env::var("QUEST_RUNNER_ONLY")
        .ok()
        .map(|s| s.split(',').filter_map(|p| p.trim().parse().ok()).collect())
        .unwrap_or_default();
    if !only.is_empty() {
        main_quests.retain(|q| only.contains(&q.0));
    }
    let verbose = std::env::var("QUEST_RUNNER_VERBOSE").is_ok();

    let total = main_quests.len();
    let mut completed = 0usize;
    let mut empty_trees = Vec::new();
    let mut stalled: Vec<(i32, i32, i32, usize, Vec<i32>, Vec<String>)> = Vec::new();
    let mut blocker_counts: HashMap<String, usize> = HashMap::new();

    for (quest_id, chapter_id, dungeon_id) in main_quests {
        let Ok(nodes) = assets.quest_nodes.get_owner_nodes(quest_id) else {
            empty_trees.push((quest_id, chapter_id));
            continue;
        };
        if nodes.is_empty() {
            empty_trees.push((quest_id, chapter_id));
            continue;
        }

        let start_inst = if dungeon_id > 0 { dungeon_id } else { 8 };
        let mut h = TestHarness::new("quest_runner", Some(start_inst));
        h.state.player_components.basic.info.attributes.level = 80;
        {
            let sc = h.state.scene.as_mut().unwrap();
            sc.join_scene_pushed = true;
            sc.scene_loading_finished = true;
            sc.deferred_join_sync_pending = false;
            sc.prologue_flow_started = quest_id != 139000025;
            if sc.instance.players.is_empty() {
                sc.instance.players.push(sonoro_gamesv_fs::scene_instance::ScenePlayer {
                    id: 1,
                    group_type: 1,
                    location: [0.0, 0.0, 0.0],
                    rotation: [0.0, 0.0, 0.0],
                });
            }
        }
        let mut events = EventQueue::new();
        if quest_id != 139000025 {
            h.state.player_components.quest.info.finish_quest(139000025);
            if let Some(sc) = h.state.scene.as_mut() {
                sc.release_occupations_for_tree(139000025, 139000025);
            }
        }
        let mut visited_quests = Vec::new();
        run_single_quest_loop(&mut h, &mut events, &assets, quest_id, start_inst, verbose, &mut visited_quests);

        if h.state.player_components.quest.info.has_finished_quest(quest_id) {
            completed += 1;
        } else {
            let aq = h.state.player_components.quest.info.find_active_quest(quest_id).cloned();
            let act_nodes = aq.as_ref().map(|a| a.active_nodes.clone()).unwrap_or_default();
            let fin_cnt = aq.as_ref().map_or(0, |a| a.finished_nodes.len());
            let mut descs = Vec::new();
            for &nid in &act_nodes {
                let cty = find_node(&nodes, nid)
                    .and_then(|n| n.data.get("Condition"))
                    .and_then(|c| json_str(c.get("Type")))
                    .unwrap_or("NONE");
                let key = cty.to_string();
                *blocker_counts.entry(key.clone()).or_insert(0) += 1;
                descs.push(format!("node={nid}:{cty}"));
            }
            if descs.is_empty() {
                let paused = h
                    .state
                    .scene
                    .as_ref()
                    .map(|s| s.paused_action_node_ids_for_bt(sonoro_proto::enums::BtType::BtTypeQuest, quest_id))
                    .unwrap_or_default();
                let pend_flows = h.state.scene.as_ref().map_or(0, |s| s.pending_flows.len());
                let waits = h.state.scene.as_ref().map_or(0, |s| s.pending_deferred_actions.len());
                let mut trace = Vec::new();
                if let Some(aq_ref) = &aq {
                    let qctx_tmp = h.state.quest_context(&mut events);
                    let eval_ctx = qctx_tmp.make_eval_context_for_quest(quest_id);
                    fn walk_blocker(
                        nodes: &[NodeEntry],
                        node: &NodeEntry,
                        aq: &sonoro_gamesv_fs::quest_info::ActiveQuest,
                        eval_ctx: &sonoro_gamesv_logic::helpers::condition::EvalContext<'_>,
                        out: &mut Vec<String>,
                        depth: usize,
                    ) {
                        if depth > 10 || out.len() >= 6 || aq.is_node_finished(node.id) {
                            return;
                        }
                        match node.node_type.as_str() {
                            "Sequence" => {
                                for c in nodes {
                                    if c.parent_id == node.id && !aq.is_node_finished(c.id) {
                                        walk_blocker(nodes, c, aq, eval_ctx, out, depth + 1);
                                        break;
                                    }
                                }
                            }
                            "Select" => {
                                let mut any = false;
                                for c in nodes {
                                    if c.parent_id == node.id && !aq.is_node_finished(c.id) {
                                        any = true;
                                        walk_blocker(nodes, c, aq, eval_ctx, out, depth + 1);
                                    }
                                }
                                if !any {
                                    out.push(format!("{}:Select(empty)", node.id));
                                }
                            }
                            "ParallelSelect" | "Parallel" => {
                                out.push(format!("{}:{}", node.id, node.node_type));
                                for c in nodes {
                                    if c.parent_id == node.id && !aq.is_node_finished(c.id) && c.node_type != "QuestFailed" {
                                        walk_blocker(nodes, c, aq, eval_ctx, out, depth + 1);
                                    }
                                }
                            }
                            "AlwaysFalse" | "AlwaysPending" => {
                                out.push(format!("{}:{}", node.id, node.node_type));
                                for c in nodes {
                                    if c.parent_id == node.id && !aq.is_node_finished(c.id) {
                                        walk_blocker(nodes, c, aq, eval_ctx, out, depth + 1);
                                    }
                                }
                            }
                            "ConditionSelector" => {
                                let mut matched = false;
                                if let Some(slots) = node.data.get("Slots").and_then(|v| v.as_array()) {
                                    for s in slots {
                                        let pass = s.get("Condition").is_none_or(|c| {
                                            sonoro_gamesv_logic::helpers::condition::eval_inline_condition_block(eval_ctx, c)
                                        });
                                        if pass
                                            && let Some(cid) = s.get("Node").and_then(|n| json_i32(n.get("Id")))
                                            && let Some(cn) = find_node(nodes, cid)
                                        {
                                            matched = true;
                                            out.push(format!("{}:CS->{}", node.id, cid));
                                            walk_blocker(nodes, cn, aq, eval_ctx, out, depth + 1);
                                            break;
                                        }
                                    }
                                }
                                if !matched {
                                    out.push(format!("{}:CS(NO_MATCH)", node.id));
                                }
                            }
                            other => {
                                out.push(format!("{}:{other}", node.id));
                            }
                        }
                    }
                    if let Some(root) = nodes.iter().find(|n| n.parent_id == 0).or_else(|| nodes.first()) {
                        walk_blocker(&nodes, root, aq_ref, &eval_ctx, &mut trace, 0);
                    }
                }
                descs.push(format!("NO_ACTIVE_NODE(paused={paused:?},pf={pend_flows},waits={waits},path={trace:?})"));
                *blocker_counts.entry("NO_ACTIVE_NODE".to_string()).or_insert(0) += 1;
            }
            stalled.push((quest_id, chapter_id, dungeon_id, fin_cnt, act_nodes, descs));
        }
    }

    println!("\n=== QUEST AUTO-RUNNER SUMMARY (MAIN QUESTS Type == 1) ===");
    println!("Total Main Quests: {total}, Completed end-to-end: {completed}, Empty trees: {}, Stalled: {}", empty_trees.len(), stalled.len());
    if !empty_trees.is_empty() {
        println!("Empty trees: {empty_trees:?}");
    }
    let mut bvec: Vec<_> = blocker_counts.into_iter().collect();
    bvec.sort_by(|a, b| b.1.cmp(&a.1));
    println!("Top blocker Condition types: {bvec:?}");
    for (qid, ch, did, fin, _act, descs) in &stalled {
        println!("  STALLED quest={qid} ch={ch} dungeon={did} finished={fin} blockers={descs:?}");
    }
}
