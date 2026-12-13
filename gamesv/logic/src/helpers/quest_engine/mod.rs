pub mod events;
pub mod tree;
pub mod triggers;

use std::collections::HashSet;
use std::io;

use serde_json::{Map, Value};
use sonoro_gamesv_data::asset_indexes::entity_world_pos;
use sonoro_gamesv_data::lazy_node_store::NodeEntry;
use sonoro_gamesv_fs::quest_info::{QuestInfo, append_unique_int, remove_int_value};
use sonoro_proto::enums::{BtType, ErrorCode, QuestFocusReason, QuestLockType, QuestState};
use sonoro_proto::pb::{
    BehaviorTreeCtxPb, ConditionGroupFinishInfo, DailyQuestReward, DestroyQuestsNotify,
    FlowEndNotify, FlowServerSkipNotify, FlowStartNotify, FocusQuestSetNotify, GameCtxPb,
    QuestFocusInfoNotify,
    GameCtxPbCtxInfoOneof, OneQuestBranchPageInfo, QuestBranchInfo, QuestBranchUpdateNotify,
    QuestListNotify, QuestLockInfo, QuestLockInfoNotify, RemoveGuestNotify,
    SceneChangeDataLayerNotify, TraceQuestNotify, WaitQuestConfirmResourceNotify,
};

use crate::component::player::PlayerQuestComponent;
use crate::helpers::client_compat;
use crate::helpers::condition;
use crate::helpers::level_play::LevelPlayContext;
use crate::helpers::prologue_quest;
use crate::helpers::quest_actions;
use crate::helpers::quest_types::{
    ActionCallbacks, QuestContext, json_bool, json_int, json_str, parse_int_list,
};
use crate::helpers::reward;
use crate::helpers::role::{self, RoleRepairSummary};
use crate::helpers::save_block;
use crate::scene::Scene;
use crate::sink::PushSink;

pub use events::*;
pub use tree::{
    FixProcessorOutcome, StepResult, check_node_occupation_and_save_pub,
    eval_quest_failed_condition_for_bt_pub, eval_quest_failed_condition_pub,
    is_low_memory_scene_switch_node, maybe_push_low_memory_scene_switch_notify, now_ms_pub,
    parse_timer_delay_ms_pub, run_node_fix_processor_for_bt, step_pending_control_nodes,
};
pub use triggers::{
    eval_child_condition_auto, eval_inline_condition, get_child_condition_pub,
    has_async_play_flow_action, is_client_action_name_registered, is_safe_bt_leisure_interact,
    matches_reach_area_pub, node_action_items_pub, push_bt_child_node_status,
    push_bt_level_events_for_type, push_do_interact_options_for_bt_node,
    push_do_interact_options_for_bt_node_mode, register_dynamic_interact_options_for_entity,
    remove_do_interact_options_for_bt_node, sync_dynamic_interact_options_for_entity,
};

pub const PROLOGUE_QUEST_ID: i32 = prologue_quest::PROLOGUE_QUEST_ID;

pub fn action_callbacks<S: PushSink + ?Sized>() -> ActionCallbacks<'static, S> {
    ActionCallbacks {
        bt_type: BtType::BtTypeQuest,
        is_flow_action: false,
        flow_action_ctx: None,
        defer_flow_transition: false,
        deferred_bt_vars: None,
        start_flow: Some(triggers::start_flow_with_mode),
        start_flow_state: Some(|ctx, qid, nid, flow_name, flow_id, state_id, enqueue| {
            triggers::start_flow_params(ctx, qid, nid, flow_name, flow_id, state_id, enqueue)
        }),
        complete_guide: Some(triggers::complete_guide_by_id),
        on_entity_state_changed: Some(events::on_entity_state_changed),
        on_phone_message: Some(events::on_phone_message_event),
        on_npc_mail: Some(events::on_npc_mail_sent),
        on_time_changed: Some(events::on_time_changed),
        on_weather_changed: Some(events::on_weather_changed),
        on_item_gained: Some(events::on_item_gained),
        on_level_play_enabled: Some(|ctx, lp_id, enabled| {
            if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx) {
                crate::helpers::level_play::on_level_play_enabled(&mut lp_ctx, lp_id, enabled)?;
            }
            if tree::recheck_pending_conditions(ctx)? {
                tree::finalize_progression(ctx)?;
            }
            Ok(())
        }),
        on_accept_focus_wait: Some(accept_focus_wait_quest_action),
        on_finish_flow_state: Some(finish_flow_state_from_action),
        on_destroy_quest: Some(destroy_quest),
        on_finish_condition: Some(|ctx, owner_id, node_id| {
            if owner_id > 0 && node_id > 0 {
                events::on_server_finish_condition(ctx, owner_id, node_id)?;
            }
            Ok(())
        }),
        on_trace_current_quest: Some(|ctx, qid| on_scene_trace(ctx, i64::from(qid))),
        on_var_changed: Some(events::on_var_changed),
        on_alert_changed: Some(tree::on_alert_state_changed),
        self_entity_config_id: 0,
        force_destroy_entities: false,
        bt_level_event: None,
        client_level_events_pushed: false,
    }
}

fn is_off_map_background_quest<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    quest_id: i32,
    nodes: &[NodeEntry],
    active_nodes: &[i32],
    paused_nodes: &[i32],
) -> bool {
    if quest_id == PROLOGUE_QUEST_ID
        || quest_id == ctx.quest_comp.info.tracked_quest_id
        || (ctx.quest_comp.info.focus_quest_id > 0
            && quest_id == ctx.quest_comp.info.focus_quest_id)
    {
        return false;
    }
    let cur_inst = ctx
        .scene
        .as_deref()
        .map(|s| s.instance_id)
        .or_else(|| ctx.scene_comp.as_deref().map(|sc| sc.last_scene_info.instance_id))
        .unwrap_or(0);
    if cur_inst <= 0 {
        return false;
    }
    let quest_dungeon = ctx
        .assets
        .tables
        .quest_data
        .get_data_by_id(&quest_id)
        .map_or(0, |q| q.Data.DungeonId);
    if quest_dungeon <= 0 || quest_dungeon == cur_inst {
        return false;
    }
    // Keep quests whose currently active/paused node explicitly targets cur_inst.
    let targets_cur_inst = active_nodes
        .iter()
        .chain(paused_nodes.iter())
        .any(|&nid| {
            nodes.iter().find(|n| n.id == nid).is_some_and(|n| {
                n.data
                    .get("DungeonId")
                    .and_then(serde_json::Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                    == Some(cur_inst)
            })
        });
    !targets_cur_inst
}

fn collect_level_play_ids_from_actions(val: &Value, out: &mut HashSet<i32>) {
    let mut actions = Vec::new();
    collect_quest_actions_recursive(&mut actions, val, 0);
    for act in actions {
        if act.get("Disabled").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        if json_str(act.get("Name")) != Some("EnableLevelPlay") {
            continue;
        }
        let Some(params) = act.get("Params").and_then(Value::as_object) else {
            continue;
        };
        if let Some(cfgs) = params.get("Configs").and_then(Value::as_array) {
            for entry in cfgs {
                if let Some(lpid) = entry.get("LevelPlayId").and_then(|v| json_int(Some(v)))
                    && lpid > 0
                {
                    out.insert(lpid);
                }
            }
        } else if let Some(lpid) = params.get("LevelPlayId").and_then(|v| json_int(Some(v)))
            && lpid > 0
        {
            out.insert(lpid);
        }
    }
}

fn collect_level_play_ids_from_condition(val: &Value, out: &mut HashSet<i32>) {
    let Some(obj) = val.as_object() else {
        return;
    };
    if json_str(obj.get("Type")) == Some("CheckLevelPlay")
        && let Some(Value::Array(ids)) = obj.get("LevelPlayIds")
    {
        for v in ids {
            if let Some(lpid) = json_int(Some(v))
                && lpid > 0
            {
                out.insert(lpid);
            }
        }
    }
    if let Some(Value::Array(subs)) = obj.get("Conditions") {
        for sub in subs {
            collect_level_play_ids_from_condition(sub, out);
        }
    }
    if let Some(inner) = obj.get("Condition") {
        collect_level_play_ids_from_condition(inner, out);
    }
}

fn discard_save_block_progress_on_login<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<()> {
    ctx.quest_comp.login_restore.reenter_quests.clear();
    ctx.quest_comp.login_restore.reenter_level_play_blocks.clear();
    ctx.quest_comp.login_restore.clear_pos_rollback();
    ctx.quest_comp.login_restore.resume_anchors.clear();

    let mut superseded_lps = HashSet::new();
    let tracked_id = ctx.quest_comp.info.tracked_quest_id;
    let mut quest_ids = triggers::snapshot_active_quest_ids(ctx);
    if tracked_id > 0
        && let Some(pos) = quest_ids.iter().position(|&q| q == tracked_id)
        && pos > 0
    {
        quest_ids.swap(0, pos);
    }
    for quest_id in quest_ids {
        let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(quest_id) else {
            continue;
        };
        let Some((active_nodes, finished_nodes)) = ctx
            .quest_comp
            .info
            .find_active_quest(quest_id)
            .map(|aq| (aq.active_nodes.clone(), aq.finished_nodes.clone()))
        else {
            continue;
        };
        let paused_nodes = ctx
            .scene
            .as_deref()
            .map(|s| s.paused_action_node_ids_for_bt(BtType::BtTypeQuest, quest_id))
            .unwrap_or_default();
        if is_off_map_background_quest(ctx, quest_id, &nodes, &active_nodes, &paused_nodes) {
            continue;
        }
        let discard = save_block::plan_login_discard_with_extra(
            &nodes,
            &active_nodes,
            &finished_nodes,
            &paused_nodes,
        );
        if discard.is_empty() {
            if active_nodes.is_empty() && paused_nodes.is_empty() && !nodes.is_empty() {
                ctx.quest_comp.login_restore.reenter_quests.push(quest_id);
                tracing::info!(
                    target: "quest_engine",
                    "login restore: quest {quest_id} has empty active_nodes; queuing tree re-entry"
                );
            }
            continue;
        }
        if let Some(scene) = ctx.scene.as_deref_mut() {
            for &nid in &paused_nodes {
                if discard.reenter.contains(&nid) {
                    scene.remove_action_node_next_idx(BtType::BtTypeQuest, quest_id, nid);
                }
            }
        }

        if let Some(aq) = ctx.quest_comp.info.find_active_quest_mut(quest_id) {
            for &node_id in &discard.reenter {
                aq.mark_node_inactive(node_id);
            }
            for &node_id in &discard.unfinish {
                remove_int_value(&mut aq.finished_nodes, node_id);
            }
        }
        for &node_id in &discard.unfinish {
            ctx.quest_comp
                .info
                .forget_child_quest_finished(quest_id, node_id);
        }
        forget_save_block_node_progress(ctx, quest_id, &nodes, &discard.blocks)?;
        let mut redo_ids = discard.reenter.clone();
        redo_ids.extend(discard.unfinish.iter().copied());
        for &block_id in &discard.blocks {
            if let Some(node) = nodes.iter().find(|n| n.id == block_id)
                && let Some(sc) = save_block::save_config_of(node)
                && let Some(enter_acts) = sc.get("EnterActions")
            {
                collect_level_play_ids_from_actions(enter_acts, &mut superseded_lps);
            }
        }
        for &nid in &redo_ids {
            let Some(node) = nodes.iter().find(|n| n.id == nid) else {
                continue;
            };
            if let Some(cond) = triggers::get_child_condition(&node.data) {
                collect_level_play_ids_from_condition(
                    &Value::Object(cond.clone()),
                    &mut superseded_lps,
                );
            }
            for key in ["EnterActions", "Actions", "Action"] {
                if let Some(acts) = node.data.get(key) {
                    collect_level_play_ids_from_actions(acts, &mut superseded_lps);
                }
            }
        }
        reset_quest_awakened_entity_states(ctx, quest_id, &nodes, &redo_ids);

        ctx.quest_comp.login_restore.reenter_quests.push(quest_id);
        for &block_id in &discard.blocks {
            let anchor = (quest_id, block_id);
            if !ctx.quest_comp.login_restore.resume_anchors.contains(&anchor) {
                ctx.quest_comp.login_restore.resume_anchors.push(anchor);
            }
        }
        for &block_id in &discard.blocks {
            if let Some(rollback) = save_block::pos_rollback_of(&nodes, block_id) {
                ctx.quest_comp
                    .login_restore
                    .push_pos_rollback_candidate(rollback);
            } else if let Some((pos, rot)) =
                save_block::enter_action_set_player_pos(&nodes, block_id)
            {
                let expected_inst_id =
                    resolve_node_expected_inst_id(ctx.assets, quest_id, &nodes, block_id);
                let is_focused_or_dungeon = expected_inst_id != 8
                    || ctx.quest_comp.info.focus_quest_id == quest_id
                    || ctx.quest_comp.info.tracked_quest_id == quest_id
                    || (ctx.quest_comp.info.tracked_quest_id <= 0
                        && ctx.quest_comp.info.focus_quest_id <= 0);
                if is_focused_or_dungeon {
                    ctx.quest_comp
                        .login_restore
                        .push_pos_rollback_fallback(expected_inst_id, pos, rot);
                }
            }
        }
        tracing::info!(
            target: "quest_engine",
            "login restore: quest {quest_id} resumes at save block(s) {:?}; re-entering {} node(s), forgetting {} finished",
            discard.blocks,
            discard.reenter.len(),
            discard.unfinish.len()
        );
    }
    crate::helpers::level_play::plan_lp_login_restore_with_superseded(ctx, &superseded_lps)?;
    Ok(())
}

fn resolve_node_expected_inst_id(
    assets: &sonoro_gamesv_data::Assets,
    quest_id: i32,
    nodes: &[NodeEntry],
    start_node_id: i32,
) -> i32 {
    let mut cur = start_node_id;
    let mut node_dungeon_id = None;
    for _ in 0..32 {
        if cur <= 0 {
            break;
        }
        let Some(node) = nodes.iter().find(|n| n.id == cur) else {
            break;
        };
        if let Some(did) = node
            .data
            .get("DungeonId")
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok())
            .filter(|&d| d > 0)
        {
            node_dungeon_id = Some(did);
            break;
        }
        cur = node.parent_id;
    }
    node_dungeon_id
        .or_else(|| {
            assets
                .tables
                .quest_data
                .get_data_by_id(&quest_id)
                .map(|q| q.Data.DungeonId)
                .filter(|&d| d > 0)
        })
        .unwrap_or(8)
}

fn collect_opened_airwall_states_from_val(
    assets: &sonoro_gamesv_data::Assets,
    map_id: i32,
    val: &Value,
    out: &mut Vec<(i32, String)>,
) {
    let mut acts = Vec::new();
    collect_quest_actions_recursive(&mut acts, val, 0);
    for act in acts {
        let Some(name) = json_str(act.get("Name")) else {
            continue;
        };
        let Some(params) = act.get("Params").and_then(Value::as_object) else {
            continue;
        };
        match name {
            "ChangeEntityState" => {
                let Some(state_str) = json_str(params.get("State")) else {
                    continue;
                };
                if json_str(params.get("Type")) == Some("BatchDirectly") {
                    for eid in parse_int_list(params.get("EntityIds")) {
                        if eid > 0
                            && quest_actions::entity_state_opens_air_wall(
                                assets,
                                map_id,
                                i64::from(eid),
                                state_str,
                            )
                        {
                            out.push((eid, state_str.to_string()));
                        }
                    }
                } else if let Some(eid) = json_int(params.get("EntityId")).filter(|&id| id > 0)
                    && quest_actions::entity_state_opens_air_wall(
                        assets,
                        map_id,
                        i64::from(eid),
                        state_str,
                    )
                {
                    out.push((eid, state_str.to_string()));
                }
            }
            "ToggleAirWall" => {
                let toggle_ty = params
                    .get("Option")
                    .and_then(|o| json_str(o.get("Type")))
                    .or_else(|| json_str(params.get("Type")))
                    .unwrap_or("Open");
                let state_str = if toggle_ty == "Close" {
                    "关卡.Common.状态.常态"
                } else {
                    "关卡.Common.状态.激活"
                };
                if let Some(eid) = json_int(params.get("EntityId")).filter(|&id| id > 0)
                    && quest_actions::entity_state_opens_air_wall(
                        assets,
                        map_id,
                        i64::from(eid),
                        state_str,
                    )
                {
                    out.push((eid, state_str.to_string()));
                }
            }
            _ => {}
        }
    }
}

fn collect_opened_airwall_states_for_node(
    assets: &sonoro_gamesv_data::Assets,
    map_id: i32,
    node: &NodeEntry,
    out: &mut Vec<(i32, String)>,
) {
    for key in ["EnterActions", "Actions", "Action"] {
        if let Some(val) = node.data.get(key) {
            collect_opened_airwall_states_from_val(assets, map_id, val, out);
        }
    }
}

/// Entities spawned by `AwakeEntity` inside nodes that will run again must come back in their
/// configured default state. Otherwise a stale state (for example a kite hook left in
/// `激活`) hides the hook prompt and instantly satisfies state conditions on re-entry.
pub fn reset_quest_awakened_entity_states<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
    nodes: &[NodeEntry],
    node_ids: &[i32],
) {
    let Some(map_id) = ctx
        .scene
        .as_deref()
        .map(|s| s.instance_id)
        .or_else(|| ctx.scene_comp.as_deref().map(|sc| sc.last_scene_info.instance_id))
        .filter(|&m| m > 0)
    else {
        return;
    };
    let mut kept_awake = HashSet::new();
    let mut kept_opened_airwalls = HashSet::new();
    if let Some(aq) = ctx.quest_comp.info.find_active_quest(quest_id) {
        let mut tmp = Vec::new();
        for &nid in aq.finished_nodes.iter().chain(aq.active_nodes.iter()) {
            if node_ids.contains(&nid) {
                continue;
            }
            if let Some(node) = nodes.iter().find(|n| n.id == nid) {
                tmp.clear();
                sonoro_gamesv_data::lazy_flow_store::collect_awake_entity_ids(&node.data, &mut tmp);
                kept_awake.extend(tmp.iter().copied().filter(|&id| id > 0));
            }
        }
        let mut aw_pairs = Vec::new();
        for &nid in &aq.active_nodes {
            if node_ids.contains(&nid) {
                continue;
            }
            if let Some(node) = nodes.iter().find(|n| n.id == nid) {
                aw_pairs.clear();
                collect_opened_airwall_states_for_node(ctx.assets, map_id, node, &mut aw_pairs);
                kept_opened_airwalls.extend(aw_pairs.iter().map(|(eid, _)| *eid));
            }
        }
    }
    let mut awake = Vec::new();
    let mut state_check_ids = Vec::new();
    let mut rollback_opened_airwalls = Vec::new();
    let mut tmp_airwalls = Vec::new();
    for &nid in node_ids {
        if let Some(node) = nodes.iter().find(|n| n.id == nid) {
            sonoro_gamesv_data::lazy_flow_store::collect_awake_entity_ids(&node.data, &mut awake);
            tmp_airwalls.clear();
            collect_opened_airwall_states_for_node(ctx.assets, map_id, node, &mut tmp_airwalls);
            for (eid, _) in &tmp_airwalls {
                if *eid > 0 && !rollback_opened_airwalls.contains(eid) {
                    rollback_opened_airwalls.push(*eid);
                }
            }
            if let Some(cond) = triggers::get_child_condition(&node.data)
                && matches!(
                    json_str(cond.get("Type")),
                    Some("CheckEntityState" | "CompareEntityState")
                )
                && let Some(eid) = json_int(cond.get("EntityId"))
                && eid > 0
                && !state_check_ids.contains(&eid)
            {
                state_check_ids.push(eid);
            }
        }
    }
    let mut shown_changed = false;
    let mut state_changed = false;
    for eid in rollback_opened_airwalls {
        if eid <= 0 || kept_opened_airwalls.contains(&eid) {
            continue;
        }
        let multi_map = quest_actions::is_multi_map_entity(ctx.assets, i64::from(eid));
        if ctx
            .quest_comp
            .info
            .clear_entity_state_in_map(map_id, i64::from(eid), multi_map)
        {
            state_changed = true;
            tracing::info!(
                target: "quest_engine",
                "login restore: reset stale opened airwall entity {eid} state on map {map_id}"
            );
        }
    }
    for eid in state_check_ids {
        if eid <= 0 || kept_awake.contains(&eid) {
            continue;
        }
        let multi_map = quest_actions::is_multi_map_entity(ctx.assets, i64::from(eid));
        if ctx
            .quest_comp
            .info
            .clear_entity_state_in_map(map_id, i64::from(eid), multi_map)
        {
            state_changed = true;
        }
    }
    let mut reset_motion_eids: Vec<i64> = Vec::new();
    for eid in awake {
        if eid <= 0 || kept_awake.contains(&eid) {
            continue;
        }
        let in_sleep = ctx
            .assets
            .is_entity_in_sleep(map_id, i64::from(eid))
            .unwrap_or(false);
        if !in_sleep {
            continue;
        }
        let multi_map = quest_actions::is_multi_map_entity(ctx.assets, i64::from(eid));
        let unmarked_shown = ctx
            .quest_comp
            .info
            .unmark_entity_shown_in_map(map_id, eid, multi_map);
        if unmarked_shown {
            shown_changed = true;
        }
        let cleared_state = ctx
            .quest_comp
            .info
            .clear_entity_state_in_map(map_id, i64::from(eid), multi_map);
        reset_motion_eids.push(i64::from(eid));
        if unmarked_shown || cleared_state {
            tracing::info!(
                target: "quest_engine",
                "login restore: reset stale state/motion of awakened entity {eid} on map {map_id}"
            );
        }
    }
    let cleared_motion = !reset_motion_eids.is_empty()
        && ctx.progress_comp.as_deref_mut().is_some_and(|pc| {
            crate::helpers::entity_motion::batch_clear_entity_motion_and_hook_progress(
                &mut pc.info,
                Some(ctx.assets),
                map_id,
                &reset_motion_eids,
            )
        });
    if cleared_motion && ctx.progress_comp.is_some() {
        let _ = ctx.save_progress_dirty();
    }
    if shown_changed || state_changed {
        let _ = ctx.save_quest_dirty();
    }
}

