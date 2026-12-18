use std::borrow::Cow;
use std::cell::Cell;
use std::collections::{BTreeMap, HashSet};
use std::io;

use serde_json::{Map, Value};
use sonoro_gamesv_data::asset_indexes::MapEntityKey;
use sonoro_gamesv_fs::quest_info::append_unique_int;
use sonoro_proto::enums::{
    BtType, ChildQuestNodeStatus, ErrorCode, FailReason, GameCtxType, QuestState, TimerSetType,
};
use sonoro_proto::pb::{
    BtRollbackStartNotify, FlowEndNotify, FlowOptionInfoList, GameCtxPbCtxInfoOneof,
    LordGymLevelPlayResultNotify, NormalInteractCtxPb, QuestGiveUpNotify, TimerInfoPb,
    TowerEndNotify, TowerFloorPb, TowerFloorUpdateNotify, TowerRolePb,
    UpdateChildQuestNodeStatusNotify, UpdateTimerInfoNotify,
};

use crate::helpers::condition;
use crate::helpers::level_play::{self, LevelPlayContext};
use crate::helpers::morale::{self, DEFAULT_KEEP_ITEM_ID, DEFAULT_TEMP_ITEM_ID};
use crate::helpers::quest_actions;
use crate::helpers::quest_types::{
    QuestContext, json_bool, json_float, json_i64, json_int, json_str, parse_int_list,
    resolve_var_name,
};
use crate::helpers::reward;
use crate::scene::now_millis;
use crate::sink::PushSink;

use super::triggers::{
    build_pre_show_quest_list, child_quest_timer_type, consume_hand_in_items,
    count_node_actions, find_node_by_id, get_child_condition, handle_interact_option,
    is_battle_attr_or_wait_satisfied, is_kill_satisfied_in_ctx, is_level_play_satisfied,
    is_schedule_time_window_match, is_server_auto_interact, mark_and_check_do_interact_complete,
    match_do_interact, matches_check_ui_game_key, matches_hand_in_entity,
    matches_quest_interact_starter, matches_reach_area, nested_dungeon_id,
    push_entity_level_events, push_node_progress_notify, push_ready_quest_list,
    quest_failed_timer_type, reevaluate_condition_listeners, reevaluate_in_range_triggers,
    resolve_config_id, scene_entity_ctx, snapshot_active_quest_ids, start_flow_from_obj,
    start_flow_params_bt,
};
use super::{
    PROLOGUE_QUEST_ID,
    tree::{
        activate_quest, active_monitor_nodes_for_quest, advance_matching_child_nodes,
        advance_quest_tree, check_active_quest_failed_monitors, complete_child_quest,
        complete_matching_child_quests, extend_fail_timers_on_entity_state,
        extend_fail_timers_on_kill, finalize_progression, finish_non_child_node, is_eligible_quest,
        is_subtree_active_for_monitor, recheck_pending_conditions, refresh_available_quests,
        rollback_quest_to_node, step_pending_control_nodes,
    },
};

thread_local! {
    static TIME_CHANGE_DEPTH: Cell<u32> = const { Cell::new(0) };
    static ENTITY_GROUP_DEPTH: Cell<u32> = const { Cell::new(0) };
}

struct EntityGroupDepthGuard;
impl EntityGroupDepthGuard {
    fn try_enter() -> Option<Self> {
        ENTITY_GROUP_DEPTH.with(|d| {
            let cur = d.get();
            if cur >= 4 {
                None
            } else {
                d.set(cur + 1);
                Some(Self)
            }
        })
    }
}
impl Drop for EntityGroupDepthGuard {
    fn drop(&mut self) {
        ENTITY_GROUP_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

struct TimeChangeGuard;
impl TimeChangeGuard {
    fn try_enter() -> Option<Self> {
        TIME_CHANGE_DEPTH.with(|d| {
            let cur = d.get();
            if cur >= 2 {
                None
            } else {
                d.set(cur + 1);
                Some(Self)
            }
        })
    }
}
impl Drop for TimeChangeGuard {
    fn drop(&mut self) {
        TIME_CHANGE_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuestEventKind {
    Parkour,
    RhythmGame,
    SlidingBlocks,
    Deliver,
    Communicate,
    CheckPlayerInput,
    FinishArcadeGameplay,
    SpringManorGameplayClose,
    CompareActorVar,
    CrossSceneSyncKill,
    FinishFlipper,
    FinishKuroSimpleCombatKill,
    FinishKurotato,
    FinishRoleTower,
    FinishRollBlock,
    FinishSurvivorsRouge,
    FinishTetris,
    FinishTrapDefense,
    NewHandInItems,
    ParallaxAlign,
    PlaybackShowTimeline,
    TakePicturesWithTimeScale,
    WalkingPattern,
}

impl QuestEventKind {
    pub fn condition_type(self) -> &'static str {
        match self {
            Self::Parkour => "Parkour",
            Self::RhythmGame => "RhythmGame",
            Self::SlidingBlocks => "SlidingBlocks",
            Self::Deliver => "Deliver",
            Self::Communicate => "Communicate",
            Self::CheckPlayerInput => "CheckPlayerInput",
            Self::FinishArcadeGameplay => "FinishArcadeGameplay",
            Self::SpringManorGameplayClose => "SpringManorGameplayClose",
            Self::CompareActorVar => "CompareActorVar",
            Self::CrossSceneSyncKill => "CrossSceneSyncKillMonster",
            Self::FinishFlipper => "FinishFlipper",
            Self::FinishKuroSimpleCombatKill => "FinishKuroSimpleCombatKillMonster",
            Self::FinishKurotato => "FinishKurotato",
            Self::FinishRoleTower => "FinishRoleTower",
            Self::FinishRollBlock => "FinishRollBlock",
            Self::FinishSurvivorsRouge => "FinishSurvivorsRouge",
            Self::FinishTetris => "FinishTetris",
            Self::FinishTrapDefense => "FinishTrapDefense",
            Self::NewHandInItems => "NewHandInItems",
            Self::ParallaxAlign => "ParallaxAlign",
            Self::PlaybackShowTimeline => "PlaybackShowTimeline",
            Self::TakePicturesWithTimeScale => "TakePicturesWithTimeScale",
            Self::WalkingPattern => "WalkingPattern",
        }
    }
}

fn merged_interact_component<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    cfg_id: i32,
) -> Option<sonoro_gamesv_data::tables::entity_components::interact::InteractComponent> {
    if cfg_id <= 0 {
        return None;
    }
    let inst_id = ctx.scene.as_deref().map_or(8, |s| s.instance_id);
    let lcfg = ctx.assets.find_level_entity(inst_id, i64::from(cfg_id))?;
    let mut components = lcfg.ComponentsData.clone();
    if let Some(tpl) = ctx.assets.find_template_config(&lcfg.BlueprintType) {
        tpl.ComponentsData.merge_into(&mut components);
    }
    components.InteractComponent
}

/// Client side of a normal interact option: excludes server-initiated Auto option sweeps.
fn push_normal_interact_level_events<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    entity_id: i64,
    cfg_id: i32,
    option_index: i32,
    actions: &[sonoro_gamesv_data::tables::entity_components::interact::Action],
) {
    if is_server_auto_interact() {
        return;
    }
    let Some(entity_ctx) = scene_entity_ctx(ctx, entity_id, cfg_id) else {
        return;
    };
    let raw: Vec<Value> = actions
        .iter()
        .map(|act| act.Raw.clone().unwrap_or_default())
        .collect();
    push_entity_level_events(
        ctx,
        GameCtxType::NormalInteract,
        GameCtxPbCtxInfoOneof::NormalInteract(NormalInteractCtxPb {
            EntityCtx: Some(entity_ctx),
            OptionIndex: option_index,
        }),
        &raw,
    );
}

fn execute_normal_interact_actions<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    entity_id: i64,
    cfg_id: i32,
    option_index: i32,
    actions: &[sonoro_gamesv_data::tables::entity_components::interact::Action],
    no_active_flow: bool,
) -> io::Result<()> {
    push_normal_interact_level_events(ctx, entity_id, cfg_id, option_index, actions);
    let mut cbs = super::action_callbacks();
    cbs.self_entity_config_id = cfg_id;
    cbs.is_flow_action = false;
    let mut state_changed = false;
    let mut started_flow = false;

    let mut can_start_sync_flow = no_active_flow;
    for act in actions {
        if act.Name == "PlayFlow" {
            if !started_flow
                && let Some(p) = &act.Params
            {
                let is_async = act
                    .Raw
                    .as_ref()
                    .and_then(|v| v.get("Params"))
                    .and_then(|vp| vp.get("Async"))
                    .and_then(|b| b.as_bool())
                    .unwrap_or(false);
                if !is_async
                    && !can_start_sync_flow
                    && let Some(scene) = ctx.scene.as_deref_mut()
                {
                    scene.clear_active_flow();
                    can_start_sync_flow = true;
                }
                if is_async || can_start_sync_flow {
                    let flow_name = p
                        .FlowListName
                        .as_deref()
                        .or_else(|| p.Flow.as_ref().and_then(|f| f.FlowListName.as_deref()))
                        .or_else(|| p.Flows.as_ref().and_then(|f| f.FlowListName.as_deref()))
                        .unwrap_or("");
                    let flow_id = p
                        .FlowId
                        .or_else(|| p.Flow.as_ref().and_then(|f| f.FlowId))
                        .or_else(|| p.Flows.as_ref().and_then(|f| f.FlowId))
                        .unwrap_or(0);
                    let state_id = p
                        .StateId
                        .or_else(|| p.Flow.as_ref().and_then(|f| f.StateId))
                        .or_else(|| p.Flows.as_ref().and_then(|f| f.StateId))
                        .unwrap_or(1)
                        .max(1);
                    if !flow_name.is_empty() && flow_id > 0 {
                        let _ = start_entity_interact_flow(
                            ctx,
                            entity_id,
                            cfg_id,
                            option_index,
                            flow_name,
                            flow_id,
                            state_id,
                            false,
                            is_async,
                        )?;
                        if !is_async {
                            started_flow = true;
                        }
                    }
                }
            }
        } else if act.Name == "ChangeSelfEntityState" {
            let Some(p) = &act.Params else { continue };
            let state_str = if !p.EntityState.is_empty() {
                p.EntityState.as_str()
            } else {
                p.State.as_deref().unwrap_or("")
            };
            if !state_str.is_empty() {
                quest_actions::apply_entity_state_change(ctx, &cbs, cfg_id, state_str)?;
                state_changed = true;
            }
        } else if let Some(raw_act) = &act.Raw {
            let prev_owner = if let Some(scene) = ctx.scene.as_deref_mut() {
                let prev = scene.active_flow_owner_entity_id;
                scene.active_flow_owner_entity_id = entity_id;
                prev
            } else {
                0
            };
            let res = quest_actions::execute_action(ctx, &mut cbs, 0, option_index, raw_act);
            if let Some(scene) = ctx.scene.as_deref_mut() {
                scene.active_flow_owner_entity_id = prev_owner;
            }
            res?;
            state_changed = true;
        } else if act.Name == "ChangeEntityState" {
            let Some(p) = &act.Params else { continue };
            let action_type = p.Type.as_deref().unwrap_or("Directly");
            if action_type == "BatchDirectly" {
                let Some(state_str) = p.State.as_deref().filter(|s| !s.is_empty()) else {
                    continue;
                };
                for &eid in &p.EntityIds {
                    if let Ok(eid32) = i32::try_from(eid) {
                        quest_actions::apply_entity_state_change(ctx, &cbs, eid32, state_str)?;
                        state_changed = true;
                    }
                }
            } else if let Some(eid) = p.EntityId.and_then(|v| i32::try_from(v).ok()).filter(|&v| v > 0) {
                if action_type == "Loop" {
                    let map_id = ctx.scene.as_deref().map_or(0, |s| s.instance_id);
                    let eid64 = i64::from(eid);
                    let cur = ctx
                        .quest_comp
                        .info
                        .get_entity_state_in_map(
                            map_id,
                            eid64,
                            quest_actions::is_multi_map_entity(ctx.assets, eid64),
                        )
                        .unwrap_or("");
                    let next_state = if cur.contains("激活") {
                        "关卡.Common.状态.常态"
                    } else {
                        "关卡.Common.状态.激活"
                    };
                    quest_actions::apply_entity_state_change(ctx, &cbs, eid, next_state)?;
                    state_changed = true;
                } else if let Some(state_str) = p.State.as_deref().filter(|s| !s.is_empty()) {
                    quest_actions::apply_entity_state_change(ctx, &cbs, eid, state_str)?;
                    state_changed = true;
                }
            }
        } else if act.Name == "TeleportDungeon" {
            if let Some(p) = &act.Params
                && let Some(did) = p.DungeonId.filter(|&d| d > 0)
            {
                let transition_option = quest_actions::parse_transition_option_pb(
                    act.Raw
                        .as_ref()
                        .and_then(|r| r.get("Params"))
                        .and_then(|pr| pr.get("TransitionOption")),
                );
                quest_actions::resolve_teleport_dungeon_action_with_transition(
                    ctx,
                    did,
                    p.LocationEntityId.filter(|&id| id > 0),
                    transition_option,
                )?;
            }
        } else if act.Name == "ExitDungeon" {
            let pos_eid = act
                .Params
                .as_ref()
                .and_then(|p| p.LocationEntityId)
                .and_then(|id| i32::try_from(id).ok())
                .filter(|&id| id > 0)
                .unwrap_or(0);
            quest_actions::leave_current_dungeon(ctx, pos_eid)?;
        }
    }

    if state_changed {
        ctx.save_quest_dirty()?;
        let cond_progressed = super::tree::recheck_pending_conditions(ctx)?;
        let ctrl_progressed = super::tree::step_pending_control_nodes(ctx)?;
        if cond_progressed || ctrl_progressed {
            super::tree::finalize_progression(ctx)?;
        }
    }
    Ok(())
}

pub fn on_interact_handled<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    entity_id: i64,
    option_index: i32,
) -> io::Result<bool> {
    let cfg_id = resolve_config_id(ctx.scene.as_deref(), entity_id);
    if crate::helpers::roll_block::try_launch_for_trigger(ctx, "Interact", cfg_id)? {
        finalize_progression(ctx)?;
        return Ok(true);
    }
    let interact_comp = merged_interact_component(ctx, cfg_id);
    let prefer_normal_opt = option_index >= 0
        && cfg_id > 0
        && interact_comp.as_ref().is_some_and(|ic| {
            !ic.Disabled.unwrap_or(false)
                && ic.Options.get(option_index as usize).is_some_and(|opt| {
                    opt.DoIntactType.as_deref() != Some("Disabled")
                        && opt.Condition.as_ref().is_none_or(|opt_cond| {
                            let mut eval_ctx = ctx.make_eval_context();
                            eval_ctx.self_entity_config_id = cfg_id;
                            condition::eval_inline_condition_block(&eval_ctx, opt_cond)
                        })
                })
        });

    if !prefer_normal_opt
        && let Some(scene) = ctx.scene.as_deref()
        && !scene.dynamic_interact_options.is_empty()
    {
        for opt in scene.dynamic_interact_options.clone() {
            if opt.entity_net_id != entity_id && opt.entity_config_id != cfg_id {
                continue;
            }
            if opt.bt_type == BtType::BtTypeLevelPlay {
                if let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(opt.quest_id)
                    && let Some(node) = find_node_by_id(&nodes, opt.node_id).cloned()
                    && let Some(cond) = get_child_condition(&node.data).cloned()
                    && json_str(cond.get("Type")) == Some("DoInteract")
                    && match_do_interact(&cond, entity_id, cfg_id, option_index).is_some()
                    && execute_level_play_dynamic_interact(ctx, &opt, entity_id)?
                {
                    finalize_progression(ctx)?;
                    return Ok(true);
                }
                continue;
            }
            if opt.bt_type != BtType::BtTypeQuest {
                continue;
            }
            if let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(opt.quest_id)
                && let Some(node) = find_node_by_id(&nodes, opt.node_id).cloned()
                && let Some(cond) = get_child_condition(&node.data).cloned()
                && json_str(cond.get("Type")) == Some("DoInteract")
                && let Some(opt_obj) = match_do_interact(&cond, entity_id, cfg_id, option_index).cloned()
            {
                if handle_interact_option(
                    ctx,
                    opt.quest_id,
                    &nodes,
                    &node,
                    &cond,
                    entity_id,
                    &opt_obj,
                )? {
                    finalize_progression(ctx)?;
                }
                return Ok(true);
            }
        }
    }

    let mut progressed = false;

    let active_snapshot = snapshot_active_quest_ids(ctx);
    'active: for qid in active_snapshot {
        let Some(aq) = ctx.quest_comp.info.find_active_quest(qid).cloned() else {
            continue;
        };
        let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(qid) else {
            continue;
        };
        for &nid in &aq.active_nodes {
            let Some(node) = find_node_by_id(&nodes, nid).cloned() else {
                continue;
            };
            let Some(cond) = get_child_condition(&node.data).cloned() else {
                continue;
            };
            let ctype = json_str(cond.get("Type")).unwrap_or("");
            if ctype == "DoInteract"
                && !prefer_normal_opt
                && let Some(opt_obj) =
                    match_do_interact(&cond, entity_id, cfg_id, option_index).cloned()
            {
                if handle_interact_option(ctx, qid, &nodes, &node, &cond, entity_id, &opt_obj)? {
                    progressed = true;
                }
                break 'active;
            } else if ctype == "HandInItems"
                && matches_hand_in_entity(&cond, entity_id, cfg_id)
                && consume_hand_in_items(ctx, &cond)?
            {
                complete_child_quest(ctx, qid, &nodes, &node)?;
                progressed = true;
                break 'active;
            }
        }
    }

    if !progressed && ctx.quest_comp.info.has_finished_quest(PROLOGUE_QUEST_ID) {
        let candidates: Vec<i32> = {
            let eval_ctx = ctx.make_eval_context();
            ctx.assets
                .tables
                .quest_data
                .items
                .iter()
                .filter_map(|q| {
                    let d = &q.Data;
                    if d.DistributeType != "Interact" {
                        return None;
                    }
                    if !super::tree::is_eligible_quest(ctx, d, false) {
                        return None;
                    }
                    if !matches_quest_interact_starter(ctx, d, entity_id, cfg_id) {
                        return None;
                    }
                    condition::eval_quest_provide_conditions(&eval_ctx, d.ProvideType.as_ref())
                        .then_some(d.Id)
                })
                .collect()
        };
        for qid in candidates {
            if super::tree::activate_quest(ctx, qid, true)? {
                progressed = true;
            }
        }
    }

    if progressed {
        finalize_progression(ctx)?;
        return Ok(true);
    }

    if cfg_id > 0
        && option_index >= 0
        && let Some(ic) = interact_comp
        && let Some(opt) = ic.Options.get(option_index as usize)
    {
        if let Some(opt_cond) = &opt.Condition {
            let mut eval_ctx = ctx.make_eval_context();
            eval_ctx.self_entity_config_id = cfg_id;
            if !condition::eval_inline_condition_block(&eval_ctx, opt_cond) {
                return Ok(false);
            }
        }
        let mut no_active_flow = ctx.scene.as_deref().is_none_or(|s| s.active_flow_inc_id == 0);
        if let Some(ot) = &opt.Type {
            if ot.Type == "Flow" {
                if !no_active_flow
                    && let Some(scene) = ctx.scene.as_deref_mut()
                {
                    scene.clear_active_flow();
                    no_active_flow = true;
                }
                if no_active_flow && let Some(fl) = &ot.Flow {
                    let flow_name = fl.FlowListName.as_deref().unwrap_or("");
                    let flow_id = fl.FlowId.unwrap_or(0);
                    let state_id = fl.StateId.unwrap_or(1).max(1);
                    if !flow_name.is_empty() && flow_id > 0 {
                        let _ = start_entity_interact_flow(
                            ctx,
                            entity_id,
                            cfg_id,
                            option_index,
                            flow_name,
                            flow_id,
                            state_id,
                            false,
                            false,
                        )?;
                        return Ok(true);
                    }
                }
            } else if ot.Type == "Actions" {
                let source_inst_id = ctx.scene.as_deref().map_or(8, |s| s.instance_id);
                let source_door_pos = ctx
                    .scene
                    .as_deref()
                    .and_then(|s| s.entity_handle(entity_id))
                    .and_then(|h| {
                        ctx.scene
                            .as_deref()
                            .and_then(|s| s.entities[h.index].position.as_ref().map(|p| p.location))
                    })
                    .or_else(|| {
                        ctx.assets
                            .find_level_entity(source_inst_id, i64::from(cfg_id))
                            .and_then(|c| sonoro_gamesv_data::asset_indexes::entity_world_pos(&c))
                    });
                let teleported_dungeon_id = extract_teleport_dungeon_id_from_interact(&ot.Actions);
                execute_normal_interact_actions(
                    ctx,
                    entity_id,
                    cfg_id,
                    option_index,
                    &ot.Actions,
                    no_active_flow,
                )?;
                if let Some(did) = teleported_dungeon_id
                    && complete_nearby_do_interact_for_teleport_dungeon(
                        ctx,
                        source_inst_id,
                        source_door_pos,
                        did,
                    )?
                {
                    finalize_progression(ctx)?;
                }
                return Ok(true);
            }
        }
    }

    if cfg_id > 0 && option_index == 0 && execute_wuwago_interact(ctx, entity_id, cfg_id)? {
        finalize_progression(ctx)?;
        return Ok(true);
    }

    Ok(false)
}

fn execute_wuwago_interact<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    entity_id: i64,
    cfg_id: i32,
) -> io::Result<bool> {
    let map_id = ctx.scene.as_deref().map_or(8, |s| s.instance_id);
    let Some(lcfg) = ctx.assets.find_level_entity(map_id, i64::from(cfg_id)) else {
        return Ok(false);
    };
    let mut comps = lcfg.ComponentsData.clone();
    if let Some(tpl) = ctx.assets.find_template_config(&lcfg.BlueprintType) {
        tpl.ComponentsData.merge_into(&mut comps);
    }
    let Some(interact_cfgs) = comps
        .extra
        .iter()
        .chain(comps.template_extra.iter())
        .find_map(|e| match e {
            sonoro_gamesv_data::tables::entity_components::extra::ExtraEntry::WuWaGoComponent(w) => {
                w.WuWaGoEntity
                    .as_ref()
                    .and_then(|v| v.get("InteractConfig"))
                    .and_then(Value::as_array)
            }
            _ => None,
        })
    else {
        return Ok(false);
    };
    if interact_cfgs.is_empty() {
        return Ok(false);
    }
    let multi_map = quest_actions::is_multi_map_entity(ctx.assets, i64::from(cfg_id));
    let cur_state = ctx
        .quest_comp
        .info
        .get_entity_state_in_map(map_id, i64::from(cfg_id), multi_map)
        .map(str::to_string)
        .or_else(|| {
            comps
                .EntityStateComponent
                .as_ref()
                .filter(|e| !e.Disabled.unwrap_or(false))
                .and_then(|e| e.State.clone())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "关卡.Common.状态.常态".to_string());
    let chosen = interact_cfgs
        .iter()
        .find(|c| json_str(c.get("EntityState")) == Some(cur_state.as_str()))
        .or_else(|| interact_cfgs.first());
    let Some(actions) = chosen
        .and_then(|c| c.get("ActionList"))
        .and_then(Value::as_array)
    else {
        return Ok(false);
    };
    if actions.is_empty() {
        return Ok(false);
    }
    super::triggers::execute_entity_actions(ctx, entity_id, cfg_id, actions)?;
    Ok(true)
}

pub fn on_player_move<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    x: f32,
    y: f32,
    z: f32,
) -> io::Result<()> {
    if ctx
        .scene
        .as_deref()
        .is_some_and(|s| s.is_scene_loading_or_transitioning())
    {
        return Ok(());
    }
    let pos = [x, y, z];
    let now_ms = now_millis();
    if let Some(scene) = ctx.scene.as_deref()
        && now_ms < scene.teleport_fall_immune_until_ms
        && let Some(auth_pos) = scene
            .entity(scene.current_role_entity_id())
            .and_then(|e| e.position.map(|p| p.location))
            .or_else(|| scene.instance.players.first().map(|p| p.location))
    {
        let dx = pos[0] - auth_pos[0];
        let dy = pos[1] - auth_pos[1];
        let dz = pos[2] - auth_pos[2];
        if dx * dx + dy * dy + dz * dz > 500.0 * 500.0 {
            return Ok(());
        }
    }
    if check_avinoleum_void_respawn(ctx, pos)? {
        return Ok(());
    }
    if let Some(cur_map_id) = ctx.scene.as_deref().map(|s| s.instance_id) {
        quest_actions::sync_trial_ranges_at_pos(ctx, cur_map_id, pos)?;
    }
    super::triggers::evaluate_preload_range_triggers(ctx, pos)?;

    let mut progressed = advance_active_quest_nodes_at_pos(ctx, pos, true)?;

    if check_active_quest_failed_monitors(ctx, Some(pos))? {
        progressed = true;
    }

    if progressed {
        finalize_progression(ctx)?;
    }

    super::triggers::check_auto_interact_triggers(ctx, pos)?;

    if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx) {
        level_play::on_player_move(&mut lp_ctx, x, y, z)?;
    }
    Ok(())
}

