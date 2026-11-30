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
    let mut new_scene = sonoro_gamesv_logic::scene::Scene::init(&h.state.fs, 1, inst_id)
        .expect("init sim scene");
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
    let mut qctx = h.state.quest_context(events);
    let _ = quest_engine::on_scene_loading_finish(&mut qctx);
    let _ = qevents::on_dungeon_event(&mut qctx, inst_id, false);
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
) {
    use crate::network::handlers::{combat_sync, motor, scene as scene_h, world_puzzle};
    use sonoro_proto::pb::{
        ElevatorStateChangeRequest, EntityInteractRequest, HookLockPointRequest,
        MotorSummonAndRidePush, SitChairRequest, TargetGearHitRequest, VehicleRequest,
    };
    let Some(obj) = cond.as_object() else {
        return;
    };
    if let Some(arr) = obj.get("Conditions").and_then(Value::as_array) {
        for c in arr {
            sim_client_conditions(h, events, assets, c, allow_branch_switch);
        }
        return;
    }
    let cur_inst = h.state.scene.as_ref().map_or(8, |s| s.instance_id);
    match json_str(obj.get("Type")).unwrap_or("") {
        "CheckConditionGroup" | "CheckClientConditionGroup" | "CheckVehicleCondition" => {
            if let Some(sub) = obj.get("Condition") {
                sim_client_conditions(h, events, assets, sub, allow_branch_switch);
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
            if json_str(obj.get("Compare")).unwrap_or("Eq") == "Eq"
                && let Some(eid) = json_i32(obj.get("EntityId")).filter(|&id| id > 0)
            {
                let want_state = json_str(obj.get("State")).unwrap_or("");
                if let Some(pos) = sim_entity_pos(h, assets, cur_inst, eid) {
                    sim_player_move(h, events, pos);
                }
                let net = sim_net_id(h, events, eid);
                let le_opt = assets.find_level_entity(cur_inst, i64::from(eid));
                let mut comps = le_opt.as_ref().map(|l| l.ComponentsData.clone());
                if let (Some(le), Some(c)) = (&le_opt, &mut comps)
                    && let Some(tpl) = assets.find_template_config(&le.BlueprintType)
                {
                    tpl.ComponentsData.merge_into(c);
                }
                let is_hook = comps.as_ref().is_some_and(|c| {
                    c.find_extra_entry(sonoro_gamesv_data::tables::entity_components::ExtraKind::HookLockPoint)
                        .is_some()
                });
                let is_chair = want_state == "关卡.Common.状态.场景物件交互中"
                    && le_opt.as_ref().is_some_and(|l| {
                        l.BlueprintType.contains("Chair") || l.BlueprintType.contains("SceneObj")
                    });
                let tg_cycles = comps.as_ref().and_then(|c| {
                    let (ent_e, tpl_e) = c.find_extra_entry_pair(
                        sonoro_gamesv_data::tables::entity_components::ExtraKind::TargetGearComponent,
                    );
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
                } else if is_hook {
                    let _ = world_puzzle::handle_hook_lock_point_request(
                        &mut h.state,
                        HookLockPointRequest { EntityId: net },
                    );
                } else if let Some(max_hits) = tg_cycles {
                    for _hit_idx in 0..max_hits {
                        if !want_state.is_empty()
                            && sonoro_gamesv_logic::helpers::condition::eval_single_inline_condition(
                                &h.state.eval_context(),
                                cond,
                            )
                        {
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
                } else if let Some(ic) = comps.as_ref().and_then(|c| c.InteractComponent.as_ref()) {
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
        "CompareVar" => {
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
        "CheckDungeonFinish" => {
            if let Some(did) = json_i32(obj.get("DungeonId"))
                && obj.get("IsFinished").and_then(Value::as_bool).unwrap_or(true)
            {
                h.state.player_components.quest.info.mark_dungeon_completed(did);
            }
        }
        _ => {}
    }
    let mut qctx = h.state.quest_context(events);
    let _ = qevents::on_condition_state_changed(&mut qctx);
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
        let _ = quest_engine::on_scene_loading_finish(&mut qctx);
        let _ = qevents::on_dungeon_event(&mut qctx, inst_id, false);
        drain_event_queue_best_effort(events, &mut h.state);
    }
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
        {
            h.state.player_components.quest.info.tracked_quest_id = quest_id;
            let mut qctx = h.state.quest_context(&mut events);
            let _ = qtree::activate_quest(&mut qctx, quest_id, true);
            let _ = qtree::finalize_progression(&mut qctx);
            let _ = quest_engine::on_scene_loading_finish(&mut qctx);
        }
        drain_events_simple(&mut events, &mut h);

        let mut sim_now_ms = sonoro_gamesv_logic::scene::now_millis();
        let mut last_sig = (Vec::<i32>::new(), 0usize);
        let mut no_progress_ticks = 0usize;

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
                let mut new_scene =
                    sonoro_gamesv_logic::scene::Scene::init(&h.state.fs, 1, new_inst)
                        .expect("init transition scene");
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
                let mut qctx = h.state.quest_context(&mut events);
                let _ = quest_engine::on_scene_loading_finish(&mut qctx);
                if new_inst != 8 {
                    let _ = qevents::on_dungeon_event(&mut qctx, new_inst, false);
                }
                drain_events_simple(&mut events, &mut h);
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
                let opts = sim_flow_options(&assets, &h, active_flow_inc);
                let mut qctx = h.state.quest_context(&mut events);
                let _ = qevents::on_flow_end_with_options(&mut qctx, active_flow_inc, &opts, false);
                drain_events_simple(&mut events, &mut h);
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
                let opts = sim_flow_options(&assets, &h, af_inc);
                let mut qctx = h.state.quest_context(&mut events);
                let _ = qevents::on_flow_end_with_options(&mut qctx, af_inc, &opts, false);
                drain_events_simple(&mut events, &mut h);
                continue;
            }

            // 3. Flush quest timers & delayed wait actions without expiring challenge fail_timers
            let has_active_quest_timer = h.state.scene.as_ref().is_some_and(|s| {
                !s.quest_timers.entries().is_empty()
                    || !s.pending_deferred_actions.is_empty()
                    || !s.lp_repeater_cooldowns.is_empty()
            });
            if has_active_quest_timer {
                sim_now_ms += 10_000;
                let mut qctx = h.state.quest_context(&mut events);
                let _ = qtree::on_timers_due(&mut qctx, sim_now_ms);
            }
            let bt_timers: Vec<_> = h
                .state
                .scene
                .as_ref()
                .map(|s| s.bt_timers.clone())
                .unwrap_or_default();
            for t in bt_timers {
                let mut qctx = h.state.quest_context(&mut events);
                let _ = qevents::on_bt_timer_end(&mut qctx, t.owner_id, t.inc_id, &t.timer_type);
            }
            drain_events_simple(&mut events, &mut h);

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
            let cur_sig = (active_nodes.clone(), fin_len);
            if verbose {
                let p0 = h.state.scene.as_ref().and_then(|s| s.instance.players.first()).map(|p| p.location);
                let dbg_inst = h.state.scene.as_ref().map_or(0, |s| s.instance_id);
                println!("  [q={quest_id} tick={_tick}] active={active_nodes:?} finished={fin_len} inst={dbg_inst} p0={p0:?}");
                if active_nodes.is_empty() && _tick <= 38 {
                    let aq_opt = h.state.player_components.quest.info.find_active_quest(quest_id);
                    let tail: Vec<_> = aq_opt.map(|a| a.finished_nodes.iter().rev().take(6).copied().collect()).unwrap_or_default();
                    println!("    [empty-dbg] fin_tail={tail:?}");
                }
            }
            if cur_sig == last_sig {
                no_progress_ticks += 1;
            } else {
                no_progress_ticks = 0;
                last_sig = cur_sig;
            }
            if no_progress_ticks >= 4 {
                break;
            }

            let allow_branch_switch = no_progress_ticks == 1;
            let cur_inst = h.state.scene.as_ref().map_or(8, |s| s.instance_id);
            let mut ordered_active_nodes = active_nodes;
            ordered_active_nodes.sort_by_key(|&nid| {
                let mut under_always_false = false;
                let mut cur = nid;
                for _ in 0..16 {
                    let Some(cn) = find_node(&nodes, cur) else { break };
                    if cn.node_type == "AlwaysFalse" {
                        under_always_false = true;
                        break;
                    }
                    if cn.parent_id <= 0 {
                        break;
                    }
                    cur = cn.parent_id;
                }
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
                    && let Some(pos) = resolve_target_pos_for_node(&assets, cur_inst, &node)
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
                        sim_enter_scene(&mut h, &mut events, start_inst);
                        drain_events_simple(&mut events, &mut h);
                        break;
                    }
                }

                match cond_type {
                    "ReachArea" => {
                        let c = cond_opt.cloned().unwrap_or_default();
                        if let Some(pre) = c.get("PreConditions") {
                            sim_client_conditions(&mut h, &mut events, &assets, pre, allow_branch_switch);
                        }
                        let target = resolve_target_pos_for_node(&assets, cur_inst, &node).or_else(|| {
                            parse_pos_obj(c.get("Pos"))
                                .filter(|p| p[0] != 0.0 || p[1] != 0.0 || p[2] != 0.0)
                        });
                        // `EntityId` means an escorted NPC (not the player) must reach the
                        // area; the client reports that NPC's movement via MovePackagePush.
                        if let Some(neid) = json_i32(c.get("EntityId")).filter(|&e| e > 0)
                            && let Some(pos) = target
                        {
                            let _ = sim_net_id(&mut h, &mut events, neid);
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
                            let mut qctx = h.state.quest_context(&mut events);
                            let _ = qevents::on_non_player_entity_moves(&mut qctx, &[neid]);
                        }
                        if let Some(pos) = target {
                            sim_player_move(&mut h, &mut events, pos);
                        } else {
                            let mut qctx = h.state.quest_context(&mut events);
                            let _ = qevents::on_submit_node(&mut qctx, quest_id, i64::from(quest_id), nid);
                        }
                    }
                    "CheckConditionGroup" | "CheckInRange" => {
                        if let Some(c) = node.data.get("Condition") {
                            sim_client_conditions(&mut h, &mut events, &assets, c, allow_branch_switch);
                        }
                        let still_active = h
                            .state
                            .player_components
                            .quest
                            .info
                            .find_active_quest(quest_id)
                            .is_some_and(|aq| aq.active_nodes.contains(&nid));
                        if still_active
                            && let Some(pos) = resolve_target_pos_for_node(&assets, cur_inst, &node)
                        {
                            sim_player_move(&mut h, &mut events, pos);
                        } else if still_active && cond_type == "CheckInRange" {
                            let mut qctx = h.state.quest_context(&mut events);
                            let _ = qevents::on_submit_node(&mut qctx, quest_id, i64::from(quest_id), nid);
                        }
                        if h.state
                            .player_components
                            .quest
                            .info
                            .find_active_quest(quest_id)
                            .is_some_and(|aq| aq.active_nodes.contains(&nid))
                            && let Some(eids) = node
                                .data
                                .get("TrackTarget")
                                .and_then(|tt| tt.get("TrackType"))
                                .and_then(|tp| tp.get("EntityIds"))
                                .and_then(Value::as_array)
                        {
                            for eid_val in eids {
                                if let Some(teid) = json_i32(Some(eid_val)).filter(|&id| id > 0)
                                    && let Some(le) = assets.find_level_entity(cur_inst, i64::from(teid))
                                {
                                    let mut comps = le.ComponentsData.clone();
                                    if let Some(tpl) = assets.find_template_config(&le.BlueprintType) {
                                        tpl.ComponentsData.merge_into(&mut comps);
                                    }
                                    if let Some(ic) = comps.InteractComponent.as_ref()
                                        && !ic.Options.is_empty()
                                    {
                                        if let Some(p) = entity_world_pos(&le) {
                                            sim_player_move(&mut h, &mut events, p);
                                        }
                                        let net = sim_net_id(&mut h, &mut events, teid);
                                        for idx in 0..ic.Options.len() {
                                            let _ = crate::network::handlers::scene::handle_entity_interact_request(
                                                &mut h.state,
                                                &mut events,
                                                sonoro_proto::pb::EntityInteractRequest {
                                                    EntityId: net,
                                                    OptionIndex: idx as i32,
                                                    VisionEntityId: 0,
                                                },
                                            );
                                            drain_events_simple(&mut events, &mut h);
                                        }
                                    }
                                }
                            }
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
                            let mut qctx = h.state.quest_context(&mut events);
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
                                sim_player_move(&mut h, &mut events, p);
                            }
                            let (net_id, opt_idx) = {
                                let mut qctx = h.state.quest_context(&mut events);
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
                            let mut qctx = h.state.quest_context(&mut events);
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
                                    let mut qctx = h.state.quest_context(&mut events);
                                    quest_actions::ensure_quest_entity_spawned(&mut qctx, req_eid);
                                    qctx.scene
                                        .as_deref()
                                        .and_then(|s| s.find_entity_net_id_by_config_id(req_eid))
                                        .unwrap_or(i64::from(req_eid))
                                };
                                let mut qctx = h.state.quest_context(&mut events);
                                let _ = qevents::on_interact_handled(&mut qctx, net_id, 0);
                            } else {
                                let mut qctx = h.state.quest_context(&mut events);
                                let _ = qevents::on_submit_node(&mut qctx, quest_id, i64::from(quest_id), nid);
                            }
                        }
                    }
                    "Kill" | "MonsterCreator" => {
                        let targets = cond_opt
                            .map(|c| {
                                quest_engine::resolve_kill_targets_for_condition(
                                    &assets,
                                    cur_inst,
                                    c,
                                )
                            })
                            .unwrap_or_default();
                        if !targets.is_empty() {
                            for tid in targets {
                                let net_id = {
                                    let mut qctx = h.state.quest_context(&mut events);
                                    quest_actions::ensure_quest_entity_spawned(&mut qctx, tid);
                                    qctx.scene
                                        .as_deref()
                                        .and_then(|s| s.find_entity_net_id_by_config_id(tid))
                                        .unwrap_or(0)
                                };
                                let mut qctx = h.state.quest_context(&mut events);
                                let _ = qevents::on_entity_killed(&mut qctx, net_id, Some(tid));
                            }
                        } else {
                            for tid in quest_engine::extract_node_target_entity_ids(&node) {
                                let net_id = {
                                    let mut qctx = h.state.quest_context(&mut events);
                                    quest_actions::ensure_quest_entity_spawned(&mut qctx, tid);
                                    qctx.scene
                                        .as_deref()
                                        .and_then(|s| s.find_entity_net_id_by_config_id(tid))
                                        .unwrap_or(0)
                                };
                                let mut qctx = h.state.quest_context(&mut events);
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
                                    let already_ok = {
                                        let mut ev = EventQueue::new();
                                        let qctx = h.state.quest_context(&mut ev);
                                        sonoro_gamesv_logic::helpers::quest_engine::tree::entity_has_state_tag(&qctx, eid, st)
                                    };
                                    let mut handled_by_interact = already_ok;
                                    if !handled_by_interact
                                        && let Some(le) = assets.find_level_entity(cur_inst, i64::from(eid))
                                    {
                                        let mut comps = le.ComponentsData.clone();
                                        if let Some(tpl) = assets.find_template_config(&le.BlueprintType) {
                                            tpl.ComponentsData.merge_into(&mut comps);
                                        }
                                        if let Some(ic) = comps.InteractComponent.as_ref() {
                                            let matching_idxs: Vec<usize> = ic
                                                .Options
                                                .iter()
                                                .enumerate()
                                                .filter_map(|(i, opt)| {
                                                    let matches = opt.Type.as_ref().is_some_and(|t| {
                                                        t.Actions.iter().any(|a| {
                                                            matches!(a.Name.as_str(), "ChangeEntityState" | "ChangeSelfEntityState")
                                                                && a.Params.as_ref().and_then(|p| p.State.as_deref()).unwrap_or("") == st
                                                        })
                                                    });
                                                    matches.then_some(i)
                                                })
                                                .collect();
                                            if !matching_idxs.is_empty() {
                                                if let Some(p) = entity_world_pos(&le) {
                                                    sim_player_move(&mut h, &mut events, p);
                                                }
                                                let net = sim_net_id(&mut h, &mut events, eid);
                                                for idx in matching_idxs {
                                                    let _ = crate::network::handlers::scene::handle_entity_interact_request(
                                                        &mut h.state,
                                                        &mut events,
                                                        sonoro_proto::pb::EntityInteractRequest {
                                                            EntityId: net,
                                                            OptionIndex: idx as i32,
                                                            VisionEntityId: 0,
                                                        },
                                                    );
                                                    drain_events_simple(&mut events, &mut h);
                                                    let now_ok = {
                                                        let mut ev = EventQueue::new();
                                                        let qctx = h.state.quest_context(&mut ev);
                                                        sonoro_gamesv_logic::helpers::quest_engine::tree::entity_has_state_tag(&qctx, eid, st)
                                                    };
                                                    if now_ok {
                                                        handled_by_interact = true;
                                                        break;
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    if !handled_by_interact {
                                        let mut qctx = h.state.quest_context(&mut events);
                                        let mut cbs = quest_engine::action_callbacks();
                                        let _ = quest_actions::apply_entity_state_change(&mut qctx, &mut cbs, eid, st);
                                    } else {
                                        let mut qctx = h.state.quest_context(&mut events);
                                        let _ = qevents::on_entity_state_changed(&mut qctx, eid, st);
                                    }
                                }
                            }
                        }
                        let mut qctx = h.state.quest_context(&mut events);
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
                            let mut qctx = h.state.quest_context(&mut events);
                            let _ = qevents::on_dungeon_event(&mut qctx, did, true);
                        }
                        drain_events_simple(&mut events, &mut h);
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
                            sim_enter_scene(&mut h, &mut events, start_inst);
                        }
                    }
                    "LeaveDungeon" => {
                        if cur_inst != start_inst {
                            sim_enter_scene(&mut h, &mut events, start_inst);
                        } else {
                            let mut qctx = h.state.quest_context(&mut events);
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
                        let mut qctx = h.state.quest_context(&mut events);
                        let _ = qevents::on_dungeon_event(&mut qctx, did, false);
                    }
                    "UseSkill" => {
                        if let Some(pos) = resolve_target_pos_for_node(&assets, cur_inst, &node) {
                            sim_player_move(&mut h, &mut events, pos);
                        }
                        let sid = cond_opt
                            .and_then(|c| {
                                json_i32(c.get("SkillId")).or_else(|| {
                                    c.get("Check").and_then(|chk| json_i32(chk.get("SkillId")))
                                })
                            })
                            .unwrap_or(0);
                        let mut qctx = h.state.quest_context(&mut events);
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
                            let mut qctx = h.state.quest_context(&mut events);
                            for lpid in lpids {
                                let _ = qevents::on_level_play_completed(&mut qctx, lpid);
                            }
                        }
                    }
                    "PlayFlow" => {
                        let af = h.state.scene.as_ref().map_or(0, |s| s.active_flow_inc_id);
                        let mut qctx = h.state.quest_context(&mut events);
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
                        let mut qctx = h.state.quest_context(&mut events);
                        let _ = qevents::on_submit_node(&mut qctx, quest_id, i64::from(quest_id), nid);
                        let _ = qevents::on_condition_state_changed(&mut qctx);
                    }
                }
                drain_events_simple(&mut events, &mut h);
                if h.state
                    .scene
                    .as_ref()
                    .is_some_and(|s| !s.movement.motions.is_empty())
                {
                    {
                        let mut qctx = h.state.quest_context(&mut events);
                        let _ = sonoro_gamesv_logic::helpers::entity_motion::fast_forward_active_motions_for_sim(
                            &mut qctx,
                            64,
                        );
                    }
                    drain_events_simple(&mut events, &mut h);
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