fn forget_save_block_node_progress<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
    nodes: &[NodeEntry],
    blocks: &[i32],
) -> io::Result<()> {
    let map_id = ctx
        .scene
        .as_deref()
        .map(|s| s.instance_id)
        .or_else(|| ctx.scene_comp.as_deref().map(|sc| sc.last_scene_info.instance_id))
        .unwrap_or(8);
    let mut rolled_back_node_ids = Vec::new();
    let mut target_ids = Vec::new();
    let mut unique_target_ids = Vec::new();
    for node in nodes {
        let in_block = blocks
            .iter()
            .any(|&block_id| save_block::is_in_block(nodes, node.id, block_id));
        if !in_block {
            continue;
        }
        rolled_back_node_ids.push(node.id);
        for target_id in extract_node_target_entity_ids(node) {
            target_ids.push((node.id, target_id));
            if target_id > 0 && !unique_target_ids.contains(&target_id) {
                unique_target_ids.push(target_id);
            }
        }
    }

    let mut progress_changed = false;
    let mut qte_ids = Vec::new();
    let mut qte_events = vec!["LevelQteSuccess".to_owned(), "LevelQteFailure".to_owned()];
    for &eid in &unique_target_ids {
        quest_actions::collect_entity_qte_ids_and_events(
            ctx.assets,
            map_id,
            eid,
            &mut qte_ids,
            &mut qte_events,
        );
    }

    for (node_id, target_id) in target_ids {
        if let Some(aq) = ctx.quest_comp.info.find_active_quest_mut(quest_id) {
            remove_int_value(&mut aq.killed_entities, target_id);
        }
        if let Some(progress) = ctx.progress_comp.as_deref_mut() {
            let key = format!("interact_done:{quest_id}:{node_id}:{target_id}");
            if progress.info.remove_claim(&key) {
                progress_changed = true;
            }
        }
    }
    if let Some(progress) = ctx.progress_comp.as_deref_mut() {
        let bt_inc_id = crate::helpers::quest_types::bt_tree_inc_id(BtType::BtTypeQuest, quest_id);
        for awake_key in [
            format!("awake_node:{quest_id}"),
            format!("awake_node:{bt_inc_id}"),
        ] {
            let cur_awake = progress.info.get_key_int(&awake_key) as i32;
            if cur_awake != 0 && rolled_back_node_ids.contains(&cur_awake) {
                progress.info.set_key_int(&awake_key, 0);
                progress_changed = true;
            }
        }
        let nid_set: HashSet<i32> = rolled_back_node_ids.iter().copied().collect();
        let uid_set: HashSet<i64> = unique_target_ids.iter().copied().map(i64::from).collect();
        let qte_set: HashSet<i64> = qte_ids.iter().copied().collect();
        let sub_pfx = format!("quest_sub:{quest_id}:");
        let psp_pfx = format!("quest_psp:{quest_id}:");
        let matches_reset = |key: &str| {
            if let Some(nid_s) = key.strip_prefix(&sub_pfx)
                && let Ok(nid) = nid_s.parse::<i32>()
                && nid_set.contains(&nid)
            {
                return true;
            }
            if let Some(nid_s) = key.strip_prefix(&psp_pfx)
                && let Ok(nid) = nid_s.parse::<i32>()
                && nid_set.contains(&nid)
            {
                return true;
            }
            if let Some(eid_s) = key.strip_prefix("trig:cnt:")
                && let Ok(eid) = eid_s.parse::<i64>()
                && uid_set.contains(&eid)
            {
                return true;
            }
            if let Some(qid_s) = key.strip_prefix("qte:result:")
                && let Ok(qid) = qid_s.parse::<i64>()
                && qte_set.contains(&qid)
            {
                return true;
            }
            if let Some(rest) = key
                .strip_prefix("ent_self_ev:")
                .or_else(|| key.strip_prefix("ent_evt:"))
                && let Some((id_str, ev_name)) = rest.split_once(':')
                && let Ok(id) = id_str.parse::<i64>()
                && uid_set.contains(&id)
                && qte_events.iter().any(|e| e == ev_name)
            {
                return true;
            }
            false
        };
        if progress.info.retain_key_ints(|e| !matches_reset(&e.key)) {
            progress_changed = true;
        }
        if progress.info.retain_claims(|c| !matches_reset(c)) {
            progress_changed = true;
        }
    }
    if progress_changed && ctx.progress_comp.is_some() {
        ctx.save_progress_dirty()?;
    }
    Ok(())
}

pub(crate) fn is_login_reentry_pending<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    quest_id: i32,
) -> bool {
    ctx.quest_comp
        .login_restore
        .reenter_quests
        .contains(&quest_id)
}

pub(crate) fn seed_preserved_quest_save_nodes<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) {
    if ctx.scene.is_none() {
        return;
    }
    let snap: Vec<(i32, Vec<i32>, Vec<i32>)> = ctx
        .quest_comp
        .info
        .active_quests
        .iter()
        .filter(|aq| !ctx.quest_comp.login_restore.reenter_quests.contains(&aq.quest_id))
        .map(|aq| (aq.quest_id, aq.active_nodes.clone(), aq.finished_nodes.clone()))
        .collect();
    for (quest_id, active_nodes, finished_nodes) in snap {
        let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(quest_id) else {
            continue;
        };
        let Some(scene) = ctx.scene.as_deref_mut() else {
            return;
        };
        for node in nodes.iter() {
            if node.data.get("SaveConfig").is_some_and(Value::is_object)
                && save_block::has_entered_descendant(
                    &nodes,
                    node.id,
                    &active_nodes,
                    &finished_nodes,
                )
            {
                scene.mark_save_node_entered_for_bt(BtType::BtTypeQuest, quest_id, node.id);
            }
        }
    }
}

fn reenter_save_blocks_after_login<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<()> {
    ctx.quest_comp.login_restore.clear_pos_rollback();
    seed_preserved_quest_save_nodes(ctx);
    if ctx.quest_comp.login_restore.reenter_quests.is_empty() {
        if ctx.quest_comp.login_restore.reenter_level_play_blocks.is_empty()
            && let Some(scene) = ctx.scene.as_deref_mut()
        {
            scene.login_prepositioned_pos = None;
        }
        return Ok(());
    }
    if let Some(progress) = ctx.progress_comp.as_deref_mut() {
        let mut stale_cleaned = progress.info.retain_claims(|c| {
            !(c.starts_with("ent_self_ev:")
                && (c.ends_with(":LevelQteSuccess") || c.ends_with(":LevelQteFailure")))
        });
        for kv in &mut progress.info.dynamic.ints {
            if kv.key.starts_with("ent_self_ev:")
                && (kv.key.ends_with(":LevelQteSuccess") || kv.key.ends_with(":LevelQteFailure"))
                && kv.val != 0
            {
                kv.val = 0;
                stale_cleaned = true;
            }
        }
        if stale_cleaned {
            ctx.save_progress_dirty()?;
        }
    }
    let pending = std::mem::take(&mut ctx.quest_comp.login_restore.reenter_quests);
    for quest_id in pending {
        let Some((active_nodes,)) = ctx
            .quest_comp
            .info
            .find_active_quest(quest_id)
            .map(|aq| (aq.active_nodes.clone(),))
        else {
            continue;
        };
        if let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(quest_id) {
            let paused_nodes = ctx
                .scene
                .as_deref()
                .map(|s| s.paused_action_node_ids_for_bt(BtType::BtTypeQuest, quest_id))
                .unwrap_or_default();
            if is_off_map_background_quest(ctx, quest_id, &nodes, &active_nodes, &paused_nodes) {
                continue;
            }
        }
        tracing::info!(
            target: "quest_engine",
            "login restore: entering save block of quest {quest_id} again"
        );
        tree::advance_quest_tree(ctx, quest_id, true)?;
    }
    tree::finalize_progression(ctx)?;
    if ctx.quest_comp.login_restore.reenter_level_play_blocks.is_empty()
        && let Some(scene) = ctx.scene.as_deref_mut()
    {
        scene.login_prepositioned_pos = None;
    }
    Ok(())
}

fn collect_entity_ids_from_action_val(act: &Value, out: &mut Vec<i64>) {
    let Some(obj) = act.as_object() else {
        return;
    };
    let Some(params) = obj.get("Params").and_then(Value::as_object) else {
        return;
    };
    for key in ["EntityId", "TargetEntityId"] {
        if let Some(eid) = params.get(key).and_then(Value::as_i64).filter(|&v| v > 0) {
            out.push(eid);
        }
    }
    if let Some(Value::Array(arr)) = params.get("EntityIds") {
        for v in arr {
            if let Some(eid) = v.as_i64().filter(|&x| x > 0) {
                out.push(eid);
            }
        }
    }
    if let Some(hc) = params.get("HideConfig").and_then(Value::as_object) {
        for key in ["HideRangeEntities", "AppendEntities"] {
            if let Some(Value::Array(arr)) = hc.get(key) {
                for v in arr {
                    if let Some(eid) = v.as_i64().filter(|&x| x > 0) {
                        out.push(eid);
                    }
                }
            }
        }
    }
}

fn collect_entity_ids_from_flow_state(
    assets: &sonoro_gamesv_data::Assets,
    flow_obj: &Map<String, Value>,
    out: &mut Vec<i64>,
) {
    let flow_name = json_str(flow_obj.get("FlowListName")).unwrap_or("");
    let flow_id = json_int(flow_obj.get("FlowId")).unwrap_or(0);
    let state_id = json_int(flow_obj.get("StateId")).unwrap_or(0);
    if flow_name.is_empty() || flow_id <= 0 || state_id <= 0 {
        return;
    }
    let Ok(Some(state_val)) = assets.flow_states.get_flow_state(flow_name, flow_id, state_id) else {
        return;
    };
    if let Some(Value::Array(acts)) = state_val.get("Actions") {
        for act in acts {
            let name = act
                .as_object()
                .and_then(|o| json_str(o.get("Name")))
                .unwrap_or("");
            if matches!(
                name,
                "AwakeEntity"
                    | "DestroyEntity"
                    | "HideByRangeInFlow"
                    | "ChangeEntityState"
                    | "SetEntityVisible"
            ) {
                collect_entity_ids_from_action_val(act, out);
            }
        }
    }
}

pub(super) fn play_flow_node_matches_current_scene<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    quest_id: i32,
    nodes_opt: Option<&[NodeEntry]>,
    node: &NodeEntry,
    flow_obj: &Map<String, Value>,
) -> bool {
    let cur_inst = ctx.scene.as_deref().map_or(8, |s| s.instance_id);
    let cur_is_dungeon = cur_inst != 8
        && ctx
            .assets
            .tables
            .instance_dungeon
            .get_data_by_id(&cur_inst)
            .is_some_and(|d| d.InstType != 1);
    if !cur_is_dungeon {
        return true;
    }

    let owned_nodes;
    let nodes: &[NodeEntry] = match nodes_opt {
        Some(n) => n,
        None => {
            let Ok(fetched) = ctx.assets.quest_nodes.get_owner_nodes(quest_id) else {
                return false;
            };
            owned_nodes = fetched;
            &owned_nodes
        }
    };

    let mut ancestor_dungeon_id = node
        .data
        .get("DungeonId")
        .and_then(Value::as_i64)
        .and_then(|v| i32::try_from(v).ok())
        .filter(|&d| d > 0);
    if ancestor_dungeon_id.is_none() {
        let mut parent_id = node.parent_id;
        for _ in 0..32 {
            if parent_id <= 0 {
                break;
            }
            let Some(pnode) = nodes.iter().find(|n| n.id == parent_id) else {
                break;
            };
            if let Some(did) = pnode
                .data
                .get("DungeonId")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok())
                .filter(|&d| d > 0)
            {
                ancestor_dungeon_id = Some(did);
                break;
            }
            parent_id = pnode.parent_id;
        }
    }
    let expected_dungeon_id = ancestor_dungeon_id
        .or_else(|| {
            ctx.assets
                .tables
                .quest_data
                .get_data_by_id(&quest_id)
                .map(|q| q.Data.DungeonId)
                .filter(|&d| d > 0)
        })
        .unwrap_or(8);

    let mut eids = Vec::new();
    for key in ["EnterActions", "FinishActions"] {
        if let Some(Value::Array(arr)) = node.data.get(key) {
            for act in arr {
                collect_entity_ids_from_action_val(act, &mut eids);
            }
        }
    }
    if let Some(tt) = node.data.get("TrackTarget").and_then(|t| t.get("TrackType")) {
        if let Some(eid) = tt.get("EntityId").and_then(Value::as_i64).filter(|&v| v > 0) {
            eids.push(eid);
        }
        if let Some(Value::Array(arr)) = tt.get("EntityIds") {
            for v in arr {
                if let Some(eid) = v.as_i64().filter(|&x| x > 0) {
                    eids.push(eid);
                }
            }
        }
    }
    collect_entity_ids_from_flow_state(ctx.assets, flow_obj, &mut eids);

    let mut any_in_cur = false;
    let mut any_in_other = false;
    for eid in eids {
        if ctx.assets.find_level_entity(cur_inst, eid).is_some() {
            any_in_cur = true;
        } else if ctx.assets.find_level_entity(8, eid).is_some()
            || (expected_dungeon_id != cur_inst
                && ctx
                    .assets
                    .find_level_entity(expected_dungeon_id, eid)
                    .is_some())
        {
            any_in_other = true;
        }
    }
    if any_in_other && !any_in_cur {
        return false;
    }
    if expected_dungeon_id != cur_inst && !any_in_cur {
        return false;
    }
    true
}

pub(super) fn should_auto_start_play_flow_for_quest<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    quest_id: i32,
) -> bool {
    if quest_id <= 0 {
        return false;
    }
    if quest_id == PROLOGUE_QUEST_ID
        || quest_id == ctx.quest_comp.info.tracked_quest_id
        || (ctx.quest_comp.info.focus_quest_id > 0
            && quest_id == ctx.quest_comp.info.focus_quest_id)
    {
        return true;
    }
    ctx.scene.as_deref().is_some_and(|s| {
        s.last_ended_flow_quest_id == quest_id
            || (s.instance_id != 8
                && ctx
                    .assets
                    .tables
                    .quest_data
                    .get_data_by_id(&quest_id)
                    .is_some_and(|q| q.Data.DungeonId == s.instance_id))
    })
}

pub fn sync_on_login<S: PushSink + ?Sized>(ctx: &mut QuestContext<'_, S>) -> io::Result<()> {
    {
        // Suppress incremental node/action/flow pushes until QuestListNotify and
        // BehaviorTreeInfoNotify have registered the trees on the client.
        let mut noop = crate::sink::NoopSink;
        let mut pre_ctx = ctx.with_sink(&mut noop);
        let pre_discard_active: std::collections::HashMap<i32, (Vec<i32>, Vec<i32>)> = pre_ctx
            .quest_comp
            .info
            .active_quests
            .iter()
            .filter(|aq| !aq.active_nodes.is_empty())
            .map(|aq| {
                (
                    aq.quest_id,
                    (aq.active_nodes.clone(), aq.finished_nodes.clone()),
                )
            })
            .collect();
        discard_save_block_progress_on_login(&mut pre_ctx)?;
        let _ = heal_wiped_active_quest_progress(&mut pre_ctx)?;
        pre_ctx.quest_comp.info.unlock_system(10035);
        if !pre_ctx.quest_comp.info.has_finished_quest(PROLOGUE_QUEST_ID)
            && !pre_ctx.quest_comp.info.has_active_quest(PROLOGUE_QUEST_ID)
        {
            tree::activate_quest(&mut pre_ctx, PROLOGUE_QUEST_ID, false)?;
        }

        let _ = tree::refresh_daily_quests(&mut pre_ctx, false)?;
        let _ = tree::refresh_available_quests(&mut pre_ctx, false)?;
        let _ = tree::recheck_pending_conditions(&mut pre_ctx)?;
        let _ = tree::step_pending_control_nodes(&mut pre_ctx)?;
        let _ = reconcile_account_state(&mut pre_ctx, false)?;
        let _ = reconcile_active_quest_skipped_datalayers(&mut pre_ctx, &pre_discard_active)?;
        let _ = cleanup_orphaned_quest_environment(&mut pre_ctx, false)?;
        let leaked_shown = crate::helpers::level_play::sanitize_leaked_lp_shown_entities(
            pre_ctx.assets,
            pre_ctx.quest_comp,
            pre_ctx.progress_comp.as_deref(),
            None,
        );
        if !leaked_shown.is_empty() {
            let _ = pre_ctx.save_quest_dirty();
        }

        triggers::ensure_tracked_focus_valid(&mut pre_ctx);
        if let Some(scene) = pre_ctx.scene.as_deref_mut() {
            scene.current_quest_id = pre_ctx.quest_comp.info.tracked_quest_id;
        }
        triggers::sync_scene_current_node(&mut pre_ctx);
    }

    triggers::push_quest_state_notifies_with_enter(ctx, false, true)?;
    let client_loaded = ctx
        .scene
        .as_deref()
        .is_some_and(|s| s.scene_loading_finished);
    if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx) {
        if client_loaded {
            crate::helpers::level_play::sync_on_login(&mut lp_ctx)?;
        } else {
            crate::helpers::level_play::push_login_level_plays_before_load(&mut lp_ctx)?;
        }
    }
    if client_loaded {
        tree::ensure_active_quest_timers_scheduled(ctx)?;
    }
    let _ = quest_actions::sync_world_state_on_join(ctx);
    ensure_active_quest_targets_spawned(ctx);
    sync_active_quest_battle_tag_actions(ctx)?;
    tree::reconcile_do_interact_doorway_visibility(ctx)?;
    let _ = heal_active_quest_missing_child_rewards(ctx)?;
    let _ = sync_active_quest_explore_special_items(ctx)?;
    if let Some(scene) = ctx.scene.as_deref_mut() {
        scene.login_world_synced = true;
        scene.synced_world_instance_id = Some(scene.instance_id);
    }
    ctx.save_quest_dirty()?;
    Ok(())
}

pub fn resync_on_reconnect<S: PushSink + ?Sized>(ctx: &mut QuestContext<'_, S>) -> io::Result<()> {
    triggers::ensure_tracked_focus_valid(ctx);
    if let Some(scene) = ctx.scene.as_deref_mut() {
        scene.current_quest_id = ctx.quest_comp.info.tracked_quest_id;
    }
    triggers::sync_scene_current_node(ctx);

    let client_loaded = ctx
        .scene
        .as_deref()
        .is_some_and(|s| s.scene_loading_finished);
    if client_loaded {
        let missing_active: Vec<i32> = ctx
            .quest_comp
            .info
            .active_quests
            .iter()
            .filter(|aq| aq.active_nodes.is_empty())
            .map(|aq| aq.quest_id)
            .filter(|qid| {
                !ctx.quest_comp.login_restore.reenter_quests.contains(qid)
                    && ctx
                        .assets
                        .quest_nodes
                        .get_owner_nodes(*qid)
                        .is_ok_and(|ns| !ns.is_empty())
            })
            .collect();
        ctx.quest_comp
            .login_restore
            .reenter_quests
            .extend(missing_active);
        if let Some(scene) = ctx.scene.as_deref_mut() {
            scene.lp_post_load_sync_pending = true;
        }
        reenter_save_blocks_after_login(ctx)?;
        ensure_active_quest_targets_spawned(ctx);
    }
    let aq_snap: Vec<(i32, Vec<i32>)> = ctx
        .quest_comp
        .info
        .active_quests
        .iter()
        .map(|aq| (aq.quest_id, aq.active_nodes.clone()))
        .collect();
    if let Some(scene) = ctx.scene.as_deref_mut() {
        for (quest_id, active_nodes) in aq_snap {
            let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(quest_id) else {
                continue;
            };
            for nid in active_nodes {
                let Some(node) = triggers::find_node_by_id(&nodes, nid) else {
                    continue;
                };
                triggers::push_do_interact_options_for_node(
                    scene,
                    ctx.sink,
                    quest_id,
                    node,
                    None,
                )?;
            }
        }
    }
    if client_loaded && let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx) {
        crate::helpers::level_play::sync_on_login(&mut lp_ctx)?;
    }
    if client_loaded {
        let low_mem_qids: Vec<i32> = ctx
            .quest_comp
            .info
            .active_quests
            .iter()
            .filter_map(|aq| {
                let qid = aq.quest_id;
                let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(qid) else {
                    return None;
                };
                let has_pending_low_mem = aq.active_nodes.iter().any(|&nid| {
                    triggers::find_node_by_id(&nodes, nid)
                        .is_some_and(tree::is_low_memory_scene_switch_node)
                });
                (has_pending_low_mem
                    && !is_off_map_background_quest(ctx, qid, &nodes, &aq.active_nodes, &[]))
                .then_some(qid)
            })
            .collect();
        for qid in low_mem_qids {
            tree::advance_quest_tree(ctx, qid, true)?;
        }
    }
    ctx.sink.push(
        TraceQuestNotify::MSG_ID,
        &TraceQuestNotify {
            QuestId: ctx.quest_comp.info.tracked_quest_id,
        },
    );
    if ctx.quest_comp.info.focus_quest_id > 0 {
        ctx.sink.push(
            FocusQuestSetNotify::MSG_ID,
            &FocusQuestSetNotify {
                FocusQuestId: ctx.quest_comp.info.focus_quest_id,
                Reason: Some(QuestFocusReason::Inherit),
            },
        );
    }
    Ok(())
}

pub fn on_scene_join_ready<S: PushSink + ?Sized>(ctx: &mut QuestContext<'_, S>) -> io::Result<()> {
    seed_preserved_quest_save_nodes(ctx);
    triggers::push_ready_quest_list(ctx);
    ensure_active_quest_targets_spawned(ctx);
    let prologue_active = ctx
        .quest_comp
        .info
        .find_active_quest(PROLOGUE_QUEST_ID)
        .is_some_and(|aq| aq.is_node_active(19));
    if let Some(scene) = ctx.scene.as_deref_mut() {
        if prologue_active && !scene.prologue_flow_started {
            scene.set_deferred_join_flow(1, prologue_quest::PROLOGUE_FLOW_NAME, 1, 1);
        } else {
            scene.clear_deferred_join_flow();
        }
    }
    Ok(())
}

fn sync_morale_on_scene_load<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<()> {
    let active_play = ctx
        .progress_comp
        .as_deref()
        .map_or(0, |pc| pc.info.get_key_int("morale:active_play"));
    let play_1_on = ctx
        .progress_comp
        .as_deref()
        .map_or(0, |pc| pc.info.get_key_int("morale:play:1"));
    let resolved_id = if active_play > 0 && active_play <= i64::from(i32::MAX) {
        active_play as i32
    } else {
        1
    };
    let cfg = crate::helpers::morale::resolve_play_config(Some(ctx.assets), resolved_id);
    let keep_exp = ctx.inventory_comp.info.normal_item_count(cfg.keep_item_id);
    let temp_exp = ctx.inventory_comp.info.normal_item_count(cfg.temp_item_id);
    if active_play <= 0 && play_1_on <= 0 && keep_exp <= 0 && temp_exp <= 0 {
        return Ok(());
    }
    let _ = crate::helpers::morale::sync_from_inventory(
        Some(ctx.sink),
        ctx.fs,
        ctx.dirty_saves.as_deref_mut(),
        ctx.assets,
        ctx.basic_comp,
        ctx.inventory_comp,
        ctx.progress_comp.as_deref_mut(),
        Some(cfg.play_id),
        None,
        true,
    )?;
    Ok(())
}

pub fn on_scene_trace<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    trace_id: i64,
) -> io::Result<()> {
    if trace_id > 0
        && let Ok(id32) = i32::try_from(trace_id)
    {
        if ctx.quest_comp.info.has_active_quest(id32) {
            ctx.quest_comp.info.tracked_quest_id = id32;
            ctx.save_quest_dirty()?;
        } else {
            quest_actions::ensure_quest_entity_spawned(ctx, id32);
        }
    }
    resync_on_reconnect(ctx)
}