fn check_avinoleum_void_respawn<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    pos: [f32; 3],
) -> io::Result<bool> {
    let now_ms = now_millis();
    let (inst_id, active_flow, immune_until, last_void_ms, in_vehicle) = {
        let Some(scene) = ctx.scene.as_deref() else {
            return Ok(false);
        };
        let in_veh = scene
            .entities
            .iter()
            .any(|s| s.player_id == Some(scene.player_id) && s.vehicle.is_some_and(|v| v.occupied));
        (
            scene.instance_id,
            scene.active_flow_inc_id,
            scene.teleport_fall_immune_until_ms,
            scene.last_void_respawn_ms,
            in_veh,
        )
    };
    if inst_id != 903
        || active_flow != 0
        || in_vehicle
        || now_ms < immune_until
        || now_ms.saturating_sub(last_void_ms) < 3_000
    {
        return Ok(false);
    }

    let cur_grav = ctx
        .scene
        .as_deref()
        .and_then(|s| s.entity(s.current_role_entity_id()))
        .and_then(|e| e.world_item.gravity.as_ref())
        .map(|g| g.location)
        .filter(|g| g[0] * g[0] + g[1] * g[1] + g[2] * g[2] > 1.0e-4)
        .unwrap_or([0.0, 0.0, -1.0]);
    let g_len =
        (cur_grav[0] * cur_grav[0] + cur_grav[1] * cur_grav[1] + cur_grav[2] * cur_grav[2]).sqrt();
    let grav_unit = [
        cur_grav[0] / g_len,
        cur_grav[1] / g_len,
        cur_grav[2] / g_len,
    ];

    let is_inside_rollback_range = |range_eid: i32| -> bool {
        if range_eid <= 0 {
            return false;
        }
        let Some(rcfg) = ctx.assets.find_level_entity(inst_id, i64::from(range_eid)) else {
            return false;
        };
        let Some(shape) = ctx.assets.merged_entity_range_shape(&rcfg) else {
            return false;
        };
        let (rpos, rrot) = ctx
            .scene
            .as_deref()
            .and_then(|s| s.find_entity_net_id_by_config_id(range_eid).and_then(|nid| s.entity(nid)))
            .and_then(|e| e.position.map(|p| (p.location, p.rotation)))
            .or_else(|| {
                sonoro_gamesv_data::asset_indexes::entity_world_pos(&rcfg)
                    .map(|p| (p, sonoro_gamesv_data::asset_indexes::entity_world_rot(&rcfg)))
            })
            .unwrap_or(([0.0; 3], [0.0; 3]));
        condition::is_pos_inside_range_shape(pos, rpos, rrot, &shape, 0.0, 0.0)
    };

    let mut target: Option<([f32; 3], Option<[f32; 3]>, Option<[f32; 3]>)> = None;
    let mut is_checkpoint = false;
    let mut in_rollback_range = false;

    if let Some((rpos, rrot, rgrav, in_bounded_shape)) = ctx.scene.as_deref().and_then(|s| {
        crate::helpers::role::find_active_resurrection_point_with_bounds(
            s,
            ctx.assets,
            pos,
            false,
        )
    }) {
        target = Some((rpos, Some(rrot), rgrav));
        is_checkpoint = true;
        if in_bounded_shape {
            in_rollback_range = true;
        }
    }

    if target.is_none() || !in_rollback_range {
        let entered_lps = ctx.quest_comp.info.progress.entered_level_plays.clone();
        for lp_id in entered_lps {
            let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id) else {
                continue;
            };
            let active_nids: Vec<i32> = ctx
                .progress_comp
                .as_deref()
                .map(|pc| {
                    nodes
                        .iter()
                        .filter(|n| pc.info.get_key_int(&format!("lp_act:{lp_id}:{}", n.id)) != 0)
                        .map(|n| n.id)
                        .collect()
                })
                .unwrap_or_default();
            for nid in active_nids {
                if let Some(block_id) =
                    crate::helpers::save_block::find_enclosing_save_node(&nodes, nid)
                    && let Some(rb) = crate::helpers::save_block::pos_rollback_of(&nodes, block_id)
                {
                    if is_inside_rollback_range(rb.range_entity_id) {
                        in_rollback_range = true;
                    }
                    if target.is_none()
                        && let Some(cfg) = ctx
                            .assets
                            .find_level_entity(inst_id, i64::from(rb.position_entity_id))
                        && let Some(tpos) = sonoro_gamesv_data::asset_indexes::entity_world_pos(&cfg)
                    {
                        let trot = sonoro_gamesv_data::asset_indexes::entity_world_rot(&cfg);
                        let tgrav = crate::helpers::gravity::resolve_rollback_gravity_with_assets(
                            ctx.assets,
                            inst_id,
                            &cfg,
                            trot,
                            rb.gravity_flip,
                        )
                        .or(Some([0.0, 0.0, -1.0]));
                        target = Some((tpos, Some(trot), tgrav));
                        is_checkpoint = true;
                    }
                    if target.is_some() && in_rollback_range {
                        break;
                    }
                }
            }
            if target.is_some() && in_rollback_range {
                break;
            }
        }
    }

    if target.is_none() || !in_rollback_range {
        for qid in snapshot_active_quest_ids(ctx) {
            let Some(aq) = ctx.quest_comp.info.find_active_quest(qid) else {
                continue;
            };
            let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(qid) else {
                continue;
            };
            for &nid in &aq.active_nodes {
                if let Some(block_id) =
                    crate::helpers::save_block::find_enclosing_save_node(&nodes, nid)
                    && let Some(rb) = crate::helpers::save_block::pos_rollback_of(&nodes, block_id)
                {
                    if is_inside_rollback_range(rb.range_entity_id) {
                        in_rollback_range = true;
                    }
                    if target.is_none()
                        && let Some(cfg) = ctx
                            .assets
                            .find_level_entity(inst_id, i64::from(rb.position_entity_id))
                        && let Some(tpos) = sonoro_gamesv_data::asset_indexes::entity_world_pos(&cfg)
                    {
                        let trot = sonoro_gamesv_data::asset_indexes::entity_world_rot(&cfg);
                        let tgrav = crate::helpers::gravity::resolve_rollback_gravity_with_assets(
                            ctx.assets,
                            inst_id,
                            &cfg,
                            trot,
                            rb.gravity_flip,
                        )
                        .or(Some([0.0, 0.0, -1.0]));
                        target = Some((tpos, Some(trot), tgrav));
                        is_checkpoint = true;
                    }
                    if target.is_some() && in_rollback_range {
                        break;
                    }
                }
            }
            if target.is_some() && in_rollback_range {
                break;
            }
        }
    }

    if target.is_none() {
        let fallback_eid = 109_000_000i64;
        if let Some(cfg) = ctx.assets.find_level_entity(inst_id, fallback_eid)
            && let Some(tpos) = sonoro_gamesv_data::asset_indexes::entity_world_pos(&cfg)
        {
            let trot = sonoro_gamesv_data::asset_indexes::entity_world_rot(&cfg);
            let gres = crate::helpers::gravity::resolve_entity_gravity_with_assets(
                ctx.assets,
                inst_id,
                &cfg,
                trot,
            );
            target = Some((tpos, Some(trot), Some(gres.dir)));
        }
    }

    let Some((tpos, trot, tgrav)) = target else {
        return Ok(false);
    };
    let hard_oob = !(-8_500.0..=130_000.0).contains(&pos[2]);
    let delta = [pos[0] - tpos[0], pos[1] - tpos[1], pos[2] - tpos[2]];
    let drop_along_grav =
        delta[0] * grav_unit[0] + delta[1] * grav_unit[1] + delta[2] * grav_unit[2];
    let rel_fall = is_checkpoint && !in_rollback_range && drop_along_grav > 15_000.0;
    if !hard_oob && !rel_fall {
        return Ok(false);
    }
    if let Some(scene) = ctx.scene.as_deref_mut() {
        scene.last_void_respawn_ms = now_ms;
    }
    quest_actions::apply_quest_rollback_teleport(ctx, tpos, trot, tgrav)?;
    Ok(true)
}

fn json_mentions_any_cfg_id(v: &Value, ids: &[i32]) -> bool {
    match v {
        Value::Number(n) => n
            .as_i64()
            .and_then(|x| i32::try_from(x).ok())
            .is_some_and(|x| ids.contains(&x)),
        Value::Array(arr) => arr.iter().any(|x| json_mentions_any_cfg_id(x, ids)),
        Value::Object(map) => map.values().any(|x| json_mentions_any_cfg_id(x, ids)),
        _ => false,
    }
}

pub fn on_non_player_entity_moves<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    moved_cfg_ids: &[i32],
) -> io::Result<()> {
    if moved_cfg_ids.is_empty()
        || ctx
            .scene
            .as_deref()
            .is_some_and(|s| s.is_scene_loading_or_transitioning())
    {
        return Ok(());
    }
    let player_pos = ctx
        .scene
        .as_deref()
        .and_then(|s| {
            s.instance
                .players
                .first()
                .map(|p| p.location)
                .or(Some(s.last_spatial_check_loc))
        })
        .unwrap_or([0.0, 0.0, 0.0]);

    let mut progressed = false;
    let mut recheck_conditions = false;

    let active_snapshot = snapshot_active_quest_ids(ctx);
    for qid in active_snapshot {
        let Some(aq) = ctx.quest_comp.info.find_active_quest(qid).cloned() else {
            continue;
        };
        let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(qid) else {
            continue;
        };
        for &nid in &aq.active_nodes {
            let Some(node) = find_node_by_id(&nodes, nid).cloned() else {
                continue;
            };
            let Some(cond) = get_child_condition(&node.data) else {
                continue;
            };
            match json_str(cond.get("Type")) {
                Some("ReachArea") if json_mentions_any_cfg_id(&node.data, moved_cfg_ids) => {
                    if matches_reach_area(ctx, qid, &node.data, cond, player_pos) {
                        complete_child_quest(ctx, qid, &nodes, &node)?;
                        progressed = true;
                    }
                }
                Some("CheckConditionGroup" | "CompareVar")
                    if json_mentions_any_cfg_id(&node.data, moved_cfg_ids) =>
                {
                    recheck_conditions = true;
                }
                _ => {}
            }
        }
    }

    if check_active_quest_failed_monitors(ctx, Some(player_pos))? {
        progressed = true;
    }
    if progressed {
        finalize_progression(ctx)?;
    }
    if recheck_conditions {
        on_condition_state_changed(ctx)?;
    }
    Ok(())
}

fn extract_teleport_dungeon_id_from_interact(
    actions: &[sonoro_gamesv_data::tables::entity_components::interact::Action],
) -> Option<i32> {
    for act in actions {
        if act.Name == "TeleportDungeon" {
            if let Some(did) = act
                .Params
                .as_ref()
                .and_then(|p| p.DungeonId)
                .filter(|&d| d > 0)
            {
                return Some(did);
            }
            if let Some(did) = act
                .Raw
                .as_ref()
                .and_then(|r| r.get("Params"))
                .and_then(|p| json_int(p.get("DungeonId")))
                .filter(|&d| d > 0)
            {
                return Some(did);
            }
        }
    }
    None
}

fn extract_teleport_dungeon_id_from_json(actions: &[Value]) -> Option<i32> {
    for act in actions {
        if act.get("Name").and_then(Value::as_str) == Some("TeleportDungeon")
            && let Some(did) = act
                .get("Params")
                .and_then(|p| json_int(p.get("DungeonId")))
                .filter(|&d| d > 0)
        {
            return Some(did);
        }
    }
    None
}

fn complete_nearby_do_interact_for_teleport_dungeon<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    source_inst_id: i32,
    source_door_pos: Option<[f32; 3]>,
    dungeon_id: i32,
) -> io::Result<bool> {
    if dungeon_id <= 0 {
        return Ok(false);
    }
    let active_snapshot = snapshot_active_quest_ids(ctx);

    let mut progressed = false;
    for qid in active_snapshot {
        let Some(aq) = ctx.quest_comp.info.find_active_quest(qid).cloned() else {
            continue;
        };
        let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(qid) else {
            continue;
        };
        for &nid in &aq.active_nodes {
            let Some(node) = find_node_by_id(&nodes, nid).cloned() else {
                continue;
            };
            let Some(cond) = get_child_condition(&node.data).cloned() else {
                continue;
            };
            if json_str(cond.get("Type")) != Some("DoInteract") {
                continue;
            }
            let Some(Value::Array(opts)) = cond.get("AddOptions") else {
                continue;
            };
            let mut matched_opt: Option<&Map<String, Value>> = None;
            for opt in opts {
                let Some(opt_obj) = opt.as_object() else {
                    continue;
                };
                let Some(acts) = opt_obj
                    .get("Option")
                    .and_then(|o| o.get("Type"))
                    .and_then(|t| t.get("Actions"))
                    .and_then(Value::as_array)
                else {
                    continue;
                };
                if extract_teleport_dungeon_id_from_json(acts) != Some(dungeon_id) {
                    continue;
                }
                let Some(opt_eid) = json_int(opt_obj.get("EntityId")).filter(|&e| e > 0) else {
                    continue;
                };
                let near_door = match source_door_pos {
                    Some(door_pos) => ctx
                        .assets
                        .find_level_entity(source_inst_id, i64::from(opt_eid))
                        .and_then(|c| sonoro_gamesv_data::asset_indexes::entity_world_pos(&c))
                        .is_some_and(|op| {
                            let dx = op[0] - door_pos[0];
                            let dy = op[1] - door_pos[1];
                            let dz = op[2] - door_pos[2];
                            dx * dx + dy * dy + dz * dz <= 2_500.0 * 2_500.0
                        }),
                    None => true,
                };
                if near_door {
                    matched_opt = Some(opt_obj);
                    break;
                }
            }
            if let Some(opt_obj) = matched_opt {
                if mark_and_check_do_interact_complete(ctx, qid, &node, &cond, 0, opt_obj)? {
                    complete_child_quest(ctx, qid, &nodes, &node)?;
                    progressed = true;
                }
                break;
            }
        }
        if progressed {
            break;
        }
    }
    Ok(progressed)
}

#[cfg(test)]
fn is_entity_kill_relevant_to_quest(
    aq: &sonoro_gamesv_fs::quest_info::ActiveQuest,
    nodes: &[sonoro_gamesv_data::lazy_node_store::NodeEntry],
    cfg_id: i32,
) -> bool {
    is_entity_kill_relevant_to_quest_with_assets(aq, nodes, cfg_id, None, 8)
}

fn is_entity_kill_relevant_to_quest_with_assets(
    aq: &sonoro_gamesv_fs::quest_info::ActiveQuest,
    nodes: &[sonoro_gamesv_data::lazy_node_store::NodeEntry],
    cfg_id: i32,
    assets: Option<&sonoro_gamesv_data::Assets>,
    map_id: i32,
) -> bool {
    for &nid in &aq.active_nodes {
        let Some(node) = find_node_by_id(nodes, nid) else {
            continue;
        };
        if node.node_type != "ChildQuest" {
            continue;
        }
        let Some(cond) = get_child_condition(&node.data) else {
            continue;
        };
        let ctype = json_str(cond.get("Type")).unwrap_or("");
        if ctype == "MonsterCreator" {
            if let Some(a) = assets
                && super::resolve_kill_targets_for_condition(a, map_id, cond).contains(&cfg_id)
            {
                return true;
            }
            if let Some(Value::Array(arr)) = cond.get("MonsterCreatorEntityIds")
                && arr.iter().any(|v| json_int(Some(v)) == Some(cfg_id))
            {
                return true;
            }
        } else if ctype == "Kill" {
            if json_int(cond.get("EntityId")) == Some(cfg_id) {
                return true;
            }
            for field in ["TargetsToAwake", "ExistTargets"] {
                if let Some(Value::Array(arr)) = cond.get(field)
                    && arr.iter().any(|v| json_int(Some(v)) == Some(cfg_id))
                {
                    return true;
                }
            }
        } else if ctype == "DetectCombatState" || ctype == "DetectCombatState2" {
            if json_int(cond.get("EntityId")) == Some(cfg_id) {
                return true;
            }
            if let Some(Value::Array(cs)) = cond.get("Conditions")
                && cs.iter().any(|c| {
                    c.as_object()
                        .and_then(|o| json_int(o.get("EntityId")))
                        == Some(cfg_id)
                })
            {
                return true;
            }
        }
    }
    for node in nodes {
        if node.node_type != "QuestFailed" {
            continue;
        }
        if !is_subtree_active_for_monitor(nodes, &aq.active_nodes, node.parent_id) {
            continue;
        }
        if let Some(arr) = node
            .data
            .get("FailedCondition")
            .and_then(|fc| fc.get("EntityDeathCondition"))
            .and_then(|edc| edc.get("EntityIds"))
            .and_then(|v| v.as_array())
            && arr.iter().any(|v| json_int(Some(v)) == Some(cfg_id))
        {
            return true;
        }
    }
    false
}

fn entity_has_state_tag<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    target_cfg: i32,
    state_name: &str,
) -> bool {
    super::tree::entity_has_state_tag(ctx, target_cfg, state_name)
}

fn combat_state_allows_hp_fallback(state_name: &str) -> bool {
    ["阶段", "濒死", "处决", "信号", "瘫痪", "对策", "被控", "破防", "虚弱", "狂暴"]
        .iter()
        .any(|pat| state_name.contains(pat))
}

fn combat_state_threshold(state_name: &str, hp_ratio: f32) -> f32 {
    if hp_ratio <= 0.0 {
        return 1.0;
    }
    if state_name.contains("三阶段") || state_name.contains("处决") {
        0.40
    } else {
        0.75
    }
}

fn is_client_judged_condition(ctype: &str) -> bool {
    ctype == "DetectCombatState"
}

fn combat_state2_holds<F>(cond: &Map<String, Value>, fallback_entity: i32, has_state: F) -> bool
where
    F: Fn(i32, &str) -> bool,
{
    let Some(Value::Array(listed)) = cond.get("Conditions") else {
        return false;
    };
    if listed.is_empty() {
        return false;
    }
    let asked = json_int(cond.get("Count")).unwrap_or(0);
    let needed = if asked <= 0 {
        listed.len()
    } else {
        asked as usize
    };
    let mut held = 0usize;
    for entry in listed {
        let Value::Object(obj) = entry else {
            continue;
        };
        let own_entity = json_int(obj.get("EntityId")).unwrap_or(0);
        let state = json_str(obj.get("State")).unwrap_or("");
        let check_entity = if own_entity != 0 {
            own_entity
        } else {
            fallback_entity
        };
        if has_state(check_entity, state) {
            held += 1;
        }
    }
    held >= needed
}

fn check_combat_state_for_quest<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
    cfg_id: i32,
    hp_ratio: f32,
    target_is_player: bool,
) -> io::Result<bool> {
    let active_nodes = match ctx.quest_comp.info.find_active_quest(quest_id) {
        Some(aq) if !aq.active_nodes.is_empty() => aq.active_nodes.clone(),
        _ => return Ok(false),
    };
    let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(quest_id) else {
        return Ok(false);
    };

    let mut changed = false;
    for nid in active_nodes {
        let Some(node) = find_node_by_id(&nodes, nid).cloned() else {
            continue;
        };
        if node.node_type != "ChildQuest" {
            continue;
        }
        let Some(cond) = get_child_condition(&node.data) else {
            continue;
        };
        let ctype = json_str(cond.get("Type")).unwrap_or("");
        if is_client_judged_condition(ctype) {
            continue;
        }
        if ctype == "DetectCombatState2" {
            let mut matched = false;
            if let Some(Value::Array(cs)) = cond.get("Conditions")
                && !cs.is_empty()
            {
                let req_cnt = json_int(cond.get("Count")).unwrap_or(0);
                let needed = if req_cnt <= 0 {
                    cs.len()
                } else {
                    req_cnt as usize
                };
                let mut hit_cnt = 0usize;
                for item in cs {
                    let Value::Object(obj) = item else {
                        continue;
                    };
                    let te = json_int(obj.get("EntityId")).unwrap_or(0);
                    let st = json_str(obj.get("State")).unwrap_or("");
                    if target_is_player && te != cfg_id {
                        continue;
                    }
                    let check_eid = if te != 0 { te } else { cfg_id };
                    let has_tag = entity_has_state_tag(ctx, check_eid, st);
                    let hp_hit = (te == 0 || te == cfg_id)
                        && (hp_ratio <= 0.0
                            || (combat_state_allows_hp_fallback(st)
                                && hp_ratio <= combat_state_threshold(st, hp_ratio)));
                    if has_tag || hp_hit {
                        hit_cnt += 1;
                    }
                }
                matched = hit_cnt >= needed;
            }
            if matched {
                complete_child_quest(ctx, quest_id, &nodes, &node)?;
                changed = true;
            }
        } else if (ctype == "CheckTargetBattleAttribute" || ctype == "WaitBattleCondition")
            && is_battle_attr_or_wait_satisfied(ctx, cond, ctype, cfg_id, hp_ratio)
        {
            complete_child_quest(ctx, quest_id, &nodes, &node)?;
            changed = true;
        }
    }
    Ok(changed)
}

pub fn on_entity_killed<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    killed_net_id: i64,
    killed_cfg_id_opt: Option<i32>,
) -> io::Result<()> {
    let resolved_cfg_id = killed_cfg_id_opt.unwrap_or_else(|| {
        ctx.scene
            .as_deref()
            .and_then(|s| s.find_config_id_by_net_id(killed_net_id))
            .unwrap_or(0)
    });

    let mut progressed = false;

    if resolved_cfg_id > 0 {
        if let Some(prog) = ctx.progress_comp.as_deref_mut() {
            prog.info
                .set_key_int(&format!("entity_dead:{resolved_cfg_id}"), 1);
            ctx.save_progress_dirty()?;
        }
        let map_id = ctx.scene.as_deref().map_or(8, |s| s.instance_id);
        let active_snapshot = snapshot_active_quest_ids(ctx);
        for qid in active_snapshot {
            let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(qid) else {
                continue;
            };
            let relevant = ctx
                .quest_comp
                .info
                .find_active_quest(qid)
                .is_some_and(|aq| {
                    is_entity_kill_relevant_to_quest_with_assets(
                        aq,
                        &nodes,
                        resolved_cfg_id,
                        Some(ctx.assets),
                        map_id,
                    )
                });
            if relevant && let Some(aq_ptr) = ctx.quest_comp.info.find_active_quest_mut(qid) {
                aq_ptr.record_killed_entity(resolved_cfg_id);
            }
            if check_combat_state_for_quest(ctx, qid, resolved_cfg_id, 0.0, false)? {
                progressed = true;
            }
            let active_nodes = ctx
                .quest_comp
                .info
                .find_active_quest(qid)
                .map(|aq| aq.active_nodes.clone())
                .unwrap_or_default();
            for nid in active_nodes {
                let Some(node) = find_node_by_id(&nodes, nid).cloned() else {
                    continue;
                };
                if node.node_type != "ChildQuest" {
                    continue;
                }
                let Some(cond) = get_child_condition(&node.data) else {
                    continue;
                };
                let Some(ctype) = json_str(cond.get("Type")) else {
                    continue;
                };
                if ctype != "Kill" && ctype != "MonsterCreator" {
                    continue;
                }
                if let Some(aq) = ctx.quest_comp.info.find_active_quest(qid).cloned() {
                    if is_kill_satisfied_in_ctx(ctx, &aq, cond, ctype) {
                        complete_child_quest(ctx, qid, &nodes, &node)?;
                        progressed = true;
                    } else if relevant {
                        if let Some(Value::Array(creators)) = cond.get("MonsterCreatorEntityIds") {
                            let mut to_awake = Vec::new();
                            for v in creators {
                                if let Some(mc_id) = json_int(Some(v))
                                    && mc_id > 0
                                {
                                    to_awake.extend(super::ready_wave_targets_for_creator(
                                        ctx.assets,
                                        map_id,
                                        mc_id,
                                        |tid| aq.has_killed_entity(tid),
                                    ));
                                }
                            }
                            for tid in &to_awake {
                                quest_actions::ensure_quest_entity_awakened(ctx, *tid);
                            }
                            if !to_awake.is_empty() {
                                let _ = quest_actions::send_quest_entity_visibility(
                                    ctx,
                                    &to_awake,
                                    true,
                                );
                            }
                        }
                        push_node_progress_notify(ctx, &aq, &node);
                    }
                }
            }
        }
    }

    if check_active_quest_failed_monitors(ctx, None)? {
        progressed = true;
    }
    if extend_fail_timers_on_kill(ctx, resolved_cfg_id) {
        progressed = true;
    }

    if progressed {
        finalize_progression(ctx)?;
    }

    if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx) {
        level_play::on_entity_killed_with_conditions(&mut lp_ctx, killed_net_id, killed_cfg_id_opt)?;
    }
    crate::helpers::world_controllers::tick_world_controllers(ctx)?;
    Ok(())
}

pub fn on_entity_hit<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    target_net_id: i64,
    hp_ratio: f32,
) -> io::Result<()> {
    let (cfg_id, target_is_player) = ctx
        .scene
        .as_deref()
        .and_then(|s| s.entity(target_net_id))
        .map_or((0, false), |e| {
            (
                e.config.config_id,
                e.player_id.is_some()
                    && e.config.entity_type
                        == crate::component::entity::small::EntityType::Player,
            )
        });
    if cfg_id <= 0 {
        return Ok(());
    }
    let mut progressed = false;
    let active_snapshot = snapshot_active_quest_ids(ctx);
    for qid in active_snapshot {
        if check_combat_state_for_quest(ctx, qid, cfg_id, hp_ratio, target_is_player)? {
            progressed = true;
        }
    }
    if check_active_quest_failed_monitors(ctx, None)? {
        progressed = true;
    }
    if progressed {
        finalize_progression(ctx)?;
    }
    if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx) {
        level_play::on_entity_hit(&mut lp_ctx, cfg_id, hp_ratio)?;
    }
    Ok(())
}

fn check_entity_state_cond_mentions(cond: &Map<String, Value>, cfg_id: i32) -> bool {
    if cfg_id <= 0 {
        return true;
    }
    let eid = json_int(cond.get("EntityId")).unwrap_or(0);
    eid == 0 || eid == cfg_id
}

pub fn on_entity_state_changed<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    entity_config_id: i32,
    state_name: &str,
) -> io::Result<()> {
    let mut progressed = extend_fail_timers_on_entity_state(ctx, entity_config_id, state_name);

    let active_snapshot = snapshot_active_quest_ids(ctx);
    let is_tag_only = state_name.is_empty();
    for qid in active_snapshot {
        let active_nids: Vec<i32> = match ctx.quest_comp.info.find_active_quest(qid) {
            Some(aq) if !aq.active_nodes.is_empty() => aq.active_nodes.clone(),
            _ => continue,
        };
        let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(qid) else {
            continue;
        };
        for nid in active_nids {
            let Some(node_ref) = find_node_by_id(&nodes, nid) else {
                continue;
            };
            let Some(cond_ref) = get_child_condition(&node_ref.data) else {
                continue;
            };
            let ctype = json_str(cond_ref.get("Type")).unwrap_or("");
            let interesting = matches!(
                ctype,
                "CheckEntityState" | "ListenToEvent" | "DetectCombatState2" | "WaitBattleCondition"
            ) || (is_tag_only && ctype == "WaitCondition");
            if !interesting {
                continue;
            }
            let node = node_ref.clone();
            let Some(cond) = get_child_condition(&node.data) else {
                continue;
            };
            if ctype == "CheckEntityState" {
                if super::triggers::is_check_entity_state_satisfied(ctx, cond) {
                    complete_child_quest(ctx, qid, &nodes, &node)?;
                    progressed = true;
                } else if check_entity_state_cond_mentions(cond, entity_config_id)
                    && let Some(aq_cur) = ctx.quest_comp.info.find_active_quest(qid).cloned()
                {
                    push_node_progress_notify(ctx, &aq_cur, &node);
                }
            } else if ctype == "ListenToEvent"
                && let Some(Value::Object(et)) = cond.get("EventType")
                && json_str(et.get("Type")) == Some("EntityStateChange")
            {
                let eid = json_int(et.get("EntityId")).unwrap_or(0);
                let want_state = json_str(et.get("State")).unwrap_or("");
                if (eid == 0 || eid == entity_config_id)
                    && (want_state.is_empty() || want_state == state_name)
                {
                    complete_child_quest(ctx, qid, &nodes, &node)?;
                    progressed = true;
                }
            } else if ctype == "DetectCombatState2" {
                if combat_state2_holds(cond, entity_config_id, |eid, st| {
                    entity_has_state_tag(ctx, eid, st)
                }) {
                    complete_child_quest(ctx, qid, &nodes, &node)?;
                    progressed = true;
                }
            } else if ctype == "WaitBattleCondition"
                && is_battle_attr_or_wait_satisfied(ctx, cond, ctype, entity_config_id, 1.0)
            {
                complete_child_quest(ctx, qid, &nodes, &node)?;
                progressed = true;
            } else if is_tag_only && ctype == "WaitCondition" {
                let eval_ctx = ctx.make_eval_context_for_quest(qid);
                if condition::eval_inline_condition_block(&eval_ctx, &Value::Object(cond.clone()))
                {
                    complete_child_quest(ctx, qid, &nodes, &node)?;
                    progressed = true;
                }
            }
        }
    }

    let mut listener_fired = false;
    if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx) {
        level_play::on_entity_state_changed(&mut lp_ctx, entity_config_id, state_name)?;
        if !is_tag_only || has_scene_tag_condition_listener(ctx.assets, ctx.scene.as_deref()) {
            listener_fired = reevaluate_condition_listeners(ctx)?;
        }
    }
    let resolved_map_id = ctx
        .scene
        .as_deref()
        .map(|s| ctx.assets.resolve_map_config_id(s.instance_id));
    let member_key = resolved_map_id.map(|map_id| MapEntityKey {
        map_id,
        entity_id: i64::from(entity_config_id),
    });
    let eg_changed = if entity_config_id > 0
        && member_key.is_some_and(|k| ctx.assets.indexes.entity_groups_by_member.contains_key(&k))
    {
        evaluate_entity_group_triggers_for_member(ctx, entity_config_id)?
    } else {
        false
    };
    let tg_changed = if entity_config_id > 0
        && member_key.is_some_and(|k| {
            ctx.assets
                .indexes
                .target_gear_groups_by_member
                .contains_key(&k)
        }) {
        evaluate_target_gear_groups_for_member(ctx, entity_config_id)?
    } else {
        false
    };
    if !is_tag_only || progressed || listener_fired || eg_changed || tg_changed {
        if refresh_available_quests(ctx, true)? {
            progressed = true;
        }
        if recheck_pending_conditions(ctx)? {
            progressed = true;
        }
        if check_active_quest_failed_monitors(ctx, None)? {
            progressed = true;
        }
    }
    if progressed || listener_fired || eg_changed || tg_changed {
        finalize_progression(ctx)?;
    }
    Ok(())
}

