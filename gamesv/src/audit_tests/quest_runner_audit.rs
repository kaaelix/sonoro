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
        if let Some(eid) = c.get("EntityId").and_then(|v| v.as_i64())
            && let Some(cfg) = assets.find_level_entity(inst_id, eid)
            && let Some(p) = entity_world_pos(&cfg)
        {
            return Some(p);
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
                let mut qctx = h.state.quest_context(&mut events);
                let _ = qevents::on_flow_end(&mut qctx, active_flow_inc);
                drain_events_simple(&mut events, &mut h);
                continue;
            }
            let async_flow_inc = h
                .state
                .scene
                .as_ref()
                .and_then(|s| s.async_flows.first().map(|af| af.inc_id));
            if let Some(af_inc) = async_flow_inc {
                let mut qctx = h.state.quest_context(&mut events);
                let _ = qevents::on_flow_end(&mut qctx, af_inc);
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
            if cur_sig == last_sig {
                no_progress_ticks += 1;
            } else {
                no_progress_ticks = 0;
                last_sig = cur_sig;
            }
            if no_progress_ticks >= 4 {
                break;
            }

            let cur_inst = h.state.scene.as_ref().map_or(8, |s| s.instance_id);
            for nid in active_nodes {
                let Some(node) = find_node(&nodes, nid).cloned() else {
                    continue;
                };
                let cond_opt = node.data.get("Condition").and_then(|v| v.as_object());
                let cond_type = cond_opt
                    .and_then(|c| json_str(c.get("Type")))
                    .unwrap_or("");

                match cond_type {
                    "ReachArea" | "CheckConditionGroup" | "CheckInRange" => {
                        if let Some(pos) = resolve_target_pos_for_node(&assets, cur_inst, &node) {
                            let mut qctx = h.state.quest_context(&mut events);
                            let _ = qevents::on_player_move(&mut qctx, pos[0], pos[1], pos[2]);
                        } else {
                            let mut qctx = h.state.quest_context(&mut events);
                            let _ = qevents::on_submit_node(&mut qctx, quest_id, i64::from(quest_id), nid);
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
                            if let Some(cfg) = assets.find_level_entity(cur_inst, i64::from(interact_eid))
                                && let Some(p) = entity_world_pos(&cfg)
                            {
                                let mut qctx = h.state.quest_context(&mut events);
                                let _ = qevents::on_player_move(&mut qctx, p[0], p[1], p[2]);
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
                            let _ = qevents::on_interact_handled(&mut qctx, net_id, opt_idx);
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
                                    let mut qctx = h.state.quest_context(&mut events);
                                    let mut cbs = quest_engine::action_callbacks();
                                    let _ = quest_actions::apply_entity_state_change(&mut qctx, &mut cbs, eid, st);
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
                        let mut qctx = h.state.quest_context(&mut events);
                        let _ = qevents::on_dungeon_event(&mut qctx, did, true);
                    }
                    "LeaveDungeon" => {
                        if cur_inst != 8 {
                            let mut new_scene =
                                sonoro_gamesv_logic::scene::Scene::init(&h.state.fs, 1, 8)
                                    .expect("init leave dungeon scene 8");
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
                        let _ = quest_engine::on_scene_loading_finish(&mut qctx);
                        let _ = qevents::on_dungeon_event(&mut qctx, 8, false);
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
                            let mut qctx = h.state.quest_context(&mut events);
                            let _ = qevents::on_player_move(&mut qctx, pos[0], pos[1], pos[2]);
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
                    "CheckLevelPlayState" => {
                        if let Some(lpid) = cond_opt
                            .and_then(|c| json_i32(c.get("LevelPlayId")).or_else(|| json_i32(c.get("LevelId"))))
                        {
                            let mut qctx = h.state.quest_context(&mut events);
                            let _ = qevents::on_level_play_completed(&mut qctx, lpid);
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