/// Applies `SaveConfig.EnableRollbackWhileSwitchOnlineMode` when transitioning between Solo and Co-op.
pub fn on_switch_online_mode<S: PushSink + ?Sized>(ctx: &mut QuestContext<'_, S>) -> io::Result<()> {
    let quest_ids = triggers::snapshot_active_quest_ids(ctx);
    for quest_id in quest_ids {
        let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(quest_id) else {
            continue;
        };
        let Some((active_nodes, finished_nodes)) = ctx
            .quest_comp
            .info
            .find_active_quest(quest_id)
            .map(|aq| (aq.active_nodes.clone(), aq.finished_nodes.clone()))
        else {
            continue;
        };
        let paused_nodes = ctx
            .scene
            .as_deref()
            .map(|s| s.paused_action_node_ids_for_bt(BtType::BtTypeQuest, quest_id))
            .unwrap_or_default();
        let discard = save_block::plan_switch_online_mode_discard(
            &nodes,
            &active_nodes,
            &finished_nodes,
            &paused_nodes,
        );
        if !discard.is_empty() {
            tree::rollback_quest_to_node(
                ctx,
                quest_id,
                0,
                sonoro_proto::enums::FailReason::DefaultFail,
                false,
            )?;
        }
    }
    let entered_lps = ctx.quest_comp.info.progress.entered_level_plays.clone();
    for lp_id in entered_lps {
        let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id) else {
            continue;
        };
        let mut active_nodes = Vec::new();
        let mut finished_nodes = Vec::new();
        for node in nodes.iter() {
            if crate::helpers::level_play::is_lp_node_active_pub(
                ctx.progress_comp.as_deref(),
                lp_id,
                node.id,
            ) {
                active_nodes.push(node.id);
            }
            if crate::helpers::level_play::is_lp_node_marked_pub(
                ctx.progress_comp.as_deref(),
                lp_id,
                node.id,
            ) {
                finished_nodes.push(node.id);
            }
        }
        let paused_nodes = ctx
            .scene
            .as_deref()
            .map(|s| s.paused_action_node_ids_for_bt(BtType::BtTypeLevelPlay, lp_id))
            .unwrap_or_default();
        let discard = save_block::plan_switch_online_mode_discard(
            &nodes,
            &active_nodes,
            &finished_nodes,
            &paused_nodes,
        );
        if !discard.is_empty()
            && let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx)
        {
            crate::helpers::level_play::on_bt_rollback_with_select(
                &mut lp_ctx,
                lp_id,
                0,
                sonoro_proto::enums::FailReason::DefaultFail,
                2,
            )?;
        }
    }
    tree::finalize_progression(ctx)?;
    Ok(())
}

pub fn on_scene_loading_finish<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<()> {
    if ctx.scene.is_none() {
        return Ok(());
    }
    reenter_save_blocks_after_login(ctx)?;
    let needs_lp_sync = ctx
        .scene
        .as_deref_mut()
        .is_some_and(|s| std::mem::take(&mut s.lp_post_load_sync_pending))
        || !ctx
            .quest_comp
            .login_restore
            .reenter_level_play_blocks
            .is_empty();
    if needs_lp_sync
        && let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx)
    {
        crate::helpers::level_play::sync_on_login(&mut lp_ctx)?;
    }
    let _ = tree::recheck_pending_conditions(ctx)?;
    let ready_advance_qids: Vec<i32> = ctx
        .quest_comp
        .info
        .active_quests
        .iter()
        .filter_map(|aq| {
            let qid = aq.quest_id;
            if is_login_reentry_pending(ctx, qid) {
                return None;
            }
            let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(qid) else {
                return aq.active_nodes.is_empty().then_some(qid);
            };
            let has_pending_low_mem = aq.active_nodes.iter().any(|&nid| {
                triggers::find_node_by_id(&nodes, nid)
                    .is_some_and(tree::is_low_memory_scene_switch_node)
            });
            if !aq.active_nodes.is_empty() && !has_pending_low_mem {
                return None;
            }
            if is_off_map_background_quest(ctx, qid, &nodes, &aq.active_nodes, &[]) {
                return None;
            }
            let busy = ctx.scene.as_deref().is_some_and(|s| {
                s.has_any_action_node_progress_for_bt(BtType::BtTypeQuest, qid)
                    || (s.active_flow_inc_id != 0
                        && s.active_flow_bt_type == BtType::BtTypeQuest
                        && s.active_flow_quest_id == qid)
                    || s.pending_flows
                        .iter()
                        .any(|pf| pf.bt_type == BtType::BtTypeQuest && pf.quest_id == qid)
            });
            (!busy).then_some(qid)
        })
        .collect();
    for qid in ready_advance_qids {
        tree::advance_quest_tree(ctx, qid, true)?;
    }
    ensure_active_quest_targets_spawned(ctx);
    sync_active_quest_battle_tag_actions(ctx)?;
    triggers::sync_active_dynamic_interact_options(ctx)?;
    tree::ensure_active_quest_timers_scheduled(ctx)?;
    triggers::ensure_tracked_focus_valid(ctx);
    triggers::sync_scene_current_node(ctx);
    if let Some(pos) = ctx
        .scene
        .as_deref()
        .and_then(|s| s.instance.players.first().map(|p| p.location))
    {
        triggers::evaluate_preload_range_triggers(ctx, pos)?;
    }
    ctx.sink.push(
        TraceQuestNotify::MSG_ID,
        &TraceQuestNotify {
            QuestId: ctx.quest_comp.info.tracked_quest_id,
        },
    );
    if ctx.quest_comp.info.focus_quest_id > 0 {
        ctx.sink.push(
            FocusQuestSetNotify::MSG_ID,
            &FocusQuestSetNotify {
                FocusQuestId: ctx.quest_comp.info.focus_quest_id,
                Reason: Some(QuestFocusReason::Inherit),
            },
        );
    }
    sync_morale_on_scene_load(ctx)?;

    let prologue_active = ctx
        .quest_comp
        .info
        .find_active_quest(PROLOGUE_QUEST_ID)
        .is_some_and(|aq| aq.is_node_active(19));
    let run_prologue_flow = ctx.scene.as_deref_mut().is_some_and(|scene| {
        let should = scene.deferred_join_flow.is_some()
            || (prologue_active && !scene.prologue_flow_started);
        scene.clear_deferred_join_flow();
        should
    });
    if run_prologue_flow
        && let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(PROLOGUE_QUEST_ID)
        && let Some(node) = triggers::find_node_by_id(&nodes, 19).cloned()
        && let Some(cond) = triggers::get_child_condition(&node.data)
        && let Some(Value::Object(flow_val)) = cond.get("Flow")
    {
        if let Some(scene) = ctx.scene.as_deref_mut() {
            scene.prologue_flow_started = true;
        }
        triggers::start_flow_from_obj(ctx, PROLOGUE_QUEST_ID, 19, flow_val)?;
    }

    if ctx
        .scene
        .as_deref()
        .is_some_and(|scene| scene.active_flow_inc_id != 0)
    {
        return Ok(());
    }

    let _ = events::try_start_priority_pending_play_flows(ctx)?;
    Ok(())
}

pub fn on_flow_action<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    flow_inc_id: i64,
    action_id: i32,
) -> io::Result<()> {
    if action_id <= 0 {
        return Ok(());
    }
    let Some((flow_list_name, flow_id, state_id, quest_id, node_id, bt_type, is_active, prev_state_id, saved_owner)) =
        ctx.scene.as_deref_mut().and_then(|scene| {
            if scene.active_flow_inc_id == 0
                || (flow_inc_id != 0 && scene.active_flow_inc_id != flow_inc_id)
            {
                let af = scene.find_async_flow(flow_inc_id)?;
                Some((
                    af.flow_list_name.clone(),
                    af.flow_id,
                    af.state_id,
                    af.quest_id,
                    af.node_id,
                    af.bt_type,
                    false,
                    scene.active_flow_state_id,
                    scene.active_flow_owner_entity_id,
                ))
            } else if scene.active_flow_list_name.is_empty() {
                None
            } else {
                Some((
                    scene.active_flow_list_name.clone(),
                    scene.active_flow_id,
                    scene.active_flow_state_id,
                    scene.active_flow_quest_id,
                    scene.active_flow_node_id,
                    scene.active_flow_bt_type,
                    true,
                    scene.active_flow_state_id,
                    scene.active_flow_owner_entity_id,
                ))
            }
        })
    else {
        return Ok(());
    };

    let Ok(Some(state_val)) = ctx
        .assets
        .flow_states
        .get_flow_state(&flow_list_name, flow_id, state_id)
    else {
        return Ok(());
    };
    let Some(action_val) =
        sonoro_gamesv_data::lazy_flow_store::find_action_by_id(&state_val, action_id).cloned()
    else {
        return Ok(());
    };
    if let Some(scene) = ctx.scene.as_deref_mut() {
        if is_active {
            scene.mark_flow_action_executed(action_id);
        } else {
            scene.mark_async_flow_action_executed(flow_inc_id, action_id);
        }
    }
    let mut cbs = action_callbacks();
    cbs.bt_type = bt_type;
    cbs.is_flow_action = true;
    cbs.flow_action_ctx = Some((flow_list_name.clone(), flow_id, state_id));
    quest_actions::execute_action_list(ctx, &mut cbs, quest_id, node_id, &[action_val])?;
    if is_active
        && saved_owner != 0
        && let Some(scene) = ctx.scene.as_deref_mut()
        && scene.active_flow_state_id != prev_state_id
        && scene.active_flow_owner_entity_id == 0
    {
        scene.active_flow_owner_entity_id = saved_owner;
    }
    Ok(())
}

pub fn interrupt_active_flow_for_quest<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
) -> Option<i64> {
    interrupt_active_flow_for_bt(ctx, BtType::BtTypeQuest, quest_id)
}

pub fn interrupt_active_flow_for_bt<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    bt_type: BtType,
    owner_id: i32,
) -> Option<i64> {
    let (ended_inc, flow_name, flow_id, state_id, clear_black_screen) = {
        let Some(scene) = ctx.scene.as_deref() else {
            return None;
        };
        if scene.active_flow_inc_id == 0
            || scene.active_flow_bt_type != bt_type
            || scene.active_flow_quest_id != owner_id
        {
            return None;
        }
        let ended_inc = scene.active_flow_inc_id;
        let flow_name = scene.active_flow_list_name.clone();
        let flow_id = scene.active_flow_id;
        let state_id = scene.active_flow_state_id;
        let clear_black_screen = scene.client_black_screen_open
            && !scene.client_black_screen_keep_after_tree_rollback;
        (ended_inc, flow_name, flow_id, state_id, clear_black_screen)
    };
    quest_actions::cleanup_unawakened_flow_deferred_entities(ctx);
    if let Some(scene) = ctx.scene.as_deref_mut() {
        scene.clear_active_flow();
        if clear_black_screen {
            scene.clear_client_black_screen_flags();
            scene.record_fade_out_pushed();
        }
        scene.prologue_flow_started = false;
    }
    triggers::restore_plot_main_role(ctx);
    ctx.sink.push(
        FlowEndNotify::MSG_ID,
        &FlowEndNotify {
            FlowIncId: ended_inc,
            Async: false,
            IsFinished: false,
        },
    );
    if clear_black_screen {
        ctx.sink.push(
            FlowServerSkipNotify::MSG_ID,
            &FlowServerSkipNotify {
                FlowListName: flow_name.into_bytes(),
                FlowId: flow_id,
                StateId: state_id,
                FadeOutScreen: true,
            },
        );
    }
    Some(ended_inc)
}

pub fn interrupt_all_flows_for_bt<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    bt_type: BtType,
    owner_id: i32,
) -> Vec<i64> {
    let mut flow_ids = Vec::new();
    if let Some(ended_inc) = interrupt_active_flow_for_bt(ctx, bt_type, owner_id) {
        flow_ids.push(ended_inc);
    }
    let async_incs: Vec<i64> = ctx
        .scene
        .as_deref_mut()
        .map(|scene| {
            let mut drained = Vec::new();
            let mut keep = Vec::with_capacity(scene.async_flows.len());
            for af in scene.async_flows.drain(..) {
                if af.bt_type == bt_type && af.quest_id == owner_id {
                    drained.push(af.inc_id);
                } else {
                    keep.push(af);
                }
            }
            scene.async_flows = keep;
            drained
        })
        .unwrap_or_default();
    if !async_incs.is_empty() {
        quest_actions::cleanup_unawakened_flow_deferred_entities(ctx);
        triggers::restore_plot_main_role(ctx);
        for inc_id in async_incs {
            ctx.sink.push(
                FlowEndNotify::MSG_ID,
                &FlowEndNotify {
                    FlowIncId: inc_id,
                    Async: true,
                    IsFinished: false,
                },
            );
            flow_ids.push(inc_id);
        }
    }
    flow_ids
}

pub fn collect_ready_kill_or_wave_targets<F>(
    assets: &sonoro_gamesv_data::Assets,
    map_id: i32,
    cond: &serde_json::Map<String, Value>,
    extra_creator_ids: &[i32],
    is_killed: F,
) -> Vec<i32>
where
    F: Fn(i32) -> bool,
{
    let mut out = Vec::new();
    if let Some(eid) = json_int(cond.get("EntityId"))
        && eid > 0
        && !is_killed(eid)
    {
        push_unique_target(&mut out, eid);
    }
    for field in ["TargetsToAwake", "ExistTargets"] {
        if let Some(Value::Array(arr)) = cond.get(field) {
            for v in arr {
                if let Some(eid) = json_int(Some(v))
                    && eid > 0
                    && !is_killed(eid)
                {
                    push_unique_target(&mut out, eid);
                }
            }
        }
    }
    let mut explicit_creator_ids = Vec::new();
    if let Some(Value::Array(arr)) = cond.get("MonsterCreatorEntityIds") {
        for v in arr {
            if let Some(mc_id) = json_int(Some(v))
                && mc_id > 0
                && !explicit_creator_ids.contains(&mc_id)
            {
                explicit_creator_ids.push(mc_id);
            }
        }
    }
    for mc_id in explicit_creator_ids {
        let ready = ready_wave_targets_for_creator(assets, map_id, mc_id, &is_killed);
        if !ready.is_empty() {
            for tid in ready {
                push_unique_target(&mut out, tid);
            }
        } else if !assets.has_spawn_monster_component(map_id, i64::from(mc_id))
            && !is_killed(mc_id)
        {
            push_unique_target(&mut out, mc_id);
        }
    }
    for &mc_id in extra_creator_ids {
        if mc_id > 0 && assets.has_spawn_monster_component(map_id, i64::from(mc_id)) {
            for tid in ready_wave_targets_for_creator(assets, map_id, mc_id, &is_killed) {
                push_unique_target(&mut out, tid);
            }
        }
    }
    out
}

pub fn collect_active_quest_targets_in_map(
    assets: &sonoro_gamesv_data::Assets,
    quest_comp: &PlayerQuestComponent,
    map_id: i32,
    targets: &mut HashSet<i32>,
) {
    for aq in &quest_comp.info.active_quests {
        let Ok(nodes) = assets.quest_nodes.get_owner_nodes(aq.quest_id) else {
            continue;
        };
        for &nid in &aq.active_nodes {
            let Some(node) = triggers::find_node_by_id(&nodes, nid) else {
                continue;
            };
            let cond = triggers::get_child_condition(&node.data);
            let is_kill_node = cond
                .and_then(|c| json_str(c.get("Type")))
                .is_some_and(|t| matches!(t, "Kill" | "KillMonster" | "MonsterCreator"));
            for eid in extract_node_target_entity_ids(node) {
                if is_kill_node && aq.has_killed_entity(eid) {
                    continue;
                }
                targets.insert(eid);
            }
            if is_kill_node && let Some(cond_map) = cond {
                for tid in collect_ready_kill_or_wave_targets(assets, map_id, cond_map, &[], |id| {
                    aq.has_killed_entity(id)
                }) {
                    targets.insert(tid);
                }
            }
        }
    }
}

pub fn collect_active_quest_target_ids<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
) -> HashSet<i32> {
    let mut targets = HashSet::new();
    let map_id = ctx.scene.as_deref().map_or(8, |s| s.instance_id);
    collect_active_quest_targets_in_map(ctx.assets, ctx.quest_comp, map_id, &mut targets);
    targets
}

pub fn should_hide_world_entity(
    info: &QuestInfo,
    active_targets: &HashSet<i32>,
    config_id: i32,
) -> bool {
    if config_id <= 0 {
        return false;
    }
    if info.world.shown_entities.contains(&config_id) {
        return false;
    }
    if info.world.hidden_entities.contains(&config_id) {
        return true;
    }
    if active_targets.contains(&config_id) {
        return false;
    }
    info.world
        .hidden_groups
        .iter()
        .any(|grp| grp.entity_ids.contains(&config_id))
}

pub fn should_hide_world_entity_in_map(
    assets: &sonoro_gamesv_data::Assets,
    map_id: i32,
    info: &QuestInfo,
    active_targets: &HashSet<i32>,
    config_id: i32,
) -> bool {
    if config_id <= 0 {
        return false;
    }
    let multi_map = quest_actions::is_multi_map_entity(assets, i64::from(config_id));
    if info.is_entity_shown_in_map(map_id, config_id, multi_map) {
        return false;
    }
    if info.is_entity_hidden_in_map(map_id, config_id, multi_map) {
        return true;
    }
    if active_targets.contains(&config_id) {
        return false;
    }
    info.world
        .hidden_groups
        .iter()
        .any(|grp| grp.entity_ids.contains(&config_id))
}

pub fn sync_active_quest_battle_tag_actions<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<()> {
    if ctx.scene.is_none() {
        return Ok(());
    }
    let aq_snap: Vec<(i32, Vec<i32>)> = ctx
        .quest_comp
        .info
        .active_quests
        .iter()
        .map(|aq| (aq.quest_id, aq.active_nodes.clone()))
        .collect();
    for (quest_id, active_nodes) in aq_snap {
        if active_nodes.is_empty() {
            continue;
        }
        let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(quest_id) else {
            continue;
        };
        let paused_nodes = ctx
            .scene
            .as_deref()
            .map(|s| s.paused_action_node_ids_for_bt(BtType::BtTypeQuest, quest_id))
            .unwrap_or_default();
        if is_off_map_background_quest(ctx, quest_id, &nodes, &active_nodes, &paused_nodes) {
            continue;
        }
        for nid in active_nodes {
            let Some(node) = triggers::find_node_by_id(&nodes, nid) else {
                continue;
            };
            if let Some(ea) = node.data.get("EnterActions").and_then(Value::as_array) {
                let _ = quest_actions::replay_battle_tag_actions_idempotent(ctx, ea)?;
            }
            if node.node_type == "Action"
                && let Some(acts) = node.data.get("Actions").and_then(Value::as_array)
            {
                let _ = quest_actions::replay_battle_tag_actions_idempotent(ctx, acts)?;
            }
        }
    }
    Ok(())
}

pub const UPCOMING_FADE_OUT_MAX_HOLD_MS: i64 = 15_000;

fn action_is_fade_out_screen(act: &Value) -> bool {
    let Some(obj) = act.as_object() else {
        return false;
    };
    if obj.get("Disabled").and_then(Value::as_bool) == Some(true) {
        return false;
    }
    json_str(obj.get("Name")) == Some("FadeOutScreen")
}

fn actions_slice_has_fade_out(acts: &[Value], start_idx: usize) -> bool {
    acts.get(start_idx..)
        .is_some_and(|slice| slice.iter().any(action_is_fade_out_screen))
}

fn action_blocks_fade_lookahead(act: &Value) -> bool {
    let Some(obj) = act.as_object() else {
        return false;
    };
    if obj.get("Disabled").and_then(Value::as_bool) == Some(true) {
        return false;
    }
    matches!(json_str(obj.get("Name")), Some("PlayFlow" | "FadeInScreen"))
}

fn subtree_has_upcoming_fade_out(
    nodes: &[NodeEntry],
    root_id: i32,
    start_action_idx: Option<usize>,
    visited: &mut HashSet<i32>,
) -> (bool, bool) {
    if visited.len() >= 64 || !visited.insert(root_id) {
        return (false, false);
    }
    let Some(node) = nodes.iter().find(|n| n.id == root_id) else {
        return (false, true);
    };
    match node.node_type.as_str() {
        "Action" => {
            let Some(acts) = node.data.get("Actions").and_then(Value::as_array) else {
                return (false, true);
            };
            let idx = start_action_idx.unwrap_or(0);
            if actions_slice_has_fade_out(acts, idx) {
                return (true, false);
            }
            let blocked = acts
                .get(idx..)
                .is_some_and(|s| s.iter().any(action_blocks_fade_lookahead));
            (false, !blocked)
        }
        "ChildQuest" => {
            if let Some(acts) = node.data.get("EnterActions").and_then(Value::as_array)
                && start_action_idx.is_none()
                && actions_slice_has_fade_out(acts, 0)
            {
                return (true, false);
            }
            if let Some(acts) = node.data.get("FinishActions").and_then(Value::as_array)
                && actions_slice_has_fade_out(acts, start_action_idx.unwrap_or(0))
            {
                return (true, false);
            }
            let can_chain = triggers::get_child_condition(&node.data)
                .and_then(|c| json_str(c.get("Type")))
                .is_some_and(|t| {
                    matches!(
                        t,
                        "AwakeAndLoadEntity"
                            | "CheckConditionGroup"
                            | "CheckClientConditionGroup"
                            | "CheckCurrentRole"
                            | "CheckEntitesExist"
                            | "Timer"
                            | "CompareVar"
                    )
                });
            (false, can_chain)
        }
        "Sequence" => {
            for child in nodes.iter().filter(|n| n.parent_id == root_id) {
                let (found, cont) = subtree_has_upcoming_fade_out(nodes, child.id, None, visited);
                if found {
                    return (true, false);
                }
                if !cont {
                    return (false, false);
                }
            }
            (false, true)
        }
        _ => (false, false),
    }
}

fn node_chain_has_upcoming_fade_out(
    nodes: &[NodeEntry],
    active_node_id: i32,
    start_action_idx: Option<usize>,
) -> bool {
    let mut visited = HashSet::new();
    let (found, cont) =
        subtree_has_upcoming_fade_out(nodes, active_node_id, start_action_idx, &mut visited);
    if found {
        return true;
    }
    if !cont {
        return false;
    }
    let mut cur_id = active_node_id;
    for _ in 0..32 {
        let Some(cur_node) = nodes.iter().find(|n| n.id == cur_id) else {
            break;
        };
        let parent_id = cur_node.parent_id;
        if parent_id <= 0 {
            break;
        }
        let Some(parent) = nodes.iter().find(|n| n.id == parent_id) else {
            break;
        };
        if parent.node_type == "Sequence" {
            let mut passed_cur = false;
            let mut stopped = false;
            for sib in nodes.iter().filter(|n| n.parent_id == parent_id) {
                if !passed_cur {
                    if sib.id == cur_id {
                        passed_cur = true;
                    }
                    continue;
                }
                let (sib_found, sib_cont) =
                    subtree_has_upcoming_fade_out(nodes, sib.id, None, &mut visited);
                if sib_found {
                    return true;
                }
                if !sib_cont {
                    stopped = true;
                    break;
                }
            }
            if stopped {
                break;
            }
        } else if !matches!(parent.node_type.as_str(), "Parallel" | "ParallelSelect") {
            break;
        }
        cur_id = parent_id;
    }
    false
}