fn resolve_entity_state_for_group_cond<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    map_id: i32,
    eid: i64,
) -> String {
    if let Some(saved) = ctx.quest_comp.info.get_entity_state_in_map(
        map_id,
        eid,
        quest_actions::is_multi_map_entity(ctx.assets, eid),
    ) && !saved.is_empty()
    {
        return saved.to_string();
    }
    if let Some(lcfg) = ctx.assets.find_level_entity(map_id, eid) {
        if let Some(st) = lcfg
            .ComponentsData
            .EntityStateComponent
            .as_ref()
            .filter(|esc| !esc.Disabled.unwrap_or(false))
            .and_then(|esc| esc.State.as_deref())
            .filter(|s| !s.is_empty())
        {
            return st.to_string();
        }
        if let Some(tpl) = ctx.assets.find_template_config(&lcfg.BlueprintType)
            && let Some(st) = tpl
                .ComponentsData
                .EntityStateComponent
                .as_ref()
                .filter(|esc| !esc.Disabled.unwrap_or(false))
                .and_then(|esc| esc.State.as_deref())
                .filter(|s| !s.is_empty())
        {
            return st.to_string();
        }
    }
    "关卡.Common.状态.常态".to_string()
}

fn eval_entity_group_condition<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    map_id: i32,
    gc: &Map<String, Value>,
) -> bool {
    let Some(Value::Array(conds)) = gc.get("Conditions") else {
        return false;
    };
    if conds.is_empty() {
        return false;
    }
    let mut matched = 0i32;
    for entry in conds {
        let Some(eobj) = entry.as_object() else {
            continue;
        };
        let Some(eid) = json_int(eobj.get("EntityId")) else {
            continue;
        };
        let Some(want) = json_str(eobj.get("State")) else {
            continue;
        };
        let cur = resolve_entity_state_for_group_cond(ctx, map_id, i64::from(eid));
        if cur == want {
            matched += 1;
        }
    }
    let need = json_int(gc.get("Count")).unwrap_or(conds.len() as i32);
    matched >= need
}

/// Evaluates `EntityGroupComponent` `StateTriggers` and `FinishState` for all groups
/// watching `member_cfg_id`.
pub fn evaluate_entity_group_triggers_for_member<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    member_cfg_id: i32,
) -> io::Result<bool> {
    if member_cfg_id <= 0 {
        return Ok(false);
    }
    let Some(_guard) = EntityGroupDepthGuard::try_enter() else {
        return Ok(false);
    };
    let Some(map_id) = ctx
        .scene
        .as_deref()
        .map(|s| ctx.assets.resolve_map_config_id(s.instance_id))
    else {
        return Ok(false);
    };
    let specs = ctx
        .assets
        .indexes
        .entity_groups_by_member
        .get(&MapEntityKey {
            map_id,
            entity_id: i64::from(member_cfg_id),
        })
        .cloned()
        .unwrap_or_default();
    if specs.is_empty() {
        return Ok(false);
    }

    let mut changed = false;
    let mut cbs = super::action_callbacks::<S>();
    for spec in specs {
        let gid = spec.group_entity_id;
        let gid32 = i32::try_from(gid).unwrap_or(0);
        if let Some(triggers) = spec.component.StateTriggers.as_ref() {
            for (idx, trig) in triggers.iter().enumerate() {
                let Some(tobj) = trig.as_object() else {
                    continue;
                };
                let gc_opt = tobj.get("GroupCondition").and_then(Value::as_object);
                let cond_opt = tobj.get("Condition").filter(|c| c.is_object());
                if gc_opt.is_none() && cond_opt.is_none() {
                    continue;
                }
                let gc_ok = gc_opt.is_none_or(|gc| eval_entity_group_condition(ctx, map_id, gc));
                let cond_ok = cond_opt.is_none_or(|cond| {
                    let mut eval_ctx = ctx.make_eval_context();
                    eval_ctx.self_entity_config_id = gid32;
                    condition::eval_inline_condition_block(&eval_ctx, cond)
                });
                let is_match = gc_ok && cond_ok;

                let active_key = format!("eg_trig_act:{gid}:{idx}");
                let legacy_claim_key = format!("eg_trig:{gid}:{idx}");
                let was_active = ctx.progress_comp.as_deref().is_some_and(|pc| {
                    pc.info.get_key_int(&active_key) == 1 || pc.info.has_claim(&legacy_claim_key)
                });
                if is_match {
                    if !was_active {
                        if let Some(pc) = ctx.progress_comp.as_deref_mut() {
                            pc.info.set_key_int(&active_key, 1);
                            let _ = pc.info.mark_claim(&legacy_claim_key);
                            ctx.save_progress_dirty()?;
                        }
                        if let Some(Value::Array(acts)) = tobj.get("SuccessActions") {
                            quest_actions::execute_action_list(ctx, &mut cbs, 0, idx as i32, acts)?;
                            changed = true;
                        }
                    }
                } else if was_active {
                    if let Some(pc) = ctx.progress_comp.as_deref_mut() {
                        pc.info.set_key_int(&active_key, 0);
                        let _ = pc.info.remove_claim(&legacy_claim_key);
                        ctx.save_progress_dirty()?;
                    }
                    if let Some(Value::Array(fail_acts)) = tobj.get("FailActions")
                        && !fail_acts.is_empty()
                    {
                        quest_actions::execute_action_list(
                            ctx,
                            &mut cbs,
                            0,
                            idx as i32,
                            fail_acts,
                        )?;
                        changed = true;
                    }
                }
            }
        }

        if let Some(fs_obj) = spec.component.FinishState.as_ref().and_then(Value::as_object)
            && let Some(gc) = fs_obj.get("GroupCondition").and_then(Value::as_object)
            && eval_entity_group_condition(ctx, map_id, gc)
            && ctx.quest_comp.info.get_entity_state_in_map(
                map_id,
                gid,
                quest_actions::is_multi_map_entity(ctx.assets, gid),
            ) != Some("关卡.Common.状态.完成")
        {
            ctx.quest_comp.info.set_entity_state_in_map(
                map_id,
                gid,
                "关卡.Common.状态.完成",
                quest_actions::is_multi_map_entity(ctx.assets, gid),
            );
            ctx.save_quest_dirty()?;
            if let Ok(gid32) = i32::try_from(gid) {
                on_entity_state_changed(ctx, gid32, "关卡.Common.状态.完成")?;
            }
            changed = true;
        }

        if let Some(fl_obj) = spec.component.FailureState.as_ref().and_then(Value::as_object)
            && let Some(Value::Array(fconds)) = fl_obj.get("FailureConditions")
        {
            let mut failed = false;
            for fc in fconds {
                let Some(fobj) = fc.as_object() else {
                    continue;
                };
                if json_str(fobj.get("Type")) == Some("SequentialState")
                    && let Some(Value::Array(order)) = fobj.get("Order")
                {
                    let mut seen_mismatch = false;
                    for step in order {
                        let Some(sobj) = step.as_object() else {
                            continue;
                        };
                        let Some(eid) = json_int(sobj.get("EntityId")) else {
                            continue;
                        };
                        let Some(want) = json_str(sobj.get("State")) else {
                            continue;
                        };
                        let eid64 = i64::from(eid);
                        let cur = ctx
                            .quest_comp
                            .info
                            .get_entity_state_in_map(
                                map_id,
                                eid64,
                                quest_actions::is_multi_map_entity(ctx.assets, eid64),
                            )
                            .unwrap_or("关卡.Common.状态.常态");
                        if cur == want {
                            if seen_mismatch {
                                failed = true;
                                break;
                            }
                        } else if cur != "关卡.Common.状态.常态" {
                            failed = true;
                            break;
                        } else {
                            seen_mismatch = true;
                        }
                    }
                }
            }
            if failed && let Some(ops) = fl_obj.get("FailureOperations").and_then(Value::as_object) {
                if let Some(Value::Array(acts)) = ops.get("Actions") {
                    quest_actions::execute_action_list(ctx, &mut cbs, 0, 0, acts)?;
                    changed = true;
                }
                if json_bool(ops.get("IsResetState")).unwrap_or(false)
                    && let Some(ids) = spec.component.EntityIds.as_ref()
                {
                    for &eid in ids {
                        ctx.quest_comp.info.set_entity_state_in_map(
                            map_id,
                            eid,
                            "关卡.Common.状态.常态",
                            quest_actions::is_multi_map_entity(ctx.assets, eid),
                        );
                    }
                    ctx.save_quest_dirty()?;
                    changed = true;
                }
            }
        }
    }
    Ok(changed)
}

/// Evaluates `TargetGearGroupComponent` `GroupConfigs` for all gear groups watching `member_cfg_id`.
pub fn evaluate_target_gear_groups_for_member<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    member_cfg_id: i32,
) -> io::Result<bool> {
    if member_cfg_id <= 0 {
        return Ok(false);
    }
    let Some(_guard) = EntityGroupDepthGuard::try_enter() else {
        return Ok(false);
    };
    let Some(map_id) = ctx
        .scene
        .as_deref()
        .map(|s| ctx.assets.resolve_map_config_id(s.instance_id))
    else {
        return Ok(false);
    };
    let specs = ctx
        .assets
        .indexes
        .target_gear_groups_by_member
        .get(&MapEntityKey {
            map_id,
            entity_id: i64::from(member_cfg_id),
        })
        .cloned()
        .unwrap_or_default();
    if specs.is_empty() {
        return Ok(false);
    }

    let mut changed = false;
    let mut cbs = super::action_callbacks::<S>();
    for spec in specs {
        let gid = spec.group_entity_id;
        let Ok(gid32) = i32::try_from(gid) else {
            continue;
        };
        if gid32 <= 0 {
            continue;
        }
        let cur_group_state = resolve_entity_state_for_group_cond(ctx, map_id, gid);
        if cur_group_state == "关卡.Common.状态.完成" {
            continue;
        }
        let mut succeeded = false;
        for gcfg in &spec.component.GroupConfigs {
            let Some(gobj) = gcfg.as_object() else {
                continue;
            };
            let Some(sc) = gobj.get("SuccessCondition").and_then(Value::as_object) else {
                continue;
            };
            match json_str(sc.get("Type")) {
                Some("SameSpecificState") => {
                    let Some(want) = json_str(sc.get("State")) else {
                        continue;
                    };
                    let Some(Value::Array(entities)) =
                        gobj.get("Entitys").or_else(|| gobj.get("Entities"))
                    else {
                        continue;
                    };
                    let mut any_id = false;
                    let all_ok = entities.iter().filter_map(|v| json_i64(Some(v))).all(|eid| {
                        any_id = true;
                        resolve_entity_state_for_group_cond(ctx, map_id, eid) == want
                    });
                    if any_id && all_ok {
                        succeeded = true;
                        break;
                    }
                }
                Some("SpecificTargetState") => {
                    let Some(Value::Array(conds)) = sc.get("Conditions") else {
                        continue;
                    };
                    let mut any_cond = false;
                    let all_ok = conds.iter().filter_map(Value::as_object).all(|cobj| {
                        let (Some(eid), Some(want)) =
                            (json_i64(cobj.get("EntityId")), json_str(cobj.get("State")))
                        else {
                            return false;
                        };
                        any_cond = true;
                        resolve_entity_state_for_group_cond(ctx, map_id, eid) == want
                    });
                    if any_cond && all_ok {
                        succeeded = true;
                        break;
                    }
                }
                Some("CountDownState") => {
                    let Some(Value::Array(entities)) =
                        gobj.get("Entitys").or_else(|| gobj.get("Entities"))
                    else {
                        continue;
                    };
                    let mut any_id = false;
                    let all_ok = entities.iter().filter_map(|v| json_i64(Some(v))).all(|eid| {
                        any_id = true;
                        let st = resolve_entity_state_for_group_cond(ctx, map_id, eid);
                        st != "关卡.Common.状态.常态" && !st.contains("未激活")
                    });
                    if any_id && all_ok {
                        succeeded = true;
                        break;
                    }
                }
                _ => {}
            }
        }
        if succeeded {
            cbs.self_entity_config_id = gid32;
            quest_actions::apply_entity_state_change(
                ctx,
                &cbs,
                gid32,
                "关卡.Common.状态.完成",
            )?;
            changed = true;
        }
    }
    Ok(changed)
}

pub fn on_var_changed<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    owner_id: i32,
    var_name: &str,
) -> io::Result<()> {
    let mut progressed = advance_matching_child_nodes(
        ctx,
        &var_name,
        |c, &vname, qid, _aq, nodes, node, cond, ctype| {
            if ctype != "ListenToEvent" {
                return Ok(false);
            }
            let Some(Value::Object(et)) = cond.get("EventType") else {
                return Ok(false);
            };
            if json_str(et.get("Type")) != Some("VarValueChange") {
                return Ok(false);
            }
            let want_name = json_str(et.get("VarName"))
                .or_else(|| json_str(et.get("Name")))
                .unwrap_or("");
            if !want_name.is_empty() && !vname.is_empty() && want_name != vname {
                return Ok(false);
            }
            if let Some(Value::Object(vobj)) = et.get("Var")
                && let Some(vn) = resolve_var_name(vobj)
                && !vn.is_empty()
                && !vname.is_empty()
                && vn != vname
            {
                return Ok(false);
            }
            complete_child_quest(c, qid, nodes, node)?;
            Ok(true)
        },
    )?;

    if recheck_pending_conditions(ctx)? {
        progressed = true;
    }
    if check_active_quest_failed_monitors(ctx, None)? {
        progressed = true;
    }
    if progressed {
        finalize_progression(ctx)?;
    }
    if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx) {
        level_play::on_var_changed(&mut lp_ctx, owner_id, var_name)?;
    }
    Ok(())
}

pub fn on_item_gained<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    item_id: i32,
) -> io::Result<()> {
    let mut progressed = advance_matching_child_nodes(ctx, &(), |c, _, qid, aq, nodes, node, cond, ctype| {
        if ctype != "GetItem" {
            return Ok(false);
        }
        if super::triggers::has_all_items(c, cond.get("Items")) {
            complete_child_quest(c, qid, nodes, node)?;
            return Ok(true);
        }
        push_node_progress_notify(c, aq, node);
        Ok(false)
    })?;
    let cfg = morale::resolve_play_config(Some(ctx.assets), 1);
    if item_id == cfg.keep_item_id
        || item_id == cfg.temp_item_id
        || item_id == DEFAULT_KEEP_ITEM_ID
        || item_id == DEFAULT_TEMP_ITEM_ID
    {
        let _ = morale::sync_from_inventory(
            Some(ctx.sink),
            ctx.fs,
            ctx.dirty_saves.as_deref_mut(),
            ctx.assets,
            ctx.basic_comp,
            ctx.inventory_comp,
            ctx.progress_comp.as_deref_mut(),
            None,
            None,
            true,
        )?;
        on_condition_state_changed(ctx)?;
    }
    if refresh_available_quests(ctx, true)? {
        progressed = true;
    }
    if check_active_quest_failed_monitors(ctx, None)? {
        progressed = true;
    }
    if progressed {
        finalize_progression(ctx)?;
    } else if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx) {
        level_play::on_condition_state_changed(&mut lp_ctx)?;
    }
    reevaluate_in_range_triggers(ctx)?;
    let _ = reevaluate_condition_listeners(ctx)?;
    Ok(())
}

pub fn on_use_item<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    item_id: i32,
    count: i32,
) -> io::Result<()> {
    if item_id <= 0 {
        return Ok(());
    }
    let delta = count.max(1);
    let mut progressed = advance_matching_child_nodes(
        ctx,
        &(item_id, delta),
        |c, &(iid, cnt_delta), qid, _aq, nodes, node, cond, ctype| {
            if ctype != "UseItem" {
                return Ok(false);
            }
            let target_iid = json_int(cond.get("ItemId")).unwrap_or(0);
            if target_iid > 0 && target_iid != iid {
                return Ok(false);
            }
            let req = json_int(cond.get("Count")).unwrap_or(1).max(1);
            let new_cnt = if let Some(pc) = c.progress_comp.as_deref_mut() {
                let key = format!("use_item:{qid}:{}:{iid}", node.id);
                let v = pc.info.add_key_int(&key, i64::from(cnt_delta));
                c.save_progress_dirty()?;
                v
            } else {
                i64::from(req)
            };
            if new_cnt >= i64::from(req) {
                complete_child_quest(c, qid, nodes, node)?;
                return Ok(true);
            }
            if let Some(aq_cur) = c.quest_comp.info.find_active_quest(qid).cloned() {
                push_node_progress_notify(c, &aq_cur, node);
            }
            Ok(false)
        },
    )?;
    if ctx.quest_comp.info.has_finished_quest(PROLOGUE_QUEST_ID) {
        let candidates: Vec<i32> = {
            let eval_ctx = ctx.make_eval_context();
            ctx.assets
                .tables
                .quest_data
                .items
                .iter()
                .filter_map(|q| {
                    let d = &q.Data;
                    if d.DistributeType != "UseItem" || !is_eligible_quest(ctx, d, false) {
                        return None;
                    }
                    condition::eval_quest_provide_conditions(&eval_ctx, d.ProvideType.as_ref())
                        .then_some(d.Id)
                })
                .collect()
        };
        for qid in candidates {
            if activate_quest(ctx, qid, true)? {
                progressed = true;
            }
        }
    }
    if check_active_quest_failed_monitors(ctx, None)? {
        progressed = true;
    }
    if progressed {
        finalize_progression(ctx)?;
    }
    if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx) {
        level_play::on_use_item(&mut lp_ctx, item_id, delta)?;
    }
    Ok(())
}

pub fn on_dungeon_event<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    inst_id: i32,
    finished: bool,
) -> io::Result<()> {
    if inst_id <= 0 {
        return Ok(());
    }
    let mut dirty = false;
    if finished {
        ctx.quest_comp.info.mark_dungeon_completed(inst_id);
        record_challenge_dungeon_finish(ctx, inst_id)?;
        dirty = true;
    }

    if let Some(d) = ctx.assets.tables.instance_dungeon.get_data_by_id(&inst_id)
        && finished
        && d.FirstRewardId > 0
    {
        let lp_first_key = format!("lp_first:{}", -inst_id);
        let already = ctx
            .progress_comp
            .as_deref()
            .is_some_and(|pc| pc.info.has_claim(&lp_first_key));
        if !already {
            if let Some(pc) = ctx.progress_comp.as_deref_mut() {
                let _ = pc.info.mark_claim(&lp_first_key);
                let _ = pc;
                ctx.save_progress_dirty()?;
            }
            let _ = reward::grant_drop_package_popup(
                &mut ctx.make_reward_context(),
                d.FirstRewardId,
                7001,
            );
        }
    }

    if dirty {
        ctx.save_quest_dirty()?;
    }

    let mut progressed = if finished {
        refresh_available_quests(ctx, true)?
    } else {
        false
    };
    if advance_matching_child_nodes(
        ctx,
        &(inst_id, finished),
        |c, &(iid, fin), qid, _aq, nodes, node, cond, ctype| {
            if !fin && ctype == "EnterDungeon" {
                let target = nested_dungeon_id(cond, "EnterType");
                if target == 0 || target == iid {
                    complete_child_quest(c, qid, nodes, node)?;
                    return Ok(true);
                }
            } else if fin && ctype == "FinishDungeon" {
                let target = nested_dungeon_id(cond, "Condition");
                let requires_exit = super::triggers::finish_dungeon_requires_exit(cond);
                let cur_inst = c.scene.as_deref().map_or(8, |s| s.instance_id);
                if (target == 0 || target == iid)
                    && (!requires_exit || (target > 0 && cur_inst != target))
                {
                    complete_child_quest(c, qid, nodes, node)?;
                    return Ok(true);
                }
            } else if !fin
                && ctype == "FinishDungeon"
                && super::triggers::finish_dungeon_requires_exit(cond)
            {
                let target = nested_dungeon_id(cond, "Condition");
                if target > 0
                    && iid != target
                    && c.quest_comp.info.completed_dungeons.contains(&target)
                {
                    complete_child_quest(c, qid, nodes, node)?;
                    return Ok(true);
                }
            } else if !fin && matches!(iid, 8 | 906) && ctype == "LeaveDungeon" {
                complete_child_quest(c, qid, nodes, node)?;
                return Ok(true);
            }
            Ok(false)
        },
    )? {
        progressed = true;
    }

    if finished && check_active_quest_failed_monitors(ctx, None)? {
        progressed = true;
    }
    if recheck_pending_conditions(ctx)? {
        progressed = true;
    }
    if !finished
        && matches!(inst_id, 8 | 906)
        && let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx)
        && level_play::on_leave_dungeon(&mut lp_ctx)?
    {
        progressed = true;
    }
    if progressed {
        finalize_progression(ctx)?;
    } else if finished
        && let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx)
    {
        level_play::on_condition_state_changed(&mut lp_ctx)?;
    }
    Ok(())
}

fn record_challenge_dungeon_finish<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    dungeon_id: i32,
) -> io::Result<()> {
    let active_lg_id = ctx
        .progress_comp
        .as_deref()
        .map_or(0, |pc| pc.info.get_key_int("lord_gym:active_id") as i32);
    let matched_lg = if active_lg_id > 0 {
        ctx.assets
            .tables
            .lord_gym
            .items
            .iter()
            .find(|lg| lg.Id == active_lg_id && lg.PlayId == dungeon_id)
            .cloned()
    } else {
        ctx.assets
            .tables
            .lord_gym
            .items
            .iter()
            .find(|lg| lg.PlayId == dungeon_id)
            .cloned()
    };
    let lord_gym_passes: Vec<i32> = matched_lg.iter().map(|lg| lg.Id).collect();
    let preferred_tower_id = ctx
        .progress_comp
        .as_deref()
        .map_or(0, |pc| pc.info.get_key_int("tower:last_floor_id") as i32);
    let matched_tc = ctx
        .assets
        .tables
        .tower_config
        .items
        .iter()
        .find(|tc| tc.InstanceId == dungeon_id && (preferred_tower_id <= 0 || tc.Id == preferred_tower_id))
        .or_else(|| {
            ctx.assets
                .tables
                .tower_config
                .items
                .iter()
                .find(|tc| tc.InstanceId == dungeon_id)
        })
        .cloned();

    let mut changed = false;
    if let Some(lg_id) = lord_gym_passes.into_iter().next() {
        let mut is_new_record = false;
        let mut first_clear = false;
        let mut role_ids = Vec::new();
        if let Some(pc) = ctx.progress_comp.as_deref_mut() {
            first_clear = !pc.info.has_passed_lord_gym(lg_id);
            is_new_record = pc.info.record_lord_gym_pass(lg_id, 60);
            pc.info.set_key_int("lord_gym:active_id", 0);
            role_ids = pc
                .info
                .get_key_str(&format!("lord_gym:roles:{lg_id}"))
                .split(',')
                .filter_map(|p| p.trim().parse::<i32>().ok())
                .filter(|&r| r > 0)
                .map(|r| sonoro_proto::pb::RoleBrief { RoleId: r, Level: 1 })
                .collect();
            changed = true;
        }
        let mut item_datas = Vec::new();
        if first_clear
            && let Some(reward_id) = matched_lg.as_ref().map(|lg| lg.RewardId).filter(|&r| r > 0)
        {
            let mut grants = Vec::new();
            crate::helpers::reward::collect_drop_items(ctx.assets, reward_id, &mut grants);
            for it in &grants {
                item_datas.push(sonoro_proto::pb::ItemData {
                    ItemId: it.item_id,
                    ItemIncId: 0,
                    Count: it.count,
                });
            }
            if !grants.is_empty() {
                let mut rctx = ctx.make_reward_context();
                let _ = crate::helpers::reward::grant_items(&mut rctx, reward_id, true, &grants, 19500);
            }
        }
        ctx.sink.push(
            LordGymLevelPlayResultNotify::MSG_ID,
            &LordGymLevelPlayResultNotify {
                FailLoadGymId: 0,
                IsSuccess: true,
                PassTime: 60,
                LordGymPassRecord: Some(sonoro_proto::pb::LordGymPassRecord {
                    LoadGymId: lg_id,
                    PassTime: 60,
                    RoleIds: role_ids,
                }),
                IsNewRecord: is_new_record,
                IsPkgFull: false,
                ItemDatas: item_datas,
            },
        );
    }

    if let Some(tc) = matched_tc {
        let limit_s = ctx
            .assets
            .tables
            .instance_dungeon
            .get_data_by_id(&dungeon_id)
            .map_or(300i64, |inst| {
                if inst.AutoLeaveTime > 0 {
                    i64::from(inst.AutoLeaveTime)
                } else {
                    300
                }
            });
        let start_ms = ctx
            .progress_comp
            .as_deref()
            .map_or(0, |pc| pc.info.get_key_int("tower:start_ms"));
        let cur_ms = now_millis();
        let elapsed_s = if start_ms > 0 && cur_ms >= start_ms {
            (cur_ms - start_ms) / 1000
        } else {
            0
        };
        let remaining_s = (limit_s - elapsed_s).max(0);
        let mut star_count = 0i32;
        let mut star_mask = 0i32;
        let mut star_index = Vec::new();
        for &target_s in tc.Target.iter().take(3) {
            let ti = star_index.len();
            if start_ms <= 0 || remaining_s >= i64::from(target_s) {
                star_count += 1;
                star_mask |= 1 << ti;
                star_index.push(ti as i32);
            }
        }
        if star_count == 0 {
            star_count = 1;
            star_mask = 1;
            star_index.push(0);
        }
        if let Some(pc) = ctx.progress_comp.as_deref_mut() {
            let season = pc.info.challenge.tower_season;
            let prev = pc
                .info
                .challenge
                .tower_floors
                .iter()
                .find(|r| r.config_id == tc.Id && r.season == season)
                .map(|r| (r.star, r.star_mask));
            pc.info
                .set_key_int("tower:pending_cfg", i64::from(tc.Id));
            pc.info
                .set_key_int("tower:pending_diff", i64::from(tc.Difficulty));
            pc.info
                .set_key_int("tower:pending_area", i64::from(tc.AreaNum));
            pc.info
                .set_key_int("tower:pending_star", i64::from(star_count));
            pc.info
                .set_key_int("tower:pending_mask", i64::from(star_mask));
            pc.info
                .set_key_int("tower:pending_prev_had", i64::from(prev.is_some()));
            pc.info
                .set_key_int("tower:pending_prev_star", i64::from(prev.map_or(0, |p| p.0)));
            pc.info
                .set_key_int("tower:pending_prev_mask", i64::from(prev.map_or(0, |p| p.1)));
            pc.info
                .record_tower_floor(tc.Id, tc.Difficulty, tc.AreaNum, star_count, star_mask);
            pc.info.set_key_int("tower:last_floor_id", i64::from(tc.Id));
            pc.info.set_key_int("tower:last_diff", i64::from(tc.Difficulty));
            changed = true;
        }
        let formation_roles: Vec<TowerRolePb> = ctx
            .scene
            .as_deref()
            .and_then(|scene| {
                let fi = usize::try_from(scene.formation_info.cur_formation).ok()?;
                scene.formation_info.formations.get(fi).map(|f| {
                    f.roles
                        .iter()
                        .flatten()
                        .map(|r| TowerRolePb {
                            RoleId: r.role_id,
                            LeaveSkillId: 0,
                            SkillBranchId: 0,
                        })
                        .collect()
                })
            })
            .unwrap_or_default();
        let floor_pb = TowerFloorPb {
            TowerConfigId: tc.Id,
            Star: star_count,
            Formation: formation_roles,
            StarIndex: star_index,
            IsQuickPass: false,
        };
        ctx.sink.push(
            TowerFloorUpdateNotify::MSG_ID,
            &TowerFloorUpdateNotify {
                TowerFloors: vec![floor_pb.clone()],
            },
        );
        ctx.sink.push(
            TowerEndNotify::MSG_ID,
            &TowerEndNotify {
                Success: true,
                NeedUpdateSeason: false,
                CurrentFloorData: Some(floor_pb),
            },
        );
        on_condition_event(ctx, QuestEventKind::FinishRoleTower, tc.Id, 1)?;
    }

    if changed && ctx.progress_comp.is_some() {
        ctx.save_progress_dirty()?;
    }
    Ok(())
}