/// Returns `true` when an active Quest or LevelPlay in the current scene is inside an immediate
/// transition sequence that contains a pending `FadeOutScreen` action (e.g., after a `DisableAutoFadeOut` flow).
pub fn has_upcoming_tree_fade_out(
    assets: &sonoro_gamesv_data::Assets,
    quest_comp: &PlayerQuestComponent,
    progress_comp: Option<&crate::component::player::PlayerProgressComponent>,
    scene: &Scene,
) -> bool {
    for &lp_id in &quest_comp.info.progress.entered_level_plays {
        if quest_comp.info.completed_level_plays.contains(&lp_id) {
            continue;
        }
        let Some(lp) = assets.tables.level_play_data.get_data_by_id(&lp_id) else {
            continue;
        };
        if !crate::helpers::level_play::matches_scene_instance_pub(assets, &lp, scene.instance_id) {
            continue;
        }
        let Ok(nodes) = assets.level_play_nodes.get_owner_nodes(lp_id) else {
            continue;
        };
        let paused_ids = scene.paused_action_node_ids_for_bt(BtType::BtTypeLevelPlay, lp_id);
        for node in nodes.iter() {
            let active = crate::helpers::level_play::is_lp_node_active_pub(progress_comp, lp_id, node.id);
            let paused = paused_ids.contains(&node.id);
            if !active && !paused {
                continue;
            }
            let paused_idx = scene.get_action_node_next_idx(BtType::BtTypeLevelPlay, lp_id, node.id);
            if node_chain_has_upcoming_fade_out(&nodes, node.id, paused_idx) {
                return true;
            }
        }
    }
    for aq in &quest_comp.info.active_quests {
        let Ok(nodes) = assets.quest_nodes.get_owner_nodes(aq.quest_id) else {
            continue;
        };
        let paused_ids = scene.paused_action_node_ids_for_bt(BtType::BtTypeQuest, aq.quest_id);
        for &nid in aq.active_nodes.iter().chain(paused_ids.iter()) {
            let paused_idx = scene.get_action_node_next_idx(BtType::BtTypeQuest, aq.quest_id, nid);
            if node_chain_has_upcoming_fade_out(&nodes, nid, paused_idx) {
                return true;
            }
        }
    }
    false
}

/// Returns `true` when an auto-clearable black screen should wait for an upcoming tree `FadeOutScreen`.
pub fn should_defer_auto_black_screen_clear(
    assets: &sonoro_gamesv_data::Assets,
    quest_comp: &PlayerQuestComponent,
    progress_comp: Option<&crate::component::player::PlayerProgressComponent>,
    scene: &Scene,
    now_ms: i64,
) -> bool {
    if !has_upcoming_tree_fade_out(assets, quest_comp, progress_comp, scene) {
        return false;
    }
    scene.client_black_screen_opened_ms == 0
        || now_ms.saturating_sub(scene.client_black_screen_opened_ms) < UPCOMING_FADE_OUT_MAX_HOLD_MS
}

pub fn ensure_active_quest_targets_spawned<S: PushSink + ?Sized>(ctx: &mut QuestContext<'_, S>) {
    let map_id = ctx.scene.as_deref().map_or(0, |s| s.instance_id);
    let awake_and_load_conds: Vec<serde_json::Map<String, Value>> = ctx
        .quest_comp
        .info
        .active_quests
        .iter()
        .filter_map(|aq| {
            let nodes = ctx.assets.quest_nodes.get_owner_nodes(aq.quest_id).ok()?;
            Some(
                aq.active_nodes
                    .iter()
                    .filter_map(|&nid| triggers::find_node_by_id(&nodes, nid))
                    .filter_map(|n| triggers::get_child_condition(&n.data))
                    .filter(|c| json_str(c.get("Type")) == Some("AwakeAndLoadEntity"))
                    .cloned()
                    .collect::<Vec<_>>(),
            )
        })
        .flatten()
        .collect();
    for cond in &awake_and_load_conds {
        let _ = quest_actions::ensure_awake_and_load_targets_awakened(ctx, cond);
    }
    let player_loc = ctx
        .scene
        .as_deref()
        .and_then(|s| s.instance.players.first().map(|p| p.location));
    let targets: Vec<i32> = collect_active_quest_target_ids(ctx).into_iter().collect();
    for cfg_id in targets {
        if map_id == 8
            && let Some(loc) = player_loc
            && let Some(cfg) = ctx.assets.find_level_entity(map_id, i64::from(cfg_id))
            && let Some(pos) = entity_world_pos(&cfg)
        {
            let dx = pos[0] - loc[0];
            let dy = pos[1] - loc[1];
            let dz = pos[2] - loc[2];
            if dx * dx + dy * dy + dz * dz > 28_000.0 * 28_000.0 {
                continue;
            }
        }
        quest_actions::ensure_quest_entity_spawned(ctx, cfg_id);
    }
}

pub fn spawn_node_target_entities<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
    node: &NodeEntry,
) {
    let mut ids = extract_node_target_entity_ids(node);
    if let Some(cond) = triggers::get_child_condition(&node.data) {
        let map_id = ctx.scene.as_deref().map_or(8, |s| s.instance_id);
        let ctype = json_str(cond.get("Type")).unwrap_or("");
        if ctype == "Kill" || ctype == "MonsterCreator" {
            let aq_snap = ctx.quest_comp.info.find_active_quest(quest_id).cloned();
            if let Some(Value::Array(creators)) = cond.get("MonsterCreatorEntityIds") {
                for v in creators {
                    let Some(mc_id) = json_int(Some(v)) else {
                        continue;
                    };
                    if mc_id <= 0 {
                        continue;
                    }
                    let ready = ready_wave_targets_for_creator(ctx.assets, map_id, mc_id, |tid| {
                        aq_snap.as_ref().is_some_and(|aq| aq.has_killed_entity(tid))
                    });
                    for tid in ready {
                        push_unique_target(&mut ids, tid);
                    }
                }
            }
        }
    }
    let map_id = ctx.scene.as_deref().map_or(0, |s| s.instance_id);
    for cfg_id in ids {
        if let Some(aq) = ctx.quest_comp.info.find_active_quest(quest_id)
            && aq.has_killed_entity(cfg_id)
        {
            continue;
        }
        let multi_map = quest_actions::is_multi_map_entity(ctx.assets, i64::from(cfg_id));
        if ctx
            .quest_comp
            .info
            .is_entity_hidden_in_map(map_id, cfg_id, multi_map)
        {
            continue;
        }
        quest_actions::ensure_quest_entity_spawned(ctx, cfg_id);
    }
}

pub fn resolve_kill_targets_for_condition(
    assets: &sonoro_gamesv_data::Assets,
    map_id: i32,
    cond: &serde_json::Map<String, Value>,
) -> Vec<i32> {
    let mut out = Vec::new();
    if let Some(eid) = json_int(cond.get("EntityId")) {
        push_unique_target(&mut out, eid);
    }
    for field in ["TargetsToAwake", "ExistTargets"] {
        if let Some(Value::Array(arr)) = cond.get(field) {
            for v in arr {
                if let Some(eid) = json_int(Some(v)) {
                    push_unique_target(&mut out, eid);
                }
            }
        }
    }
    if let Some(Value::Array(arr)) = cond.get("MonsterCreatorEntityIds") {
        for v in arr {
            let Some(mc_id) = json_int(Some(v)) else {
                continue;
            };
            if mc_id <= 0 {
                continue;
            }
            let wave_targets = assets.spawn_monster_targets(map_id, i64::from(mc_id));
            if !wave_targets.is_empty() {
                for tid in wave_targets {
                    push_unique_target(&mut out, tid);
                }
            } else if !assets.has_spawn_monster_component(map_id, i64::from(mc_id)) {
                push_unique_target(&mut out, mc_id);
            }
        }
    }
    out
}

pub fn ready_wave_targets_for_creator<F>(
    assets: &sonoro_gamesv_data::Assets,
    map_id: i32,
    creator_id: i32,
    is_killed: F,
) -> Vec<i32>
where
    F: Fn(i32) -> bool,
{
    let waves = assets.spawn_monster_configs(map_id, i64::from(creator_id));
    if waves.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for wave in &waves {
        let prereqs_met = wave
            .PreCondition
            .as_ref()
            .is_none_or(|pre| {
                pre.Ids.iter().all(|&pid| {
                    waves
                        .iter()
                        .filter(|w| w.Id == pid)
                        .all(|pw| pw.TargetsToAwake.iter().all(|&tid| tid <= 0 || is_killed(tid)))
                })
            });
        if prereqs_met {
            for &tid in &wave.TargetsToAwake {
                if tid > 0 && !is_killed(tid) && !out.contains(&tid) {
                    out.push(tid);
                }
            }
        }
    }
    out
}

fn push_unique_target(out: &mut Vec<i32>, eid: i32) {
    if eid > 0 && !out.contains(&eid) {
        out.push(eid);
    }
}

pub fn extract_node_target_entity_ids(node: &NodeEntry) -> Vec<i32> {
    let mut out = Vec::new();
    if let Some(cond) = triggers::get_child_condition(&node.data) {
        for field in [
            "EntityId",
            "RangeEntityId",
            "RangeEntity",
            "TalkEntityId",
            "TargetEntityId",
        ] {
            if let Some(eid) = json_int(cond.get(field)) {
                push_unique_target(&mut out, eid);
            }
        }

        for arr_field in [
            "EntityIds",
            "TargetsToAwake",
            "ExistTargets",
            "MonsterCreatorEntityIds",
            "RangeEntities",
        ] {
            if let Some(Value::Array(arr)) = cond.get(arr_field) {
                for v in arr {
                    if let Some(eid) = json_int(Some(v)) {
                        push_unique_target(&mut out, eid);
                    }
                }
            }
        }

        for obj_array in ["AddOptions", "PhotoTargets", "Conditions"] {
            if let Some(Value::Array(arr)) = cond.get(obj_array) {
                for item in arr {
                    if let Some(eid) = item.get("EntityId").and_then(|v| json_int(Some(v))) {
                        push_unique_target(&mut out, eid);
                    }
                }
            }
        }

        if let Some(Value::Object(pos_cond)) = cond.get("PosCondition")
            && let Some(eid) = json_int(pos_cond.get("RangeEntity"))
        {
            push_unique_target(&mut out, eid);
        }

        if let Some(Value::Object(ao)) = cond.get("AddOption")
            && let Some(eid) = json_int(ao.get("EntityId"))
        {
            push_unique_target(&mut out, eid);
        }
        if let Some(Value::Object(hi)) = cond.get("HandInItems")
            && let Some(Value::Object(ao)) = hi.get("AddOption")
            && let Some(eid) = json_int(ao.get("EntityId"))
        {
            push_unique_target(&mut out, eid);
        }
        if let Some(Value::Object(et)) = cond.get("EventType")
            && let Some(eid) = json_int(et.get("EntityId"))
        {
            push_unique_target(&mut out, eid);
        }
        if let Some(Value::Array(opts)) = cond.get("Option") {
            for o in opts {
                if let Some(eid) = o.get("EntityId").and_then(|v| json_int(Some(v))) {
                    push_unique_target(&mut out, eid);
                }
                if let Some(Value::Array(eids)) = o.get("EntityIds") {
                    for v in eids {
                        if let Some(eid) = json_int(Some(v)) {
                            push_unique_target(&mut out, eid);
                        }
                    }
                }
            }
        }
    }

    if let Some(track_type) = node
        .data
        .get("TrackTarget")
        .and_then(|tt| tt.get("TrackType"))
        .and_then(Value::as_object)
    {
        if let Some(Value::Array(eids)) = track_type.get("EntityIds") {
            for v in eids {
                if let Some(eid) = json_int(Some(v)) {
                    push_unique_target(&mut out, eid);
                }
            }
        }
        if let Some(Value::Array(ents)) = track_type.get("Entities") {
            for item in ents {
                let eid = match item {
                    Value::Object(obj) => json_int(obj.get("EntityId"))
                        .or_else(|| json_int(obj.get("Id")))
                        .unwrap_or(0),
                    _ => json_int(Some(item)).unwrap_or(0),
                };
                push_unique_target(&mut out, eid);
            }
        }
    }

    out
}

pub fn build_quest_branch_info<S: PushSink + ?Sized>(ctx: &QuestContext<'_, S>) -> QuestBranchInfo {
    let eval_ctx = ctx.make_eval_context();
    let mut pages_by_id: std::collections::BTreeMap<i32, OneQuestBranchPageInfo> =
        std::collections::BTreeMap::new();
    for rec in &ctx.quest_comp.info.progress.quest_branches {
        pages_by_id.insert(
            rec.page_id,
            OneQuestBranchPageInfo {
                id: rec.page_id,
                CurBranch: rec.cur_branch,
                CompleteBranches: rec.complete_branches.clone(),
            },
        );
    }

    for page_cfg in ctx.assets.tables.quest_branch_page_config.as_slice() {
        let mut completed: Vec<i32> = Vec::new();
        for &branch_id in &page_cfg.Branch {
            if let Some(bcfg) = ctx.assets.tables.quest_branch_config.get_data_by_id(&branch_id)
                && bcfg.CompleteCondition > 0
                && condition::eval_condition_group(&eval_ctx, bcfg.CompleteCondition)
                && !completed.contains(&branch_id)
            {
                completed.push(branch_id);
            }
        }
        if !completed.is_empty() || pages_by_id.contains_key(&page_cfg.Id) {
            let entry = pages_by_id.entry(page_cfg.Id).or_insert(OneQuestBranchPageInfo {
                id: page_cfg.Id,
                CurBranch: 0,
                CompleteBranches: Vec::new(),
            });
            for bid in completed {
                if !entry.CompleteBranches.contains(&bid) {
                    entry.CompleteBranches.push(bid);
                }
            }
        }
    }

    let mut unlock_time_points: Vec<i32> = Vec::new();
    let mut unlocked_tp_groups: HashSet<i32> = HashSet::new();
    for tp in ctx.assets.tables.quest_time_point.as_slice() {
        let unlocked = tp.UnlockCondition == 0
            || condition::eval_condition_group(&eval_ctx, tp.UnlockCondition);
        if unlocked {
            unlock_time_points.push(tp.Id);
            for &gid in &tp.ComponentGroup {
                unlocked_tp_groups.insert(gid);
            }
        }
    }
    unlock_time_points.sort_unstable();
    unlock_time_points.dedup();

    let mut unlock_branch_components_group: Vec<i32> = Vec::new();
    for cg in ctx.assets.tables.quest_branch_component_group.as_slice() {
        let unlocked = if cg.UnlockCondition > 0 {
            condition::eval_condition_group(&eval_ctx, cg.UnlockCondition)
        } else {
            unlocked_tp_groups.contains(&cg.Id)
        };
        if unlocked {
            unlock_branch_components_group.push(cg.Id);
        }
    }
    unlock_branch_components_group.sort_unstable();
    unlock_branch_components_group.dedup();

    QuestBranchInfo {
        QuestBranchInfos: pages_by_id.into_values().collect(),
        UnlockBranchComponentsGroup: unlock_branch_components_group,
        UnlockTimePoints: unlock_time_points,
    }
}

pub fn select_quest_branch<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    page_id: i32,
    branch_id: i32,
) -> io::Result<OneQuestBranchPageInfo> {
    let page_pb = {
        let rec = ctx
            .quest_comp
            .info
            .select_quest_branch(page_id, branch_id);
        OneQuestBranchPageInfo {
            id: rec.page_id,
            CurBranch: rec.cur_branch,
            CompleteBranches: rec.complete_branches.clone(),
        }
    };
    ctx.save_quest_dirty()?;
    let branch_info = build_quest_branch_info(ctx);
    ctx.sink.push(
        QuestBranchUpdateNotify::MSG_ID,
        &QuestBranchUpdateNotify {
            QuestBranchInfo: Some(branch_info),
            ErrorCode: Some(ErrorCode::Success),
        },
    );
    events::on_condition_state_changed(ctx)?;
    Ok(page_pb)
}

pub fn set_focus_deter_cond<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    deter: bool,
) -> io::Result<()> {
    ctx.quest_comp.info.progress.focus_deter_cond = deter;
    ctx.save_quest_dirty()
}

pub fn accept_quest_by_id<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
) -> io::Result<()> {
    if quest_id <= 0
        || ctx.quest_comp.info.has_active_quest(quest_id)
        || ctx.quest_comp.info.has_finished_quest(quest_id)
    {
        return Ok(());
    }
    if let Some(q) = ctx.assets.tables.quest_data.get_data_by_id(&quest_id)
        && tree::is_eligible_quest(ctx, &q.Data, false)
    {
        let _ = tree::activate_quest(ctx, quest_id, true)?;
        tree::finalize_progression(ctx)?;
    }
    Ok(())
}

pub fn accept_focus_wait_quest<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
) -> io::Result<()> {
    if quest_id <= 0 {
        return Ok(());
    }
    if let Some(q) = ctx.assets.tables.quest_data.get_data_by_id(&quest_id)
        && tree::is_eligible_quest(ctx, &q.Data, false)
    {
        let _ = tree::activate_quest(ctx, quest_id, true)?;
    }
    if ctx.quest_comp.info.has_active_quest(quest_id) {
        ctx.quest_comp.info.focus_quest_id = quest_id;
        ctx.quest_comp.info.tracked_quest_id = quest_id;
        ctx.sink.push(
            FocusQuestSetNotify::MSG_ID,
            &FocusQuestSetNotify {
                FocusQuestId: quest_id,
                Reason: Some(QuestFocusReason::Request),
            },
        );
        ctx.sink.push(
            QuestFocusInfoNotify::MSG_ID,
            &QuestFocusInfoNotify {
                FocusQuestId: quest_id,
            },
        );
        tree::finalize_progression(ctx)?;
    }
    Ok(())
}

fn accept_focus_wait_quest_action<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<()> {
    let focus_id = ctx.quest_comp.info.focus_quest_id;
    if focus_id > 0 {
        accept_focus_wait_quest(ctx, focus_id)?;
    }
    Ok(())
}

fn finish_flow_state_from_action<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<()> {
    if tree::recheck_pending_conditions(ctx)? {
        tree::finalize_progression(ctx)?;
    }
    Ok(())
}

pub fn destroy_quest<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
) -> io::Result<()> {
    if quest_id <= 0 {
        return Ok(());
    }
    tree::cancel_and_notify_all_quest_timers(ctx, quest_id, true);
    if let Some(scene) = ctx.scene.as_deref_mut() {
        scene.session_destroyed_quests.insert(quest_id);
        scene.release_occupations_for_tree_bt(
            BtType::BtTypeQuest,
            quest_id,
            i64::from(quest_id),
        );
        scene.clear_save_nodes_for_bt(BtType::BtTypeQuest, quest_id);
        scene.clear_action_node_progress_for_bt(BtType::BtTypeQuest, quest_id);
        scene.clear_deferred_actions_for_bt(BtType::BtTypeQuest, quest_id);
        scene.clear_repeater_state_for_bt(BtType::BtTypeQuest, quest_id);
        scene.clear_fix_actions_for_bt(BtType::BtTypeQuest, quest_id);
        scene.clear_stuck_checks_for_bt(BtType::BtTypeQuest, quest_id);
        interrupt_active_flow_for_quest(ctx, quest_id);
    }
    triggers::remove_do_interact_options_for_bt(ctx, BtType::BtTypeQuest, quest_id);
    crate::helpers::alert::auto_disable_for_quest(ctx, quest_id)?;
    if !ctx.quest_comp.info.has_active_quest(quest_id) {
        return Ok(());
    }
    ctx.quest_comp.info.remove_active_quest(quest_id);
    if !ctx.quest_comp.info.world.active_guests.is_empty() {
        let reached = collect_reached_active_guest_ids(ctx);
        let removed: Vec<i32> = ctx
            .quest_comp
            .info
            .world
            .active_guests
            .iter()
            .copied()
            .filter(|gid| !reached.contains(gid))
            .collect();
        ctx.quest_comp
            .info
            .world
            .active_guests
            .retain(|gid| reached.contains(gid));
        for gid in removed {
            ctx.sink
                .push(RemoveGuestNotify::MSG_ID, &RemoveGuestNotify { GuestId: gid });
        }
    }

    ctx.sink.push(
        DestroyQuestsNotify::MSG_ID,
        &DestroyQuestsNotify {
            QuestIds: vec![quest_id],
        },
    );
    ctx.sink.push(
        QuestListNotify::MSG_ID,
        &QuestListNotify {
            Quests: vec![sonoro_proto::pb::QuestInfo {
                QuestId: quest_id,
                Status: Some(QuestState::Delete),
            }],
        },
    );

    tree::finalize_progression(ctx)
}

fn resolve_gm_target_quest_id<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    quest_id_opt: Option<i32>,
) -> i32 {
    if let Some(qid) = quest_id_opt
        && qid > 0
        && ctx.quest_comp.info.has_active_quest(qid)
    {
        return qid;
    }
    let tracked = ctx.quest_comp.info.tracked_quest_id;
    if tracked > 0 && ctx.quest_comp.info.has_active_quest(tracked) {
        return tracked;
    }
    ctx.quest_comp
        .info
        .active_quests
        .first()
        .map_or(0, |aq| aq.quest_id)
}

pub fn gm_pick_quest<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
    force_replay: bool,
) -> io::Result<bool> {
    if quest_id <= 0 {
        return Ok(false);
    }
    let exists = ctx.assets.tables.quest_data.get_data_by_id(&quest_id).is_some()
        || ctx.assets.quest_nodes.has_owner(quest_id);
    if !exists {
        return Ok(false);
    }

    if force_replay {
        remove_int_value(&mut ctx.quest_comp.info.finished_quests, quest_id);
        ctx.quest_comp
            .info
            .finished_child_quests
            .retain(|r| r.quest_id != quest_id);
        if ctx.quest_comp.info.has_active_quest(quest_id) {
            destroy_quest(ctx, quest_id)?;
        }
    }

    if !ctx.quest_comp.info.has_active_quest(quest_id)
        && !ctx.quest_comp.info.has_finished_quest(quest_id)
    {
        let _ = tree::activate_quest(ctx, quest_id, true)?;
    }
    if ctx.quest_comp.info.has_active_quest(quest_id) {
        ctx.quest_comp.info.tracked_quest_id = quest_id;
        if let Some(scene) = ctx.scene.as_deref_mut() {
            scene.current_quest_id = quest_id;
        }
    }

    triggers::push_quest_state_notifies(ctx)?;
    ensure_active_quest_targets_spawned(ctx);
    sync_active_quest_battle_tag_actions(ctx)?;
    tree::finalize_progression(ctx)?;
    Ok(true)
}

pub fn gm_skip_quest_node<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id_opt: Option<i32>,
) -> io::Result<i32> {
    let quest_id = resolve_gm_target_quest_id(ctx, quest_id_opt);
    if quest_id <= 0 {
        return Ok(0);
    }

    let Some(aq) = ctx.quest_comp.info.find_active_quest(quest_id).cloned() else {
        return Ok(0);
    };
    let nodes = ctx
        .assets
        .quest_nodes
        .get_owner_nodes(quest_id)
        .unwrap_or_default();
    if nodes.is_empty() || aq.active_nodes.is_empty() {
        tree::succeed_quest(ctx, quest_id)?;
        triggers::push_quest_state_notifies(ctx)?;
        ensure_active_quest_targets_spawned(ctx);
        tree::finalize_progression(ctx)?;
        return Ok(quest_id);
    }

    for nid in aq.active_nodes {
        let Some(node) = triggers::find_node_by_id(&nodes, nid).cloned() else {
            continue;
        };
        if node.node_type == "ChildQuest" {
            tree::complete_child_quest_without_advance(ctx, quest_id, &node, true)?;
        } else {
            tree::finish_non_child_node(ctx, quest_id, &node, true)?;
        }
    }

    if ctx.quest_comp.info.has_active_quest(quest_id) {
        tree::advance_quest_tree(ctx, quest_id, true)?;
    }

    triggers::push_quest_state_notifies(ctx)?;
    ensure_active_quest_targets_spawned(ctx);
    tree::finalize_progression(ctx)?;
    Ok(quest_id)
}

#[derive(Debug, Clone, Default)]
pub struct AccountRepairReport {
    pub repaired_quests: usize,
    pub healed_quests: usize,
    pub unlocked_systems: usize,
    pub removed_trial_roles: usize,
    pub unlocked_locks: usize,
    pub left_dungeon: bool,
    pub role_summary: RoleRepairSummary,
}

fn collect_quest_actions_recursive(out: &mut Vec<Value>, val: &Value, depth: usize) {
    if depth > 16 {
        return;
    }
    match val {
        Value::Array(arr) => {
            for item in arr {
                if item.is_object() && item.get("Name").is_some() {
                    out.push(item.clone());
                } else {
                    collect_quest_actions_recursive(out, item, depth + 1);
                }
            }
        }
        Value::Object(obj) => {
            if obj.get("Name").is_some() && obj.get("Params").is_some() {
                out.push(val.clone());
                return;
            }
            for (k, v) in obj {
                if k == "FailedCondition" {
                    continue;
                }
                collect_quest_actions_recursive(out, v, depth + 1);
            }
        }
        _ => {}
    }
}

fn is_skip_safe_action_name(
    name: &str,
    params_opt: Option<&serde_json::Map<String, Value>>,
    reconcile_only: bool,
    allow_world_layers: bool,
) -> bool {
    if matches!(
        name,
        "OpenSystemFunction"
            | "UnlockSystemItem"
            | "UnlockTeleportTrigger"
            | "CompleteGuide"
            | "GuideTrigger"
            | "RunActions"
    ) {
        return true;
    }
    if name == "EnableFunction" {
        if reconcile_only && let Some(p) = params_opt {
            if json_bool(p.get("Enable")) == Some(false) {
                return false;
            }
            if matches!(
                json_str(p.get("Type")),
                Some("InteractiveItems" | "MotorRadioUI" | "TeleportDungeon")
            ) {
                return false;
            }
        }
        return true;
    }
    if name == "EnableSystem" {
        if let Some(p) = params_opt
            && reconcile_only
            && !json_bool(p.get("IsEnable")).unwrap_or(true)
        {
            return false;
        }
        return true;
    }
    if name == "SwitchDataLayers" || name == "SwitchSubLevels" {
        return allow_world_layers;
    }
    if reconcile_only {
        return false;
    }
    if name == "SetTimeLockState" || name == "SetWeatherLockState" {
        if let Some(p) = params_opt {
            let lock_str = json_str(p.get("LockState")).unwrap_or("Unlock");
            return lock_str != "Lock";
        }
        return true;
    }
    matches!(
        name,
        "SetVar"
            | "CalculateVar"
            | "RandomVar"
            | "SetAreaState"
            | "EnableLevelPlay"
            | "ChangeEntityState"
            | "ChangeSelfEntityState"
            | "HideGroup"
            | "ShowHidedGroup"
            | "HideSpecificEntities"
            | "ShowSpecificEntities"
            | "LockEntity"
            | "UnlockEntity"
            | "RemoveTrialCharacter"
            | "RestoreTrialCharacter"
            | "RemoveGuestCharacter"
            | "ExitDungeon"
            | "DestroyQuestItem"
            | "DestroyQuest"
            | "SendNpcMail"
            | "PhoneSystemInteract"
            | "ToggleMapMarkState"
            | "FinishCondition"
            | "GetItem"
    )
}

#[allow(clippy::too_many_arguments)]
fn replay_flow_safe_actions_for_skip<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
    node_id: i32,
    flow_name: &str,
    flow_id: i32,
    initial_state_id: i32,
    reconcile_only: bool,
    allow_world_layers: bool,
) -> io::Result<()> {
    if flow_name.is_empty() || flow_id <= 0 {
        return Ok(());
    }
    let mut visited_states = Vec::with_capacity(16);
    let mut state_id = initial_state_id;
    for _ in 0..16 {
        if state_id <= 0 || visited_states.contains(&state_id) {
            break;
        }
        visited_states.push(state_id);

        let Ok(Some(state_val)) = ctx.assets.flow_states.get_flow_state(flow_name, flow_id, state_id)
        else {
            break;
        };
        let mut flow_acts = Vec::new();
        if let Some(acts_val) = state_val.get("Actions") {
            collect_quest_actions_recursive(&mut flow_acts, acts_val, 0);
        }
        let mut next_state = 0;
        for act in flow_acts {
            let Some(aname) = json_str(act.get("Name")) else {
                continue;
            };
            let params_obj = act.get("Params").and_then(|p| p.as_object());
            if aname == "ChangeState" {
                if let Some(po) = params_obj
                    && let Some(ns) = json_int(po.get("StateId"))
                {
                    next_state = ns;
                }
                continue;
            }
            if !is_skip_safe_action_name(aname, params_obj, reconcile_only, allow_world_layers) {
                continue;
            }
            let mut cbs = action_callbacks::<S>();
            cbs.is_flow_action = true;
            cbs.flow_action_ctx = Some((flow_name.to_owned(), flow_id, state_id));
            cbs.defer_flow_transition = true;
            let _ = quest_actions::execute_action(ctx, &mut cbs, quest_id, node_id, &act);
        }
        state_id = next_state;
    }
    Ok(())
}

fn execute_skip_safe_node_actions<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
    node_id: i32,
    actions: &[Value],
    reconcile_only: bool,
    allow_world_layers: bool,
) -> io::Result<()> {
    for act in actions {
        let Some(aname) = json_str(act.get("Name")) else {
            continue;
        };
        let params_obj = act.get("Params").and_then(|p| p.as_object());
        if aname == "PlayFlow" {
            if let Some(po) = params_obj {
                let fln = json_str(po.get("FlowListName")).unwrap_or("");
                let fid = json_int(po.get("FlowId")).unwrap_or(0);
                let sid = json_int(po.get("StateId")).unwrap_or(1);
                replay_flow_safe_actions_for_skip(
                    ctx,
                    quest_id,
                    node_id,
                    fln,
                    fid,
                    sid,
                    reconcile_only,
                    allow_world_layers,
                )?;
            }
            continue;
        }
        if aname == "RunActions" {
            if let Some(po) = params_obj
                && let Some(Value::Array(al)) = po.get("ActionList")
            {
                execute_skip_safe_node_actions(
                    ctx,
                    quest_id,
                    node_id,
                    al,
                    reconcile_only,
                    allow_world_layers,
                )?;
            }
            continue;
        }
        if !is_skip_safe_action_name(aname, params_obj, reconcile_only, allow_world_layers) {
            continue;
        }
        let mut cbs = action_callbacks::<S>();
        let _ = quest_actions::execute_action(ctx, &mut cbs, quest_id, node_id, act);
    }
    Ok(())
}

fn visit_skip_tree_nodes(
    nodes: &[NodeEntry],
    node: &NodeEntry,
    out: &mut Vec<NodeEntry>,
    visited: &mut Vec<i32>,
) {
    if out.len() >= 1024 || node.node_type == "QuestFailed" || visited.contains(&node.id) {
        return;
    }
    visited.push(node.id);

    if node.node_type == "ConditionSelector" {
        if let Some(Value::Array(slots)) = node.data.get("Slots") {
            for slot in slots {
                if let Some(cid) = slot
                    .get("Node")
                    .and_then(|sn| sn.get("Id"))
                    .and_then(|v| json_int(Some(v)))
                    && let Some(cnode) = triggers::find_node_by_id(nodes, cid)
                {
                    visit_skip_tree_nodes(nodes, cnode, out, visited);
                    break;
                }
            }
        }
        out.push(node.clone());
        return;
    }

    let is_select = node.node_type == "Select";
    let mut picked_select_branch = false;
    for child in nodes {
        if child.parent_id != node.id || child.node_type == "QuestFailed" {
            continue;
        }
        if is_select && picked_select_branch {
            continue;
        }
        visit_skip_tree_nodes(nodes, child, out, visited);
        if is_select {
            picked_select_branch = true;
        }
    }
    out.push(node.clone());
}

fn collect_quest_skip_traversal(nodes: &[NodeEntry]) -> Vec<NodeEntry> {
    let mut out = Vec::new();
    let mut visited = Vec::new();
    let Some(root) = triggers::find_root_node(nodes).or_else(|| nodes.first()) else {
        return out;
    };
    visit_skip_tree_nodes(nodes, root, &mut out, &mut visited);
    for n in nodes {
        if n.node_type == "QuestFailed" || visited.contains(&n.id) {
            continue;
        }
        visited.push(n.id);
        out.push(n.clone());
    }
    out
}

fn extract_guest_id_from_action(act: &Value) -> Option<i32> {
    let params = act.get("Params")?.as_object()?;
    let gid = json_int(params.get("GuestCharacterId"))
        .or_else(|| json_int(params.get("GuestId")))?;
    (gid > 0).then_some(gid)
}

fn collect_node_guest_actions(node_val: &Value, q_guests: &mut HashSet<i32>, include_remove: bool) {
    let Some(obj) = node_val.as_object() else {
        return;
    };
    let mut add_acts = Vec::new();
    for (k, v) in obj {
        if k == "FinishActions" || k == "FailedCondition" {
            continue;
        }
        collect_quest_actions_recursive(&mut add_acts, v, 0);
    }
    for act in &add_acts {
        if json_str(act.get("Name")) == Some("AddGuestCharacter")
            && let Some(gid) = extract_guest_id_from_action(act)
        {
            q_guests.insert(gid);
        }
        if include_remove
            && json_str(act.get("Name")) == Some("RemoveGuestCharacter")
            && let Some(gid) = extract_guest_id_from_action(act)
        {
            q_guests.remove(&gid);
        }
    }
    if include_remove && let Some(fin) = obj.get("FinishActions") {
        let mut fin_acts = Vec::new();
        collect_quest_actions_recursive(&mut fin_acts, fin, 0);
        for act in &fin_acts {
            if json_str(act.get("Name")) == Some("AddGuestCharacter")
                && let Some(gid) = extract_guest_id_from_action(act)
            {
                q_guests.insert(gid);
            } else if json_str(act.get("Name")) == Some("RemoveGuestCharacter")
                && let Some(gid) = extract_guest_id_from_action(act)
            {
                q_guests.remove(&gid);
            }
        }
    }
}

fn collect_reached_active_guest_ids<S: PushSink + ?Sized>(ctx: &QuestContext<'_, S>) -> HashSet<i32> {
    let mut reached = HashSet::new();
    for aq in &ctx.quest_comp.info.active_quests {
        let mut q_guests = HashSet::new();
        if let Some(q) = ctx.assets.tables.quest_data.get_data_by_id(&aq.quest_id) {
            for act_slice in [&q.Data.ActiveActions, &q.Data.AcceptActions] {
                let mut acts = Vec::new();
                for item in act_slice {
                    collect_quest_actions_recursive(&mut acts, item, 0);
                }
                for act in &acts {
                    if json_str(act.get("Name")) == Some("AddGuestCharacter")
                        && let Some(gid) = extract_guest_id_from_action(act)
                    {
                        q_guests.insert(gid);
                    } else if json_str(act.get("Name")) == Some("RemoveGuestCharacter")
                        && let Some(gid) = extract_guest_id_from_action(act)
                    {
                        q_guests.remove(&gid);
                    }
                }
            }
        }
        if let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(aq.quest_id) {
            for &fid in &aq.finished_nodes {
                if let Some(node) = triggers::find_node_by_id(&nodes, fid) {
                    collect_node_guest_actions(&node.data, &mut q_guests, true);
                }
            }
            for &nid in &aq.active_nodes {
                if let Some(node) = triggers::find_node_by_id(&nodes, nid) {
                    collect_node_guest_actions(&node.data, &mut q_guests, false);
                }
            }
        }
        reached.extend(q_guests);
    }
    reached
}

fn active_quests_reference_action<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    target_names: &[&str],
) -> bool {
    for aq in &ctx.quest_comp.info.active_quests {
        let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(aq.quest_id) else {
            continue;
        };
        for node in nodes.iter() {
            let mut acts = Vec::new();
            collect_quest_actions_recursive(&mut acts, &node.data, 0);
            for act in acts {
                if let Some(aname) = json_str(act.get("Name"))
                    && target_names.contains(&aname)
                {
                    return true;
                }
            }
        }
    }
    false
}

pub fn heal_wiped_active_quest_progress<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<usize> {
    let aq_ids: Vec<i32> = ctx
        .quest_comp
        .info
        .active_quests
        .iter()
        .map(|aq| aq.quest_id)
        .collect();
    let mut healed = 0usize;
    for qid in aq_ids {
        let mut fc_nodes = Vec::new();
        for rec in &ctx.quest_comp.info.finished_child_quests {
            if rec.quest_id == qid && rec.node_id > 0 && !fc_nodes.contains(&rec.node_id) {
                fc_nodes.push(rec.node_id);
            }
        }
        if fc_nodes.is_empty() {
            continue;
        }
        let Some(aq) = ctx.quest_comp.info.find_active_quest(qid) else {
            continue;
        };
        let needs_heal = aq.finished_nodes.len() < fc_nodes.len()
            && ((!aq.active_nodes.is_empty()
                && aq.active_nodes.iter().all(|aid| fc_nodes.contains(aid)))
                || (aq.active_nodes.is_empty() && aq.finished_nodes.is_empty()));
        if !needs_heal {
            continue;
        }
        if !ctx
            .assets
            .quest_nodes
            .get_owner_nodes(qid)
            .is_ok_and(|nodes| !nodes.is_empty())
        {
            continue;
        }
        let orig_active = aq.active_nodes.clone();
        let orig_finished = aq.finished_nodes.clone();
        if let Some(aq_mut) = ctx.quest_comp.info.find_active_quest_mut(qid) {
            for &nid in &fc_nodes {
                append_unique_int(&mut aq_mut.finished_nodes, nid);
            }
            aq_mut.active_nodes.clear();
        }
        {
            let mut noop = crate::sink::NoopSink;
            let mut noop_ctx = ctx.with_sink(&mut noop);
            let _ = tree::advance_quest_tree(&mut noop_ctx, qid, false)?;
        }
        if let Some(aq_after) = ctx.quest_comp.info.find_active_quest_mut(qid)
            && aq_after.active_nodes.is_empty()
        {
            aq_after.active_nodes = orig_active;
            aq_after.finished_nodes = orig_finished;
            continue;
        }
        healed += 1;
        tracing::info!(
            target: "quest_engine",
            "healed wiped active quest {qid}: restored {} finished nodes -> active_nodes={:?}",
            fc_nodes.len(),
            ctx.quest_comp
                .info
                .find_active_quest(qid)
                .map(|aq| aq.active_nodes.clone())
                .unwrap_or_default()
        );
    }
    healed += heal_skipped_sequence_stages(ctx)?;
    if healed > 0 {
        ctx.save_quest_dirty()?;
    }
    Ok(healed)
}

fn collect_quest_subtree_ids(
    nodes: &[NodeEntry],
    root_id: i32,
    out: &mut HashSet<i32>,
) {
    if root_id <= 0 || !out.insert(root_id) {
        return;
    }
    let Some(node) = nodes.iter().find(|n| n.id == root_id) else {
        return;
    };
    if node.node_type == "ConditionSelector"
        && let Some(Value::Array(slots)) = node.data.get("Slots")
    {
        for slot in slots {
            if let Some(cid) = slot
                .get("Node")
                .and_then(|sn| sn.get("Id"))
                .and_then(|v| json_int(Some(v)))
            {
                collect_quest_subtree_ids(nodes, cid, out);
            }
        }
    }
    for child in nodes.iter().filter(|c| c.parent_id == root_id) {
        collect_quest_subtree_ids(nodes, child.id, out);
    }
}

fn collect_quest_ancestor_sequences(
    nodes: &[NodeEntry],
    active_nodes: &[i32],
) -> Vec<(usize, usize, i32)> {
    let mut ancestor_seqs: Vec<(usize, usize, i32)> = Vec::new();
    for &nid in active_nodes {
        let mut chain = Vec::new();
        let mut cur = nid;
        for _ in 0..32 {
            if cur <= 0 {
                break;
            }
            let Some(n) = nodes.iter().find(|x| x.id == cur) else {
                break;
            };
            chain.push(n.parent_id);
            cur = n.parent_id;
        }
        chain.reverse();
        let mut depth = 0usize;
        for pid in chain {
            if pid <= 0 {
                continue;
            }
            if let Some((pos, pnode)) = nodes.iter().enumerate().find(|(_, x)| x.id == pid)
                && pnode.node_type == "Sequence"
            {
                if !ancestor_seqs.iter().any(|&(_, _, id)| id == pid) {
                    ancestor_seqs.push((depth, pos, pid));
                }
                depth += 1;
            }
        }
    }
    ancestor_seqs.sort_by_key(|&(depth, pos, _)| (depth, pos));
    ancestor_seqs
}

fn subtree_has_completed_level_play<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    nodes: &[NodeEntry],
    root_id: i32,
) -> bool {
    let mut sub = HashSet::new();
    collect_quest_subtree_ids(nodes, root_id, &mut sub);
    let mut lp_ids = HashSet::new();
    for nid in sub {
        if let Some(node) = nodes.iter().find(|n| n.id == nid)
            && let Some(cond) = triggers::get_child_condition(&node.data)
        {
            collect_level_play_ids_from_condition(&Value::Object(cond.clone()), &mut lp_ids);
        }
    }
    !lp_ids.is_empty()
        && lp_ids
            .iter()
            .all(|lp_id| ctx.quest_comp.info.completed_level_plays.contains(lp_id))
}

/// Evaluates whether a skipped `Sequence` sibling contains unsatisfied blocking `ChildQuest` work.
/// Returns `None` for non-blocking/fail-watcher/selector branches so only real skipped stages trigger.
fn subtree_blocking_child_satisfied<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    quest_id: i32,
    nodes: &[NodeEntry],
    root_id: i32,
    visited: &mut HashSet<i32>,
) -> Option<bool> {
    if root_id <= 0 || !visited.insert(root_id) {
        return None;
    }
    let node = nodes.iter().find(|n| n.id == root_id)?;
    match node.node_type.as_str() {
        "QuestFailed" | "QuestSucceed" | "AlwaysFalse" | "ConditionSelector" | "Action"
        | "ActionWithResult" | "Wait" | "Timer" => None,
        "ChildQuest" => {
            if let Some(cond) = triggers::get_child_condition(&node.data)
                && matches!(
                    json_str(cond.get("Type")),
                    Some("Timer" | "WaitTime")
                )
            {
                return None;
            }
            Some(triggers::eval_child_condition_auto(ctx, quest_id, node))
        }
        "Sequence" | "Parallel" => {
            if nodes
                .iter()
                .any(|c| c.parent_id == root_id && c.node_type == "QuestFailed")
            {
                return None;
            }
            let mut any_blocking = false;
            let mut all_ok = true;
            for child in nodes.iter().filter(|c| c.parent_id == root_id) {
                if let Some(ok) =
                    subtree_blocking_child_satisfied(ctx, quest_id, nodes, child.id, visited)
                {
                    any_blocking = true;
                    if !ok {
                        all_ok = false;
                    }
                }
            }
            any_blocking.then_some(all_ok)
        }
        "ParallelSelect" | "Select" => {
            let mut results = Vec::new();
            for child in nodes.iter().filter(|c| c.parent_id == root_id) {
                if let Some(ok) =
                    subtree_blocking_child_satisfied(ctx, quest_id, nodes, child.id, visited)
                {
                    results.push(ok);
                }
            }
            if results.is_empty() {
                return None;
            }
            let done_cnt = results.iter().filter(|&&ok| ok).count();
            let req_cnt = if node.node_type == "Select" {
                1
            } else {
                let raw = json_int(node.data.get("Count")).unwrap_or(0);
                if raw <= 0 {
                    results.len()
                } else {
                    (raw as usize).min(results.len())
                }
            };
            Some(done_cnt >= req_cnt)
        }
        _ => None,
    }
}

/// Universally heals active story/side quests (`Type` `1 | 3 | 9 | 16`) where an older save
/// progressed past a gap inside a `Sequence` — skipping an earlier mandatory sibling branch
/// (e.g. Quest `121000038` jumping from `20` directly to `188` past `210 -> 21 [185,186,187]`).
fn heal_skipped_sequence_stages<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<usize> {
    let candidates: Vec<(i32, Vec<i32>, Vec<i32>)> = ctx
        .quest_comp
        .info
        .active_quests
        .iter()
        .filter(|aq| !aq.active_nodes.is_empty() && !aq.finished_nodes.is_empty())
        .map(|aq| {
            (
                aq.quest_id,
                aq.active_nodes.clone(),
                aq.finished_nodes.clone(),
            )
        })
        .collect();
    let mut healed = 0usize;

    for (quest_id, active_nodes, finished_nodes) in candidates {
        let qtype = ctx
            .assets
            .tables
            .quest_data
            .get_data_by_id(&quest_id)
            .map_or(0, |q| q.Data.Type);
        if !matches!(qtype, 1 | 3 | 9 | 16) {
            continue;
        }
        let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(quest_id) else {
            continue;
        };
        let mut reached_nodes = finished_nodes;
        reached_nodes.extend(active_nodes.iter().copied());
        for rec in &ctx.quest_comp.info.finished_child_quests {
            if rec.quest_id == quest_id && rec.node_id > 0 && !reached_nodes.contains(&rec.node_id) {
                reached_nodes.push(rec.node_id);
            }
        }
        let ancestor_seqs = collect_quest_ancestor_sequences(&nodes, &active_nodes);
        let mut rewind_clear_ids: Option<(i32, HashSet<i32>)> = None;

        'seq_walk: for &(_, _, seq_id) in &ancestor_seqs {
            let seq_children: Vec<&NodeEntry> = nodes
                .iter()
                .filter(|c| {
                    c.parent_id == seq_id
                        && !matches!(
                            c.node_type.as_str(),
                            "QuestFailed" | "AlwaysFalse" | "QuestSucceed"
                        )
                })
                .collect();
            let Some(active_idx) = seq_children.iter().position(|c| {
                subtree_contains_any_id(&nodes, c.id, &active_nodes, &mut HashSet::new())
            }) else {
                continue;
            };
            if active_idx == 0 {
                continue;
            }
            if subtree_has_completed_level_play(ctx, &nodes, seq_children[active_idx].id) {
                continue;
            }
            for sib_idx in 0..active_idx {
                let sib = seq_children[sib_idx];
                if subtree_contains_any_id(&nodes, sib.id, &reached_nodes, &mut HashSet::new()) {
                    continue;
                }
                let has_prior_reached = seq_children[..sib_idx].iter().any(|prev| {
                    subtree_contains_any_id(&nodes, prev.id, &reached_nodes, &mut HashSet::new())
                }) || ancestor_seqs.iter().any(|&(_, _, anc_id)| {
                    if anc_id == seq_id {
                        return false;
                    }
                    let anc_children: Vec<&NodeEntry> = nodes
                        .iter()
                        .filter(|c| {
                            c.parent_id == anc_id
                                && !matches!(
                                    c.node_type.as_str(),
                                    "QuestFailed" | "AlwaysFalse" | "QuestSucceed"
                                )
                        })
                        .collect();
                    let Some(seq_branch_idx) = anc_children.iter().position(|c| {
                        subtree_contains_any_id(&nodes, c.id, &[seq_id], &mut HashSet::new())
                    }) else {
                        return false;
                    };
                    anc_children[..seq_branch_idx].iter().any(|prev| {
                        subtree_contains_any_id(&nodes, prev.id, &reached_nodes, &mut HashSet::new())
                    })
                });
                if !has_prior_reached {
                    continue;
                }
                if subtree_blocking_child_satisfied(
                    ctx,
                    quest_id,
                    &nodes,
                    sib.id,
                    &mut HashSet::new(),
                ) == Some(false)
                {
                    let mut clear_ids = HashSet::new();
                    for rem in &seq_children[sib_idx..=active_idx] {
                        collect_quest_subtree_ids(&nodes, rem.id, &mut clear_ids);
                    }
                    rewind_clear_ids = Some((sib.id, clear_ids));
                    break 'seq_walk;
                }
            }
        }

        let Some((sib_id, clear_ids)) = rewind_clear_ids else {
            continue;
        };
        ctx.quest_comp
            .info
            .finished_child_quests
            .retain(|r| !(r.quest_id == quest_id && clear_ids.contains(&r.node_id)));
        if let Some(aq_mut) = ctx.quest_comp.info.find_active_quest_mut(quest_id) {
            aq_mut.finished_nodes.retain(|nid| !clear_ids.contains(nid));
            aq_mut.active_nodes.retain(|nid| !clear_ids.contains(nid));
        }
        let mut noop = crate::sink::NoopSink;
        let mut noop_ctx = ctx.with_sink(&mut noop);
        let _ = tree::advance_quest_tree(&mut noop_ctx, quest_id, false);
        healed += 1;
        tracing::info!(
            target: "quest_engine",
            "healed skipped Sequence stage for quest {quest_id}: rewound to sibling {sib_id} -> active_nodes={:?}",
            ctx.quest_comp
                .info
                .find_active_quest(quest_id)
                .map(|aq| aq.active_nodes.clone())
                .unwrap_or_default()
        );
    }

    Ok(healed)
}