pub fn on_ui_action<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    ui_type: &str,
) -> io::Result<()> {
    if ui_type.is_empty() {
        return Ok(());
    }
    let progressed = advance_matching_child_nodes(
        ctx,
        &ui_type,
        |c, &ut_want, qid, _aq, nodes, node, cond, ctype| {
            if ctype != "ShowUi" {
                return Ok(false);
            }
            let Some(utype) = cond
                .get("UiType")
                .and_then(Value::as_object)
                .and_then(|o| json_str(o.get("Type")))
            else {
                return Ok(false);
            };
            if utype != ut_want {
                return Ok(false);
            }
            complete_child_quest(c, qid, nodes, node)?;
            Ok(true)
        },
    )?;
    if progressed {
        finalize_progression(ctx)?;
    }
    Ok(())
}

pub fn on_vision_system_event<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_type: &str,
) -> io::Result<()> {
    if quest_type.is_empty() {
        return Ok(());
    }
    if let Some(pc) = ctx.progress_comp.as_deref_mut() {
        let changed = if quest_type == "VisionSetActivated" {
            pc.info.mark_claim("vision:activated")
        } else if quest_type == "DoVisionIdentify" {
            pc.info.mark_claim("vision:identified")
        } else {
            false
        };
        if changed {
            ctx.save_progress_dirty()?;
        }
    }
    let progressed = advance_matching_child_nodes(
        ctx,
        &quest_type,
        |c, &q_want, qid, _aq, nodes, node, cond, ctype| {
            if ctype != "VisionSystem" {
                return Ok(false);
            }
            let Some(qt) = cond
                .get("Quest")
                .and_then(Value::as_object)
                .and_then(|o| json_str(o.get("Type")))
            else {
                return Ok(false);
            };
            if qt != q_want {
                return Ok(false);
            }
            complete_child_quest(c, qid, nodes, node)?;
            Ok(true)
        },
    )?;
    if progressed {
        finalize_progression(ctx)?;
    }
    Ok(())
}

pub fn on_tower_floor_event<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    tower_id: i32,
    stars: i32,
) -> io::Result<()> {
    let clamped_stars = stars.clamp(1, 3);
    let star_index: Vec<i32> = (1..=clamped_stars).collect();

    if let Some(pc) = ctx.progress_comp.as_deref_mut() {
        let (diff, area_num) = ctx
            .assets
            .tables
            .tower_config
            .get_data_by_id(&tower_id)
            .map_or((1, 1), |t| (t.Difficulty, t.AreaNum));
        pc.info.record_tower_floor(
            tower_id,
            diff,
            area_num,
            clamped_stars,
            (1 << clamped_stars) - 1,
        );
        ctx.save_progress_dirty()?;
    }

    let formation_roles: Vec<TowerRolePb> = ctx
        .scene
        .as_deref()
        .and_then(|scene| {
            let fi = usize::try_from(scene.formation_info.cur_formation).ok()?;
            scene.formation_info.formations.get(fi).map(|f| {
                f.roles
                    .iter()
                    .flatten()
                    .map(|r| TowerRolePb {
                        RoleId: r.role_id,
                        LeaveSkillId: 0,
                        SkillBranchId: 0,
                    })
                    .collect()
            })
        })
        .unwrap_or_default();

    let floor_pb = TowerFloorPb {
        TowerConfigId: tower_id,
        Star: clamped_stars,
        Formation: formation_roles,
        StarIndex: star_index,
        IsQuickPass: false,
    };
    ctx.sink.push(
        TowerFloorUpdateNotify::MSG_ID,
        &TowerFloorUpdateNotify {
            TowerFloors: vec![floor_pb.clone()],
        },
    );
    ctx.sink.push(
        TowerEndNotify::MSG_ID,
        &TowerEndNotify {
            Success: true,
            NeedUpdateSeason: false,
            CurrentFloorData: Some(floor_pb),
        },
    );
    on_condition_event(ctx, QuestEventKind::FinishRoleTower, tower_id, 1)
}

pub fn on_condition_event<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    kind: QuestEventKind,
    target_id: i32,
    value: i32,
) -> io::Result<()> {
    let cond_type = kind.condition_type();
    if kind == QuestEventKind::CompareActorVar {
        if let Some(pc) = ctx.progress_comp.as_deref_mut() {
            for aq in &ctx.quest_comp.info.active_quests {
                pc.info
                    .set_key_int(&format!("actor_var:{}:{target_id}", aq.quest_id), i64::from(value));
            }
            ctx.save_progress_dirty()?;
        }
    } else {
        let progressed = advance_matching_child_nodes(
            ctx,
            &(cond_type, target_id, value),
            |c, &(ct, tid, val), qid, _aq, nodes, node, cond, ctype| {
                if ctype != ct {
                    return Ok(false);
                }
                let cfg_target = json_int(cond.get("GameplayId"))
                    .or_else(|| json_int(cond.get("EntityId")))
                    .or_else(|| json_int(cond.get("Id")))
                    .unwrap_or(0);
                if tid > 0 && cfg_target > 0 && cfg_target != tid {
                    return Ok(false);
                }
                let req = json_int(cond.get("Count"))
                    .or_else(|| json_int(cond.get("NeedNum")))
                    .or_else(|| json_int(cond.get("Step")))
                    .unwrap_or(1)
                    .max(1);
                let delta = val.max(1);
                let new_cnt = if let Some(pc) = c.progress_comp.as_deref_mut() {
                    let k = format!("qevt:{ct}:{qid}:{}", node.id);
                    let nc = pc.info.add_key_int(&k, i64::from(delta));
                    c.save_progress_dirty()?;
                    nc
                } else {
                    i64::from(req)
                };
                if new_cnt >= i64::from(req) {
                    complete_child_quest(c, qid, nodes, node)?;
                    return Ok(true);
                }
                Ok(false)
            },
        )?;

        if progressed {
            finalize_progression(ctx)?;
        }
    }

    if let Some(lp_kind) = match kind {
        QuestEventKind::FinishFlipper => Some(level_play::LevelPlayEventKind::FinishFlipper),
        QuestEventKind::FinishKurotato => Some(level_play::LevelPlayEventKind::FinishKurotato),
        QuestEventKind::FinishRoleTower => Some(level_play::LevelPlayEventKind::FinishRoleTower),
        QuestEventKind::FinishRollBlock => Some(level_play::LevelPlayEventKind::FinishRollBlock),
        QuestEventKind::FinishSurvivorsRouge => Some(level_play::LevelPlayEventKind::FinishSurvivorsRouge),
        QuestEventKind::FinishTetris => Some(level_play::LevelPlayEventKind::FinishTetris),
        QuestEventKind::FinishTrapDefense => Some(level_play::LevelPlayEventKind::FinishTrapDefense),
        QuestEventKind::CrossSceneSyncKill => Some(level_play::LevelPlayEventKind::CrossSceneSyncKill),
        QuestEventKind::FinishKuroSimpleCombatKill => {
            Some(level_play::LevelPlayEventKind::FinishKuroSimpleCombatKill)
        }
        QuestEventKind::CompareActorVar => Some(level_play::LevelPlayEventKind::CompareActorVar),
        QuestEventKind::NewHandInItems => Some(level_play::LevelPlayEventKind::NewHandInItems),
        QuestEventKind::ParallaxAlign => Some(level_play::LevelPlayEventKind::ParallaxAlign),
        QuestEventKind::PlaybackShowTimeline => {
            Some(level_play::LevelPlayEventKind::PlaybackShowTimeline)
        }
        QuestEventKind::TakePicturesWithTimeScale => {
            Some(level_play::LevelPlayEventKind::TakePicturesWithTimeScale)
        }
        QuestEventKind::WalkingPattern => Some(level_play::LevelPlayEventKind::WalkingPattern),
        _ => None,
    } && let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx)
    {
        level_play::on_condition_event(&mut lp_ctx, lp_kind, target_id, value)?;
    }

    Ok(())
}

pub fn on_gameplay_state_changed<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    key: &str,
) -> io::Result<()> {
    let mut dirty_pc = false;
    if let Some(pc) = ctx.progress_comp.as_deref_mut()
        && !key.is_empty()
        && pc.info.mark_claim(&format!("gp_done:{key}"))
    {
        dirty_pc = true;
    }
    if dirty_pc && ctx.progress_comp.is_some() {
        ctx.save_progress_dirty()?;
    }

    let progressed = advance_matching_child_nodes(ctx, &key, |c, &k, qid, _aq, nodes, node, cond, ctype| {
        if ctype == "AtomicProcess" {
            let match_key = json_str(cond.get("Key"))
                .or_else(|| json_str(cond.get("GameplayId")))
                .or_else(|| {
                    cond.get("AtomicProcessType")
                        .and_then(Value::as_object)
                        .and_then(|o| json_str(o.get("Type")))
                })
                .unwrap_or("");
            if k.is_empty()
                || k == "AtomicProcess"
                || match_key.is_empty()
                || match_key == k
            {
                if let Some(pc) = c.progress_comp.as_deref_mut() {
                    pc.info.mark_claim(&format!("quest_sub:{qid}:{}", node.id));
                    c.save_progress_dirty()?;
                }
                complete_child_quest(c, qid, nodes, node)?;
                return Ok(true);
            }
        } else if ctype == "CheckSpringFestivalGameplayCompleted" {
            let match_key = json_str(cond.get("Key"))
                .or_else(|| json_str(cond.get("GameplayId")))
                .unwrap_or("");
            let gp_id_match = cond
                .get("GameplayType")
                .and_then(Value::as_object)
                .and_then(|o| json_int(o.get("Id")))
                .is_some_and(|id| k == id.to_string() || k == format!("sf:{id}"));
            if k.is_empty()
                || k == "SpringFestival"
                || match_key.is_empty()
                || match_key == k
                || gp_id_match
            {
                if let Some(pc) = c.progress_comp.as_deref_mut() {
                    pc.info.mark_claim(&format!("quest_sub:{qid}:{}", node.id));
                    c.save_progress_dirty()?;
                }
                complete_child_quest(c, qid, nodes, node)?;
                return Ok(true);
            }
        }
        Ok(false)
    })?;
    if progressed {
        finalize_progression(ctx)?;
    }
    Ok(())
}

pub fn on_ui_gameplay_completed<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    gameplay_key: &str,
) -> io::Result<()> {
    if gameplay_key.is_empty() {
        return Ok(());
    }
    if let Some(pc) = ctx.progress_comp.as_deref_mut()
        && pc.info.mark_claim(&format!("ui_gp:{gameplay_key}"))
    {
        ctx.save_progress_dirty()?;
    }
    let progressed = advance_matching_child_nodes(
        ctx,
        &gameplay_key,
        |c, &gkey, qid, _aq, nodes, node, cond, ctype| {
            if ctype == "CheckUiGame" && matches_check_ui_game_key(cond, gkey) {
                complete_child_quest(c, qid, nodes, node)?;
                return Ok(true);
            }
            Ok(false)
        },
    )?;
    if progressed {
        finalize_progression(ctx)?;
    }
    Ok(())
}

fn skill_matches_genre(assets: &sonoro_gamesv_data::Assets, skill_id: i32, genre: i32) -> bool {
    if genre == 9 || genre == 10 {
        if assets.tables.phantom_skill.get_data_by_id(&skill_id).is_some()
            || assets.tables.explore_tools.get_data_by_id(&skill_id).is_some()
        {
            return true;
        }
        return assets
            .tables
            .phantom_skill
            .items
            .iter()
            .any(|ps| ps.Id == skill_id || ps.PhantomSkillId == skill_id);
    }
    let Some(sk) = assets.tables.skill.get_data_by_id(&skill_id) else {
        return false;
    };
    match genre {
        0 => sk.SkillType == 1,
        1 => sk.SkillType == 2,
        2 => sk.SkillType == 3,
        3 => sk.SkillType == 4,
        4 => sk.SkillType == 5,
        5 => sk.SkillType == 7,
        6 | 7 | 11 => sk.SkillType == 6,
        12 => sk.SkillType == 12,
        other => sk.SkillType == other,
    }
}

fn matches_use_skill_condition(
    assets: &sonoro_gamesv_data::Assets,
    cond: &serde_json::Map<String, Value>,
    skill_id: i32,
) -> bool {
    let Some(Value::Object(chk)) = cond.get("Check") else {
        return false;
    };
    match json_str(chk.get("Type")).unwrap_or("") {
        "CheckBySkillId" => {
            json_int(chk.get("SkillId")).is_some_and(|wanted| wanted > 0 && wanted == skill_id)
        }
        "CheckBySkillGenre" => json_int(chk.get("SkillGenre"))
            .is_some_and(|genre| skill_matches_genre(assets, skill_id, genre)),
        "CheckVisionShowId" | "CheckVisionSummonId" => {
            let Some(vid) = json_int(chk.get("VisionId")).filter(|&v| v > 0) else {
                return false;
            };
            skill_id == vid
                || assets
                    .tables
                    .phantom_skill
                    .get_data_by_id(&skill_id)
                    .is_some_and(|ps| ps.PhantomSkillId == vid || ps.Id == vid)
        }
        _ => false,
    }
}

pub fn on_skill_used<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    skill_id: i32,
) -> io::Result<()> {
    if skill_id <= 0 {
        return Ok(());
    }
    let progressed =
        advance_matching_child_nodes(ctx, &skill_id, |c, &sid, qid, _aq, nodes, node, cond, ctype| {
            if ctype != "UseSkill" || !matches_use_skill_condition(c.assets, cond, sid) {
                return Ok(false);
            }
            complete_child_quest(c, qid, nodes, node)?;
            Ok(true)
        })?;
    if progressed {
        finalize_progression(ctx)?;
    }
    Ok(())
}

pub fn on_level_play_completed<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    level_play_id: i32,
) -> io::Result<()> {
    if level_play_id > 0 {
        ctx.quest_comp.info.mark_level_play_completed(level_play_id);
    }
    let mut progressed = refresh_available_quests(ctx, true)?;
    if advance_matching_child_nodes(ctx, &(), |c, _, qid, _aq, nodes, node, cond, ctype| {
        if ctype != "CheckLevelPlay" || !is_level_play_satisfied(c, cond) {
            return Ok(false);
        }
        complete_child_quest(c, qid, nodes, node)?;
        Ok(true)
    })? {
        progressed = true;
    }
    if recheck_pending_conditions(ctx)? {
        progressed = true;
    }
    if step_pending_control_nodes(ctx)? {
        progressed = true;
    }
    if progressed {
        finalize_progression(ctx)?;
    } else if level_play_id > 0 {
        ctx.save_quest_dirty()?;
    }
    if level_play_id > 0
        && let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx)
    {
        level_play::on_condition_state_changed(&mut lp_ctx)?;
    }
    Ok(())
}

pub fn on_skill_unlock<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    skill_id: i32,
) -> io::Result<()> {
    if skill_id <= 0 {
        return Ok(());
    }
    if let Some(pc) = ctx.progress_comp.as_deref_mut()
        && pc.info.mark_claim(&format!("skill_unlocked:{skill_id}"))
    {
        ctx.save_progress_dirty()?;
    }
    let mut progressed = complete_matching_child_quests(ctx, "GetSkill", "SkillId", skill_id)?;
    if recheck_pending_conditions(ctx)? {
        progressed = true;
    }
    if progressed {
        finalize_progression(ctx)?;
    }
    Ok(())
}

pub fn on_information_view_read<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    display_id: i32,
) -> io::Result<()> {
    if display_id <= 0 {
        return Ok(());
    }
    if let Some(pc) = ctx.progress_comp.as_deref_mut()
        && pc.info.mark_claim(&format!("display_read:{display_id}"))
    {
        ctx.save_progress_dirty()?;
    }
    let mut progressed =
        complete_matching_child_quests(ctx, "InformationViewCheck", "InformationViewId", display_id)?;
    if recheck_pending_conditions(ctx)? {
        progressed = true;
    }
    if progressed {
        finalize_progression(ctx)?;
    }
    Ok(())
}

pub fn on_program_special_process_finish<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<()> {
    let progressed = advance_matching_child_nodes(ctx, &(), |c, _, qid, _aq, nodes, node, _cond, ctype| {
        if ctype != "ProgramSpecialProcess" {
            return Ok(false);
        }
        if let Some(pc) = c.progress_comp.as_deref_mut()
            && pc.info.mark_claim(&format!("quest_psp:{qid}:{}", node.id))
        {
            c.save_progress_dirty()?;
        }
        complete_child_quest(c, qid, nodes, node)?;
        Ok(true)
    })?;
    if progressed {
        finalize_progression(ctx)?;
    }
    Ok(())
}

pub fn on_photo_submitted<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    owner_id: i32,
    tree_inc_id: i64,
    node_id: i32,
) -> io::Result<()> {
    let (is_lp_inc, inc_owner) = crate::helpers::quest_types::decode_tree_inc_id(tree_inc_id);
    let eff_owner = if owner_id > 0 { owner_id } else { inc_owner };
    if eff_owner > 0 && !is_lp_inc {
        ctx.quest_comp
            .info
            .mark_photo_node_completed(eff_owner, node_id);
    }
    let progressed = advance_matching_child_nodes(
        ctx,
        &(owner_id, node_id),
        |c, &(want_owner, want_nid), qid, _aq, nodes, node, _cond, ctype| {
            if ctype != "TakePhoto" && ctype != "TakePhoto2" {
                return Ok(false);
            }
            if want_owner != 0 && want_owner != qid {
                return Ok(false);
            }
            if want_nid != 0 && want_nid != node.id {
                return Ok(false);
            }
            complete_child_quest(c, qid, nodes, node)?;
            Ok(true)
        },
    )?;
    if progressed {
        finalize_progression(ctx)?;
    } else if owner_id > 0 && node_id > 0 {
        ctx.save_quest_dirty()?;
    }
    Ok(())
}

pub fn allows_client_submit_node(node: &Value) -> bool {
    let Some(cond) = get_child_condition(node) else {
        return true;
    };
    let Some(ctype) = json_str(cond.get("Type")) else {
        return true;
    };
    !matches!(
        ctype,
        "DoInteract" | "PlayFlow" | "HandInItems" | "Kill" | "MonsterCreator" | "Timer" | "WaitTime"
    )
}

fn requires_server_verify_on_quest_submit(ctype: &str) -> bool {
    matches!(
        ctype,
        "WaitBattleCondition"
            | "CheckTargetBattleAttribute"
            | "DetectCombatState"
            | "DetectCombatState2"
            | "CheckLevelPlay"
            | "CheckLevelPlayState"
            | "CheckLevelPlayCompleteNumber"
            | "CheckLevelPlayChildQuestFinished"
            | "CheckConditionGroup"
            | "CompareVar"
            | "CompareActorVar"
            | "CheckEntityState"
            | "CompareEntityState"
            | "GetItem"
            | "GetSkill"
            | "EnterDungeon"
            | "LeaveDungeon"
            | "CheckDungeonFinish"
            | "CompareDungeonId"
            | "ScheduleTime"
            | "ReadMail"
            | "ReadPhoneMessage"
            | "ReceiveTelecom"
            | "InformationViewCheck"
            | "CheckSystemState"
            | "CheckDataLayer"
            | "CheckEntitesExist"
            | "CheckQuestFinished"
            | "CompareQuestState"
            | "CheckQuestState"
            | "CheckInRange"
            | "CheckInRangeProperly"
            | "CheckPlayerPosition"
            | "CheckEntityPosition"
            | "AwakeAndLoadEntity"
            | "CheckHasBuff"
            | "CheckEntityHasBuff"
            | "HasBuff"
            | "CheckEntityBuffStack"
            | "CheckGameplayTag"
            | "SelfTagCheck"
            | "TargetTagCheck"
            | "CheckCreatureTag"
            | "CheckEntityHasSceneItemAttributeTag"
            | "ComparePlayerMotionState"
            | "ComparePlayerMotionState2"
            | "PlayerInCombat"
            | "CheckInCombat"
    )
}

pub fn execute_level_play_dynamic_interact<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    opt: &crate::scene::DynamicInteractOption,
    target_entity_id: i64,
) -> io::Result<bool> {
    use crate::scene::DynamicInteractKind;

    match opt.kind {
        DynamicInteractKind::Flow => {
            if !opt.flow_list_name.is_empty() && opt.flow_id > 0 {
                super::triggers::start_flow_params_bt(
                    ctx,
                    opt.quest_id,
                    opt.node_id,
                    opt.bt_type,
                    &opt.flow_list_name,
                    opt.flow_id,
                    opt.state_id,
                    true,
                    false,
                )?;
                if let Some(sc) = ctx.scene.as_deref_mut()
                    && sc.is_flow_active_for_node(opt.bt_type, opt.quest_id, opt.node_id)
                {
                    sc.active_flow_owner_entity_id = target_entity_id;
                }
                return Ok(true);
            }
            if opt.quest_id > 0
                && opt.node_id > 0
                && let Some(mut lp_ctx) = crate::helpers::level_play::LevelPlayContext::from_quest_ctx(ctx)
            {
                return crate::helpers::level_play::on_dynamic_interact(
                    &mut lp_ctx,
                    opt.quest_id,
                    opt.node_id,
                    target_entity_id,
                );
            }
            Ok(false)
        }
        DynamicInteractKind::Actions => {
            if let Ok(acts) = serde_json::from_str::<Vec<Value>>(&opt.actions_json)
                && !acts.is_empty()
            {
                super::triggers::push_dynamic_interact_client_actions(ctx, target_entity_id, &acts);
                let prev_owner = if let Some(sc) = ctx.scene.as_deref_mut() {
                    let prev = sc.active_flow_owner_entity_id;
                    sc.active_flow_owner_entity_id = target_entity_id;
                    prev
                } else {
                    0
                };
                let mut cbs = super::action_callbacks();
                cbs.bt_type = opt.bt_type;
                let res = crate::helpers::quest_actions::execute_action_list(
                    ctx,
                    &mut cbs,
                    opt.quest_id,
                    opt.node_id,
                    &acts,
                );
                if let Some(sc) = ctx.scene.as_deref_mut() {
                    sc.active_flow_owner_entity_id = prev_owner;
                }
                res?;
                if let Some(sc) = ctx.scene.as_deref_mut()
                    && sc.has_pending_or_deferred_flow_for_bt_node(
                        opt.bt_type,
                        opt.quest_id,
                        opt.node_id,
                    )
                {
                    if sc.is_flow_active_for_node(opt.bt_type, opt.quest_id, opt.node_id) {
                        sc.active_flow_owner_entity_id = target_entity_id;
                    }
                    return Ok(true);
                }
            }
            if opt.quest_id > 0 && opt.node_id > 0 {
                if let Some(mut lp_ctx) =
                    crate::helpers::level_play::LevelPlayContext::from_quest_ctx(ctx)
                {
                    let _ = crate::helpers::level_play::on_dynamic_interact(
                        &mut lp_ctx,
                        opt.quest_id,
                        opt.node_id,
                        target_entity_id,
                    )?;
                }
                return Ok(true);
            }
            Ok(false)
        }
        DynamicInteractKind::None => Ok(false),
    }
}

pub(crate) fn hand_in_items_needs_items(cond: &Map<String, Value>) -> bool {
    let Some(hand_in) = cond.get("HandInItems").and_then(Value::as_object) else {
        return false;
    };
    let has_items = hand_in
        .get("Items")
        .and_then(Value::as_array)
        .is_some_and(|items| {
            items.iter().any(|item| {
                item.as_object()
                    .and_then(|obj| json_int(obj.get("Count")).or(Some(1)))
                    .is_some_and(|count| count > 0)
            })
        });
    if has_items {
        return true;
    }
    let group_entry_needs = |obj: &Map<String, Value>| -> bool {
        let count = json_int(obj.get("Count"))
            .or_else(|| json_int(obj.get("NeedNum")))
            .unwrap_or(1);
        count > 0
            && (obj
                .get("ItemIds")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty())
                || obj
                    .get("Items")
                    .and_then(Value::as_array)
                    .is_some_and(|a| !a.is_empty())
                || obj
                    .get("ChoiceRange")
                    .and_then(|c| c.get("ItemIds"))
                    .and_then(Value::as_array)
                    .is_some_and(|a| !a.is_empty()))
    };
    match hand_in.get("GroupConfig") {
        Some(Value::Object(obj)) => group_entry_needs(obj),
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_object)
            .any(group_entry_needs),
        _ => false,
    }
}