pub fn cleanup_orphaned_quest_environment<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    force_trials: bool,
) -> io::Result<AccountRepairReport> {
    let mut report = AccountRepairReport::default();
    let mut quest_dirty = false;

    if !ctx.quest_comp.info.env.trial_roles.is_empty() {
        let in_non_overworld = ctx
            .scene
            .as_deref()
            .is_some_and(|sc| sc.instance_id != 8);
        let needed_by_active = active_quests_reference_action(
            ctx,
            &["AddTrialCharacter", "UpdateTrialCharacter"],
        );
        if !needed_by_active && (force_trials || !in_non_overworld) {
            report.removed_trial_roles = ctx.quest_comp.info.env.trial_roles.len();
            quest_actions::remove_trial_roles(ctx, &[])?;
            quest_dirty = true;
        }
    }

    if ctx
        .scene
        .as_deref()
        .is_some_and(|s| s.plot_added_rover_slot.is_some())
        && !active_quests_reference_action(ctx, &["PlayFlow"])
    {
        triggers::restore_plot_main_role(ctx);
    }

    if ctx.quest_comp.info.env.time_locked
        && !active_quests_reference_action(ctx, &["SetTimeLockState", "SetAreaTimeState"])
    {
        let h = ctx.quest_comp.info.env.time_lock_hour;
        let m = ctx.quest_comp.info.env.time_lock_minute;
        quest_actions::apply_time_lock_state(ctx, false, Some(h), Some(m))?;
        report.unlocked_locks += 1;
        quest_dirty = true;
    }

    if ctx.quest_comp.info.env.weather_locked
        && !active_quests_reference_action(ctx, &["SetWeatherLockState"])
    {
        ctx.quest_comp.info.env.weather_locked = false;
        report.unlocked_locks += 1;
        quest_dirty = true;
    }

    if !ctx.quest_comp.info.world.active_guests.is_empty() {
        let reached = collect_reached_active_guest_ids(ctx);
        let removed: Vec<i32> = ctx
            .quest_comp
            .info
            .world
            .active_guests
            .iter()
            .copied()
            .filter(|gid| !reached.contains(gid))
            .collect();
        if !removed.is_empty() {
            ctx.quest_comp
                .info
                .world
                .active_guests
                .retain(|gid| reached.contains(gid));
            for gid in removed {
                ctx.sink
                    .push(RemoveGuestNotify::MSG_ID, &RemoveGuestNotify { GuestId: gid });
            }
            report.unlocked_locks += 1;
            quest_dirty = true;
        }
    }

    if quest_dirty {
        ctx.save_quest_dirty()?;
    }
    Ok(report)
}

fn replay_quest_progression_effects<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
    reconcile_only: bool,
    mark_nodes_finished: bool,
) -> io::Result<()> {
    let q_opt = ctx
        .assets
        .tables
        .quest_data
        .get_data_by_id(&quest_id)
        .map(|c| c.into_owned());
    let qtype = q_opt.as_ref().map_or(0, |q| q.Data.Type);
    let allow_world_layers = matches!(qtype, 1 | 3 | 9 | 16);

    if let Some(ref q) = q_opt {
        if !q.Data.ActiveActions.is_empty() {
            execute_skip_safe_node_actions(
                ctx,
                quest_id,
                0,
                &q.Data.ActiveActions,
                reconcile_only,
                allow_world_layers,
            )?;
        }
        if !q.Data.AcceptActions.is_empty() {
            execute_skip_safe_node_actions(
                ctx,
                quest_id,
                0,
                &q.Data.AcceptActions,
                reconcile_only,
                allow_world_layers,
            )?;
        }
    }

    let nodes = ctx
        .assets
        .quest_nodes
        .get_owner_nodes(quest_id)
        .unwrap_or_default();
    let ordered_nodes = collect_quest_skip_traversal(&nodes);
    for node in ordered_nodes {
        let mut node_acts = Vec::new();
        collect_quest_actions_recursive(&mut node_acts, &node.data, 0);
        if !node_acts.is_empty() {
            execute_skip_safe_node_actions(
                ctx,
                quest_id,
                node.id,
                &node_acts,
                reconcile_only,
                allow_world_layers,
            )?;
        }

        if mark_nodes_finished {
            ctx.quest_comp
                .info
                .record_child_quest_finished(quest_id, node.id);
            let newly_done = ctx.quest_comp.info.mark_node_finished(quest_id, node.id);
            if newly_done {
                triggers::push_node_status(
                    ctx,
                    quest_id,
                    node.id,
                    sonoro_proto::enums::NodeStatus::CompletedSuccess,
                    sonoro_proto::enums::ChildQuestNodeStatus::Finished,
                )?;
                let _ = tree::run_node_finish_effects(ctx, quest_id, &node);
            }
            if let Some(scene) = ctx.scene.as_deref_mut() {
                scene.release_occupations_for_node(quest_id, node.id);
            }
        } else if matches!(
            node.node_type.as_str(),
            "ChildQuest" | "Action" | "QuestSucceed"
        ) {
            ctx.quest_comp
                .info
                .record_child_quest_finished(quest_id, node.id);
        }
    }

    if let Some(ref q) = q_opt
        && !q.Data.FinishActions.is_empty()
    {
        execute_skip_safe_node_actions(
            ctx,
            quest_id,
            0,
            &q.Data.FinishActions,
            reconcile_only,
            allow_world_layers,
        )?;
    }
    Ok(())
}

fn subtree_contains_any_id(
    nodes: &[NodeEntry],
    root_id: i32,
    target_ids: &[i32],
    visited: &mut HashSet<i32>,
) -> bool {
    if root_id <= 0 || target_ids.is_empty() || !visited.insert(root_id) {
        return false;
    }
    if target_ids.contains(&root_id) {
        return true;
    }
    let Some(node) = nodes.iter().find(|n| n.id == root_id) else {
        return false;
    };
    if node.node_type == "ConditionSelector"
        && let Some(Value::Array(slots)) = node.data.get("Slots")
    {
        for slot in slots {
            if let Some(cid) = slot
                .get("Node")
                .and_then(|sn| sn.get("Id"))
                .and_then(|v| json_int(Some(v)))
                && subtree_contains_any_id(nodes, cid, target_ids, visited)
            {
                return true;
            }
        }
    }
    for child in nodes.iter().filter(|c| c.parent_id == root_id) {
        if subtree_contains_any_id(nodes, child.id, target_ids, visited) {
            return true;
        }
    }
    false
}

fn collect_switch_datalayers_from_val(val: &Value, ops: &mut Vec<(Vec<i32>, Vec<i32>)>) {
    let mut acts = Vec::new();
    collect_quest_actions_recursive(&mut acts, val, 0);
    for act in acts {
        if json_str(act.get("Name")) == Some("SwitchDataLayers")
            && let Some(params) = act.get("Params").and_then(Value::as_object)
        {
            let load = parse_int_list(params.get("LoadDataLayers"));
            let unload = parse_int_list(params.get("UnloadDataLayers"));
            if !load.is_empty() || !unload.is_empty() {
                ops.push((load, unload));
            }
        }
    }
}

fn collect_skipped_subtree_datalayer_ops(
    nodes: &[NodeEntry],
    root_id: i32,
    ops: &mut Vec<(Vec<i32>, Vec<i32>)>,
    visited: &mut HashSet<i32>,
) {
    if root_id <= 0 || !visited.insert(root_id) {
        return;
    }
    let Some(node) = nodes.iter().find(|n| n.id == root_id) else {
        return;
    };
    if !matches!(
        node.node_type.as_str(),
        "Sequence"
            | "Parallel"
            | "ParallelSelect"
            | "ChildQuest"
            | "Action"
            | "ActionWithResult"
            | "Repeater"
    ) {
        return;
    }
    for key in ["EnterActions", "Actions", "Action"] {
        if let Some(val) = node.data.get(key) {
            collect_switch_datalayers_from_val(val, ops);
        }
    }
    for child in nodes.iter().filter(|c| c.parent_id == root_id) {
        collect_skipped_subtree_datalayer_ops(nodes, child.id, ops, visited);
    }
    if let Some(fin) = node.data.get("FinishActions") {
        collect_switch_datalayers_from_val(fin, ops);
    }
}

fn collect_progressed_subtree_datalayer_ops(
    nodes: &[NodeEntry],
    root_id: i32,
    active_nodes: &[i32],
    finished_nodes: &[i32],
    reached_nodes: &[i32],
    ops: &mut Vec<(Vec<i32>, Vec<i32>)>,
    visited: &mut HashSet<i32>,
) {
    if root_id <= 0 || !visited.insert(root_id) {
        return;
    }
    let Some(node) = nodes.iter().find(|n| n.id == root_id) else {
        return;
    };
    if matches!(
        node.node_type.as_str(),
        "QuestFailed" | "AlwaysFalse" | "QuestSucceed"
    ) {
        return;
    }
    let is_finished = finished_nodes.contains(&node.id);
    let is_active = active_nodes.contains(&node.id);
    let is_reached = is_finished
        || is_active
        || subtree_contains_any_id(nodes, node.id, reached_nodes, &mut HashSet::new());
    if !is_reached {
        return;
    }
    if is_finished || is_active {
        for key in ["EnterActions", "Actions", "Action"] {
            if let Some(val) = node.data.get(key) {
                collect_switch_datalayers_from_val(val, ops);
            }
        }
    }
    if node.node_type == "ConditionSelector"
        && let Some(Value::Array(slots)) = node.data.get("Slots")
    {
        for slot in slots {
            if let Some(cid) = slot
                .get("Node")
                .and_then(|sn| sn.get("Id"))
                .and_then(|v| json_int(Some(v)))
                && subtree_contains_any_id(nodes, cid, reached_nodes, &mut HashSet::new())
            {
                collect_progressed_subtree_datalayer_ops(
                    nodes,
                    cid,
                    active_nodes,
                    finished_nodes,
                    reached_nodes,
                    ops,
                    visited,
                );
            }
        }
    } else {
        for child in nodes.iter().filter(|c| c.parent_id == root_id) {
            collect_progressed_subtree_datalayer_ops(
                nodes,
                child.id,
                active_nodes,
                finished_nodes,
                reached_nodes,
                ops,
                visited,
            );
        }
    }
    if is_finished
        && let Some(fin) = node.data.get("FinishActions")
    {
        collect_switch_datalayers_from_val(fin, ops);
    }
}

/// Self-heals `world.loaded_datalayers` / `world.unloaded_datalayers` on login when an older save
/// is mid-way through a `Sequence` whose earlier sibling branch was skipped (for example, Quest
/// `125000126` active in `N46` after earlier builds skipped `N28`/`N86` switching `850001 -> 850002`).
pub(crate) fn reconcile_active_quest_skipped_datalayers<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    pre_discard_active: &std::collections::HashMap<i32, (Vec<i32>, Vec<i32>)>,
) -> io::Result<()> {
    let snap: Vec<(i32, Vec<i32>, Vec<i32>)> = ctx
        .quest_comp
        .info
        .active_quests
        .iter()
        .filter_map(|aq| {
            if !aq.active_nodes.is_empty() {
                Some((
                    aq.quest_id,
                    aq.active_nodes.clone(),
                    aq.finished_nodes.clone(),
                ))
            } else {
                pre_discard_active
                    .get(&aq.quest_id)
                    .map(|(act, fin)| (aq.quest_id, act.clone(), fin.clone()))
            }
        })
        .collect();
    for (quest_id, active_nodes, finished_nodes) in snap {
        let qtype = ctx
            .assets
            .tables
            .quest_data
            .get_data_by_id(&quest_id)
            .map_or(0, |q| q.Data.Type);
        if !matches!(qtype, 1 | 3 | 9 | 16) {
            continue;
        }
        let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(quest_id) else {
            continue;
        };
        let mut ancestor_seqs: Vec<(usize, usize, i32)> = Vec::new();
        for &nid in &active_nodes {
            let mut chain = Vec::new();
            let mut cur = nid;
            for _ in 0..32 {
                if cur <= 0 {
                    break;
                }
                let Some(n) = nodes.iter().find(|x| x.id == cur) else {
                    break;
                };
                chain.push(n.parent_id);
                cur = n.parent_id;
            }
            chain.reverse();
            let mut depth = 0usize;
            for pid in chain {
                if pid <= 0 {
                    continue;
                }
                if let Some((pos, pnode)) = nodes.iter().enumerate().find(|(_, x)| x.id == pid)
                    && pnode.node_type == "Sequence"
                {
                    if !ancestor_seqs.iter().any(|&(_, _, id)| id == pid) {
                        ancestor_seqs.push((depth, pos, pid));
                    }
                    depth += 1;
                }
            }
        }
        ancestor_seqs.sort_by_key(|&(depth, pos, _)| (depth, pos));

        let mut reached_nodes = finished_nodes.clone();
        reached_nodes.extend(active_nodes.iter().copied());
        for &(_, _, seq_id) in &ancestor_seqs {
            let seq_children: Vec<&NodeEntry> = nodes
                .iter()
                .filter(|c| {
                    c.parent_id == seq_id
                        && !matches!(
                            c.node_type.as_str(),
                            "QuestFailed" | "AlwaysFalse" | "QuestSucceed"
                        )
                })
                .collect();
            let Some(active_idx) = seq_children.iter().position(|c| {
                subtree_contains_any_id(&nodes, c.id, &active_nodes, &mut HashSet::new())
            }) else {
                continue;
            };
            if active_idx == 0 {
                continue;
            }
            let mut ops: Vec<(Vec<i32>, Vec<i32>)> = Vec::new();
            let mut skipped_vis = HashSet::new();
            for sib in &seq_children[..active_idx] {
                if subtree_contains_any_id(&nodes, sib.id, &reached_nodes, &mut HashSet::new()) {
                    continue;
                }
                collect_skipped_subtree_datalayer_ops(&nodes, sib.id, &mut ops, &mut skipped_vis);
            }
            if ops.is_empty() {
                continue;
            }
            let mut prog_vis = HashSet::new();
            collect_progressed_subtree_datalayer_ops(
                &nodes,
                seq_children[active_idx].id,
                &active_nodes,
                &finished_nodes,
                &reached_nodes,
                &mut ops,
                &mut prog_vis,
            );
            let mut net_load: Vec<i32> = Vec::new();
            let mut net_unload: Vec<i32> = Vec::new();
            for (load, unload) in ops {
                for dl in load {
                    if dl > 0 {
                        net_unload.retain(|&x| x != dl);
                        if !net_load.contains(&dl) {
                            net_load.push(dl);
                        }
                    }
                }
                for dl in unload {
                    if dl > 0 {
                        net_load.retain(|&x| x != dl);
                        if !net_unload.contains(&dl) {
                            net_unload.push(dl);
                        }
                    }
                }
            }
            if !net_load.is_empty() || !net_unload.is_empty() {
                quest_actions::apply_data_layer_change_with_notify(
                    ctx,
                    &net_load,
                    &net_unload,
                    false,
                )?;
            }
        }
    }
    Ok(())
}

pub fn reconcile_account_state<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    deep_repair: bool,
) -> io::Result<AccountRepairReport> {
    let mut report = AccountRepairReport::default();
    let prev_loaded_dl = ctx.quest_comp.info.world.loaded_datalayers.clone();
    let prev_unloaded_dl = ctx.quest_comp.info.world.unloaded_datalayers.clone();
    let prev_sys_len = ctx.quest_comp.info.unlocked_systems.len();
    let prev_tracked = ctx.quest_comp.info.tracked_quest_id;
    let prev_active_sig: Vec<(i32, Vec<i32>, Vec<i32>)> = ctx
        .quest_comp
        .info
        .active_quests
        .iter()
        .map(|aq| (aq.quest_id, aq.active_nodes.clone(), aq.finished_nodes.clone()))
        .collect();

    if let Some(role_comp) = ctx.role_comp.as_deref_mut() {
        report.role_summary = role::repair_account_roles_and_weapons_with_dirty(
            ctx.fs,
            ctx.assets,
            ctx.scene.as_deref_mut(),
            ctx.basic_comp,
            role_comp,
            ctx.weapon_comp,
            ctx.echo_comp,
            ctx.dirty_saves.as_deref_mut(),
        )
        .map_err(io::Error::other)?;
    }

    let env_rep = cleanup_orphaned_quest_environment(ctx, deep_repair)?;
    report.removed_trial_roles += env_rep.removed_trial_roles;
    report.unlocked_locks += env_rep.unlocked_locks;

    report.healed_quests = {
        let mut noop = crate::sink::NoopSink;
        let mut noop_ctx = ctx.with_sink(&mut noop);
        heal_wiped_active_quest_progress(&mut noop_ctx)?
    };

    if deep_repair
        && let Some(scene) = ctx.scene.as_deref()
        && scene.instance_id != 8
    {
        let inst_id = scene.instance_id;
        let map_id = ctx.assets.resolve_map_config_id(inst_id);
        let owned_by_finished = ctx.quest_comp.info.finished_quests.iter().any(|&fq| {
            !ctx.quest_comp.info.has_active_quest(fq)
                && ctx
                    .assets
                    .tables
                    .quest_data
                    .get_data_by_id(&fq)
                    .is_some_and(|q| q.Data.DungeonId == inst_id)
        });
        let completed_without_pending_work = ctx.quest_comp.info.completed_dungeons.contains(&inst_id)
            && !ctx
                .quest_comp
                .info
                .progress
                .entered_level_plays
                .iter()
                .any(|&lp_id| {
                    !ctx.quest_comp.info.completed_level_plays.contains(&lp_id)
                        && ctx
                            .assets
                            .tables
                            .level_play_data
                            .get_data_by_id(&lp_id)
                            .is_some_and(|lp| {
                                lp.Data.InstanceId == inst_id
                                    || (lp.Data.InstanceId <= 0 && lp.Data.LevelId == map_id)
                            })
                })
            && !ctx.quest_comp.info.active_quests.iter().any(|aq| {
                let q_owns_inst = ctx
                    .assets
                    .tables
                    .quest_data
                    .get_data_by_id(&aq.quest_id)
                    .is_some_and(|q| q.Data.DungeonId == inst_id);
                if q_owns_inst {
                    return true;
                }
                let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(aq.quest_id) else {
                    return false;
                };
                aq.active_nodes.iter().any(|&nid| {
                    let Some(node) = nodes.iter().find(|n| n.id == nid) else {
                        return false;
                    };
                    let mut cur = node.id;
                    for _ in 0..32 {
                        let Some(cur_n) = nodes.iter().find(|n| n.id == cur) else {
                            break;
                        };
                        if cur_n
                            .data
                            .get("DungeonId")
                            .and_then(Value::as_i64)
                            .and_then(|v| i32::try_from(v).ok())
                            == Some(inst_id)
                        {
                            return true;
                        }
                        if cur_n.parent_id <= 0 {
                            break;
                        }
                        cur = cur_n.parent_id;
                    }
                    let Some(cond) = triggers::get_child_condition(&node.data) else {
                        return false;
                    };
                    let ctype = json_str(cond.get("Type")).unwrap_or("");
                    (ctype == "FinishDungeon"
                        && triggers::nested_dungeon_id(cond, "Condition") == inst_id)
                        || (ctype == "EnterDungeon"
                            && triggers::nested_dungeon_id(cond, "EnterType") == inst_id)
                })
            });
        if owned_by_finished || completed_without_pending_work {
            quest_actions::leave_current_dungeon(ctx, 0)?;
            report.left_dungeon = true;
        }
    }

    let finished_snap = ctx.quest_comp.info.finished_quests.clone();
    let mut progress_dirty = false;
    {
        let mut noop = crate::sink::NoopSink;
        let mut noop_ctx = ctx.with_sink(&mut noop);
        for qid in finished_snap {
            if qid <= 0 {
                continue;
            }
            let rkey = format!("reconcile:q:{qid}");
            let already = noop_ctx
                .progress_comp
                .as_deref()
                .is_some_and(|pc| pc.info.get_key_int(&rkey) != 0);
            if !deep_repair && already {
                continue;
            }
            replay_quest_progression_effects(&mut noop_ctx, qid, true, false)?;
            report.repaired_quests += 1;
            if let Some(pc) = noop_ctx.progress_comp.as_deref_mut() {
                pc.info.set_key_int(&rkey, 1);
                progress_dirty = true;
            }
        }
    }

    if ctx.quest_comp.info.unlocked_systems.len() > prev_sys_len {
        report.unlocked_systems = ctx.quest_comp.info.unlocked_systems.len() - prev_sys_len;
    }

    if deep_repair {
        let pre_4_0 = client_compat::is_player_pre_4_0(ctx.basic_comp.player_id);
        let current_scene_id = ctx.scene.as_deref().map(|s| s.instance_id);
        let mut dl_notify = SceneChangeDataLayerNotify::default();
        for &dl in &ctx.quest_comp.info.world.loaded_datalayers {
            if dl > 0
                && !prev_loaded_dl.contains(&dl)
                && !ctx.quest_comp.info.world.unloaded_datalayers.contains(&dl)
                && current_scene_id
                    .is_none_or(|sid| quest_actions::data_layer_belongs_to_scene(ctx.assets, sid, dl))
                && (!pre_4_0 || !client_compat::is_v4_only_data_layer(dl))
            {
                append_unique_int(&mut dl_notify.LoadDataLayers, dl);
            }
        }
        for &dl in &ctx.quest_comp.info.world.unloaded_datalayers {
            if dl > 0
                && !prev_unloaded_dl.contains(&dl)
                && !ctx.quest_comp.info.world.loaded_datalayers.contains(&dl)
                && current_scene_id
                    .is_none_or(|sid| quest_actions::data_layer_belongs_to_scene(ctx.assets, sid, dl))
                && (!pre_4_0 || !client_compat::is_v4_only_data_layer(dl))
            {
                append_unique_int(&mut dl_notify.UnloadDataLayers, dl);
            }
        }
        if (!dl_notify.LoadDataLayers.is_empty() || !dl_notify.UnloadDataLayers.is_empty())
            && !ctx
                .scene
                .as_deref()
                .is_some_and(Scene::is_scene_loading_or_transitioning)
        {
            ctx.sink.push(SceneChangeDataLayerNotify::MSG_ID, &dl_notify);
        }

        {
            let mut noop = crate::sink::NoopSink;
            let mut noop_ctx = ctx.with_sink(&mut noop);
            let _ = tree::refresh_available_quests(&mut noop_ctx, false)?;
            let empty_active_qids: Vec<i32> = noop_ctx
                .quest_comp
                .info
                .active_quests
                .iter()
                .filter(|aq| aq.active_nodes.is_empty())
                .map(|aq| aq.quest_id)
                .collect();
            for qid in empty_active_qids {
                let _ = tree::advance_quest_tree(&mut noop_ctx, qid, false)?;
            }
        }
        triggers::ensure_tracked_focus_valid(ctx);
        if report.unlocked_systems > 0 {
            quest_actions::push_func_open(ctx);
        }
        let active_sig_changed = ctx
            .quest_comp
            .info
            .active_quests
            .iter()
            .map(|aq| {
                (
                    aq.quest_id,
                    aq.active_nodes.as_slice(),
                    aq.finished_nodes.as_slice(),
                )
            })
            .ne(prev_active_sig.iter().map(|(q, a, f)| (*q, a.as_slice(), f.as_slice())));
        let tracked_changed = ctx.quest_comp.info.tracked_quest_id != prev_tracked;
        if report.healed_quests > 0 || report.left_dungeon || active_sig_changed || tracked_changed {
            triggers::push_quest_state_notifies(ctx)?;
        }
        ensure_active_quest_targets_spawned(ctx);
        sync_active_quest_battle_tag_actions(ctx)?;
        if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx) {
            crate::helpers::level_play::sync_active_lp_battle_tag_actions(&mut lp_ctx)?;
        }
    }

    if deep_repair {
        let _ = heal_active_quest_missing_child_rewards(ctx)?;
        let tools_updated = sync_active_quest_explore_special_items(ctx)?;
        if tools_updated
            && let Some(scene) = ctx.scene.as_deref()
            && scene.login_world_synced
        {
            crate::handlers::scene::explore_skill_notify(scene, ctx.sink);
        }
    }

    if progress_dirty && ctx.progress_comp.is_some() {
        ctx.save_progress_dirty()?;
    }
    ctx.save_quest_dirty()?;
    Ok(report)
}

/// Self-heals SpecialItem rewards (e.g. Copper Mirror of Truth `71250005` from Quest `125000126` `N38`)
/// for existing accounts that completed a `ChildQuest` node before `ChildQuest.RewardId` drops existed.
fn heal_active_quest_missing_child_rewards<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<bool> {
    let active_snap: Vec<(i32, Vec<i32>)> = ctx
        .quest_comp
        .info
        .active_quests
        .iter()
        .map(|aq| (aq.quest_id, aq.finished_nodes.clone()))
        .collect();
    let mut healed = false;
    for (qid, mut fin_nodes) in active_snap {
        if qid <= 0 {
            continue;
        }
        for rec in &ctx.quest_comp.info.finished_child_quests {
            if rec.quest_id == qid && rec.node_id > 0 && !fin_nodes.contains(&rec.node_id) {
                fin_nodes.push(rec.node_id);
            }
        }
        let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(qid) else {
            continue;
        };
        for nid in fin_nodes {
            let Some(node) = triggers::find_node_by_id(&nodes, nid).cloned() else {
                continue;
            };
            if node.reward_id <= 0 || node.node_type != "ChildQuest" {
                continue;
            }
            if let Some(pc) = ctx.progress_comp.as_deref()
                && pc.info.has_claim(&format!("qreward:{qid}:{}", node.id))
            {
                continue;
            }
            let preview = crate::helpers::reward::preview_drop_items(ctx.assets, node.reward_id);
            let missing_special = preview.iter().any(|entry| {
                ctx.assets
                    .tables
                    .item_info
                    .get_data_by_id(&entry.item_id)
                    .is_some_and(|cfg| cfg.ItemType == 13)
                    && ctx.inventory_comp.info.normal_item_count(entry.item_id) == 0
            });
            if missing_special {
                tree::grant_quest_node_reward_once(ctx, qid, node.id, node.reward_id)?;
                healed = true;
            }
        }
    }
    Ok(healed)
}

/// Ensures active `UseSkill` quest nodes requiring a `SpecialItem` skill (e.g. `210025` for `71250005`)
/// have that owned item slotted into the explore roulette `ExtraItemId` and `3001` active on login
/// when `explore_extra_item_id` is still unset (`0`).
fn sync_active_quest_explore_special_items<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<bool> {
    let extra_unset = ctx
        .scene
        .as_deref()
        .is_some_and(|s| s.explore_tools_info.explore_extra_item_id == 0);
    if !extra_unset {
        return Ok(false);
    }
    let mut required_skills = Vec::new();
    for aq in &ctx.quest_comp.info.active_quests {
        let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(aq.quest_id) else {
            continue;
        };
        for node in nodes.iter() {
            if node.node_type != "ChildQuest" || aq.finished_nodes.contains(&node.id) {
                continue;
            }
            let Some(cond) = triggers::get_child_condition(&node.data) else {
                continue;
            };
            if json_str(cond.get("Type")) != Some("UseSkill") {
                continue;
            }
            let Some(Value::Object(chk)) = cond.get("Check") else {
                continue;
            };
            if json_str(chk.get("Type")) != Some("CheckBySkillId") {
                continue;
            }
            if let Some(sid) = json_int(chk.get("SkillId")).filter(|&v| v > 0) {
                append_unique_int(&mut required_skills, sid);
            }
        }
    }
    if required_skills.is_empty() {
        return Ok(false);
    }
    let matched_item_id = ctx
        .inventory_comp
        .info
        .normal_items
        .iter()
        .filter(|it| it.count > 0)
        .find_map(|it| {
            let cfg = ctx.assets.tables.item_info.get_data_by_id(&it.id)?;
            let param_skill = cfg.Parameters.get(&21).copied()?;
            (cfg.ItemType == 13 && required_skills.contains(&param_skill)).then_some(it.id)
        });
    let Some(item_id) = matched_item_id else {
        return Ok(false);
    };
    if let Some(scene) = ctx.scene.as_deref_mut() {
        if !scene.explore_tools_info.unlocked_explore_skills.contains(&3001) {
            scene.explore_tools_info.unlocked_explore_skills.push(3001);
        }
        scene.explore_tools_info.explore_extra_item_id = item_id;
        scene.explore_tools_info.active_explore_skill = 3001;
        ctx.save_scene_persistent_dirty()?;
    }
    if let Some(pc) = ctx.progress_comp.as_deref_mut()
        && pc.info.get_key_int("special_item:equip") == 0
    {
        pc.info.set_key_int("special_item:equip", i64::from(item_id));
        ctx.save_progress_dirty()?;
    }
    Ok(true)
}

pub fn gm_skip_quest<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id_opt: Option<i32>,
) -> io::Result<i32> {
    let quest_id = match quest_id_opt {
        Some(qid) if qid > 0 => qid,
        _ => resolve_gm_target_quest_id(ctx, None),
    };
    if quest_id <= 0 {
        return Ok(0);
    }

    let exists = ctx.assets.tables.quest_data.get_data_by_id(&quest_id).is_some()
        || ctx.assets.quest_nodes.has_owner(quest_id)
        || ctx.quest_comp.info.has_active_quest(quest_id)
        || ctx.quest_comp.info.has_finished_quest(quest_id);
    if !exists {
        return Ok(0);
    }

    if let Some(scene) = ctx.scene.as_deref_mut() {
        scene.release_occupations_for_tree(quest_id, i64::from(quest_id));
        if scene.is_flow_active_for_node(BtType::BtTypeQuest, quest_id, scene.active_flow_node_id)
        {
            scene.clear_active_flow();
        }
    }

    if !ctx.quest_comp.info.has_active_quest(quest_id)
        && !ctx.quest_comp.info.has_finished_quest(quest_id)
    {
        ctx.quest_comp.info.get_or_add_active_quest(quest_id);
    }

    replay_quest_progression_effects(ctx, quest_id, false, true)?;

    if ctx.quest_comp.info.has_active_quest(quest_id) {
        tree::succeed_quest(ctx, quest_id)?;
    }

    if let Some(pc) = ctx.progress_comp.as_deref_mut() {
        pc.info.set_key_int(&format!("reconcile:q:{quest_id}"), 1);
    }

    if let Some(scene) = ctx.scene.as_deref()
        && scene.instance_id != 8
        && let Some(q) = ctx.assets.tables.quest_data.get_data_by_id(&quest_id)
        && q.Data.DungeonId == scene.instance_id
    {
        quest_actions::leave_current_dungeon(ctx, 0)?;
    }

    let _ = cleanup_orphaned_quest_environment(ctx, false)?;
    if let Some(role_comp) = ctx.role_comp.as_deref_mut() {
        let _ = role::repair_account_roles_and_weapons_with_dirty(
            ctx.fs,
            ctx.assets,
            ctx.scene.as_deref_mut(),
            ctx.basic_comp,
            role_comp,
            ctx.weapon_comp,
            ctx.echo_comp,
            ctx.dirty_saves.as_deref_mut(),
        )
        .map_err(io::Error::other)?;
    }

    triggers::push_quest_state_notifies(ctx)?;
    ensure_active_quest_targets_spawned(ctx);
    tree::finalize_progression(ctx)?;
    Ok(quest_id)
}

pub fn claim_daily_rewards<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_ids: &[i32],
) -> io::Result<Vec<DailyQuestReward>> {
    let mut rewards = Vec::new();
    let mut any_claimed = false;

    for &qid in quest_ids {
        if qid <= 0
            || !ctx.quest_comp.info.daily.daily_quests.contains(&qid)
            || ctx
                .quest_comp
                .info
                .daily
                .claimed_daily_rewards
                .contains(&qid)
            || !ctx.quest_comp.info.has_finished_quest(qid)
        {
            continue;
        }
        if let Some(q) = ctx.assets.tables.quest_data.get_data_by_id(&qid)
            && q.Data.RewardId > 0
        {
            let _ = reward::grant_drop_package_popup(
                &mut ctx.make_reward_context(),
                q.Data.RewardId,
                6003,
            )?;
            for item in reward::preview_drop_items(ctx.assets, q.Data.RewardId) {
                rewards.push(DailyQuestReward {
                    ItemId: item.item_id,
                    ItemCount: item.count,
                });
            }
        }
        append_unique_int(&mut ctx.quest_comp.info.daily.claimed_daily_rewards, qid);
        any_claimed = true;
    }

    if any_claimed {
        triggers::push_daily_and_branch_notifies(ctx);
        ctx.save_quest_dirty()?;
    }
    Ok(rewards)
}

pub fn change_daily_prefer<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    target_area: i32,
    target_influence: i32,
) -> io::Result<()> {
    if target_area > 0 {
        ctx.quest_comp.info.daily.preferred_daily_area = target_area;
    }
    ctx.quest_comp.info.daily.preferred_daily_influence = target_influence;
    triggers::push_daily_and_branch_notifies(ctx);
    ctx.save_quest_dirty()
}

pub fn sync_daily_and_branch_on_login<S: PushSink + ?Sized>(ctx: &mut QuestContext<'_, S>) {
    triggers::push_daily_and_branch_notifies(ctx);
}

pub fn set_tracked_quest<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
) -> io::Result<()> {
    if quest_id == 0 || ctx.quest_comp.info.has_active_quest(quest_id) {
        let prev = ctx.quest_comp.info.tracked_quest_id;
        ctx.quest_comp.info.tracked_quest_id = quest_id;
        if prev != quest_id {
            tracing::info!(
                target: "quest_engine",
                "player({}) set_tracked_quest: {} -> {}",
                ctx.basic_comp.player_id,
                prev,
                quest_id
            );
        }
        if let Some(scene) = ctx.scene.as_deref_mut() {
            scene.current_quest_id = quest_id;
        }
        triggers::sync_scene_current_node(ctx);
        ctx.save_quest_dirty()?;
    }
    Ok(())
}

pub fn set_scene_time<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    hour: i32,
    minute: i32,
    show_ui: bool,
) -> io::Result<()> {
    let cbs = action_callbacks::<S>();
    quest_actions::apply_set_time(ctx, &cbs, hour, minute, show_ui)?;
    ctx.save_quest_dirty()
}

pub fn change_weather<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    weather_id: i32,
) -> io::Result<()> {
    let cbs = action_callbacks::<S>();
    quest_actions::apply_weather_change(ctx, &cbs, weather_id)?;
    ctx.save_quest_dirty()
}

pub fn change_data_layer<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    load_layers: &[i32],
    unload_layers: &[i32],
) -> io::Result<()> {
    quest_actions::apply_data_layer_change(ctx, load_layers, unload_layers)?;
    if tree::recheck_pending_conditions(ctx)? {
        tree::finalize_progression(ctx)
    } else {
        ctx.save_quest_dirty()
    }
}

pub fn change_sub_levels<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    load_levels: &[String],
    unload_levels: &[String],
    hide_levels: &[String],
    tp_entity_id: i32,
) -> io::Result<()> {
    quest_actions::apply_sub_level_change(
        ctx,
        load_levels,
        unload_levels,
        hide_levels,
        tp_entity_id,
    )?;
    if tree::recheck_pending_conditions(ctx)? {
        tree::finalize_progression(ctx)
    } else {
        ctx.save_quest_dirty()
    }
}

pub fn enter_inst<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    inst_id: i32,
    pos_entity_id: i32,
) -> io::Result<()> {
    if inst_id <= 0 {
        return Ok(());
    }
    if let Some(scene) = ctx.scene.as_deref_mut() {
        scene.clear_failed_dungeon(inst_id);
    }
    quest_actions::apply_instance_trial_roles(ctx, inst_id)?;
    let target_pos = if pos_entity_id > 0 {
        ctx.assets
            .find_level_entity(inst_id, i64::from(pos_entity_id))
            .and_then(|cfg| entity_world_pos(&cfg))
    } else {
        None
    };
    quest_actions::transition_to_scene(ctx, inst_id, target_pos, None)?;
    events::on_dungeon_event(ctx, inst_id, false)
}

pub fn leave_inst<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    pos_entity_id: i32,
) -> io::Result<()> {
    let prev_inst = ctx.scene.as_deref().map_or(0, |s| s.instance_id);
    quest_actions::leave_current_dungeon(ctx, pos_entity_id)?;
    if prev_inst > 0
        && prev_inst != 8
        && let Some(scene) = ctx.scene.as_deref_mut()
        && !ctx.quest_comp.info.completed_dungeons.contains(&prev_inst)
    {
        scene.record_failed_dungeon(prev_inst);
    }
    Ok(())
}

pub fn restart_flow<S: PushSink + ?Sized>(ctx: &mut QuestContext<'_, S>, flow_inc_id: i64) {
    let Some((flow_name, cur_inc_id, bt_type, qid, node_id, flow_id, state_id, is_async)) =
        ctx.scene.as_deref().and_then(|scene| {
            if !scene.active_flow_list_name.is_empty()
                && (flow_inc_id == 0
                    || scene.active_flow_inc_id == 0
                    || scene.active_flow_inc_id == flow_inc_id)
            {
                Some((
                    scene.active_flow_list_name.clone(),
                    scene.active_flow_inc_id,
                    scene.active_flow_bt_type,
                    scene.active_flow_quest_id,
                    scene.active_flow_node_id,
                    scene.active_flow_id,
                    scene.active_flow_state_id,
                    false,
                ))
            } else if flow_inc_id != 0 {
                scene
                    .async_flows
                    .iter()
                    .find(|af| af.inc_id == flow_inc_id)
                    .map(|af| {
                        (
                            af.flow_list_name.clone(),
                            af.inc_id,
                            af.bt_type,
                            af.quest_id,
                            af.node_id,
                            af.flow_id,
                            af.state_id,
                            true,
                        )
                    })
            } else {
                None
            }
        })
    else {
        return;
    };

    triggers::prepare_flow_state_entities(ctx, &flow_name, flow_id, state_id);
    let inc_id = if cur_inc_id != 0 {
        cur_inc_id
    } else {
        let alloc = ctx.quest_comp.info.alloc_flow_inc_id();
        if !is_async && let Some(sc) = ctx.scene.as_deref_mut() {
            sc.active_flow_inc_id = alloc;
        }
        alloc
    };
    let bt_inc_id = if qid > 0 {
        crate::helpers::quest_types::bt_tree_inc_id(bt_type, qid)
    } else {
        inc_id
    };
    let is_blocking_plot =
        !triggers::is_free_movement_plot_mode(ctx.assets, &flow_name, flow_id, state_id)
            || triggers::flow_manages_own_black_screen_fade(
                ctx.assets,
                &flow_name,
                flow_id,
                state_id,
            );
    ctx.sink.push(
        FlowStartNotify::MSG_ID,
        &FlowStartNotify {
            FlowIncId: inc_id,
            FlowListName: flow_name.into_bytes(),
            FlowId: flow_id,
            StateId: state_id,
            aAsync: is_async && !is_blocking_plot,
            GameCtx: Some(GameCtxPb {
                CtxType: Some(sonoro_proto::enums::GameCtxType::BehaviorTree),
                CtxInfo: Some(GameCtxPbCtxInfoOneof::BehaviorTree(BehaviorTreeCtxPb {
                    IncId: bt_inc_id,
                    BtType: Some(bt_type),
                    BtId: qid,
                    NodeId: node_id,
                })),
            }),
            ..Default::default()
        },
    );
}

pub fn eval_condition_groups<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    group_ids: &[i32],
) -> Vec<ConditionGroupFinishInfo> {
    let eval_ctx = ctx.make_eval_context();
    let mut result = Vec::with_capacity(group_ids.len());
    for &gid in group_ids {
        let mut fin = Vec::new();
        if let Some(grp) = ctx.assets.tables.condition_group.get_data_by_id(&gid) {
            for &cid in &grp.GroupId {
                if condition::eval_condition_id(&eval_ctx, cid) {
                    fin.push(cid);
                }
            }
        }
        result.push(ConditionGroupFinishInfo {
            ConditionGroupId: gid,
            FinishConditions: fin,
        });
    }
    result
}

pub fn collect_missing_resource_quests<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
) -> Vec<i32> {
    let Some(pc) = ctx.progress_comp.as_deref() else {
        return Vec::new();
    };
    ctx.quest_comp
        .info
        .active_quests
        .iter()
        .filter_map(|aq| {
            if !ctx.assets.quest_requires_resource(aq.quest_id) {
                return None;
            }
            if pc.info.has_claim(&format!("quest:dl:{}", aq.quest_id))
                || pc.info.has_claim(&format!("quest:res_ok:{}", aq.quest_id))
            {
                return None;
            }
            Some(aq.quest_id)
        })
        .collect()
}