fn resolve_active_hand_in_quest_node<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    owner_id: i32,
    tree_inc_id: i64,
    node_id: i32,
) -> Option<(i32, std::sync::Arc<Vec<sonoro_gamesv_data::lazy_node_store::NodeEntry>>, sonoro_gamesv_data::lazy_node_store::NodeEntry, bool)> {
    let (is_lp_inc, inc_owner) = crate::helpers::quest_types::decode_tree_inc_id(tree_inc_id);
    if is_lp_inc {
        return None;
    }
    let quest_id = if owner_id > 0 { owner_id } else { inc_owner };
    if quest_id <= 0 || node_id <= 0 {
        return None;
    }
    if !ctx
        .quest_comp
        .info
        .find_active_quest(quest_id)
        .is_some_and(|aq| aq.is_node_active(node_id))
    {
        return None;
    }
    let nodes = ctx.assets.quest_nodes.get_owner_nodes(quest_id).ok()?;
    let node = find_node_by_id(&nodes, node_id)?.clone();
    if node.node_type != "ChildQuest" {
        return None;
    }
    let cond = get_child_condition(&node.data)?;
    if json_str(cond.get("Type")) != Some("HandInItems") {
        return None;
    }
    let needs_items = hand_in_items_needs_items(cond);
    Some((quest_id, nodes, node, needs_items))
}

pub(crate) fn hand_in_items_requirements(cond: &Map<String, Value>) -> Vec<(Vec<i32>, i32)> {
    let mut out = Vec::new();
    let Some(hand_in) = cond.get("HandInItems").and_then(Value::as_object) else {
        return out;
    };
    let collect_ids = |obj: &Map<String, Value>| -> Vec<i32> {
        let mut ids = Vec::new();
        for key in ["ItemIds", "Items"] {
            if let Some(arr) = obj.get(key).and_then(Value::as_array) {
                for v in arr {
                    if let Some(id) = json_int(Some(v)).or_else(|| {
                        v.as_object()
                            .and_then(|o| json_int(o.get("ItemId")).or_else(|| json_int(o.get("Id"))))
                    }) && id > 0
                        && !ids.contains(&id)
                    {
                        ids.push(id);
                    }
                }
            }
        }
        if let Some(id) = json_int(obj.get("ItemId"))
            && id > 0
            && !ids.contains(&id)
        {
            ids.push(id);
        }
        if let Some(arr) = obj
            .get("ChoiceRange")
            .and_then(|c| c.get("ItemIds"))
            .and_then(Value::as_array)
        {
            for v in arr {
                if let Some(id) = json_int(Some(v))
                    && id > 0
                    && !ids.contains(&id)
                {
                    ids.push(id);
                }
            }
        }
        ids
    };
    if let Some(items) = hand_in.get("Items").and_then(Value::as_array) {
        for item in items {
            if let Some(obj) = item.as_object() {
                let ids = collect_ids(obj);
                let count = json_int(obj.get("Count"))
                    .or_else(|| json_int(obj.get("NeedNum")))
                    .unwrap_or(1);
                if !ids.is_empty() && count > 0 {
                    out.push((ids, count));
                }
            }
        }
    }
    let push_group = |obj: &Map<String, Value>, dst: &mut Vec<(Vec<i32>, i32)>| {
        let ids = collect_ids(obj);
        let count = json_int(obj.get("Count"))
            .or_else(|| json_int(obj.get("NeedNum")))
            .unwrap_or(1);
        if !ids.is_empty() && count > 0 {
            dst.push((ids, count));
        }
    };
    match hand_in.get("GroupConfig") {
        Some(Value::Object(obj)) => push_group(obj, &mut out),
        Some(Value::Array(arr)) => {
            for obj in arr.iter().filter_map(Value::as_object) {
                push_group(obj, &mut out);
            }
        }
        _ => {}
    }
    out
}

/// Checks whether `(owner_id, tree_inc_id, node_id)` identifies an active quest `HandInItems`
/// `ChildQuest` node, returning `Some((needs_items, requirements))`.
pub fn active_hand_in_items_node_requirements<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    owner_id: i32,
    tree_inc_id: i64,
    node_id: i32,
) -> Option<(bool, Vec<(Vec<i32>, i32)>)> {
    let (_, _, node, needs_items) =
        resolve_active_hand_in_quest_node(ctx, owner_id, tree_inc_id, node_id)?;
    let reqs = get_child_condition(&node.data)
        .map(hand_in_items_requirements)
        .unwrap_or_default();
    Some((needs_items, reqs))
}

/// Checks whether `(owner_id, tree_inc_id, node_id)` identifies an active quest `HandInItems`
/// `ChildQuest` node, returning `Some(needs_items)`.
pub fn has_active_hand_in_items_node<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    owner_id: i32,
    tree_inc_id: i64,
    node_id: i32,
) -> Option<bool> {
    resolve_active_hand_in_quest_node(ctx, owner_id, tree_inc_id, node_id)
        .map(|(_, _, _, needs_items)| needs_items)
}

/// Completes an active quest `HandInItems` `ChildQuest` node after `HandInItemRequest` item
/// delivery succeeds.
pub fn on_hand_in_items_node<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    owner_id: i32,
    tree_inc_id: i64,
    node_id: i32,
) -> io::Result<bool> {
    let Some((quest_id, nodes, node, _)) =
        resolve_active_hand_in_quest_node(ctx, owner_id, tree_inc_id, node_id)
    else {
        return Ok(false);
    };
    complete_child_quest(ctx, quest_id, &nodes, &node)?;
    finalize_progression(ctx)?;
    Ok(true)
}

pub fn on_submit_node<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    owner_id: i32,
    tree_inc_id: i64,
    node_id: i32,
) -> io::Result<ErrorCode> {
    submit_node_inner(ctx, owner_id, tree_inc_id, node_id, false)
}

/// Completes an active `ChildQuest` node when triggered by a trusted server
/// `FinishCondition` action (bypassing client-only `allows_client_submit_node` blocks
/// such as `DoInteract` or `Kill` used in Quest `FixProcessor` recovery blocks).
pub fn on_server_finish_condition<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    owner_id: i32,
    node_id: i32,
) -> io::Result<()> {
    let _ = submit_node_inner(ctx, owner_id, i64::from(owner_id), node_id, true)?;
    Ok(())
}

fn known_player_pos_for_submit<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
) -> Option<[f32; 3]> {
    let scene = ctx.scene.as_deref()?;
    scene
        .instance
        .players
        .first()
        .map(|p| p.location)
        .filter(|loc| loc[0] != 0.0 || loc[1] != 0.0 || loc[2] != 0.0)
        .or_else(|| {
            (scene.last_spatial_check_loc[0] != 0.0
                || scene.last_spatial_check_loc[1] != 0.0
                || scene.last_spatial_check_loc[2] != 0.0)
            .then_some(scene.last_spatial_check_loc)
        })
}

fn has_reach_target_geometry(cond: &Map<String, Value>, node_data: &Value) -> bool {
    cond.get("RangeEntities")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
        || json_int(cond.get("RangeEntityId")).is_some_and(|id| id > 0)
        || cond.get("Pos").is_some_and(Value::is_object)
        || cond.get("Center").is_some_and(Value::is_object)
        || cond
            .get("Locations")
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty())
        || node_data
            .get("TrackTarget")
            .and_then(|tt| tt.get("TrackType"))
            .and_then(|t| t.get("Locations"))
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty())
}

fn matches_recent_waterfall_exit_reach_area<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    quest_id: i32,
    node_data: &Value,
    cond: &Map<String, Value>,
) -> bool {
    let Some((end_pos, ts_ms)) = ctx
        .scene
        .as_deref()
        .and_then(|scene| scene.last_waterfall_spline_end)
    else {
        return false;
    };
    if now_millis() - ts_ms > 20_000 {
        return false;
    }
    if matches_reach_area(ctx, quest_id, node_data, cond, end_pos) {
        return true;
    }
    let range = json_float(cond.get("Range")).unwrap_or(1000.0).max(600.0);
    let max_dist = range + 1500.0;
    let max_dist2 = max_dist * max_dist;
    for key in ["Pos", "Center"] {
        if let Some(Value::Object(pt)) = cond.get(key)
            && let (Some(tx), Some(ty)) = (json_float(pt.get("X")), json_float(pt.get("Y")))
        {
            let tz = json_float(pt.get("Z")).unwrap_or(end_pos[2]);
            let dx = end_pos[0] - tx;
            let dy = end_pos[1] - ty;
            let dz = end_pos[2] - tz;
            if dx * dx + dy * dy + dz * dz <= max_dist2 {
                return true;
            }
        }
    }
    false
}

fn submit_node_inner<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    owner_id: i32,
    tree_inc_id: i64,
    node_id: i32,
    bypass_client_guard: bool,
) -> io::Result<ErrorCode> {
    let (is_lp_inc, inc_owner) = crate::helpers::quest_types::decode_tree_inc_id(tree_inc_id);
    if is_lp_inc {
        return Ok(ErrorCode::ErrTreeNodeNotActive);
    }
    let quest_id = if owner_id > 0 {
        owner_id
    } else {
        inc_owner
    };
    if quest_id <= 0 || node_id <= 0 {
        return Ok(ErrorCode::ErrTreeNodeNotActive);
    }
    if !ctx
        .quest_comp
        .info
        .find_active_quest(quest_id)
        .is_some_and(|aq| aq.is_node_active(node_id))
    {
        return Ok(ErrorCode::ErrTreeNodeNotActive);
    }
    let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(quest_id) else {
        return Ok(ErrorCode::ErrTreeNodeNotActive);
    };
    let Some(node) = find_node_by_id(&nodes, node_id).cloned() else {
        return Ok(ErrorCode::ErrTreeNodeNotActive);
    };
    if node.node_type != "ChildQuest"
        || (!bypass_client_guard && !allows_client_submit_node(&node.data))
    {
        return Ok(ErrorCode::ErrTreeNodeNotActive);
    }
    if !bypass_client_guard {
        let eval_ctx = ctx.make_eval_context_for_quest(quest_id);
        let cond_opt = get_child_condition(&node.data);
        for pre_val in [
            node.data.get("PreConditions"),
            node.data.get("PreCondition"),
            cond_opt.and_then(|c| c.get("PreConditions")),
            cond_opt.and_then(|c| c.get("PreCondition")),
        ]
        .into_iter()
        .flatten()
        {
            if !pre_val.is_null() && !condition::eval_inline_condition_block(&eval_ctx, pre_val) {
                return Ok(ErrorCode::ErrPreCondition);
            }
        }
        if let Some(cond) = cond_opt
            && json_str(cond.get("Type")) == Some("ReachArea")
            && has_reach_target_geometry(cond, &node.data)
            && let Some(pos) = known_player_pos_for_submit(ctx).or_else(|| {
                json_int(cond.get("EntityId"))
                    .filter(|&id| id > 0)
                    .map(|_| [0.0, 0.0, 0.0])
            })
            && !matches_reach_area(ctx, quest_id, &node.data, cond, pos)
            && !matches_recent_waterfall_exit_reach_area(ctx, quest_id, &node.data, cond)
        {
            return Ok(ErrorCode::ErrPreCondition);
        }
        if let Some(cond) = cond_opt
            && let Some(ctype) = json_str(cond.get("Type"))
            && requires_server_verify_on_quest_submit(ctype)
            && !super::triggers::eval_child_condition_auto_bt(
                ctx,
                BtType::BtTypeQuest,
                quest_id,
                &node,
            )
        {
            return Ok(ErrorCode::ErrPreCondition);
        }
    }
    complete_child_quest(ctx, quest_id, &nodes, &node)?;
    finalize_progression(ctx)?;
    Ok(ErrorCode::Success)
}

#[derive(Default)]
struct FlowEndReplayOutcome {
    next_state_id: i32,
    has_finish_do_interact: bool,
    finish_do_interact_executed: bool,
}

fn is_flow_replay_server_action(name: &str) -> bool {
    matches!(
        name,
        "SetVar"
            | "CalculateVar"
            | "RandomVar"
            | "AccpetCurrentQuest"
            | "OpenSystemFunction"
            | "EnableSystem"
            | "EnableFunction"
            | "UnlockSystemItem"
            | "GetItem"
            | "FixGetItem"
            | "DestroyQuestItem"
            | "UnlockTeleportTrigger"
            | "EnableLevelPlay"
            | "ChangeEntityState"
            | "ChangeSelfEntityState"
            | "AwakeEntity"
            | "DestroyEntity"
            | "SetEntityVisible"
            | "HideGroup"
            | "ShowHidedGroup"
            | "HideSpecificEntities"
            | "ShowSpecificEntities"
            | "HideTargetRange"
            | "ShowTargetRange"
            | "HideByRangeInFlow"
            | "ShowAllHidedGroupInFlow"
            | "ShowHidedGroupInFlow"
            | "LockEntity"
            | "UnlockEntity"
            | "SetEntityPos"
            | "ResetEntityPos"
            | "SetPlayerPos"
            | "ServerSetPlayerPos"
            | "ChangeEntityCamp"
            | "MoveSceneItem"
            | "MoveWithSpline"
            | "NewMoveWithSpline"
            | "StopNewMoveWithSpline"
            | "NpcMoveToPoint"
            | "AddFlowInteractOption"
            | "RemoveFlowInteractOption"
            | "ModifySceneItemAttributeTag"
            | "SetElementalBoxToTarget"
            | "ChangeElementalBoxState"
            | "ChangeLiftTarget"
            | "AddPlayBubble"
            | "ClearPlayBubble"
            | "RunActions"
            | "FinishState"
            | "AddTrialCharacter"
            | "RemoveTrialCharacter"
            | "UpdateTrialCharacter"
            | "RestoreTrialCharacter"
            | "SheriffUnlockClue"
            | "SheriffUnlockProgress"
            | "SheriffChangeCriminalState"
            | "SheriffChangeCriminalIdentity"
            | "SheriffUnlockEnding"
            | "SetTime"
            | "SetTimeLockState"
            | "SetWeather"
            | "SetWeatherLockState"
            | "SwitchDataLayers"
            | "SwitchSubLevels"
            | "CompleteGuide"
            | "GuideTrigger"
            | "SendNpcMail"
            | "PhoneSystemInteract"
            | "TraceCurrentQuest"
            | "DestroyQuest"
            | "FinishCondition"
            | "ChangeState"
            | "ChangeOtherState"
            | "SetAudioState"
            | "VehicleEnter"
            | "VehicleExitPlayer"
            | "VehicleExitNpc"
            | "TeleportToAndEnterVehicle"
            | "AddGuestCharacter"
            | "RemoveGuestCharacter"
    )
}

fn scan_flow_actions_for_finish_do_interact(items: &[Value]) -> bool {
    for act in items {
        let Some(obj) = act.as_object() else {
            continue;
        };
        let Some(name) = json_str(obj.get("Name")) else {
            continue;
        };
        if name == "FinishDoInteract" {
            return true;
        }
        if name == "RunActions"
            && let Some(Value::Object(p)) = obj.get("Params")
            && let Some(Value::Array(al)) = p.get("ActionList")
            && scan_flow_actions_for_finish_do_interact(al)
        {
            return true;
        }
        if name == "ShowTalk"
            && let Some(Value::Object(p)) = obj.get("Params")
            && let Some(Value::Array(tis)) = p.get("TalkItems")
        {
            for ti in tis {
                let Some(ti_obj) = ti.as_object() else {
                    continue;
                };
                if let Some(Value::Array(iacts)) = ti_obj.get("IntroActions")
                    && scan_flow_actions_for_finish_do_interact(iacts)
                {
                    return true;
                }
                if let Some(Value::Array(tacts)) = ti_obj.get("Actions")
                    && scan_flow_actions_for_finish_do_interact(tacts)
                {
                    return true;
                }
                if let Some(Value::Array(opts)) = ti_obj.get("Options") {
                    for opt in opts {
                        if let Some(opt_obj) = opt.as_object()
                            && let Some(Value::Array(oacts)) = opt_obj.get("Actions")
                            && scan_flow_actions_for_finish_do_interact(oacts)
                        {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

fn collect_destroyed_entities_from_action(act: &Value, out: &mut HashSet<i32>) {
    let Some(obj) = act.as_object() else {
        return;
    };
    let Some(name) = json_str(obj.get("Name")) else {
        return;
    };
    let Some(params) = obj.get("Params").and_then(Value::as_object) else {
        return;
    };
    match name {
        "DestroyEntity" => {
            if let Some(eid) = json_int(params.get("EntityId"))
                && eid > 0
            {
                out.insert(eid);
            }
            for eid in parse_int_list(params.get("EntityIds")) {
                if eid > 0 {
                    out.insert(eid);
                }
            }
        }
        "RunActions" => {
            if let Some(Value::Array(al)) = params.get("ActionList") {
                for sub_act in al {
                    collect_destroyed_entities_from_action(sub_act, out);
                }
            }
        }
        _ => {}
    }
}

fn suffix_later_destroyed_entities(acts: &[Value], base: &HashSet<i32>) -> Vec<HashSet<i32>> {
    let mut out = vec![base.clone(); acts.len()];
    let mut running = base.clone();
    for (idx, act) in acts.iter().enumerate().rev() {
        out[idx] = running.clone();
        collect_destroyed_entities_from_action(act, &mut running);
    }
    out
}

/// Filters out entities destroyed later in the same flow state so replaying/skipping
/// earlier `AwakeEntity`/`ShowSpecificEntities`/`SetEntityVisible` does not re-enable them.
fn filter_replay_action_for_later_destroyed<'a>(
    act: &'a Value,
    later_destroyed: &HashSet<i32>,
) -> Option<Cow<'a, Value>> {
    if later_destroyed.is_empty() {
        return Some(Cow::Borrowed(act));
    }
    let Some(obj) = act.as_object() else {
        return Some(Cow::Borrowed(act));
    };
    let Some(name) = json_str(obj.get("Name")) else {
        return Some(Cow::Borrowed(act));
    };
    if !matches!(
        name,
        "AwakeEntity" | "ShowSpecificEntities" | "SetEntityVisible"
    ) {
        return Some(Cow::Borrowed(act));
    }
    let Some(params) = obj.get("Params").and_then(Value::as_object) else {
        return Some(Cow::Borrowed(act));
    };
    if name == "SetEntityVisible" && !json_bool(params.get("Visible")).unwrap_or(true) {
        return Some(Cow::Borrowed(act));
    }

    let orig_single = if name == "AwakeEntity" {
        json_int(params.get("EntityId")).filter(|&eid| eid > 0)
    } else {
        None
    };
    let orig_list: Vec<i32> = parse_int_list(params.get("EntityIds"))
        .into_iter()
        .filter(|&eid| eid > 0)
        .collect();

    let single_removed = orig_single.is_some_and(|eid| later_destroyed.contains(&eid));
    let any_list_removed = orig_list.iter().any(|eid| later_destroyed.contains(eid));
    if !single_removed && !any_list_removed {
        return Some(Cow::Borrowed(act));
    }

    let kept_single = orig_single.filter(|eid| !later_destroyed.contains(eid));
    let kept_list: Vec<i32> = orig_list
        .into_iter()
        .filter(|eid| !later_destroyed.contains(eid))
        .collect();
    if kept_single.is_none() && kept_list.is_empty() {
        return None;
    }

    let mut cloned = obj.clone();
    let mut new_params = params.clone();
    if single_removed {
        new_params.remove("EntityId");
    }
    if any_list_removed {
        new_params.insert(
            "EntityIds".to_owned(),
            Value::Array(kept_list.into_iter().map(Value::from).collect()),
        );
    }
    cloned.insert("Params".to_owned(), Value::Object(new_params));
    Some(Cow::Owned(Value::Object(cloned)))
}

fn inspect_talk_control_flow(acts: &[Value]) -> (bool, Option<i32>) {
    for act in acts {
        let Some(obj) = act.as_object() else {
            continue;
        };
        let Some(name) = json_str(obj.get("Name")) else {
            continue;
        };
        match name {
            "FinishTalk" => return (true, None),
            "JumpTalk" => {
                if let Some(tid) = obj
                    .get("Params")
                    .and_then(Value::as_object)
                    .and_then(|p| json_int(p.get("TalkId")))
                {
                    return (false, Some(tid));
                }
            }
            "RunActions" => {
                if let Some(al) = obj
                    .get("Params")
                    .and_then(Value::as_object)
                    .and_then(|p| p.get("ActionList"))
                    .and_then(Value::as_array)
                {
                    let (fin, jmp) = inspect_talk_control_flow(al);
                    if fin || jmp.is_some() {
                        return (fin, jmp);
                    }
                }
            }
            _ => {}
        }
    }
    (false, None)
}

fn option_list_branches_talk(opts: &[Value]) -> bool {
    opts.iter().any(|opt| {
        opt.as_object()
            .and_then(|o| o.get("Actions"))
            .and_then(Value::as_array)
            .is_some_and(|acts| {
                let (fin, jmp) = inspect_talk_control_flow(acts);
                fin || jmp.is_some()
            })
    })
}

#[allow(clippy::too_many_arguments)]
fn execute_single_flow_replay_action<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    bt_type: BtType,
    qid: i32,
    nid: i32,
    flow_ctx: (&str, i32, i32),
    act: &Value,
    is_skip: bool,
    later_destroyed_entities: &HashSet<i32>,
    executed_ids: &mut Vec<i32>,
    outcome: &mut FlowEndReplayOutcome,
) -> io::Result<()> {
    let Some(obj) = act.as_object() else {
        return Ok(());
    };
    let Some(name) = json_str(obj.get("Name")) else {
        return Ok(());
    };
    let action_id = json_int(obj.get("ActionId")).unwrap_or(0);
    if action_id > 0 && executed_ids.contains(&action_id) {
        return Ok(());
    }
    if name == "FinishDoInteract" {
        outcome.finish_do_interact_executed = true;
        if action_id > 0 && !executed_ids.contains(&action_id) {
            executed_ids.push(action_id);
        }
        return Ok(());
    }
    if name == "RunActions" {
        if let Some(Value::Object(p)) = obj.get("Params")
            && let Some(Value::Array(al)) = p.get("ActionList")
        {
            let nested_later = suffix_later_destroyed_entities(al, later_destroyed_entities);
            for (sub_idx, sub_act) in al.iter().enumerate() {
                execute_single_flow_replay_action(
                    ctx,
                    bt_type,
                    qid,
                    nid,
                    flow_ctx,
                    sub_act,
                    is_skip,
                    &nested_later[sub_idx],
                    executed_ids,
                    outcome,
                )?;
            }
        }
        if action_id > 0 && !executed_ids.contains(&action_id) {
            executed_ids.push(action_id);
        }
        return Ok(());
    }
    if !is_flow_replay_server_action(name) {
        return Ok(());
    }
    let Some(filtered_act) =
        filter_replay_action_for_later_destroyed(act, later_destroyed_entities)
    else {
        if action_id > 0 && !executed_ids.contains(&action_id) {
            executed_ids.push(action_id);
        }
        return Ok(());
    };
    let mut cbs = super::action_callbacks();
    cbs.bt_type = bt_type;
    cbs.is_flow_action = true;
    cbs.flow_action_ctx = Some((flow_ctx.0.to_owned(), flow_ctx.1, flow_ctx.2));
    cbs.defer_flow_transition = true;
    cbs.force_destroy_entities = is_skip;
    quest_actions::execute_action(ctx, &mut cbs, qid, nid, &filtered_act)?;
    if action_id > 0 && !executed_ids.contains(&action_id) {
        executed_ids.push(action_id);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn replay_flow_state_on_end<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    flow_name: &str,
    flow_id: i32,
    state_id: i32,
    bt_type: BtType,
    qid: i32,
    nid: i32,
    option_infos: &BTreeMap<i32, FlowOptionInfoList>,
    is_skip: bool,
    executed_ids: &mut Vec<i32>,
) -> io::Result<FlowEndReplayOutcome> {
    let mut outcome = FlowEndReplayOutcome::default();
    let Ok(Some(state_val)) = ctx.assets.flow_states.get_flow_state(flow_name, flow_id, state_id)
    else {
        return Ok(outcome);
    };
    let Some(Value::Array(acts)) = state_val.get("Actions") else {
        return Ok(outcome);
    };

    outcome.has_finish_do_interact = scan_flow_actions_for_finish_do_interact(acts);
    if let Some(scene) = ctx.scene.as_deref_mut() {
        scene.flow_next_state_id = 0;
    }

    let empty_set = HashSet::new();
    let later_destroyed = suffix_later_destroyed_entities(acts, &empty_set);
    let flow_ctx = (flow_name, flow_id, state_id);

    for (idx, act) in acts.iter().enumerate() {
        let later_set = &later_destroyed[idx];
        let Some(obj) = act.as_object() else {
            continue;
        };
        let Some(name) = json_str(obj.get("Name")) else {
            continue;
        };
        if name == "ShowTalk" {
            let st_aid = json_int(obj.get("ActionId")).unwrap_or(0);
            let Some(Value::Object(params)) = obj.get("Params") else {
                continue;
            };
            let Some(Value::Array(tis)) = params.get("TalkItems") else {
                continue;
            };

            let mut cur_idx = 0usize;
            let mut visited = HashSet::new();
            while cur_idx < tis.len() && visited.insert(cur_idx) {
                let Some(ti_obj) = tis[cur_idx].as_object() else {
                    cur_idx += 1;
                    continue;
                };
                let tid = json_int(ti_obj.get("Id")).unwrap_or(0);
                let opts_opt = ti_obj.get("Options").and_then(Value::as_array);
                let has_options = opts_opt.is_some_and(|v| !v.is_empty());

                let mut selected_indices = Vec::new();
                for (&entry_key, entry_val) in option_infos {
                    if st_aid > 0 && entry_key != 0 && entry_key != st_aid {
                        continue;
                    }
                    for opt_sel in &entry_val.OptionIndexList {
                        if opt_sel.TalkId == tid
                            && let Ok(idx) = usize::try_from(opt_sel.OptionIndex)
                        {
                            selected_indices.push(idx);
                        }
                    }
                }

                if has_options
                    && selected_indices.is_empty()
                    && opts_opt.is_some_and(|opts| option_list_branches_talk(opts))
                {
                    break;
                }

                let mut act_finish = false;
                let mut act_jump: Option<i32> = None;

                if !has_options || !selected_indices.is_empty() || is_skip {
                    if let Some(Value::Array(iacts)) = ti_obj.get("IntroActions") {
                        for iact in iacts {
                            execute_single_flow_replay_action(
                                ctx,
                                bt_type,
                                qid,
                                nid,
                                flow_ctx,
                                iact,
                                is_skip,
                                later_set,
                                executed_ids,
                                &mut outcome,
                            )?;
                        }
                    }
                    if let Some(Value::Array(tacts)) = ti_obj.get("Actions") {
                        for tact in tacts {
                            execute_single_flow_replay_action(
                                ctx,
                                bt_type,
                                qid,
                                nid,
                                flow_ctx,
                                tact,
                                is_skip,
                                later_set,
                                executed_ids,
                                &mut outcome,
                            )?;
                        }
                        let (fin, jmp) = inspect_talk_control_flow(tacts);
                        act_finish |= fin;
                        if jmp.is_some() {
                            act_jump = jmp;
                        }
                    }
                }

                let mut opt_finish = false;
                let mut opt_jump: Option<i32> = None;
                if let Some(opts) = opts_opt {
                    for idx in selected_indices {
                        let Some(opt_obj) = opts.get(idx).and_then(Value::as_object) else {
                            continue;
                        };
                        if opt_obj.get("HiddenOption").and_then(Value::as_bool) == Some(true) {
                            continue;
                        }
                        if let Some(pc_val) = opt_obj.get("PreCondition") {
                            let eval_ctx = ctx.make_eval_context_for_bt(bt_type, qid);
                            if !condition::eval_inline_condition_block(&eval_ctx, pc_val) {
                                continue;
                            }
                        }
                        if let Some(Value::Array(oacts)) = opt_obj.get("Actions") {
                            for oact in oacts {
                                execute_single_flow_replay_action(
                                    ctx,
                                    bt_type,
                                    qid,
                                    nid,
                                    flow_ctx,
                                    oact,
                                    is_skip,
                                    later_set,
                                    executed_ids,
                                    &mut outcome,
                                )?;
                            }
                            let (fin, jmp) = inspect_talk_control_flow(oacts);
                            if fin {
                                opt_finish = true;
                                break;
                            }
                            if jmp.is_some() {
                                opt_jump = jmp;
                            }
                        }
                    }
                }

                if opt_finish || act_finish {
                    break;
                }
                if let Some(target_tid) = opt_jump.or(act_jump) {
                    if let Some(next_idx) = tis
                        .iter()
                        .position(|t| json_int(t.get("Id")) == Some(target_tid))
                    {
                        cur_idx = next_idx;
                    } else {
                        break;
                    }
                } else {
                    cur_idx += 1;
                }
            }
            continue;
        }
        execute_single_flow_replay_action(
            ctx,
            bt_type,
            qid,
            nid,
            flow_ctx,
            act,
            is_skip,
            later_set,
            executed_ids,
            &mut outcome,
        )?;
    }

    outcome.next_state_id = ctx.scene.as_deref().map_or(0, |s| s.flow_next_state_id);
    Ok(outcome)
}

pub(super) fn try_start_pending_play_flow_for_quest<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
) -> io::Result<bool> {
    let Some(aq) = ctx.quest_comp.info.find_active_quest(quest_id).cloned() else {
        return Ok(false);
    };
    if aq.active_nodes.is_empty() {
        return Ok(false);
    }
    let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(quest_id) else {
        return Ok(false);
    };
    for &nid in &aq.active_nodes {
        let Some(node) = find_node_by_id(&nodes, nid) else {
            continue;
        };
        if node.node_type != "ChildQuest" {
            continue;
        }
        let Some(cond) = get_child_condition(&node.data) else {
            continue;
        };
        if json_str(cond.get("Type")) != Some("PlayFlow") {
            continue;
        }
        if let Some(Value::Object(flow_obj)) = cond.get("Flow") {
            if !super::play_flow_node_matches_current_scene(
                ctx,
                quest_id,
                Some(&nodes),
                node,
                flow_obj,
            ) {
                continue;
            }
            let already_running = ctx.scene.as_deref().is_some_and(|s| {
                s.is_flow_active_for_node(BtType::BtTypeQuest, quest_id, nid)
                    || s.async_flows.iter().any(|af| {
                        af.bt_type == BtType::BtTypeQuest
                            && af.quest_id == quest_id
                            && af.node_id == nid
                    })
            });
            if already_running {
                continue;
            }
            start_flow_from_obj(ctx, quest_id, nid, flow_obj)?;
            if quest_id == PROLOGUE_QUEST_ID
                && let Some(scene) = ctx.scene.as_deref_mut()
            {
                scene.prologue_flow_started = true;
            }
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn try_start_priority_pending_play_flows<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<bool> {
    let mut candidates = Vec::with_capacity(4);
    let tracked = ctx.quest_comp.info.tracked_quest_id;
    if tracked > 0 {
        candidates.push(tracked);
    }
    let focus = ctx.quest_comp.info.focus_quest_id;
    if focus > 0 && !candidates.contains(&focus) {
        candidates.push(focus);
    }
    if !candidates.contains(&super::PROLOGUE_QUEST_ID) {
        candidates.push(super::PROLOGUE_QUEST_ID);
    }
    if let Some(scene) = ctx.scene.as_deref() {
        let ended_qid = scene.last_ended_flow_quest_id;
        if ended_qid > 0 && !candidates.contains(&ended_qid) {
            candidates.push(ended_qid);
        }
        let inst_id = scene.instance_id;
        if inst_id != 8 {
            for qid in snapshot_active_quest_ids(ctx) {
                if !candidates.contains(&qid)
                    && ctx
                        .assets
                        .tables
                        .quest_data
                        .get_data_by_id(&qid)
                        .is_some_and(|q| q.Data.DungeonId == inst_id)
                {
                    candidates.push(qid);
                }
            }
        }
    }
    for qid in candidates {
        if try_start_pending_play_flow_for_quest(ctx, qid)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn dispatch_post_flow_followups<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<()> {
    if ctx
        .scene
        .as_deref()
        .is_none_or(|s| s.active_flow_inc_id != 0)
    {
        return Ok(());
    }

    let next_pending = ctx
        .scene
        .as_deref_mut()
        .and_then(|s| s.pop_pending_flow());
    if let Some(pf) = next_pending {
        start_flow_params_bt(
            ctx,
            pf.quest_id,
            pf.node_id,
            pf.bt_type,
            &pf.flow_list_name,
            pf.flow_id,
            pf.state_id,
            false,
            false,
        )?;
        if ctx
            .scene
            .as_deref()
            .is_some_and(|s| s.active_flow_inc_id != 0)
        {
            return Ok(());
        }
    }

    if try_start_priority_pending_play_flows(ctx)? {
        return Ok(());
    }

    if ctx
        .scene
        .as_deref()
        .is_some_and(|s| s.active_flow_inc_id != 0)
    {
        return Ok(());
    }
    reevaluate_in_range_triggers(ctx)?;
    let player_loc = ctx.scene.as_deref().and_then(|s| {
        let pid = s.player_id;
        s.instance.players.iter().find(|p| p.id == pid).map(|p| p.location)
    });
    if let Some(loc) = player_loc {
        on_player_move(ctx, loc[0], loc[1], loc[2])?;
    }
    Ok(())
}

fn complete_first_active_play_flow<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
) -> io::Result<bool> {
    let Some(aq) = ctx.quest_comp.info.find_active_quest(quest_id).cloned() else {
        return Ok(false);
    };
    let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(quest_id) else {
        return Ok(false);
    };
    for &nid in &aq.active_nodes {
        let Some(node) = find_node_by_id(&nodes, nid).cloned() else {
            continue;
        };
        if node.node_type != "ChildQuest" {
            continue;
        }
        let Some(cond) = get_child_condition(&node.data) else {
            continue;
        };
        if json_str(cond.get("Type")) != Some("PlayFlow") {
            continue;
        }
        complete_child_quest(ctx, quest_id, &nodes, &node)?;
        return Ok(true);
    }
    Ok(false)
}

pub fn on_flow_end<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    flow_inc_id: i64,
) -> io::Result<()> {
    on_flow_end_with_options(ctx, flow_inc_id, &BTreeMap::new(), false)
}

fn is_single_flow_do_interact_option(cond: &Map<String, Value>) -> bool {
    let Some(Value::Array(opts)) = cond.get("AddOptions") else {
        return false;
    };
    if opts.len() != 1 {
        return false;
    }
    opts[0]
        .get("Option")
        .and_then(|o| o.get("Type"))
        .and_then(|t| json_str(t.get("Type")))
        == Some("Flow")
}

#[allow(clippy::too_many_arguments)]
fn finish_ended_flow_and_advance<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    ended_inc_id: i64,
    matched_bt_type: BtType,
    matched_qid: i32,
    matched_nid: i32,
    owner_entity_id: i64,
    flow_list_name: &str,
    flow_id: i32,
    state_id: i32,
    is_async: bool,
    is_skip: bool,
    replay: &FlowEndReplayOutcome,
) -> io::Result<()> {
    let prev_ended_qid = ctx.scene.as_deref().map_or(0, |s| s.last_ended_flow_quest_id);
    if matched_bt_type == BtType::BtTypeQuest
        && matched_qid > 0
        && let Some(scene) = ctx.scene.as_deref_mut()
    {
        scene.last_ended_flow_quest_id = matched_qid;
    }
    let res = finish_ended_flow_and_advance_inner(
        ctx,
        ended_inc_id,
        matched_bt_type,
        matched_qid,
        matched_nid,
        owner_entity_id,
        flow_list_name,
        flow_id,
        state_id,
        is_async,
        is_skip,
        replay,
    );
    if let Some(scene) = ctx.scene.as_deref_mut() {
        scene.last_ended_flow_quest_id = prev_ended_qid;
    }
    res
}

#[allow(clippy::too_many_arguments)]
fn finish_ended_flow_and_advance_inner<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    ended_inc_id: i64,
    matched_bt_type: BtType,
    matched_qid: i32,
    matched_nid: i32,
    owner_entity_id: i64,
    flow_list_name: &str,
    flow_id: i32,
    state_id: i32,
    is_async: bool,
    is_skip: bool,
    replay: &FlowEndReplayOutcome,
) -> io::Result<()> {
    ctx.sink.push(
        FlowEndNotify::MSG_ID,
        &FlowEndNotify {
            FlowIncId: ended_inc_id,
            Async: is_async,
            IsFinished: true,
        },
    );
    if !is_async
        || ctx
            .scene
            .as_deref()
            .is_none_or(|s| s.active_flow_inc_id == 0)
    {
        quest_actions::restore_flow_range_hidden_group(ctx)?;
    }

    let deferred_post = ctx
        .scene
        .as_deref_mut()
        .map(|s| s.take_post_flow_actions(ended_inc_id))
        .unwrap_or_default();
    let had_deferred_quest_post = deferred_post
        .iter()
        .any(|e| e.bt_type == BtType::BtTypeQuest && e.quest_id > 0);
    for entry in deferred_post {
        let mut cbs = super::action_callbacks();
        cbs.bt_type = entry.bt_type;
        cbs.self_entity_config_id = entry.self_entity_config_id;
        let meta_opt = entry.level_event_meta.clone();
        cbs.bt_level_event = meta_opt.clone();
        let slice_end_rel = super::triggers::first_bt_action_slice_end(&entry.actions);
        quest_actions::execute_action_list(
            ctx,
            &mut cbs,
            entry.quest_id,
            entry.node_id,
            &entry.actions,
        )?;
        if let Some(meta) = meta_opt
            && !entry.actions.is_empty()
        {
            super::triggers::push_bt_level_events_for_slice_with_cond(
                ctx,
                entry.bt_type,
                entry.quest_id,
                entry.node_id,
                meta.ctx_type,
                meta.condition_index,
                &meta.full_actions,
                meta.start_offset,
                meta.start_offset + slice_end_rel,
            )?;
        }
    }

    let interact_blocked_cancel =
        !is_skip && replay.has_finish_do_interact && !replay.finish_do_interact_executed;
    let mut node_progressed = false;
    if matched_qid != 0 && !interact_blocked_cancel {
        if matched_bt_type == BtType::BtTypeQuest {
            if ctx.quest_comp.info.has_active_quest(matched_qid)
                && let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(matched_qid)
                && let Some(aq_snap) = ctx.quest_comp.info.find_active_quest(matched_qid).cloned()
                && let Some(node) = find_node_by_id(&nodes, matched_nid).cloned()
            {
                if (node.node_type == "Action" || node.node_type == "ActionWithResult")
                    && !aq_snap.is_node_finished(matched_nid)
                {
                    let total_actions = count_node_actions(&node);
                    let next_idx = ctx
                        .scene
                        .as_deref()
                        .and_then(|s| {
                            s.get_action_node_next_idx(
                                BtType::BtTypeQuest,
                                matched_qid,
                                matched_nid,
                            )
                        })
                        .unwrap_or(total_actions);
                    if next_idx < total_actions {
                        if let Some(scene) = ctx.scene.as_deref()
                            && !scene.has_pending_or_deferred_flow_for_bt_node(
                                BtType::BtTypeQuest,
                                matched_qid,
                                matched_nid,
                            )
                            && ctx.quest_comp.info.has_active_quest(matched_qid)
                        {
                            advance_quest_tree(ctx, matched_qid, true)?;
                            finalize_progression(ctx)?;
                        }
                        if ctx
                            .scene
                            .as_deref()
                            .is_some_and(|s| s.active_flow_inc_id == 0)
                        {
                            dispatch_post_flow_followups(ctx)?;
                        }
                        return Ok(());
                    } else if ctx.scene.as_deref().is_some_and(|s| {
                        s.has_pending_or_deferred_flow_for_bt_node(
                            BtType::BtTypeQuest,
                            matched_qid,
                            matched_nid,
                        )
                    }) {
                        dispatch_post_flow_followups(ctx)?;
                        return Ok(());
                    }
                    if let Some(scene) = ctx.scene.as_deref_mut() {
                        scene.remove_action_node_next_idx(
                            BtType::BtTypeQuest,
                            matched_qid,
                            matched_nid,
                        );
                    }
                    finish_non_child_node(ctx, matched_qid, &node, true)?;
                    advance_quest_tree(ctx, matched_qid, true)?;
                    finalize_progression(ctx)?;
                    node_progressed = true;
                } else if aq_snap.is_node_active(matched_nid)
                    && let Some(cond) = get_child_condition(&node.data)
                    && json_str(cond.get("Type")) == Some("DoInteract")
                {
                    if !is_async || owner_entity_id != 0 || is_single_flow_do_interact_option(cond) {
                        let cfg_id = resolve_config_id(ctx.scene.as_deref(), owner_entity_id);
                        let mut ready_to_complete = true;
                        if let Some(matched_opt) =
                            match_do_interact(cond, owner_entity_id, cfg_id, 0).cloned()
                        {
                            ready_to_complete = mark_and_check_do_interact_complete(
                                ctx,
                                matched_qid,
                                &node,
                                cond,
                                owner_entity_id,
                                &matched_opt,
                            )?;
                        }
                        if ready_to_complete {
                            complete_child_quest(ctx, matched_qid, &nodes, &node)?;
                        }
                        finalize_progression(ctx)?;
                        node_progressed = true;
                    }
                } else if aq_snap.is_node_active(matched_nid)
                    && get_child_condition(&node.data)
                        .and_then(|c| json_str(c.get("Type")))
                        == Some("PlayFlow")
                {
                    complete_child_quest(ctx, matched_qid, &nodes, &node)?;
                    finalize_progression(ctx)?;
                    node_progressed = true;
                }
            }
        } else if matched_bt_type == BtType::BtTypeLevelPlay
            && let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx)
        {
            let skip_async_multi_interact = is_async
                && owner_entity_id == 0
                && lp_ctx
                    .assets
                    .level_play_nodes
                    .get_owner_nodes(matched_qid)
                    .ok()
                    .and_then(|nodes| find_node_by_id(&nodes, matched_nid).cloned())
                    .is_some_and(|n| {
                        n.node_type == "ChildQuest"
                            && get_child_condition(&n.data).is_some_and(|cond| {
                                json_str(cond.get("Type")) == Some("DoInteract")
                                    && !is_single_flow_do_interact_option(cond)
                            })
                    });
            if !skip_async_multi_interact {
                level_play::on_flow_end_with_meta(
                    &mut lp_ctx,
                    matched_qid,
                    matched_nid,
                    owner_entity_id,
                    flow_list_name,
                    flow_id,
                    state_id,
                )?;
            }
        }
    }
    let finished_node_blocking_flow = !is_async
        && matched_nid != 0
        && matched_bt_type == BtType::BtTypeQuest
        && ctx
            .quest_comp
            .info
            .find_active_quest(matched_qid)
            .is_some_and(|aq| aq.is_node_finished(matched_nid));
    if !node_progressed
        && (had_deferred_quest_post || finished_node_blocking_flow)
        && matched_bt_type == BtType::BtTypeQuest
        && matched_qid != 0
        && ctx.quest_comp.info.has_active_quest(matched_qid)
    {
        advance_quest_tree(ctx, matched_qid, true)?;
        finalize_progression(ctx)?;
    }
    dispatch_post_flow_followups(ctx)?;
    Ok(())
}

pub fn on_flow_end_with_options<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    flow_inc_id: i64,
    option_infos: &BTreeMap<i32, FlowOptionInfoList>,
    is_skip: bool,
) -> io::Result<()> {
    let Some((
        matched_qid,
        matched_nid,
        matched_bt_type,
        matched_inc,
        owner_entity_id,
        prev_flow_name,
        prev_flow_id,
        prev_state_id,
    )) = ctx.scene.as_deref().map(|scene| {
        (
            scene.active_flow_quest_id,
            scene.active_flow_node_id,
            scene.active_flow_bt_type,
            scene.active_flow_inc_id,
            scene.active_flow_owner_entity_id,
            scene.active_flow_list_name.clone(),
            scene.active_flow_id,
            scene.active_flow_state_id,
        )
    }) else {
        return Ok(());
    };

    if matched_inc != 0 && (matched_inc == flow_inc_id || flow_inc_id == 0) {
        let replay = if !prev_flow_name.is_empty() && prev_flow_id > 0 && prev_state_id > 0 {
            let mut executed_ids = ctx
                .scene
                .as_deref()
                .map_or_else(Vec::new, |s| s.executed_flow_action_ids.clone());
            replay_flow_state_on_end(
                ctx,
                &prev_flow_name,
                prev_flow_id,
                prev_state_id,
                matched_bt_type,
                matched_qid,
                matched_nid,
                option_infos,
                is_skip,
                &mut executed_ids,
            )
            .unwrap_or_default()
        } else {
            FlowEndReplayOutcome::default()
        };
        let flow_teleported_before_clear = ctx
            .scene
            .as_deref()
            .is_some_and(|s| s.flow_teleported_player);

        quest_actions::cleanup_unawakened_flow_deferred_entities(ctx);
        if let Some(scene) = ctx.scene.as_deref_mut() {
            scene.clear_active_flow();
            scene.prologue_flow_started = false;
            scene.flow_teleported_player = flow_teleported_before_clear;
        }

        if replay.next_state_id > 0 && !prev_flow_name.is_empty() && prev_flow_id > 0 {
            start_flow_params_bt(
                ctx,
                matched_qid,
                matched_nid,
                matched_bt_type,
                &prev_flow_name,
                prev_flow_id,
                replay.next_state_id,
                false,
                false,
            )?;
            if let Some(scene) = ctx.scene.as_deref_mut() {
                scene.active_flow_owner_entity_id = owner_entity_id;
                let new_inc = scene.active_flow_inc_id;
                scene.rebind_post_flow_actions(matched_inc, new_inc);
            }
            return Ok(());
        }

        super::triggers::restore_plot_main_role(ctx);
        let res = finish_ended_flow_and_advance(
            ctx,
            matched_inc,
            matched_bt_type,
            matched_qid,
            matched_nid,
            owner_entity_id,
            &prev_flow_name,
            prev_flow_id,
            prev_state_id,
            false,
            is_skip,
            &replay,
        );
        if let Some(scene) = ctx.scene.as_deref_mut() {
            scene.flow_teleported_player = false;
        }
        return res;
    }

    if flow_inc_id != 0
        && let Some(mut af) = ctx
            .scene
            .as_deref_mut()
            .and_then(|s| s.take_async_flow(flow_inc_id))
    {
        let replay = if !af.flow_list_name.is_empty() && af.flow_id > 0 && af.state_id > 0 {
            replay_flow_state_on_end(
                ctx,
                &af.flow_list_name,
                af.flow_id,
                af.state_id,
                af.bt_type,
                af.quest_id,
                af.node_id,
                option_infos,
                is_skip,
                &mut af.executed_action_ids,
            )
            .unwrap_or_default()
        } else {
            FlowEndReplayOutcome::default()
        };
        if replay.next_state_id > 0 && !af.flow_list_name.is_empty() && af.flow_id > 0 {
            start_flow_params_bt(
                ctx,
                af.quest_id,
                af.node_id,
                af.bt_type,
                &af.flow_list_name,
                af.flow_id,
                replay.next_state_id,
                false,
                true,
            )?;
            if let Some(scene) = ctx.scene.as_deref_mut()
                && let Some(new_af) = scene.async_flows.iter_mut().rev().find(|entry| {
                    entry.bt_type == af.bt_type
                        && entry.quest_id == af.quest_id
                        && entry.node_id == af.node_id
                        && entry.flow_id == af.flow_id
                        && entry.state_id == replay.next_state_id
                })
            {
                if new_af.owner_entity_id == 0 {
                    new_af.owner_entity_id = af.owner_entity_id;
                }
                let new_inc = new_af.inc_id;
                scene.rebind_post_flow_actions(af.inc_id, new_inc);
            }
            return Ok(());
        }
        quest_actions::cleanup_unawakened_flow_deferred_entities(ctx);
        super::triggers::restore_plot_main_role(ctx);
        return finish_ended_flow_and_advance(
            ctx,
            af.inc_id,
            af.bt_type,
            af.quest_id,
            af.node_id,
            af.owner_entity_id,
            &af.flow_list_name,
            af.flow_id,
            af.state_id,
            true,
            is_skip,
            &replay,
        );
    }

    if matched_inc != 0
        || flow_inc_id != 0
        || (owner_entity_id != 0 && matched_qid == 0)
    {
        return Ok(());
    }

    let tracked = ctx.quest_comp.info.tracked_quest_id;
    if complete_first_active_play_flow(ctx, tracked)? {
        if let Some(scene) = ctx.scene.as_deref_mut() {
            scene.clear_active_flow();
            scene.prologue_flow_started = false;
        }
        super::triggers::restore_plot_main_role(ctx);
        finalize_progression(ctx)?;
        dispatch_post_flow_followups(ctx)?;
        return Ok(());
    }

    let active_snapshot = snapshot_active_quest_ids(ctx);
    for qid in active_snapshot {
        if complete_first_active_play_flow(ctx, qid)? {
            if let Some(scene) = ctx.scene.as_deref_mut() {
                scene.clear_active_flow();
                scene.prologue_flow_started = false;
            }
            super::triggers::restore_plot_main_role(ctx);
            finalize_progression(ctx)?;
            dispatch_post_flow_followups(ctx)?;
            return Ok(());
        }
    }

    Ok(())
}

pub fn on_flow_select_option<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    flow_inc_id: i64,
    talk_id: i32,
    option_index: i32,
) -> io::Result<()> {
    let Some((flow_name, flow_id, state_id, bt_type, owner_id, node_id)) =
        ctx.scene.as_deref_mut().and_then(|scene| {
            if let Some(ae) = scene.find_async_flow(flow_inc_id) {
                Some((
                    ae.flow_list_name.clone(),
                    ae.flow_id,
                    ae.state_id,
                    ae.bt_type,
                    ae.quest_id,
                    ae.node_id,
                ))
            } else if scene.active_flow_inc_id == flow_inc_id
                && !scene.active_flow_list_name.is_empty()
            {
                Some((
                    scene.active_flow_list_name.clone(),
                    scene.active_flow_id,
                    scene.active_flow_state_id,
                    scene.active_flow_bt_type,
                    scene.active_flow_quest_id,
                    scene.active_flow_node_id,
                ))
            } else {
                None
            }
        })
    else {
        return Ok(());
    };

    let Ok(Some(state_val)) = ctx.assets.flow_states.get_flow_state(&flow_name, flow_id, state_id)
    else {
        return Ok(());
    };
    let Some(Value::Array(actions)) = state_val.get("Actions") else {
        return Ok(());
    };
    for act in actions {
        if json_str(act.get("Name")) != Some("ShowTalk") {
            continue;
        }
        let Some(Value::Object(params)) = act.get("Params") else {
            continue;
        };
        let Some(Value::Array(talk_items)) = params.get("TalkItems") else {
            continue;
        };
        for item in talk_items {
            if json_int(item.get("Id")) != Some(talk_id) {
                continue;
            }
            let Some(Value::Array(options)) = item.get("Options") else {
                continue;
            };
            if let Some(opt) = options.get(option_index as usize)
                && let Some(Value::Array(opt_actions)) = opt.get("Actions")
            {
                let mut cbs = super::action_callbacks::<S>();
                cbs.bt_type = bt_type;
                cbs.is_flow_action = true;
                cbs.flow_action_ctx = Some((flow_name.clone(), flow_id, state_id));
                quest_actions::execute_action_list(ctx, &mut cbs, owner_id, node_id, opt_actions)?;
            }
            return Ok(());
        }
    }
    Ok(())
}

pub fn on_give_up_quest<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    owner_id: i32,
    tree_inc_id: i64,
    node_id: i32,
) -> io::Result<()> {
    let (is_lp_inc, inc_owner) = crate::helpers::quest_types::decode_tree_inc_id(tree_inc_id);
    let quest_id = if owner_id > 0 { owner_id } else { inc_owner };
    let bt_type = if is_lp_inc {
        BtType::BtTypeLevelPlay
    } else {
        BtType::BtTypeQuest
    };
    let eff_inc = if tree_inc_id != 0 {
        tree_inc_id
    } else if quest_id > 0 {
        crate::helpers::quest_types::bt_tree_inc_id(bt_type, quest_id)
    } else {
        0
    };
    if let Some(scene) = ctx.scene.as_deref_mut() {
        let _ = scene.remove_bt_timer(quest_id, eff_inc, "");
    }
    let mut flow_ids = super::interrupt_all_flows_for_bt(ctx, bt_type, quest_id);
    if !is_lp_inc
        && quest_id > 0
        && node_id > 0
        && ctx
            .quest_comp
            .info
            .find_active_quest(quest_id)
            .is_some_and(|aq| aq.is_node_active(node_id))
    {
        ctx.sink.push(
            UpdateChildQuestNodeStatusNotify::MSG_ID,
            &UpdateChildQuestNodeStatusNotify {
                TreeOwnerId: quest_id,
                TreeIncId: i64::from(quest_id),
                NodeId: node_id,
                Status: Some(ChildQuestNodeStatus::Fail),
            },
        );
    }
    if !is_lp_inc && quest_id > 0 && ctx.quest_comp.info.has_active_quest(quest_id) {
        let eff_inc_id = if tree_inc_id != 0 {
            tree_inc_id
        } else {
            i64::from(quest_id)
        };
        ctx.sink.push(
            QuestGiveUpNotify::MSG_ID,
            &QuestGiveUpNotify {
                FlowIncIds: flow_ids,
                QuestId: quest_id,
                TreeIncId: eff_inc_id,
            },
        );
        rollback_quest_to_node(ctx, quest_id, node_id, FailReason::GiveUpFail, false)?;
        finalize_progression(ctx)?;
    } else if (is_lp_inc || !ctx.quest_comp.info.has_active_quest(quest_id))
        && quest_id > 0
        && ctx
            .quest_comp
            .info
            .progress
            .entered_level_plays
            .contains(&quest_id)
        && let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx)
    {
        level_play::on_give_up_level_play(&mut lp_ctx, quest_id, node_id)?;
    }
    Ok(())
}