pub fn sync_quest_resource_availability<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    downloaded_quest_ids: &[i32],
    confirmed_quest_ids: &[i32],
    is_full_report: bool,
) -> io::Result<()> {
    let (reported, should_return) = {
        let Some(pc) = ctx.progress_comp.as_deref_mut() else {
            return Ok(());
        };
        let mut dirty = false;
        if is_full_report && pc.info.get_key_int("quest:res_reported") == 0 {
            pc.info.set_key_int("quest:res_reported", 1);
            dirty = true;
        }
        for &qid in downloaded_quest_ids {
            if qid > 0 && pc.info.mark_claim(&format!("quest:dl:{qid}")) {
                dirty = true;
            }
        }
        for &qid in confirmed_quest_ids {
            if qid > 0 {
                if pc.info.mark_claim(&format!("quest:res_ok:{qid}")) {
                    dirty = true;
                }
                if pc.info.mark_claim(&format!("quest:dl:{qid}")) {
                    dirty = true;
                }
            }
        }
        let early = pc.info.get_key_int("quest:res_reported") == 0 && confirmed_quest_ids.is_empty();
        if early && dirty {
            ctx.save_progress_dirty()?;
        }
        (dirty, early)
    };
    if should_return {
        return Ok(());
    }

    let missing = collect_missing_resource_quests(ctx);
    let csv: String = missing
        .iter()
        .map(i32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    if let Some(pc) = ctx.progress_comp.as_deref_mut() {
        let mut dirty = reported;
        if pc.info.get_key_str("quest:missing_res") != csv {
            pc.info.set_key_str("quest:missing_res", &csv);
            dirty = true;
        }
        if dirty {
            ctx.save_progress_dirty()?;
        }
    }

    let lock_infos = missing
        .iter()
        .map(|&qid| QuestLockInfo {
            QuestId: qid,
            MultiModeLock: false,
            LockType: Some(QuestLockType::QuestResource),
        })
        .collect();
    ctx.sink.push(
        WaitQuestConfirmResourceNotify::MSG_ID,
        &WaitQuestConfirmResourceNotify {
            LackResourceQuestIds: missing,
        },
    );
    ctx.sink.push(
        QuestLockInfoNotify::MSG_ID,
        &QuestLockInfoNotify {
            QuestLockInfos: lock_infos,
        },
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn init_tree_info_binds_quest_blackboard_id() {
        let info = triggers::init_tree_info(139000025, BTreeMap::new(), Vec::new());
        assert_eq!(info.TreeOwnerId, 139000025);
        assert_eq!(info.TreeIncId, 139000025);
        assert_eq!(info.BtType, Some(BtType::BtTypeQuest));
        assert_eq!(info.BlackboardId, 139000025);
    }

    #[test]
    fn parse_timer_delay_ms_supports_wait_time_days_hours_minutes_seconds_and_timer() {
        let wt: Value = serde_json::from_str(
            r#"{"Type":"WaitTime","Days":0,"Hours":1,"Minutes":0,"Seconds":0}"#,
        )
        .unwrap();
        assert_eq!(parse_timer_delay_ms_pub(wt.as_object().unwrap()), Some(8000));

        let tm: Value = serde_json::from_str(r#"{"Type":"Timer","Time":5}"#).unwrap();
        assert_eq!(parse_timer_delay_ms_pub(tm.as_object().unwrap()), Some(5000));
    }

    #[test]
    fn extract_node_target_entity_ids_captures_take_photo2_and_check_entity_state_targets() {
        let parsed: Value = serde_json::from_str(
            r#"{"Condition":{"Type":"TakePhoto2","PhotoTargets":[{"EntityId":181850024}],"PosCondition":{"RangeEntity":181850026}}}"#,
        )
        .unwrap();
        let node = NodeEntry {
            id: 1,
            parent_id: 0,
            node_type: "ChildQuest".to_string(),
            count: 0,
            reward_id: 0,
            data: parsed,
        };
        assert_eq!(
            extract_node_target_entity_ids(&node),
            vec![181850024, 181850026]
        );
    }

    #[test]
    fn is_schedule_time_window_match_handles_daytime_and_wraparound_windows() {
        let day: Value = serde_json::from_str(
            r#"{"Type":"ScheduleTime","StartTime":{"Hour":15,"Minute":0},"EndTime":{"Hour":17,"Minute":0}}"#,
        )
        .unwrap();
        assert!(triggers::is_schedule_time_window_match(
            day.as_object().unwrap(),
            16,
            0,
            1
        ));
        assert!(!triggers::is_schedule_time_window_match(
            day.as_object().unwrap(),
            12,
            0,
            1
        ));

        let night: Value = serde_json::from_str(
            r#"{"Type":"ScheduleTime","StartTime":{"Hour":22,"Minute":0},"EndTime":{"Hour":4,"Minute":0}}"#,
        )
        .unwrap();
        assert!(triggers::is_schedule_time_window_match(
            night.as_object().unwrap(),
            23,
            30,
            1
        ));
        assert!(triggers::is_schedule_time_window_match(
            night.as_object().unwrap(),
            2,
            0,
            1
        ));
        assert!(!triggers::is_schedule_time_window_match(
            night.as_object().unwrap(),
            10,
            0,
            1
        ));
    }

    #[test]
    fn is_client_action_name_registered_allows_safe_client_level_events_and_filters_unsafe() {
        assert!(is_client_action_name_registered("FadeInScreen"));
        assert!(is_client_action_name_registered("ChangeEntityState"));
        assert!(is_client_action_name_registered("PlayMontage"));
        assert!(is_client_action_name_registered("Prompt"));

        assert!(!is_client_action_name_registered("AwakeEntity"));
        assert!(!is_client_action_name_registered("HideGroup"));
        assert!(!is_client_action_name_registered("RemoveBuffFromPlayer"));
        assert!(!is_client_action_name_registered("SetVar"));
        assert!(!is_client_action_name_registered("UnlockTeleportTrigger"));

        assert!(!is_client_action_name_registered("LeisureInteract"));
        assert!(!is_client_action_name_registered("AddBuffToPlayer"));
        assert!(!is_client_action_name_registered("AddBuffToEntity"));
        assert!(!is_client_action_name_registered("OpenSystemFunction"));
    }

    #[test]
    fn is_safe_bt_leisure_interact_allows_context_independent_options_and_explicit_sit_targets() {
        let custom_skill: Value = serde_json::from_str(
            r#"{"Name":"LeisureInteract","Params":{"Option":{"Type":"CustomSkill","SkillId":800022}}}"#,
        )
        .unwrap();
        assert!(is_safe_bt_leisure_interact(&custom_skill));

        let sit_with_target: Value = serde_json::from_str(
            r#"{"Name":"LeisureInteract","Params":{"Option":{"Type":"SitDown"},"SceneEntity":38750004}}"#,
        )
        .unwrap();
        assert!(is_safe_bt_leisure_interact(&sit_with_target));

        let sit_without_target: Value =
            serde_json::from_str(r#"{"Name":"LeisureInteract","Params":{"Option":{"Type":"SitDown"}}}"#)
                .unwrap();
        assert!(!is_safe_bt_leisure_interact(&sit_without_target));

        let context_cast: Value =
            serde_json::from_str(r#"{"Name":"LeisureInteract","Params":{"Option":{"Type":"Catapult"}}}"#)
                .unwrap();
        assert!(!is_safe_bt_leisure_interact(&context_cast));
    }

    #[test]
    fn reentrant_refresh_flags_and_should_hide_world_entity_prevent_recursion_and_ghost_spawns() {
        tree::REFRESH_LOOP_DEPTH.with(|d| d.set(1));
        tree::PENDING_REFRESH_QUESTS.with(|p| p.set(false));
        tree::PENDING_REFRESH_PUSH.with(|p| p.set(false));
        tree::PENDING_RECHECK_CONDITIONS.with(|p| p.set(false));

        assert_eq!(tree::REFRESH_LOOP_DEPTH.with(|d| d.get()), 1);

        tree::REFRESH_LOOP_DEPTH.with(|d| d.set(0));
        tree::PENDING_REFRESH_QUESTS.with(|p| p.set(false));
        tree::PENDING_REFRESH_PUSH.with(|p| p.set(false));
        tree::PENDING_RECHECK_CONDITIONS.with(|p| p.set(false));

        let mut targets = HashSet::new();
        targets.insert(310000014);

        let mut info = QuestInfo::default();
        info.world.hidden_entities = vec![310000014];
        info.world.shown_entities = vec![880700164];

        assert!(should_hide_world_entity(&info, &targets, 310000014));
        assert!(!should_hide_world_entity(&info, &targets, 880700164));
    }

    #[test]
    fn allows_client_submit_node_blocks_do_interact_and_play_flow_while_allowing_reach_area() {
        let interact_node: Value =
            serde_json::from_str(r#"{"Type":"ChildQuest","Condition":{"Type":"DoInteract"}}"#)
                .unwrap();
        assert!(!allows_client_submit_node(&interact_node));

        let playflow_node: Value =
            serde_json::from_str(r#"{"Type":"ChildQuest","Condition":{"Type":"PlayFlow"}}"#)
                .unwrap();
        assert!(!allows_client_submit_node(&playflow_node));

        let reach_node: Value =
            serde_json::from_str(r#"{"Type":"ChildQuest","Condition":{"Type":"ReachArea"}}"#)
                .unwrap();
        assert!(allows_client_submit_node(&reach_node));
    }

    #[test]
    fn quest_fix_processor_on_progress_and_loading_defer_behave_cleanly() {
        use crate::component::player::{
            PlayerBasicComponent, PlayerEchoComponent, PlayerInventoryComponent,
            PlayerMapComponent, PlayerProgressComponent, PlayerQuestComponent,
            PlayerWeaponComponent,
        };
        use crate::sink::VecPushSink;
        use sonoro_gamesv_data::Assets;
        use sonoro_gamesv_data::lazy_node_store::NodeEntry;
        use sonoro_gamesv_fs::quest_info::ActiveQuest;
        use sonoro_proto::enums::BtType;
        use sonoro_proto::pb::TeleportNotify;
        use std::time::{SystemTime, UNIX_EPOCH};

        let dir = std::env::temp_dir().join(format!(
            "wuwa_quest_fix_test_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fs = sonoro_common::fs::FileSystem::open(dir.to_str().unwrap()).unwrap();
        let assets = Assets::default();
        let mut sink = VecPushSink::default();
        let mut events = crate::event_queue::EventQueue::default();
        let mut basic = PlayerBasicComponent {
            player_id: 1,
            ..Default::default()
        };
        let mut inv = PlayerInventoryComponent {
            player_id: 1,
            ..Default::default()
        };
        let mut wep = PlayerWeaponComponent {
            player_id: 1,
            ..Default::default()
        };
        let mut echo = PlayerEchoComponent {
            player_id: 1,
            ..Default::default()
        };
        let mut map = PlayerMapComponent {
            player_id: 1,
            ..Default::default()
        };
        let mut quest = PlayerQuestComponent {
            player_id: 1,
            ..Default::default()
        };
        quest.info.active_quests.push(ActiveQuest {
            quest_id: 999_001,
            active_nodes: vec![50],
            finished_nodes: Vec::new(),
            killed_entities: Vec::new(),
        });
        let mut prog = PlayerProgressComponent {
            player_id: 1,
            ..Default::default()
        };
        let mut scene = crate::scene::Scene::from_parts(
            1,
            8,
            Default::default(),
            Default::default(),
            Default::default(),
        );
        scene.join_scene_pushed = true;
        scene.scene_loading_finished = false;

        let tp_node = NodeEntry {
            id: 50,
            parent_id: 1,
            node_type: "ChildQuest".to_string(),
            count: 0,
            reward_id: 0,
            data: serde_json::json!({
                "Type": "ChildQuest",
                "Id": 50,
                "ParentNodeId": 1,
                "FixProcessor": {
                    "FixActions": [{
                        "Timing": "OnProgress",
                        "ThenActions": [
                            {
                                "Name": "ServerSetPlayerPos",
                                "Params": {
                                    "TelePortConfig": {
                                        "Type": 0,
                                        "TargetPos": { "X": 100.0, "Y": 200.0, "Z": 300.0, "A": 0.0 }
                                    }
                                }
                            },
                            {
                                "Name": "FinishCondition",
                                "Params": {}
                            }
                        ]
                    }]
                }
            }),
        };

        let mut qctx = QuestContext {
            assets: &assets,
            fs: &fs,
            sink: &mut sink,
            scene: Some(&mut scene),
            scene_comp: None,
            events: &mut events,
            basic_comp: &mut basic,
            inventory_comp: &mut inv,
            weapon_comp: &mut wep,
            echo_comp: &mut echo,
            map_comp: &mut map,
            quest_comp: &mut quest,
            role_comp: None,
            guide_comp: None,
            mail_comp: None,
            progress_comp: Some(&mut prog),
            dirty_saves: None,
            activity_notify: None,
        };

        let deferred = tree::run_node_fix_processor_for_bt(
            &mut qctx,
            BtType::BtTypeQuest,
            999_001,
            &tp_node,
            &["OnProgress", "Default"],
            true,
        )
        .unwrap();
        assert!(!deferred.ran_any && !deferred.finish_condition);
        assert!(
            qctx.scene
                .as_deref()
                .unwrap()
                .fired_fix_actions
                .is_empty(),
            "loading deferral must not consume one-shot FixAction"
        );

        qctx.scene.as_deref_mut().unwrap().scene_loading_finished = true;
        let fired = tree::run_node_fix_processor_for_bt(
            &mut qctx,
            BtType::BtTypeQuest,
            999_001,
            &tp_node,
            &["OnProgress", "Default"],
            true,
        )
        .unwrap();
        assert!(fired.ran_any && fired.finish_condition);
        assert!(
            qctx.sink
                .packets
                .iter()
                .any(|p| p.msg_id == TeleportNotify::MSG_ID),
            "FixProcessor ServerSetPlayerPos must push TeleportNotify once loading finishes"
        );

        let repeat = tree::run_node_fix_processor_for_bt(
            &mut qctx,
            BtType::BtTypeQuest,
            999_001,
            &tp_node,
            &["OnProgress", "Default"],
            true,
        )
        .unwrap();
        assert!(!repeat.ran_any);

        let periodic_node = NodeEntry {
            id: 51,
            parent_id: 1,
            node_type: "ChildQuest".to_string(),
            count: 0,
            reward_id: 0,
            data: serde_json::json!({
                "Type": "ChildQuest",
                "Id": 51,
                "ParentNodeId": 1,
                "FixProcessor": {
                    "FixActions": [{
                        "Timing": "OnProgress",
                        "Period": true,
                        "CheckPeriod": 60,
                        "ThenActions": [{ "Name": "FinishCondition", "Params": {} }]
                    }]
                }
            }),
        };
        let p1 = tree::run_node_fix_processor_for_bt(
            &mut qctx,
            BtType::BtTypeQuest,
            999_001,
            &periodic_node,
            &["OnProgress", "Default"],
            true,
        )
        .unwrap();
        assert!(p1.ran_any && p1.finish_condition);
        let p2 = tree::run_node_fix_processor_for_bt(
            &mut qctx,
            BtType::BtTypeQuest,
            999_001,
            &periodic_node,
            &["OnProgress", "Default"],
            true,
        )
        .unwrap();
        assert!(!p2.ran_any, "CheckPeriod cooldown must suppress immediate re-fire");

        qctx.scene
            .as_deref_mut()
            .unwrap()
            .clear_fix_actions_for_node(BtType::BtTypeQuest, 999_001, 51);
        let p3 = tree::run_node_fix_processor_for_bt(
            &mut qctx,
            BtType::BtTypeQuest,
            999_001,
            &periodic_node,
            &["OnProgress", "Default"],
            true,
        )
        .unwrap();
        assert!(p3.ran_any && p3.finish_condition);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn background_quest_rollback_preserves_restriction_and_dedupes_client_select_echo() {
        use crate::component::player::{
            PlayerBasicComponent, PlayerEchoComponent, PlayerInventoryComponent,
            PlayerMapComponent, PlayerProgressComponent, PlayerQuestComponent,
            PlayerWeaponComponent,
        };
        use crate::sink::VecPushSink;
        use sonoro_gamesv_data::Assets;
        use sonoro_gamesv_fs::quest_info::ActiveQuest;
        use sonoro_proto::enums::FailReason;
        use sonoro_proto::pb::{BtRollbackStartNotify, OperationRestrictionNotify};
        use sonoro_proto::wire::PbMessage;
        use std::time::{SystemTime, UNIX_EPOCH};

        let dir = std::env::temp_dir().join(format!(
            "wuwa_bg_rollback_restr_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fs = sonoro_common::fs::FileSystem::open(dir.to_str().unwrap()).unwrap();
        let assets = Assets::default();
        let mut sink = VecPushSink::default();
        let mut events = crate::event_queue::EventQueue::default();
        let mut basic = PlayerBasicComponent {
            player_id: 1,
            ..Default::default()
        };
        let mut inv = PlayerInventoryComponent {
            player_id: 1,
            ..Default::default()
        };
        let mut wep = PlayerWeaponComponent {
            player_id: 1,
            ..Default::default()
        };
        let mut echo = PlayerEchoComponent {
            player_id: 1,
            ..Default::default()
        };
        let mut map = PlayerMapComponent {
            player_id: 1,
            ..Default::default()
        };
        let mut quest = PlayerQuestComponent {
            player_id: 1,
            ..Default::default()
        };
        quest.info.tracked_quest_id = 125_000_125;
        quest.info.active_quests.push(ActiveQuest {
            quest_id: 125_000_125,
            active_nodes: vec![43],
            finished_nodes: Vec::new(),
            killed_entities: Vec::new(),
        });
        quest.info.active_quests.push(ActiveQuest {
            quest_id: 692_700_001,
            active_nodes: vec![7],
            finished_nodes: Vec::new(),
            killed_entities: Vec::new(),
        });
        let mut prog = PlayerProgressComponent {
            player_id: 1,
            ..Default::default()
        };
        let mut scene = crate::scene::Scene::from_parts(
            1,
            903,
            Default::default(),
            Default::default(),
            Default::default(),
        );
        scene.scene_loading_finished = true;
        // Client hook restriction active with owner = 0 (client HookActions).
        scene.operation_restriction_active = false;
        scene.operation_restriction_owner_quest = 0;

        let mut qctx = QuestContext {
            assets: &assets,
            fs: &fs,
            sink: &mut sink,
            scene: Some(&mut scene),
            scene_comp: None,
            events: &mut events,
            basic_comp: &mut basic,
            inventory_comp: &mut inv,
            weapon_comp: &mut wep,
            echo_comp: &mut echo,
            map_comp: &mut map,
            quest_comp: &mut quest,
            role_comp: None,
            guide_comp: None,
            mail_comp: None,
            progress_comp: Some(&mut prog),
            dirty_saves: None,
            activity_notify: None,
        };

        // 1) Rolling back untracked background quest 692700001 must NOT send OperationRestrictionNotify { IsNull: true }.
        tree::rollback_quest_to_node(&mut qctx, 692_700_001, 12, FailReason::TimeRange, false)
            .unwrap();
        assert!(
            !qctx
                .sink
                .packets
                .iter()
                .any(|p| p.msg_id == OperationRestrictionNotify::MSG_ID),
            "untracked background quest rollback must not emit OperationRestrictionNotify"
        );
        assert_eq!(
            qctx.scene.as_deref().unwrap().last_server_rollback_quest_id,
            692_700_001
        );

        // 2) Client echo BtRollbackRequest(Select=1) for that background quest within 1500ms must be deduped.
        qctx.sink.packets.clear();
        events::on_client_bt_rollback(&mut qctx, 692_700_001, 692_700_001, 1).unwrap();
        assert!(
            !qctx
                .sink
                .packets
                .iter()
                .any(|p| p.msg_id == BtRollbackStartNotify::MSG_ID),
            "background quest Select=1 rollback echo must be deduped"
        );

        // 3) Quest-owned active restriction IS lifted when its owner/tracked quest rolls back,
        //    and NOT lifted when another untracked quest rolls back while owner = 125000125.
        qctx.scene.as_deref_mut().unwrap().operation_restriction_active = true;
        qctx.scene
            .as_deref_mut()
            .unwrap()
            .operation_restriction_owner_quest = 125_000_125;
        qctx.sink.packets.clear();
        tree::rollback_quest_to_node(&mut qctx, 692_700_001, 12, FailReason::TimeRange, false)
            .unwrap();
        assert!(
            qctx.scene.as_deref().unwrap().operation_restriction_active,
            "background rollback must preserve restriction owned by quest 125000125"
        );
        assert!(
            !qctx
                .sink
                .packets
                .iter()
                .any(|p| p.msg_id == OperationRestrictionNotify::MSG_ID)
        );

        tree::rollback_quest_to_node(&mut qctx, 125_000_125, 0, FailReason::DefaultFail, false)
            .unwrap();
        assert!(!qctx.scene.as_deref().unwrap().operation_restriction_active);
        assert_eq!(
            qctx.scene
                .as_deref()
                .unwrap()
                .operation_restriction_owner_quest,
            0
        );
        assert!(qctx.sink.packets.iter().any(|p| {
            p.msg_id == OperationRestrictionNotify::MSG_ID
                && OperationRestrictionNotify::decode(p.payload.as_slice())
                    .is_ok_and(|n| n.IsNull)
        }));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_entity_motion_and_hook_progress_clears_scoped_and_global_keys() {
        let mut info = sonoro_gamesv_fs::progress_info::ProgressInfo::default();
        info.set_key_int("world_pos:m903:159000003:x", 1000);
        info.set_key_int("quest_spline:m903:159000003", 42);
        info.set_key_int("quest_spline_active:m903:159000003", 1);
        info.set_key_int("scene_item_spline_active:m903:159000003", 1);
        info.set_key_int("scene_item_spline_cfg:m903:159000003", 99);
        info.set_key_int("scene_item_spline_status:m903:159000003", 2);
        info.set_key_int("scene_item_spline_opt:m903:159000003", 3);
        info.set_key_int("vehicle:spline_active:m903:159000003", 1);
        info.set_key_int("vehicle:spline:m903:159000003", 55);
        info.set_key_int("scene_item_move_target_active:m903:159000003", 1);
        info.set_key_int("scene_item_move_target:m903:159000003:x", 4000);
        info.set_key_int("patrol:dir:m903:159000003", 1);
        info.set_key_int("hook_point:active:159000003", 1);
        info.mark_claim("hook_point:active:159000003");
        info.mark_claim("hook_point:disabled:159000003");
        info.set_key_int("hook_point:active:999999", 1);
        info.set_key_int("world_pos:m903:999999:x", 9000);

        let cleared = crate::helpers::entity_motion::clear_entity_motion_and_hook_progress(
            &mut info,
            None,
            903,
            159_000_003,
        );
        assert!(cleared);
        for key in [
            "world_pos:m903:159000003:x",
            "quest_spline:m903:159000003",
            "quest_spline_active:m903:159000003",
            "scene_item_spline_active:m903:159000003",
            "scene_item_spline_cfg:m903:159000003",
            "scene_item_spline_status:m903:159000003",
            "scene_item_spline_opt:m903:159000003",
            "vehicle:spline_active:m903:159000003",
            "vehicle:spline:m903:159000003",
            "scene_item_move_target_active:m903:159000003",
            "scene_item_move_target:m903:159000003:x",
            "patrol:dir:m903:159000003",
            "hook_point:active:159000003",
        ] {
            assert!(
                !info.dynamic.ints.iter().any(|e| e.key == key),
                "stale key {key} should be removed"
            );
        }
        assert!(!info.has_claim("hook_point:active:159000003"));
        assert!(!info.has_claim("hook_point:disabled:159000003"));
        assert_eq!(info.get_key_int("hook_point:active:999999"), 1);
        assert_eq!(info.get_key_int("world_pos:m903:999999:x"), 9000);
    }

    #[test]
    fn enable_level_play_defers_during_client_teleport_until_teleport_finish() {
        use crate::component::player::{
            PlayerBasicComponent, PlayerEchoComponent, PlayerInventoryComponent,
            PlayerMapComponent, PlayerProgressComponent, PlayerQuestComponent,
            PlayerWeaponComponent,
        };
        use crate::sink::VecPushSink;
        use sonoro_gamesv_data::Assets;
        use sonoro_proto::pb::{LevelPlayStateNotify, TeleportNotify};
        use sonoro_proto::wire::PbMessage;
        use std::time::{SystemTime, UNIX_EPOCH};

        let dir = std::env::temp_dir().join(format!(
            "wuwa_lp_teleport_defer_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fs = sonoro_common::fs::FileSystem::open(dir.to_str().unwrap()).unwrap();
        let assets = Assets::default();
        let mut sink = VecPushSink::default();
        let mut events = crate::event_queue::EventQueue::default();
        let mut basic = PlayerBasicComponent {
            player_id: 1,
            ..Default::default()
        };
        let mut inv = PlayerInventoryComponent {
            player_id: 1,
            ..Default::default()
        };
        let mut wep = PlayerWeaponComponent {
            player_id: 1,
            ..Default::default()
        };
        let mut echo = PlayerEchoComponent {
            player_id: 1,
            ..Default::default()
        };
        let mut map = PlayerMapComponent {
            player_id: 1,
            ..Default::default()
        };
        let mut quest = PlayerQuestComponent {
            player_id: 1,
            ..Default::default()
        };
        let mut prog = PlayerProgressComponent {
            player_id: 1,
            ..Default::default()
        };
        let mut scene = crate::scene::Scene::from_parts(
            1,
            8,
            Default::default(),
            Default::default(),
            Default::default(),
        );
        scene.scene_loading_finished = true;

        let mut qctx = QuestContext {
            assets: &assets,
            fs: &fs,
            sink: &mut sink,
            scene: Some(&mut scene),
            scene_comp: None,
            events: &mut events,
            basic_comp: &mut basic,
            inventory_comp: &mut inv,
            weapon_comp: &mut wep,
            echo_comp: &mut echo,
            map_comp: &mut map,
            quest_comp: &mut quest,
            role_comp: None,
            guide_comp: None,
            mail_comp: None,
            progress_comp: Some(&mut prog),
            dirty_saves: None,
            activity_notify: None,
        };

        let mut cbs = super::action_callbacks::<VecPushSink>();
        let actions = vec![
            serde_json::json!({
                "Name": "SetPlayerPos",
                "Params": {
                    "TelePortConfig": {
                        "Type": 0,
                        "TargetPos": { "X": 1107397.88, "Y": 1086039.75, "Z": 20014.17, "A": 0.0 }
                    }
                }
            }),
            serde_json::json!({
                "Name": "EnableLevelPlay",
                "Params": {
                    "Configs": [{ "LevelPlayId": 143_850_005, "Enable": true }]
                }
            }),
        ];
        quest_actions::execute_action_list(&mut qctx, &mut cbs, 125_000_125, 4, &actions)
            .unwrap();

        assert!(
            qctx.sink
                .packets
                .iter()
                .any(|p| p.msg_id == TeleportNotify::MSG_ID),
            "SetPlayerPos must push TeleportNotify"
        );
        assert!(
            !qctx
                .sink
                .packets
                .iter()
                .any(|p| p.msg_id == LevelPlayStateNotify::MSG_ID),
            "EnableLevelPlay must defer while client teleport is in flight"
        );
        assert_eq!(
            qctx.progress_comp
                .as_deref()
                .unwrap()
                .info
                .get_key_int("lp_state:143850005"),
            0
        );

        assert!(
            qctx.scene
                .as_deref_mut()
                .unwrap()
                .mark_due_teleport_actions(),
            "mark_due_teleport_actions must wake deferred EnableLevelPlay"
        );
        tree::on_timers_due(&mut qctx, 0).unwrap();

        assert!(
            qctx.sink.packets.iter().any(|p| {
                p.msg_id == LevelPlayStateNotify::MSG_ID
                    && LevelPlayStateNotify::decode(p.payload.as_slice())
                        .is_ok_and(|n| n.Id == 143_850_005 && n.State == 2)
            }),
            "EnableLevelPlay(143850005) must run once TeleportFinish wakes deferred actions"
        );
        assert_eq!(
            qctx.progress_comp
                .as_deref()
                .unwrap()
                .info
                .get_key_int("lp_state:143850005"),
            2
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