pub fn on_client_bt_rollback<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    owner_id: i32,
    tree_inc_id: i64,
    select: i32,
) -> io::Result<ErrorCode> {
    let (is_lp_inc, inc_owner) = crate::helpers::quest_types::decode_tree_inc_id(tree_inc_id);
    let target_qid = if owner_id > 0 { owner_id } else { inc_owner };
    let bt_type = if is_lp_inc {
        BtType::BtTypeLevelPlay
    } else {
        BtType::BtTypeQuest
    };
    let eff_inc = if tree_inc_id != 0 {
        tree_inc_id
    } else if target_qid > 0 {
        crate::helpers::quest_types::bt_tree_inc_id(bt_type, target_qid)
    } else {
        0
    };
    if let Some(scene) = ctx.scene.as_deref_mut() {
        let _ = scene.remove_bt_timer(target_qid, eff_inc, "");
    }
    let rollback_pos = select != 2;
    if !is_lp_inc && target_qid > 0 && ctx.quest_comp.info.has_active_quest(target_qid) {
        // The client automatically echoes `BtRollbackRequest` right after receiving a
        // server-initiated rollback. Dedupe within 1500ms and return ErrSaveNewNotRollback
        // so the client closes the rollback loading screen instead of hanging or rolling back twice.
        if let Some(scene) = ctx.scene.as_deref()
            && (scene.last_server_rollback_quest_id == target_qid
                || scene.last_server_rollback_dedupe_quest_id == target_qid)
            && scene.last_server_rollback_ms > 0
            && (now_millis() - scene.last_server_rollback_ms) < 1500
        {
            return Ok(ErrorCode::ErrSaveNewNotRollback);
        }
        if select == 1 {
            ctx.sink.push(
                BtRollbackStartNotify::MSG_ID,
                &BtRollbackStartNotify {
                    TreeOwnerId: target_qid,
                    TreeIncId: i64::from(target_qid),
                    IsRollbackSubLevel: false,
                    IsRollbackPos: rollback_pos,
                },
            );
        }
        super::tree::rollback_quest_to_node_with_pos(
            ctx,
            target_qid,
            0,
            FailReason::DefaultFail,
            true,
            rollback_pos,
        )?;
        finalize_progression(ctx)?;
    } else if (is_lp_inc || !ctx.quest_comp.info.has_active_quest(target_qid))
        && target_qid > 0
        && ctx
            .quest_comp
            .info
            .progress
            .entered_level_plays
            .contains(&target_qid)
    {
        if select != 1
            && let Some(scene) = ctx.scene.as_deref()
            && scene.last_lp_rollback.0 == target_qid
            && scene.last_lp_rollback.2 > 0
            && now_millis().saturating_sub(scene.last_lp_rollback.2) < 2_000
        {
            return Ok(ErrorCode::ErrSaveNewNotRollback);
        }
        if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx) {
            level_play::on_bt_rollback_with_select(
                &mut lp_ctx,
                target_qid,
                0,
                FailReason::DefaultFail,
                select,
            )?;
        }
    }
    Ok(ErrorCode::Success)
}

pub fn on_level_sequence_mark_reached<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    entity_config_id: i32,
    mark: &str,
) -> io::Result<()> {
    let progressed = advance_matching_child_nodes(
        ctx,
        &(entity_config_id, mark),
        |c, &(cfg_id, m), qid, _aq, nodes, node, cond, ctype| {
            if ctype != "WaitUntilLevelSequenceReachMark" {
                return Ok(false);
            }
            let eid = json_int(cond.get("EntityId")).unwrap_or(0);
            let want_mark = json_str(cond.get("Mark")).unwrap_or("");
            if (eid == 0 || eid == cfg_id) && (want_mark.is_empty() || want_mark == m) {
                complete_child_quest(c, qid, nodes, node)?;
                return Ok(true);
            }
            Ok(false)
        },
    )?;
    if progressed {
        finalize_progression(ctx)?;
    }
    if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx) {
        level_play::on_level_sequence_mark_reached(&mut lp_ctx, entity_config_id, mark)?;
    }
    Ok(())
}

pub fn on_mail_read<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    mail_id: i32,
) -> io::Result<()> {
    if mail_id <= 0 {
        return Ok(());
    }
    append_unique_int(&mut ctx.quest_comp.info.progress.read_mails, mail_id);
    if complete_matching_child_quests(ctx, "ReadMail", "MailId", mail_id)? {
        finalize_progression(ctx)?;
    } else {
        ctx.save_quest_dirty()?;
    }
    Ok(())
}

pub fn on_phone_message_event<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    phone_msg_id: i32,
    telecom_id: i32,
) -> io::Result<()> {
    if phone_msg_id > 0 {
        append_unique_int(
            &mut ctx.quest_comp.info.progress.read_phone_messages,
            phone_msg_id,
        );
    }
    if telecom_id > 0 {
        append_unique_int(
            &mut ctx.quest_comp.info.progress.received_telecoms,
            telecom_id,
        );
    }

    let mut progressed = false;
    if phone_msg_id > 0
        && complete_matching_child_quests(ctx, "ReadPhoneMessage", "PhoneMessageId", phone_msg_id)?
    {
        progressed = true;
    }
    if telecom_id > 0
        && complete_matching_child_quests(ctx, "ReceiveTelecom", "TelecomId", telecom_id)?
    {
        progressed = true;
    }
    if ctx.quest_comp.info.has_finished_quest(PROLOGUE_QUEST_ID) {
        let eval_ctx = ctx.make_eval_context();
        let short_msgs = ctx.assets.short_messages();
        let phone_qids: Vec<i32> = ctx
            .assets
            .tables
            .quest_data
            .items
            .iter()
            .filter_map(|q| {
                let d = &q.Data;
                if !is_eligible_quest(ctx, d, false) || d.DistributeType != "PhoneMessage" {
                    return None;
                }
                let linked_sms: Vec<i32> = short_msgs
                    .iter()
                    .filter(|sm| sm.Id > 0 && (sm.QuestId == d.Id || sm.ListenQuestId == d.Id))
                    .map(|sm| sm.Id)
                    .collect();
                if !linked_sms.is_empty() {
                    let triggered = linked_sms.iter().any(|&sm_id| {
                        sm_id == phone_msg_id
                            || ctx
                                .quest_comp
                                .info
                                .progress
                                .read_phone_messages
                                .contains(&sm_id)
                            || ctx.progress_comp.as_deref().is_some_and(|pc| {
                                pc.info.has_claim(&format!("sm:unlock:{sm_id}"))
                                    || pc.info.has_claim(&format!("sm:read:{sm_id}"))
                                    || pc.info.has_claim(&format!("sm:fin:{sm_id}"))
                            })
                    });
                    if !triggered {
                        return None;
                    }
                }
                condition::eval_quest_provide_conditions(&eval_ctx, d.ProvideType.as_ref())
                    .then_some(d.Id)
            })
            .collect();
        for qid in phone_qids {
            if activate_quest(ctx, qid, true)? {
                progressed = true;
            }
        }
    }
    if recheck_pending_conditions(ctx)? {
        progressed = true;
    }
    if progressed {
        finalize_progression(ctx)?;
    } else {
        ctx.save_quest_dirty()?;
    }
    if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx) {
        level_play::on_condition_state_changed(&mut lp_ctx)?;
    }
    Ok(())
}

pub fn on_phone_message_read<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    msg_id: i32,
) -> io::Result<()> {
    on_phone_message_event(ctx, msg_id, 0)
}

pub fn on_telecom_received<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    telecom_id: i32,
) -> io::Result<()> {
    on_phone_message_event(ctx, 0, telecom_id)
}

pub fn on_npc_mail_sent<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    _mail_id: i32,
) -> io::Result<()> {
    if refresh_available_quests(ctx, true)? {
        finalize_progression(ctx)?;
    }
    Ok(())
}

pub fn on_time_changed<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    hour: i32,
    minute: i32,
) -> io::Result<()> {
    let Some(_guard) = TimeChangeGuard::try_enter() else {
        return Ok(());
    };
    ctx.quest_comp.info.env.time_lock_hour = hour;
    ctx.quest_comp.info.env.time_lock_minute = minute;
    crate::helpers::world_controllers::tick_time_schedules(ctx, hour, minute)?;

    let cur_day = ctx
        .scene
        .as_deref()
        .map_or(1, |s| s.instance.map_time.day);
    let mut progressed = advance_matching_child_nodes(
        ctx,
        &(hour, minute, cur_day),
        |c, &(h, m, day), qid, _aq, nodes, node, cond, ctype| {
            if ctype == "ScheduleTime" && is_schedule_time_window_match(cond, h, m, day) {
                complete_child_quest(c, qid, nodes, node)?;
                return Ok(true);
            }
            Ok(false)
        },
    )?;
    if recheck_pending_conditions(ctx)? {
        progressed = true;
    }
    if progressed {
        finalize_progression(ctx)?;
    } else {
        ctx.save_quest_dirty()?;
    }
    if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx) {
        level_play::on_condition_state_changed(&mut lp_ctx)?;
    }
    Ok(())
}

pub fn on_weather_changed<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    _weather_id: i32,
) -> io::Result<()> {
    let mut progressed =
        advance_matching_child_nodes(ctx, &(), |c, _, qid, _aq, nodes, node, _cond, ctype| {
            if ctype != "UseWeatherSwitch" {
                return Ok(false);
            }
            complete_child_quest(c, qid, nodes, node)?;
            Ok(true)
        })?;
    if recheck_pending_conditions(ctx)? {
        progressed = true;
    }
    if check_active_quest_failed_monitors(ctx, None)? {
        progressed = true;
    }
    if progressed {
        finalize_progression(ctx)?;
    }
    Ok(())
}

pub fn on_bvb_finish<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    bvb_id: i32,
) -> io::Result<()> {
    if bvb_id > 0 {
        append_unique_int(&mut ctx.quest_comp.info.progress.completed_bvb, bvb_id);
    }
    if complete_matching_child_quests(ctx, "FinishBvbChallenge", "BvbChallengeId", bvb_id)? {
        finalize_progression(ctx)?;
    } else {
        ctx.save_quest_dirty()?;
    }
    Ok(())
}

pub fn on_bt_set_timer_info<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    owner_id: i32,
    inc_id: i64,
    node_id: i32,
    timer_type: &str,
    second: i32,
    set_type: TimerSetType,
) -> io::Result<()> {
    let Some(scene) = ctx.scene.as_deref_mut() else {
        return Ok(());
    };
    let now_ms = now_millis();
    let (is_lp, inc_owner) = crate::helpers::quest_types::decode_tree_inc_id(inc_id);
    let eff_owner = if owner_id > 0 { owner_id } else { inc_owner };
    let eff_inc = if inc_id != 0 {
        inc_id
    } else if eff_owner > 0 {
        crate::helpers::quest_types::bt_tree_inc_id(
            if is_lp {
                BtType::BtTypeLevelPlay
            } else {
                BtType::BtTypeQuest
            },
            eff_owner,
        )
    } else {
        0
    };
    let has_bt = scene.bt_timers.iter().any(|t| {
        t.owner_id == eff_owner
            && t.inc_id == eff_inc
            && (timer_type.is_empty() || t.timer_type == timer_type)
    });
    if !has_bt && eff_owner > 0 && node_id > 0 {
        let existing_due = if is_lp {
            scene.lp_timers.get_due_ms(eff_owner, node_id).or_else(|| {
                super::tree::find_fail_timer_due_ms(
                    &scene.lp_fail_timers,
                    eff_owner,
                    node_id,
                    timer_type,
                )
            })
        } else {
            scene.quest_timers.get_due_ms(eff_owner, node_id).or_else(|| {
                super::tree::find_fail_timer_due_ms(
                    &scene.fail_timers,
                    eff_owner,
                    node_id,
                    timer_type,
                )
            })
        };
        if let Some(due_ms) = existing_due {
            scene.upsert_bt_timer(eff_owner, eff_inc, node_id, timer_type, due_ms);
        }
    }
    let bt = scene.adjust_bt_timer(
        eff_owner,
        eff_inc,
        node_id,
        timer_type,
        now_ms,
        second,
        set_type,
    );
    if bt.node_id > 0 {
        let delta_ms = bt.end_time_ms.saturating_sub(now_ms);
        let _ = delta_ms;
        let target_due_ms = if bt.paused && bt.pause_time_ms > 0 {
            bt.end_time_ms
                .saturating_add(now_ms.saturating_sub(bt.pause_time_ms).max(0))
        } else {
            bt.end_time_ms
        };
        if is_lp {
            if let Some(prev) = scene.lp_timers.get_due_ms(eff_owner, bt.node_id) {
                let _ = scene
                    .lp_timers
                    .shift_due_ms_for(eff_owner, bt.node_id, target_due_ms.saturating_sub(prev));
            }
            if let Some(prev) = super::tree::find_fail_timer_due_ms(
                &scene.lp_fail_timers,
                eff_owner,
                bt.node_id,
                timer_type,
            ) {
                let _ = super::tree::shift_fail_timer_due_ms(
                    &mut scene.lp_fail_timers,
                    eff_owner,
                    bt.node_id,
                    timer_type,
                    target_due_ms.saturating_sub(prev),
                );
            }
        } else {
            if let Some(prev) = scene.quest_timers.get_due_ms(eff_owner, bt.node_id) {
                let _ = scene
                    .quest_timers
                    .shift_due_ms_for(eff_owner, bt.node_id, target_due_ms.saturating_sub(prev));
            }
            if let Some(prev) = super::tree::find_fail_timer_due_ms(
                &scene.fail_timers,
                eff_owner,
                bt.node_id,
                timer_type,
            ) {
                let _ = super::tree::shift_fail_timer_due_ms(
                    &mut scene.fail_timers,
                    eff_owner,
                    bt.node_id,
                    timer_type,
                    target_due_ms.saturating_sub(prev),
                );
            }
        }
    }
    let flow_end = scene.wall_to_flow_timestamp(bt.end_time_ms, now_ms);
    let flow_pause = if bt.pause_time_ms > 0 {
        scene.wall_to_flow_timestamp(bt.pause_time_ms, now_ms)
    } else {
        0
    };
    ctx.sink.push(
        UpdateTimerInfoNotify::MSG_ID,
        &UpdateTimerInfoNotify {
            TreeOwnerId: owner_id,
            TreeIncId: inc_id,
            TimerInfo: Some(TimerInfoPb {
                TimerType: bt.timer_type.into_bytes(),
                NodeId: bt.node_id,
                EndTime: flow_end,
                PauseTime: flow_pause,
            }),
        },
    );
    Ok(())
}

pub fn on_bt_timer_end<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    owner_id: i32,
    inc_id: i64,
    timer_type: &str,
) -> io::Result<()> {
    let (is_lp_inc, inc_owner) = crate::helpers::quest_types::decode_tree_inc_id(inc_id);
    let eff_owner = if owner_id > 0 { owner_id } else { inc_owner };
    let eff_inc = if inc_id != 0 {
        inc_id
    } else if eff_owner > 0 {
        crate::helpers::quest_types::bt_tree_inc_id(
            if is_lp_inc {
                BtType::BtTypeLevelPlay
            } else {
                BtType::BtTypeQuest
            },
            eff_owner,
        )
    } else {
        0
    };
    let matched_bt_node_id = ctx
        .scene
        .as_deref_mut()
        .and_then(|scene| {
            let nid = scene.find_bt_timer_node_id(eff_owner, eff_inc, timer_type);
            scene.remove_bt_timer(eff_owner, eff_inc, timer_type);
            nid
        });
    if eff_owner > 0 {
        if !is_lp_inc && let Some(aq) = ctx.quest_comp.info.find_active_quest(eff_owner).cloned() {
            let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(eff_owner) else {
                return Ok(());
            };
            let matched_fail_id_in_bt = matched_bt_node_id.filter(|&nid| {
                find_node_by_id(&nodes, nid).is_some_and(|n| n.node_type == "QuestFailed")
            });
            let mut matched_timer_node: Option<sonoro_gamesv_data::lazy_node_store::NodeEntry> =
                None;
            if matched_fail_id_in_bt.is_none() {
                for nid in aq.active_nodes.iter().copied() {
                    let Some(node) = find_node_by_id(&nodes, nid).cloned() else {
                        continue;
                    };
                    if node.node_type != "ChildQuest" {
                        continue;
                    }
                    let Some(cond) = get_child_condition(&node.data) else {
                        continue;
                    };
                    let ctype = json_str(cond.get("Type")).unwrap_or("");
                    if ctype != "Timer" && ctype != "WaitTime" {
                        continue;
                    }
                    if matched_bt_node_id == Some(node.id) {
                        matched_timer_node = Some(node);
                        break;
                    }
                    if matched_bt_node_id.is_none_or(|id| id == node.id)
                        && (timer_type.is_empty() || child_quest_timer_type(cond) == timer_type)
                        && matched_timer_node.is_none()
                    {
                        matched_timer_node = Some(node);
                        if !timer_type.is_empty() {
                            break;
                        }
                    }
                }
            }
            if let Some(node) = matched_timer_node {
                if let Some(scene) = ctx.scene.as_deref_mut() {
                    scene.quest_timers.cancel(eff_owner, node.id);
                }
                complete_child_quest(ctx, eff_owner, &nodes, &node)?;
                finalize_progression(ctx)?;
                return Ok(());
            }

            let monitor_nodes = active_monitor_nodes_for_quest(ctx, eff_owner, &aq);
            let mut matched_fail_node: Option<sonoro_gamesv_data::lazy_node_store::NodeEntry> =
                None;
            for node in nodes.iter() {
                if node.node_type != "QuestFailed" || aq.is_node_finished(node.id) {
                    continue;
                }
                if node
                    .data
                    .get("FailedCondition")
                    .and_then(|fc| fc.get("Timer"))
                    .is_none()
                {
                    continue;
                }
                let has_fail_timer = ctx
                    .scene
                    .as_deref()
                    .is_some_and(|s| s.fail_timers.contains(eff_owner, node.id));
                let monitor_active =
                    is_subtree_active_for_monitor(&nodes, &monitor_nodes, node.parent_id);
                if !has_fail_timer && !monitor_active && matched_bt_node_id != Some(node.id) {
                    continue;
                }
                if matched_bt_node_id == Some(node.id)
                    || (matched_bt_node_id.is_none_or(|id| id == node.id)
                        && (timer_type.is_empty()
                            || quest_failed_timer_type(&node.data) == timer_type))
                {
                    matched_fail_node = Some(node.clone());
                    break;
                }
            }
            if let Some(fnode) = matched_fail_node {
                if let Some(scene) = ctx.scene.as_deref_mut() {
                    scene.fail_timers.cancel(eff_owner, fnode.id);
                }
                rollback_quest_to_node(ctx, eff_owner, fnode.id, FailReason::TimeoutFail, false)?;
                finalize_progression(ctx)?;
            }
        } else if (is_lp_inc || !ctx.quest_comp.info.has_active_quest(eff_owner))
            && ctx
                .quest_comp
                .info
                .progress
                .entered_level_plays
                .contains(&eff_owner)
            && let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx)
        {
            let _ = level_play::on_bt_timer_end_with_type(&mut lp_ctx, eff_owner, timer_type)?;
        }
    }
    Ok(())
}

pub fn on_condition_state_changed<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<()> {
    let mut cond_prog = recheck_pending_conditions(ctx)?;
    let quest_added = refresh_available_quests(ctx, true)?;
    if check_active_quest_failed_monitors(ctx, None)? {
        cond_prog = true;
    }
    if super::tree::REFRESH_LOOP_DEPTH.with(|d| d.get()) == 0
        && super::tree::step_pending_control_nodes(ctx)?
    {
        cond_prog = true;
    }
    if cond_prog || quest_added {
        finalize_progression(ctx)?;
    }
    reevaluate_in_range_triggers(ctx)?;
    let _ = reevaluate_condition_listeners(ctx)?;
    if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx) {
        level_play::on_condition_state_changed(&mut lp_ctx)?;
    }
    crate::helpers::level_ai::evaluate_spawned_level_ai_entities(ctx)?;
    Ok(())
}

/// Lightweight condition refresh for high-frequency combat buff/tag changes: avoids scanning all
/// unaccepted quest accept-trees and range triggers when no active buff/tag progress changed.
pub fn on_buff_or_tag_condition_changed<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<()> {
    let mut cond_prog = recheck_pending_conditions(ctx)?;
    if check_active_quest_failed_monitors(ctx, None)? {
        cond_prog = true;
    }
    if super::tree::REFRESH_LOOP_DEPTH.with(|d| d.get()) == 0
        && super::tree::step_pending_control_nodes(ctx)?
    {
        cond_prog = true;
    }
    if cond_prog {
        let _ = refresh_available_quests(ctx, true)?;
        finalize_progression(ctx)?;
    }
    let _ = reevaluate_condition_listeners(ctx)?;
    if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx) {
        level_play::on_condition_state_changed(&mut lp_ctx)?;
    }
    crate::helpers::level_ai::evaluate_spawned_level_ai_entities(ctx)?;
    Ok(())
}

fn json_cond_mentions_motion(val: &Value) -> bool {
    match val {
        Value::Object(obj) => {
            if matches!(
                json_str(obj.get("Type")),
                Some(
                    "PlayerMotionStateCondition"
                        | "ComparePlayerMotionState"
                        | "ComparePlayerMotionState2"
                        | "PlayerMovementModeCondition"
                )
            ) || obj.contains_key("PlayerMotionStateCondition")
                || obj.contains_key("PlayerMovementModeCondition")
            {
                return true;
            }
            obj.values().any(json_cond_mentions_motion)
        }
        Value::Array(arr) => arr.iter().any(json_cond_mentions_motion),
        _ => false,
    }
}

pub fn has_active_motion_listener(
    assets: &sonoro_gamesv_data::Assets,
    quest_info: &sonoro_gamesv_fs::quest_info::QuestInfo,
    progress_info: Option<&sonoro_gamesv_fs::progress_info::ProgressInfo>,
) -> bool {
    has_active_condition_predicate(assets, quest_info, progress_info, json_cond_mentions_motion)
}

fn has_active_condition_predicate(
    assets: &sonoro_gamesv_data::Assets,
    quest_info: &sonoro_gamesv_fs::quest_info::QuestInfo,
    progress_info: Option<&sonoro_gamesv_fs::progress_info::ProgressInfo>,
    pred: fn(&Value) -> bool,
) -> bool {
    for aq in &quest_info.active_quests {
        let Ok(nodes) = assets.quest_nodes.get_owner_nodes(aq.quest_id) else {
            continue;
        };
        for &nid in &aq.active_nodes {
            if let Some(node) = find_node_by_id(&nodes, nid)
                && (node.data.get("Condition").is_some_and(pred)
                    || node.data.get("FailedCondition").is_some_and(pred))
            {
                return true;
            }
        }
    }
    if let Some(pi) = progress_info {
        for &lp_id in &quest_info.progress.entered_level_plays {
            if quest_info.completed_level_plays.contains(&lp_id) {
                continue;
            }
            let Ok(nodes) = assets.level_play_nodes.get_owner_nodes(lp_id) else {
                continue;
            };
            for node in nodes.iter() {
                if pi.get_key_int(&format!("lp_act:{lp_id}:{}", node.id)) == 0 {
                    continue;
                }
                if node.data.get("Condition").is_some_and(pred)
                    || node.data.get("FailedCondition").is_some_and(pred)
                {
                    return true;
                }
            }
        }
    }
    false
}

fn json_cond_mentions_buff_or_tag(val: &Value) -> bool {
    match val {
        Value::Object(obj) => {
            if matches!(
                json_str(obj.get("Type")),
                Some(
                    "CheckEntityHasBuff"
                        | "HasBuff"
                        | "CheckEntityBuffStack"
                        | "CheckGameplayTag"
                        | "SelfTagCheck"
                        | "TargetTagCheck"
                        | "CheckCreatureTag"
                        | "CheckTargetBattleAttribute"
                        | "WaitBattleCondition"
                        | "CheckEntityHasSceneItemAttributeTag"
                        | "CheckReviveByBuff"
                        | "KillWithBossRushBuff"
                        | "TrapDefenseGainWaveBuff"
                )
            ) {
                return true;
            }
            obj.values().any(json_cond_mentions_buff_or_tag)
        }
        Value::Array(arr) => arr.iter().any(json_cond_mentions_buff_or_tag),
        _ => false,
    }
}

/// Returns `true` when any currently active quest or level-play node inspects buffs or tags.
pub fn has_active_buff_or_tag_listener(
    assets: &sonoro_gamesv_data::Assets,
    quest_info: &sonoro_gamesv_fs::quest_info::QuestInfo,
    progress_info: Option<&sonoro_gamesv_fs::progress_info::ProgressInfo>,
) -> bool {
    has_active_condition_predicate(
        assets,
        quest_info,
        progress_info,
        json_cond_mentions_buff_or_tag,
    )
}

fn json_cond_mentions_entity_state_or_tag(val: &Value) -> bool {
    if json_cond_mentions_buff_or_tag(val) {
        return true;
    }
    match val {
        Value::Object(obj) => {
            let ctype = json_str(obj.get("Type"));
            if matches!(
                ctype,
                Some(
                    "CheckEntityState"
                        | "CompareEntityState"
                        | "CompareEntitySelfState"
                        | "DetectCombatState"
                        | "DetectCombatState2"
                        | "WaitCondition"
                )
            ) || (ctype == Some("ListenToEvent")
                && obj
                    .get("EventType")
                    .and_then(Value::as_object)
                    .and_then(|et| json_str(et.get("Type")))
                    == Some("EntityStateChange"))
            {
                return true;
            }
            obj.values().any(json_cond_mentions_entity_state_or_tag)
        }
        Value::Array(arr) => arr.iter().any(json_cond_mentions_entity_state_or_tag),
        _ => false,
    }
}

fn has_scene_tag_condition_listener(
    assets: &sonoro_gamesv_data::Assets,
    scene: Option<&crate::scene::Scene>,
) -> bool {
    let Some(sc) = scene else {
        return false;
    };
    if !assets.indexes.has_condition_listener_index {
        return !sc.entities.is_empty();
    }
    let map_id = assets.resolve_map_config_id(sc.instance_id);
    sc.entities.iter().any(|s| {
        s.config.config_id > 0
            && assets.indexes.condition_listener_tag_entities.contains(&MapEntityKey {
                map_id,
                entity_id: i64::from(s.config.config_id),
            })
    })
}

/// Returns `true` when an entity gameplay-tag change (`state_name == ""`) could affect any
/// active quest, active/candidate level play, entity/target-gear group, or tag listener.
pub fn has_active_tag_change_listener(
    assets: &sonoro_gamesv_data::Assets,
    scene: Option<&crate::scene::Scene>,
    quest_info: &sonoro_gamesv_fs::quest_info::QuestInfo,
    progress_info: Option<&sonoro_gamesv_fs::progress_info::ProgressInfo>,
    entity_config_id: i32,
) -> bool {
    if has_active_condition_predicate(
        assets,
        quest_info,
        progress_info,
        json_cond_mentions_entity_state_or_tag,
    ) {
        return true;
    }
    if has_scene_tag_condition_listener(assets, scene) {
        return true;
    }
    if entity_config_id > 0 {
        let map_id = scene.map_or(8, |s| assets.resolve_map_config_id(s.instance_id));
        let key = MapEntityKey {
            map_id,
            entity_id: i64::from(entity_config_id),
        };
        if assets.indexes.entity_groups_by_member.contains_key(&key)
            || assets.indexes.target_gear_groups_by_member.contains_key(&key)
        {
            return true;
        }
        for &lp_idx in assets
            .indexes
            .level_play_indices_for_entity(entity_config_id)
            .iter()
            .chain(
                assets
                    .indexes
                    .level_play_indices_for_ref_entity(entity_config_id)
                    .iter(),
            )
        {
            if let Some(lp) = assets.tables.level_play_data.items.get(lp_idx as usize)
                && lp.LevelPlayId > 0
                && !quest_info.completed_level_plays.contains(&lp.LevelPlayId)
                && !quest_info
                    .progress
                    .entered_level_plays
                    .contains(&lp.LevelPlayId)
            {
                return true;
            }
        }
    }
    false
}

fn advance_active_quest_nodes_at_pos<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    pos: [f32; 3],
    include_cond_groups: bool,
) -> io::Result<bool> {
    let mut progressed = false;
    let active_snapshot = snapshot_active_quest_ids(ctx);
    for qid in active_snapshot {
        let active_nids: Vec<i32> = match ctx.quest_comp.info.find_active_quest(qid) {
            Some(aq) if !aq.active_nodes.is_empty() => aq.active_nodes.clone(),
            _ => continue,
        };
        let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(qid) else {
            continue;
        };
        for nid in active_nids {
            let Some(node_ref) = find_node_by_id(&nodes, nid) else {
                continue;
            };
            let Some(cond_ref) = get_child_condition(&node_ref.data) else {
                continue;
            };
            let ctype = json_str(cond_ref.get("Type")).unwrap_or("");
            if ctype != "ReachArea"
                && (!include_cond_groups
                    || !matches!(ctype, "CheckConditionGroup" | "CheckClientConditionGroup"))
            {
                continue;
            }
            let node = node_ref.clone();
            let Some(cond) = get_child_condition(&node.data) else {
                continue;
            };
            if ctype == "ReachArea" && matches_reach_area(ctx, qid, &node.data, cond, pos) {
                complete_child_quest(ctx, qid, &nodes, &node)?;
                progressed = true;
            } else if include_cond_groups
                && matches!(ctype, "CheckConditionGroup" | "CheckClientConditionGroup")
                && super::triggers::should_auto_complete_child_quest(ctx, qid, &node)
            {
                complete_child_quest(ctx, qid, &nodes, &node)?;
                progressed = true;
            }
        }
    }
    Ok(progressed)
}

/// Evaluates active quest `ReachArea` nodes once the client finishes a same-map `TeleportNotify`.
pub fn on_teleport_finish<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    pos: [f32; 3],
) -> io::Result<()> {
    if ctx
        .scene
        .as_deref()
        .is_some_and(|s| s.is_scene_loading_or_transitioning())
    {
        return Ok(());
    }
    if advance_active_quest_nodes_at_pos(ctx, pos, false)? {
        finalize_progression(ctx)?;
    }
    Ok(())
}

/// Completes active quest `ReachArea` child nodes whose `RangeEntities`/`RangeEntityId`
/// includes `range_cfg_id` when the client reports `PlayerAccessRangeRequest(RangeEnter)`.
pub fn on_player_enter_range<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    range_cfg_id: i32,
) -> io::Result<()> {
    if range_cfg_id <= 0
        || ctx
            .scene
            .as_deref()
            .is_some_and(|s| s.is_scene_loading_or_transitioning())
    {
        return Ok(());
    }
    let player_pos = ctx
        .scene
        .as_deref()
        .and_then(|s| {
            s.entity(s.current_role_entity_id())
                .and_then(|e| e.position.map(|p| p.location))
                .or_else(|| s.instance.players.first().map(|p| p.location))
        })
        .unwrap_or([0.0; 3]);

    let mut progressed = false;
    for qid in snapshot_active_quest_ids(ctx) {
        let Some(aq) = ctx.quest_comp.info.find_active_quest(qid).cloned() else {
            continue;
        };
        let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(qid) else {
            continue;
        };
        for &nid in &aq.active_nodes {
            let Some(node) = find_node_by_id(&nodes, nid).cloned() else {
                continue;
            };
            let Some(cond) = get_child_condition(&node.data) else {
                continue;
            };
            if json_str(cond.get("Type")) != Some("ReachArea") {
                continue;
            }
            let targets_cfg = json_int(cond.get("RangeEntityId")) == Some(range_cfg_id)
                || cond
                    .get("RangeEntities")
                    .and_then(Value::as_array)
                    .is_some_and(|arr| {
                        arr.iter()
                            .any(|v| json_int(Some(v)) == Some(range_cfg_id))
                    });
            if targets_cfg && matches_reach_area(ctx, qid, &node.data, cond, player_pos) {
                complete_child_quest(ctx, qid, &nodes, &node)?;
                progressed = true;
            }
        }
    }
    if progressed {
        finalize_progression(ctx)?;
    }
    Ok(())
}

pub fn on_player_transfer_or_leave_inst<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    is_leave_dungeon: bool,
) -> io::Result<()> {
    let aq_snapshot = ctx.quest_comp.info.active_quests.clone();
    if is_leave_dungeon && let Some(inst_id) = ctx.scene.as_deref().map(|s| s.instance_id) {
        crate::helpers::alert::auto_disable_for_dungeon(ctx, inst_id)?;
    }
    if let Some(scene) = ctx.scene.as_deref_mut() {
        crate::helpers::roll_block::cleanup_all_sessions(scene, ctx.sink);
    }
    let mut changed = false;
    for aq in aq_snapshot {
        let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(aq.quest_id) else {
            continue;
        };
        let monitor_nodes = super::tree::active_monitor_nodes_for_quest(ctx, aq.quest_id, &aq);
        for node in nodes.iter() {
            if node.node_type != "QuestFailed" {
                continue;
            }
            if aq.is_node_finished(node.id) {
                continue;
            }
            if !is_subtree_active_for_monitor(&nodes, &monitor_nodes, node.parent_id) {
                continue;
            }
            let Some(Value::Object(fc)) = node.data.get("FailedCondition") else {
                continue;
            };
            let is_transfer_fail = json_bool(fc.get("IsTransferFailure")).unwrap_or(false);
            let is_leave_fail = json_bool(fc.get("IsLeaveDungeonFailure")).unwrap_or(false);
            if is_leave_dungeon && is_leave_fail {
                rollback_quest_to_node(ctx, aq.quest_id, node.id, FailReason::LeaveInstFail, false)?;
                changed = true;
                break;
            }
            if is_transfer_fail {
                rollback_quest_to_node(ctx, aq.quest_id, node.id, FailReason::TransferFail, false)?;
                changed = true;
                break;
            }
        }
    }

    if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx) {
        let entered_snap = lp_ctx.quest_comp.info.progress.entered_level_plays.clone();
        for lpid in entered_snap {
            if lp_ctx.quest_comp.info.completed_level_plays.contains(&lpid) {
                continue;
            }
            let Ok(nodes) = lp_ctx.assets.level_play_nodes.get_owner_nodes(lpid) else {
                continue;
            };
            for node in nodes.iter() {
                if node.node_type != "QuestFailed" {
                    continue;
                }
                if !level_play::is_lp_node_active_pub(lp_ctx.progress_comp.as_deref(), lpid, node.id)
                    && !level_play::is_lp_subtree_active(
                        lp_ctx.progress_comp.as_deref(),
                        lpid,
                        &nodes,
                        node.parent_id,
                    )
                {
                    continue;
                }
                let Some(Value::Object(fc)) = node.data.get("FailedCondition") else {
                    continue;
                };
                let is_transfer_fail = json_bool(fc.get("IsTransferFailure")).unwrap_or(false);
                let is_leave_fail = json_bool(fc.get("IsLeaveDungeonFailure")).unwrap_or(false);
                if ((is_leave_dungeon && is_leave_fail) || is_transfer_fail)
                    && level_play::on_transfer_fail_disable(&mut lp_ctx, lpid, node.id)?
                {
                    changed = true;
                    break;
                }
            }
        }
    }

    if changed {
        finalize_progression(ctx)?;
    }
    Ok(())
}

pub fn on_difficulty_changed<S: PushSink + ?Sized>(ctx: &mut QuestContext<'_, S>) -> io::Result<()> {
    let aq_snapshot = ctx.quest_comp.info.active_quests.clone();
    let mut changed = false;
    for aq in aq_snapshot {
        let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(aq.quest_id) else {
            continue;
        };
        let monitor_nodes = super::tree::active_monitor_nodes_for_quest(ctx, aq.quest_id, &aq);
        for node in nodes.iter() {
            if node.node_type != "QuestFailed" {
                continue;
            }
            if aq.is_node_finished(node.id) {
                continue;
            }
            if !is_subtree_active_for_monitor(&nodes, &monitor_nodes, node.parent_id) {
                continue;
            }
            if let Some(Value::Object(fc)) = node.data.get("FailedCondition")
                && json_bool(fc.get("SwitchGameDifficulty")).unwrap_or(false)
            {
                rollback_quest_to_node(ctx, aq.quest_id, node.id, FailReason::DefaultFail, false)?;
                changed = true;
                break;
            }
        }
    }

    if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx) {
        let entered_snap = lp_ctx.quest_comp.info.progress.entered_level_plays.clone();
        for lpid in entered_snap {
            if lp_ctx.quest_comp.info.completed_level_plays.contains(&lpid) {
                continue;
            }
            let Ok(nodes) = lp_ctx.assets.level_play_nodes.get_owner_nodes(lpid) else {
                continue;
            };
            for node in nodes.iter() {
                if node.node_type != "QuestFailed" {
                    continue;
                }
                if !level_play::is_lp_node_active_pub(lp_ctx.progress_comp.as_deref(), lpid, node.id)
                    && !level_play::is_lp_subtree_active(
                        lp_ctx.progress_comp.as_deref(),
                        lpid,
                        &nodes,
                        node.parent_id,
                    )
                {
                    continue;
                }
                if let Some(Value::Object(fc)) = node.data.get("FailedCondition")
                    && json_bool(fc.get("SwitchGameDifficulty")).unwrap_or(false)
                {
                    if level_play::on_fail_node_triggered(
                        &mut lp_ctx,
                        lpid,
                        node.id,
                        FailReason::DefaultFail,
                    )? {
                        changed = true;
                    }
                    break;
                }
            }
        }
    }

    if changed {
        finalize_progression(ctx)?;
    }
    Ok(())
}

pub fn on_sneak_failed<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    owner_id: i32,
    tree_inc_id: i64,
) -> io::Result<()> {
    let (is_lp_inc, inc_owner) = crate::helpers::quest_types::decode_tree_inc_id(tree_inc_id);
    let target_qid = if owner_id > 0 { owner_id } else { inc_owner };
    let mut changed = false;
    if !is_lp_inc && target_qid > 0 && ctx.quest_comp.info.has_active_quest(target_qid) {
        rollback_quest_to_node(ctx, target_qid, 0, FailReason::SneakTimeoutFail, false)?;
        changed = true;
    } else if !is_lp_inc {
        let aq_snapshot = ctx.quest_comp.info.active_quests.clone();
        for aq in aq_snapshot {
            let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(aq.quest_id) else {
                continue;
            };
            let monitor_nodes = super::tree::active_monitor_nodes_for_quest(ctx, aq.quest_id, &aq);
            for node in nodes.iter() {
                if node.node_type != "QuestFailed" {
                    continue;
                }
                if aq.is_node_finished(node.id) {
                    continue;
                }
                if !is_subtree_active_for_monitor(&nodes, &monitor_nodes, node.parent_id) {
                    continue;
                }
                if let Some(Value::Object(fc)) = node.data.get("FailedCondition")
                    && fc.get("SneakPlayCondition").is_some()
                {
                    rollback_quest_to_node(
                        ctx,
                        aq.quest_id,
                        node.id,
                        FailReason::SneakTimeoutFail,
                        false,
                    )?;
                    changed = true;
                    break;
                }
            }
        }
    }

    if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx) {
        let entered_snap = lp_ctx.quest_comp.info.progress.entered_level_plays.clone();
        for lpid in entered_snap {
            if lp_ctx.quest_comp.info.completed_level_plays.contains(&lpid) {
                continue;
            }
            let Ok(nodes) = lp_ctx.assets.level_play_nodes.get_owner_nodes(lpid) else {
                continue;
            };
            for node in nodes.iter() {
                if node.node_type != "QuestFailed" {
                    continue;
                }
                if !level_play::is_lp_node_active_pub(lp_ctx.progress_comp.as_deref(), lpid, node.id)
                    && !level_play::is_lp_subtree_active(
                        lp_ctx.progress_comp.as_deref(),
                        lpid,
                        &nodes,
                        node.parent_id,
                    )
                {
                    continue;
                }
                if let Some(Value::Object(fc)) = node.data.get("FailedCondition")
                    && fc.get("SneakPlayCondition").is_some()
                {
                    if level_play::on_fail_node_triggered(
                        &mut lp_ctx,
                        lpid,
                        node.id,
                        FailReason::SneakTimeoutFail,
                    )? {
                        changed = true;
                    }
                    break;
                }
            }
        }
    }

    if changed {
        finalize_progression(ctx)?;
    }
    Ok(())
}

pub fn on_progression_unlock_changed<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<()> {
    on_condition_state_changed(ctx)?;
    quest_actions::push_func_open(ctx);
    crate::handlers::misc::push_level_play_and_map_mark_sync(ctx);
    let show_list = build_pre_show_quest_list(ctx);
    ctx.sink.push(
        sonoro_proto::pb::QuestShowListNotify::MSG_ID,
        &sonoro_proto::pb::QuestShowListNotify { QuestId: show_list },
    );
    push_ready_quest_list(ctx);
    Ok(())
}

pub fn on_portal_passed<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    portal_config_id: i32,
) -> io::Result<()> {
    if portal_config_id <= 0 {
        return Ok(());
    }
    let Some(scene) = ctx.scene.as_deref_mut() else {
        return Ok(());
    };
    scene.last_passed_portal_id = portal_config_id;
    let res = on_condition_state_changed(ctx);
    if let Some(scene) = ctx.scene.as_deref_mut() {
        scene.last_passed_portal_id = 0;
    }
    res
}

pub fn on_random_interact<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    entity_id: i64,
    option_index: i32,
) -> io::Result<bool> {
    let (config_id, instance_id) = {
        let Some(scene) = ctx.scene.as_deref() else {
            return Ok(false);
        };
        let Some(&entity_index) = scene.net_id_map.get(&entity_id) else {
            return Ok(false);
        };
        let storage = &scene.entities[entity_index];
        let config_id = storage.config.config_id;
        if config_id <= 0 {
            return Ok(false);
        }
        let Some(interact_state) = storage.world_item.interact.as_ref() else {
            return Ok(false);
        };
        if !interact_state.random_option_indices.contains(&option_index) {
            return Ok(false);
        }
        (config_id, scene.instance_id)
    };

    let Some(level_entity) = ctx.assets.find_level_entity(instance_id, i64::from(config_id)) else {
        return Ok(false);
    };
    let mut components = level_entity.ComponentsData.clone();
    if let Some(template) = ctx.assets.find_template_config(&level_entity.BlueprintType) {
        template.ComponentsData.merge_into(&mut components);
    }
    let Some(interact) = components.InteractComponent else {
        return Ok(false);
    };
    if interact.Disabled.unwrap_or(false) {
        return Ok(false);
    }
    let Some(random) = interact.RandomInteract else {
        return Ok(false);
    };
    let Ok(index) = usize::try_from(option_index) else {
        return Ok(false);
    };
    let Some(opt_entry) = random.Options.get(index) else {
        return Ok(false);
    };
    let Some(option) = &opt_entry.Option else {
        return Ok(false);
    };
    let Some(option_type) = &option.Type else {
        return Ok(false);
    };

    if option_type.Type == "Flow" {
        let Some(flow) = &option_type.Flow else {
            return Ok(false);
        };
        let flow_name = flow.FlowListName.as_deref().unwrap_or("");
        let flow_id = flow.FlowId.unwrap_or(0);
        if flow_name.is_empty() || flow_id <= 0 {
            return Ok(false);
        }
        let state_id = flow.StateId.unwrap_or(1).max(1);
        return start_entity_interact_flow(
            ctx,
            entity_id,
            config_id,
            option_index,
            flow_name,
            flow_id,
            state_id,
            true,
            false,
        );
    }

    if option_type.Type == "Actions" {
        for action in &option_type.Actions {
            if action.Name != "PlayFlow" {
                continue;
            }
            let Some(params) = &action.Params else {
                continue;
            };
            let Some(flow) = params.Flow.as_ref().or(params.Flows.as_ref()) else {
                continue;
            };
            let flow_name = flow.FlowListName.as_deref().unwrap_or("");
            let flow_id = flow.FlowId.unwrap_or(0);
            if flow_name.is_empty() || flow_id <= 0 {
                continue;
            }
            let state_id = flow.StateId.unwrap_or(1).max(1);
            return start_entity_interact_flow(
                ctx,
                entity_id,
                config_id,
                option_index,
                flow_name,
                flow_id,
                state_id,
                true,
                false,
            );
        }
    }
    Ok(false)
}

#[allow(clippy::too_many_arguments)]
fn start_entity_interact_flow<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    entity_id: i64,
    config_id: i32,
    option_index: i32,
    flow_name: &str,
    flow_id: i32,
    state_id: i32,
    is_random: bool,
    is_async: bool,
) -> io::Result<bool> {
    {
        let Some(scene) = ctx.scene.as_deref() else {
            return Ok(false);
        };
        if !is_async && scene.active_flow_inc_id != 0 {
            return Ok(false);
        }
    }
    let is_blocking_plot =
        !super::triggers::is_free_movement_plot_mode(ctx.assets, flow_name, flow_id, state_id)
            || super::triggers::flow_manages_own_black_screen_fade(
                ctx.assets,
                flow_name,
                flow_id,
                state_id,
            );
    let flow_inc_id = ctx.quest_comp.info.alloc_flow_inc_id();
    if let Some(scene) = ctx.scene.as_deref_mut() {
        if is_async {
            scene.record_async_flow(
                flow_inc_id,
                0,
                0,
                BtType::BtTypeQuest,
                flow_name,
                flow_id,
                state_id,
                entity_id,
                is_blocking_plot,
            );
        } else {
            scene.set_active_flow(flow_inc_id, 0, 0, flow_name, flow_id, state_id);
            scene.active_flow_owner_entity_id = entity_id;
            scene.active_flow_is_blocking_plot = is_blocking_plot;
        }
    }
    super::triggers::prepare_flow_state_entities(ctx, flow_name, flow_id, state_id);
    let entity_ctx = Some(sonoro_proto::pb::EntityCtxPb {
        ConfigId: config_id,
        IncId: entity_id,
    });
    let game_ctx = if is_random {
        sonoro_proto::pb::GameCtxPb {
            CtxType: Some(sonoro_proto::enums::GameCtxType::RandomInteract),
            CtxInfo: Some(sonoro_proto::pb::GameCtxPbCtxInfoOneof::RandomInteract(
                sonoro_proto::pb::RandomInteractCtxPb {
                    EntityCtx: entity_ctx,
                    OptionIndex: option_index,
                },
            )),
        }
    } else {
        sonoro_proto::pb::GameCtxPb {
            CtxType: Some(sonoro_proto::enums::GameCtxType::NormalInteract),
            CtxInfo: Some(sonoro_proto::pb::GameCtxPbCtxInfoOneof::NormalInteract(
                sonoro_proto::pb::NormalInteractCtxPb {
                    EntityCtx: entity_ctx,
                    OptionIndex: option_index,
                },
            )),
        }
    };
    super::triggers::prepare_flow_state_entities(ctx, &flow_name, flow_id, state_id);
    ctx.sink.push(
        sonoro_proto::pb::FlowStartNotify::MSG_ID,
        &sonoro_proto::pb::FlowStartNotify {
            FlowIncId: flow_inc_id,
            FlowListName: flow_name.as_bytes().to_vec(),
            FlowId: flow_id,
            StateId: state_id,
            aAsync: is_async && !is_blocking_plot,
            GameCtx: Some(game_ctx),
            ..Default::default()
        },
    );
    Ok(true)
}

pub fn on_forced_occupation<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    tree_inc_id: i64,
) -> io::Result<()> {
    let (is_lp_inc, target_owner) = crate::helpers::quest_types::decode_tree_inc_id(tree_inc_id);
    if let Some(scene) = ctx.scene.as_deref_mut() {
        scene.bt_occupations.retain(|occ| {
            occ.inc_id == tree_inc_id
                || (occ.bt_type
                    == if is_lp_inc {
                        BtType::BtTypeLevelPlay
                    } else {
                        BtType::BtTypeQuest
                    }
                    && occ.owner_id == target_owner)
        });
    }
    if !is_lp_inc && target_owner > 0 && ctx.quest_comp.info.has_active_quest(target_owner) {
        advance_quest_tree(ctx, target_owner, true)?;
        finalize_progression(ctx)?;
    } else if target_owner > 0
        && ctx
            .quest_comp
            .info
            .progress
            .entered_level_plays
            .contains(&target_owner)
        && let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx)
    {
        level_play::step_entered_tree_by_id(&mut lp_ctx, target_owner)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn detect_combat_state_is_client_judged_unlike_detect_combat_state2() {
        assert!(is_client_judged_condition("DetectCombatState"));
        assert!(!is_client_judged_condition("DetectCombatState2"));
        assert!(!is_client_judged_condition("WaitBattleCondition"));
        assert!(!is_client_judged_condition("Kill"));
    }

    #[test]
    fn combat_state2_holds_requires_listed_states_and_respects_count_and_fallback() {
        let one_of_two = json!({
            "Type": "DetectCombatState2",
            "Count": 1,
            "Conditions": [
                { "EntityId": 122000452, "State": "hacked" },
                { "EntityId": 122000453, "State": "hacked" }
            ]
        });
        let all_of_two = json!({
            "Type": "DetectCombatState2",
            "Count": 0,
            "Conditions": [
                { "EntityId": 122000452, "State": "hacked" },
                { "EntityId": 122000453, "State": "hacked" }
            ]
        });
        let empty_list = json!({
            "Type": "DetectCombatState2",
            "Count": 1,
            "Conditions": []
        });
        let no_list = json!({
            "Type": "DetectCombatState2",
            "EntityId": 310000014,
            "State": "phase two"
        });
        let fallback_cond = json!({
            "Type": "DetectCombatState2",
            "Count": 0,
            "Conditions": [{ "State": "hacked" }]
        });

        let has_122000453 = |eid: i32, st: &str| eid == 122000453 && st == "hacked";
        let nobody = |_: i32, _: &str| false;
        let has_122000452 = |eid: i32, st: &str| eid == 122000452 && st == "hacked";
        let boss_p2 = |eid: i32, st: &str| eid == 310000014 && st == "phase two";

        assert!(combat_state2_holds(one_of_two.as_object().unwrap(), 0, has_122000453));
        assert!(!combat_state2_holds(one_of_two.as_object().unwrap(), 0, nobody));
        assert!(!combat_state2_holds(all_of_two.as_object().unwrap(), 0, has_122000453));
        assert!(!combat_state2_holds(empty_list.as_object().unwrap(), 310000014, boss_p2));
        assert!(!combat_state2_holds(no_list.as_object().unwrap(), 310000014, boss_p2));
        assert!(combat_state2_holds(fallback_cond.as_object().unwrap(), 122000452, has_122000452));
        assert!(!combat_state2_holds(fallback_cond.as_object().unwrap(), 7, has_122000452));
    }

    #[test]
    fn entity_kill_relevance_does_not_match_unrelated_active_quests() {
        let mut aq = sonoro_gamesv_fs::quest_info::ActiveQuest {
            quest_id: 140_000_001,
            ..Default::default()
        };
        aq.mark_node_active(2);

        let unrelated_talk = sonoro_gamesv_data::lazy_node_store::NodeEntry {
            id: 2,
            parent_id: 1,
            node_type: "ChildQuest".to_string(),
            count: 0,
            reward_id: 0,
            data: json!({
                "Condition": {
                    "Type": "Talk",
                    "FlowListName": "TestFlow"
                }
            }),
        };
        let empty_mc = sonoro_gamesv_data::lazy_node_store::NodeEntry {
            id: 2,
            parent_id: 1,
            node_type: "ChildQuest".to_string(),
            count: 0,
            reward_id: 0,
            data: json!({
                "Condition": {
                    "Type": "MonsterCreator",
                    "MonsterCreatorEntityIds": []
                }
            }),
        };
        let matched_kill = sonoro_gamesv_data::lazy_node_store::NodeEntry {
            id: 2,
            parent_id: 1,
            node_type: "ChildQuest".to_string(),
            count: 0,
            reward_id: 0,
            data: json!({
                "Condition": {
                    "Type": "Kill",
                    "EntityId": 109_750_023
                }
            }),
        };

        assert!(!is_entity_kill_relevant_to_quest(&aq, &[unrelated_talk], 109_750_023));
        assert!(!is_entity_kill_relevant_to_quest(&aq, &[empty_mc], 109_750_023));
        assert!(is_entity_kill_relevant_to_quest(&aq, &[matched_kill], 109_750_023));
    }

    #[test]
    fn server_verified_conditions_require_server_check_and_motion_pred() {
        for ctype in [
            "WaitBattleCondition",
            "CheckTargetBattleAttribute",
            "CheckConditionGroup",
            "CheckLevelPlay",
            "CheckEntityState",
            "GetItem",
            "ScheduleTime",
        ] {
            assert!(
                requires_server_verify_on_quest_submit(ctype),
                "{ctype} must require server verification on client SubmitNodeRequest"
            );
        }
        assert!(!requires_server_verify_on_quest_submit("CheckClientConditionGroup"));
        assert!(!requires_server_verify_on_quest_submit("ShowUi"));

        assert!(json_cond_mentions_motion(&json!({
            "Type": "ComparePlayerMotionState",
            "MotionState": "Sprint"
        })));
        assert!(json_cond_mentions_motion(&json!({
            "PlayerMotionStateCondition": { "MotionState": "Glide" }
        })));
        assert!(!json_cond_mentions_motion(&json!({
            "Type": "Kill",
            "EntityId": 100
        })));
    }

    #[test]
    fn tag_change_listener_guard_skips_unrelated_combat_tags() {
        let assets = sonoro_gamesv_data::Assets::default();
        let scene = crate::scene::Scene::from_parts(
            1,
            8,
            sonoro_gamesv_fs::scene_instance::SceneInstance::default(),
            Default::default(),
            Default::default(),
        );
        let quest_info = sonoro_gamesv_fs::quest_info::QuestInfo::default();
        let progress_info = sonoro_gamesv_fs::progress_info::ProgressInfo::default();
        assert!(!super::has_active_tag_change_listener(
            &assets,
            Some(&scene),
            &quest_info,
            Some(&progress_info),
            125_850_038,
        ));
    }

    #[test]
    fn extend_fail_timers_on_kill_applies_special_time_for_matching_entity() {
        let mc: serde_json::Map<String, serde_json::Value> = serde_json::from_value(json!({
            "NormalAddTime": 0,
            "SpecialTime": [
                { "EntityId": 221_800_294, "AddTime": 10 },
                { "EntityId": 221_800_299, "AddTime": 15 }
            ]
        }))
        .unwrap();
        assert_eq!(
            super::super::tree::resolve_monster_add_time_secs(&mc, 221_800_294),
            10.0
        );
        assert_eq!(
            super::super::tree::resolve_monster_add_time_secs(&mc, 221_800_299),
            15.0
        );
        assert_eq!(
            super::super::tree::resolve_monster_add_time_secs(&mc, 999_999),
            0.0
        );
    }
}
