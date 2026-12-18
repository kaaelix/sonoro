use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::io;

use serde_json::{Map, Value};
use sonoro_gamesv_data::asset_indexes::entity_world_pos;
use sonoro_gamesv_data::lazy_flow_store;
use sonoro_gamesv_data::lazy_node_store::NodeEntry;
use sonoro_gamesv_data::tables::blueprint_config::EntityLogic;
use sonoro_gamesv_data::tables::entity_components::extra::ExtraKind;
use sonoro_gamesv_data::tables::quest_data::DataEntry as QuestDataEntry;
use sonoro_gamesv_fs::quest_info::{ActiveQuest, append_unique_int, remove_int_value};
use sonoro_proto::enums::{
    BtType, ChildQuestNodeStatus, FailReason, GameCtxType, NodeStatus, PlayerAttrKey,
    PlayerAttrType, QuestState, SuspendType,
};
use sonoro_proto::pb::{
    BehaviorTreeInfoNotify, BtRollbackInfo, BtRollbackInfoNotify, BtRollbackNotify,
    BtRollbackStartNotify, BtSuspendNotify, ElevatorMoveNotify, FailRollbackData,
    FlowServerSkipNotify, LowMemoryChangeSceneStartNotify, OccupationPbInfo,
    OperationRestrictionNotify, PlayerAttr, PlayerAttrNotify, PlayerAttrValueOneof,
    QuestFinishListNotify, QuestInfo as PbQuestInfo, QuestListNotify, QuestRollBackEndNotify,
    QuestShowListNotify, RemoveGuestNotify, TraceQuestNotify, UpdateNodeStatusNotify,
};
use sonoro_proto::wire::PbEnum;

use crate::component::entity::small::{EntityType, LiftComponent};
use crate::helpers::condition;
use crate::helpers::level_play::{self, LevelPlayContext};
use crate::helpers::quest_actions;
use crate::helpers::quest_types::{
    QuestContext, action_list_wait_delay_ms, json_bool, json_float, json_int, json_str,
    repeater_cooldown_key, wait_action_delay_ms,
};
use crate::helpers::reward;
use crate::helpers::role;
use crate::scene::{Scene, now_millis};
use crate::schedulers::quest_timer_queue::{QuestTimerEntry, QuestTimerQueue};
use crate::sink::PushSink;

use super::triggers::{
    build_pre_show_quest_list, build_tree_info, child_quest_timer_type, child_quest_timer_type_opt,
    entity_hp_percent, ensure_tracked_focus_valid, execute_actions,
    execute_actions_with_client_events, extract_node_action_items, find_node_by_id,
    find_root_node, get_child_condition, init_tree_info, is_sync_play_flow_action,
    next_action_slice_end, push_ancestor_activations, push_bt_level_events,
    push_bt_level_events_first_slice, push_bt_level_events_first_slice_with_cond,
    push_bt_level_events_for_slice, push_bt_level_events_for_slice_with_cond,
    push_bt_node_activate,
    push_bt_timer_cancel, push_bt_timer_info, push_daily_and_branch_notifies,
    push_do_interact_options_for_node, push_node_status, push_ready_quest_list,
    quest_failed_timer_type, quest_failed_timer_type_opt, remove_do_interact_options_for_node,
    should_auto_complete_child_quest, snapshot_active_quest_ids, start_flow_from_obj,
    sync_scene_current_node,
};
use super::{PROLOGUE_QUEST_ID, interrupt_active_flow_for_quest, spawn_node_target_entities};

const MAX_REFRESH_PASSES: usize = 8;
const MAX_TRANSITION_DEPTH: u8 = 16;
const MAX_STEPS_PER_ADVANCE: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepResult {
    Running,
    Completed,
    Failed,
    QuestEnded,
}

thread_local! {
    pub(super) static REFRESH_LOOP_DEPTH: Cell<u8> = const { Cell::new(0) };
    pub(super) static PENDING_REFRESH_QUESTS: Cell<bool> = const { Cell::new(false) };
    pub(super) static PENDING_REFRESH_PUSH: Cell<bool> = const { Cell::new(false) };
    pub(super) static PENDING_RECHECK_CONDITIONS: Cell<bool> = const { Cell::new(false) };
    static QUEST_TRANSITION_DEPTH: Cell<u8> = const { Cell::new(0) };
    static FINALIZING_DEPTH: Cell<u32> = const { Cell::new(0) };
    static FIX_PROCESSOR_DEPTH: Cell<u32> = const { Cell::new(0) };
    static ROLLBACK_ACTIVE_QUESTS: RefCell<Vec<i32>> = const { RefCell::new(Vec::new()) };
    static ADVANCE_ACTIVE_QUESTS: RefCell<Vec<i32>> = const { RefCell::new(Vec::new()) };
    static PENDING_READVANCE_QUESTS: RefCell<Vec<i32>> = const { RefCell::new(Vec::new()) };
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FixProcessorOutcome {
    pub ran_any: bool,
    pub finish_condition: bool,
}

struct FixProcessorDepthGuard;

impl Drop for FixProcessorDepthGuard {
    fn drop(&mut self) {
        FIX_PROCESSOR_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

fn is_teleport_fix_action(action: &Value) -> bool {
    matches!(
        action.get("Name").and_then(Value::as_str),
        Some("ServerSetPlayerPos" | "SetPlayerPos" | "TeleportDungeonPos" | "TeleportDungeon")
    )
}

pub fn run_node_fix_processor_for_bt<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    bt_type: BtType,
    owner_id: i32,
    node: &NodeEntry,
    allowed_timings: &[&str],
    push_updates: bool,
) -> io::Result<FixProcessorOutcome> {
    let Some(fix_actions) = node
        .data
        .get("FixProcessor")
        .and_then(|v| v.get("FixActions"))
        .and_then(Value::as_array)
    else {
        return Ok(FixProcessorOutcome::default());
    };
    if fix_actions.is_empty() || FIX_PROCESSOR_DEPTH.with(|d| d.get()) > 0 {
        return Ok(FixProcessorOutcome::default());
    }

    let bt_tag = u8::from(bt_type == BtType::BtTypeLevelPlay);
    let now_ms = now_millis();
    let scene_loading = !push_updates
        || ctx.scene.as_deref().is_none_or(|s| {
            s.pending_transition_instance_id.is_some() || s.is_scene_loading_or_transitioning()
        });
    let mut outcome = FixProcessorOutcome::default();

    for (idx, fa) in fix_actions.iter().enumerate() {
        let Some(fa_obj) = fa.as_object() else {
            continue;
        };
        let timing = fa_obj
            .get("Timing")
            .and_then(Value::as_str)
            .unwrap_or("Default");
        if !allowed_timings.contains(&timing) {
            continue;
        }
        let period_flag = json_bool(fa_obj.get("Period")).unwrap_or(false);
        let check_period_secs = json_int(fa_obj.get("CheckPeriod")).unwrap_or(0);
        let repeatable = period_flag || check_period_secs > 0;
        if let Some(&last_ms) = ctx
            .scene
            .as_deref()
            .and_then(|s| s.fired_fix_actions.get(&(bt_tag, owner_id, node.id, idx)))
        {
            if !repeatable {
                continue;
            }
            let min_gap_ms = if check_period_secs > 0 {
                i64::from(check_period_secs) * 1000
            } else {
                1_000
            };
            if now_ms - last_ms < min_gap_ms {
                continue;
            }
        }
        let cond_ok = match fa_obj.get("Condition") {
            Some(cond) => condition::eval_inline_condition_block(
                &ctx.make_eval_context_for_bt(bt_type, owner_id),
                cond,
            ),
            None => true,
        };
        let Some(raw_actions) = (if cond_ok {
            fa_obj.get("ThenActions")
        } else {
            fa_obj.get("ElseActions")
        })
        .and_then(Value::as_array) else {
            continue;
        };
        if raw_actions.is_empty() {
            continue;
        }
        if scene_loading && raw_actions.iter().any(is_teleport_fix_action) {
            continue;
        }
        if let Some(scene) = ctx.scene.as_deref_mut() {
            scene
                .fired_fix_actions
                .insert((bt_tag, owner_id, node.id, idx), now_ms);
        }
        let has_finish = raw_actions
            .iter()
            .any(|a| a.get("Name").and_then(Value::as_str) == Some("FinishCondition"));
        let exec_list: Vec<Value> = raw_actions
            .iter()
            .filter(|a| a.get("Name").and_then(Value::as_str) != Some("FinishCondition"))
            .cloned()
            .collect();
        if !exec_list.is_empty() {
            FIX_PROCESSOR_DEPTH.with(|d| d.set(d.get() + 1));
            let _guard = FixProcessorDepthGuard;
            let mut cbs = super::action_callbacks::<S>();
            cbs.bt_type = bt_type;
            quest_actions::execute_action_list(ctx, &mut cbs, owner_id, node.id, &exec_list)?;
        }
        outcome.ran_any = true;
        outcome.finish_condition |= has_finish;
        if bt_type == BtType::BtTypeQuest && !ctx.quest_comp.info.has_active_quest(owner_id) {
            break;
        }
        if bt_type == BtType::BtTypeLevelPlay
            && ctx.quest_comp.info.completed_level_plays.contains(&owner_id)
        {
            break;
        }
    }

    Ok(outcome)
}

struct QuestAdvanceGuard {
    quest_id: i32,
}
impl QuestAdvanceGuard {
    fn try_enter(quest_id: i32) -> Option<Self> {
        ADVANCE_ACTIVE_QUESTS.with(|list| {
            let mut v = list.borrow_mut();
            if v.contains(&quest_id) {
                PENDING_READVANCE_QUESTS.with(|p| {
                    let mut pv = p.borrow_mut();
                    if !pv.contains(&quest_id) {
                        pv.push(quest_id);
                    }
                });
                return None;
            }
            v.push(quest_id);
            Some(Self { quest_id })
        })
    }
}
impl Drop for QuestAdvanceGuard {
    fn drop(&mut self) {
        ADVANCE_ACTIVE_QUESTS.with(|list| {
            list.borrow_mut().retain(|&q| q != self.quest_id);
        });
    }
}

fn take_pending_readvance(quest_id: i32) -> bool {
    PENDING_READVANCE_QUESTS.with(|p| {
        let mut pv = p.borrow_mut();
        if let Some(pos) = pv.iter().position(|&q| q == quest_id) {
            pv.swap_remove(pos);
            true
        } else {
            false
        }
    })
}

struct QuestRollbackGuard {
    quest_id: i32,
}
impl QuestRollbackGuard {
    fn try_enter(quest_id: i32) -> Option<Self> {
        ROLLBACK_ACTIVE_QUESTS.with(|list| {
            let mut v = list.borrow_mut();
            if v.contains(&quest_id) {
                return None;
            }
            v.push(quest_id);
            Some(Self { quest_id })
        })
    }
}
impl Drop for QuestRollbackGuard {
    fn drop(&mut self) {
        ROLLBACK_ACTIVE_QUESTS.with(|list| {
            list.borrow_mut().retain(|&q| q != self.quest_id);
        });
    }
}

struct RefreshLoopGuard;
impl RefreshLoopGuard {
    fn enter() -> Self {
        REFRESH_LOOP_DEPTH.with(|d| d.set(d.get().saturating_add(1)));
        Self
    }
}
impl Drop for RefreshLoopGuard {
    fn drop(&mut self) {
        REFRESH_LOOP_DEPTH.with(|d| {
            let next = d.get().saturating_sub(1);
            d.set(next);
            if next == 0 {
                PENDING_REFRESH_QUESTS.with(|p| p.set(false));
                PENDING_REFRESH_PUSH.with(|p| p.set(false));
                PENDING_RECHECK_CONDITIONS.with(|p| p.set(false));
            }
        });
    }
}

struct TransitionDepthGuard;
impl TransitionDepthGuard {
    fn try_enter() -> Option<Self> {
        QUEST_TRANSITION_DEPTH.with(|d| {
            let cur = d.get();
            if cur >= MAX_TRANSITION_DEPTH {
                None
            } else {
                d.set(cur + 1);
                Some(Self)
            }
        })
    }
}
impl Drop for TransitionDepthGuard {
    fn drop(&mut self) {
        QUEST_TRANSITION_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

struct FinalizingGuard;
impl FinalizingGuard {
    fn enter() -> Self {
        FINALIZING_DEPTH.with(|d| d.set(d.get().saturating_add(1)));
        Self
    }
}
impl Drop for FinalizingGuard {
    fn drop(&mut self) {
        FINALIZING_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

pub fn now_ms_pub() -> i64 {
    now_millis()
}

pub fn parse_timer_delay_ms_pub(cond: &Map<String, Value>) -> Option<i64> {
    parse_timer_delay_ms(cond)
}

pub fn parse_timer_delay_ms(cond: &Map<String, Value>) -> Option<i64> {
    let ctype = json_str(cond.get("Type"))?;
    if ctype == "Timer" {
        let seconds = json_float(cond.get("Time")).unwrap_or(0.0);
        if !seconds.is_finite() || seconds <= 0.0 {
            return Some(0);
        }
        let ms_f = (f64::from(seconds) * 1000.0).round();
        if ms_f >= i64::MAX as f64 {
            return Some(i64::MAX);
        }
        return Some(ms_f as i64);
    }
    if ctype == "WaitTime" {
        if let Some(seconds) = json_float(cond.get("Time")) {
            if !seconds.is_finite() || seconds <= 0.0 {
                return Some(0);
            }
            let ms_f = (f64::from(seconds) * 1000.0).round();
            if ms_f >= i64::MAX as f64 {
                return Some(i64::MAX);
            }
            return Some(ms_f as i64);
        }
        let days = json_int(cond.get("Days")).unwrap_or(0);
        let hours = json_int(cond.get("Hours")).unwrap_or(0);
        let mins = json_int(cond.get("Minutes")).unwrap_or(0);
        let secs = json_int(cond.get("Seconds")).unwrap_or(0);
        let total_game_sec =
            i64::from(days) * 86400 + i64::from(hours) * 3600 + i64::from(mins) * 60 + i64::from(secs);
        if total_game_sec <= 0 {
            return Some(0);
        }
        let scaled_ms = (total_game_sec * 1000) / 60;
        return Some(scaled_ms.clamp(1500, 8000));
    }
    None
}

pub fn entity_has_state_tag<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    eid: i32,
    want_state: &str,
) -> bool {
    if eid <= 0 || want_state.is_empty() {
        return false;
    }
    let map_id = ctx.scene.as_deref().map_or(0, |s| s.instance_id);
    let eid64 = i64::from(eid);
    if let Some(persisted) = ctx.quest_comp.info.get_entity_state_in_map(
        map_id,
        eid64,
        quest_actions::is_multi_map_entity(ctx.assets, eid64),
    ) {
        return persisted == want_state;
    }
    let Some(scene) = ctx.scene.as_deref() else {
        return false;
    };
    let Some(tag_id) = crate::helpers::gameplay_tags::id_from_name(
        &ctx.assets.tables.gameplay_tag_remap,
        want_state,
    ) else {
        return false;
    };
    for s in &scene.entities {
        if s.config.config_id != eid {
            continue;
        }
        if let Some(tag_comp) = s.tag.as_ref()
            && tag_comp.has_tag(&ctx.assets.tables.gameplay_tag_parent, tag_id)
        {
            return true;
        }
    }
    false
}

pub fn advance_matching_child_nodes<S, E, F>(
    ctx: &mut QuestContext<'_, S>,
    ev: &E,
    mut check: F,
) -> io::Result<bool>
where
    S: PushSink + ?Sized,
    F: FnMut(&mut QuestContext<'_, S>, &E, i32, &ActiveQuest, &[NodeEntry], &NodeEntry, &Map<String, Value>, &str) -> io::Result<bool>,
{
    let active_snapshot = snapshot_active_quest_ids(ctx);
    let mut progressed = false;
    for qid in active_snapshot {
        if super::is_login_reentry_pending(ctx, qid) {
            continue;
        }
        let Some(aq) = ctx.quest_comp.info.find_active_quest(qid).cloned() else {
            continue;
        };
        let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(qid) else {
            continue;
        };
        for &nid in &aq.active_nodes {
            if let Some(node) = find_node_by_id(&nodes, nid)
                && let Some(cond) = get_child_condition(&node.data)
                && let Some(ctype) = json_str(cond.get("Type"))
                && check(ctx, ev, qid, &aq, &nodes, node, cond, ctype)?
            {
                progressed = true;
            }
        }
    }
    Ok(progressed)
}

pub fn complete_matching_child_quests<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    cond_type: &str,
    id_field: &str,
    target_id: i32,
) -> io::Result<bool> {
    advance_matching_child_nodes(
        ctx,
        &(cond_type, id_field, target_id),
        |c, &(ct, field, tid), qid, _aq, nodes, node, cond, ctype| {
            if ctype != ct {
                return Ok(false);
            }
            let wanted = json_int(cond.get(field)).unwrap_or(0);
            if wanted != 0 && wanted != tid {
                return Ok(false);
            }
            complete_child_quest(c, qid, nodes, node)?;
            Ok(true)
        },
    )
}

pub fn recheck_pending_conditions<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<bool> {
    if REFRESH_LOOP_DEPTH.with(|d| d.get()) > 0 {
        PENDING_RECHECK_CONDITIONS.with(|p| p.set(true));
        return Ok(false);
    }
    run_refresh_and_recheck_loop(ctx, false, false, true)
}

fn recheck_pending_conditions_pass<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<bool> {
    advance_matching_child_nodes(ctx, &(), |c, _, qid, _aq, nodes, node, _cond, ctype| {
        if super::is_login_reentry_pending(c, qid) {
            return Ok(false);
        }
        if matches!(
            ctype,
            "CheckConditionGroup"
                | "CheckClientConditionGroup"
                | "CompareVar"
                | "CheckEntityState"
                | "CheckLevelPlay"
                | "CheckLevelPlayState"
                | "CheckLevelPlayCompleteNumber"
                | "CheckLevelPlayChildQuestFinished"
                | "CompareQuestState"
                | "CheckQuestState"
                | "CheckChildQuestFinished"
                | "CheckQuestFinished"
                | "CheckActivityState"
                | "GetItem"
                | "VisionSystem"
                | "ScheduleTime"
                | "EnterDungeon"
                | "ReadMail"
                | "CheckTargetBattleAttribute"
                | "WaitBattleCondition"
                | "AwakeAndLoadEntity"
                | "AtomicProcess"
                | "CheckSpringFestivalGameplayCompleted"
                | "CheckUiGame"
                | "CheckFinishLoading"
                | "CheckElementalBoxState"
                | "CheckElementalWaterBoxStagnationSeq"
                | "CheckEntityBuffStack"
                | "CheckEntityIsVisibility"
                | "CheckEntityPrefabPerformanceType"
                | "CheckEntityReward"
                | "CheckEntitySelfDirection"
                | "CheckIsInDollGrabGamePlay"
                | "CheckIsInDragActorPlay"
                | "CompareTeammateDie"
                | "CompareCost"
                | "IsCapableToEvolve"
                | "IsCore"
                | "ActiveSkillTag"
                | "HasOptimalFactor"
                | "CheckBVBEvent"
                | "CheckChessWinner"
                | "CheckHasFollowShooter"
                | "CheckIsGramophonePlayingMusic"
                | "CheckPhotographCameraParam"
                | "CheckPlayerCanJoinActivity"
                | "CheckPlayerUseSkill"
                | "CheckRogueAbilitySelect"
                | "CheckRoverRogueAbilitySelect"
        ) {
            if should_auto_complete_child_quest(c, qid, node) {
                complete_child_quest(c, qid, nodes, node)?;
                return Ok(true);
            }
        } else if ctype == "LeaveDungeon"
            && c.scene
                .as_deref()
                .is_some_and(|s| matches!(s.instance_id, 8 | 906))
        {
            complete_child_quest(c, qid, nodes, node)?;
            return Ok(true);
        }
        Ok(false)
    })
}

pub fn step_pending_control_nodes<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<bool> {
    let active_snapshot = snapshot_active_quest_ids(ctx);
    let mut progressed = false;
    for qid in active_snapshot {
        if super::is_login_reentry_pending(ctx, qid) {
            continue;
        }
        let Some(aq) = ctx.quest_comp.info.find_active_quest(qid).cloned() else {
            continue;
        };
        let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(qid) else {
            continue;
        };
        let has_control = nodes.iter().any(|n| {
            !aq.is_node_finished(n.id)
                && matches!(
                    n.node_type.as_str(),
                    "Condition"
                        | "ConditionSelector"
                        | "Repeater"
                        | "Parallel"
                        | "ParallelSelect"
                        | "Select"
                        | "AlwaysTrue"
                )
        });
        if has_control || aq.active_nodes.is_empty() {
            advance_quest_tree(ctx, qid, true)?;
            if ctx.quest_comp.info.find_active_quest(qid) != Some(&aq) {
                progressed = true;
            }
        }
    }
    Ok(progressed)
}

pub fn refresh_daily_quests<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    push_updates: bool,
) -> io::Result<bool> {
    if !ctx.quest_comp.info.has_finished_quest(PROLOGUE_QUEST_ID) {
        return Ok(false);
    }

    let active_or_unclaimed = ctx
        .quest_comp
        .info
        .daily
        .daily_quests
        .iter()
        .any(|&dq| !ctx.quest_comp.info.daily.claimed_daily_rewards.contains(&dq));
    let cur_day = (crate::helpers::energy::now_seconds() - 4 * 3600).div_euclid(86_400);
    let stored_day = ctx
        .progress_comp
        .as_deref()
        .map_or(cur_day, |pc| pc.info.get_key_int("daily:reset_day"));
    let mut day_rolled_over = false;
    if stored_day != cur_day {
        if stored_day > 0 {
            ctx.quest_comp.info.daily.daily_quests.clear();
            ctx.quest_comp.info.daily.claimed_daily_rewards.clear();
            day_rolled_over = true;
        }
        if let Some(pc) = ctx.progress_comp.as_deref_mut() {
            pc.info.set_key_int("daily:reset_day", cur_day);
            let _ = ctx.save_progress_dirty();
        }
    }
    if !day_rolled_over && !ctx.quest_comp.info.daily.daily_quests.is_empty() && active_or_unclaimed {
        let mut added_missing = false;
        let daily_snap = ctx.quest_comp.info.daily.daily_quests.clone();
        for dq in daily_snap {
            if !ctx.quest_comp.info.has_finished_quest(dq)
                && !ctx.quest_comp.info.has_active_quest(dq)
                && activate_quest(ctx, dq, push_updates)?
            {
                added_missing = true;
            }
        }
        return Ok(added_missing);
    }
    if day_rolled_over || !active_or_unclaimed {
        ctx.quest_comp.info.daily.daily_quests.clear();
        ctx.quest_comp.info.daily.claimed_daily_rewards.clear();
    }

    let mut seen_types = [0i32; 4];
    let mut picked_count = 0usize;
    let mut any_added = false;
    let pref_country = if ctx.quest_comp.info.daily.preferred_daily_area > 0 {
        ctx.quest_comp.info.daily.preferred_daily_area
    } else {
        1
    };

    let groups: Vec<_> = ctx.assets.tables.daily_task_group.items.clone();
    for grp in groups {
        if picked_count >= 4 {
            break;
        }
        if grp.CountryId != pref_country || grp.TaskIds.is_empty() {
            continue;
        }
        if seen_types[..picked_count].contains(&grp.TypeId) {
            continue;
        }
        for tid in grp.TaskIds {
            if ctx.quest_comp.info.has_finished_quest(tid)
                || ctx.quest_comp.info.has_active_quest(tid)
                || !ctx.assets.quest_nodes.has_owner(tid)
            {
                continue;
            }
            let Some(q) = ctx.assets.tables.quest_data.get_data_by_id(&tid) else {
                continue;
            };
            if !condition::eval_quest_provide_conditions(
                &ctx.make_eval_context(),
                q.Data.ProvideType.as_ref(),
            ) {
                continue;
            }
            append_unique_int(&mut ctx.quest_comp.info.daily.daily_quests, tid);
            seen_types[picked_count] = grp.TypeId;
            picked_count += 1;
            if activate_quest(ctx, tid, push_updates)? {
                any_added = true;
            }
            break;
        }
    }
    Ok(any_added)
}

pub fn refresh_available_quests<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    push_updates: bool,
) -> io::Result<bool> {
    if REFRESH_LOOP_DEPTH.with(|d| d.get()) > 0 {
        PENDING_REFRESH_QUESTS.with(|p| p.set(true));
        if push_updates {
            PENDING_REFRESH_PUSH.with(|p| p.set(true));
        }
        return Ok(false);
    }
    run_refresh_and_recheck_loop(ctx, true, push_updates, false)
}

fn run_refresh_and_recheck_loop<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    initial_refresh: bool,
    initial_push: bool,
    initial_recheck: bool,
) -> io::Result<bool> {
    let _guard = RefreshLoopGuard::enter();
    PENDING_REFRESH_QUESTS.with(|p| p.set(initial_refresh));
    PENDING_REFRESH_PUSH.with(|p| p.set(initial_push));
    PENDING_RECHECK_CONDITIONS.with(|p| p.set(initial_recheck));

    let mut any_progressed = false;
    let mut pass = 0usize;
    while pass < MAX_REFRESH_PASSES {
        let do_refresh = PENDING_REFRESH_QUESTS.with(|p| p.get());
        let do_recheck = PENDING_RECHECK_CONDITIONS.with(|p| p.get());
        if !do_refresh && !do_recheck {
            break;
        }
        pass += 1;
        if do_refresh {
            let push = PENDING_REFRESH_PUSH.with(|p| p.get());
            PENDING_REFRESH_QUESTS.with(|p| p.set(false));
            PENDING_REFRESH_PUSH.with(|p| p.set(false));
            if refresh_available_quests_pass(ctx, push)? {
                any_progressed = true;
            }
        }
        if PENDING_RECHECK_CONDITIONS.with(|p| p.get()) {
            PENDING_RECHECK_CONDITIONS.with(|p| p.set(false));
            if recheck_pending_conditions_pass(ctx)? {
                any_progressed = true;
            }
        }
    }
    Ok(any_progressed)
}

fn refresh_available_quests_pass<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    push_updates: bool,
) -> io::Result<bool> {
    let prologue_done = ctx.quest_comp.info.has_finished_quest(PROLOGUE_QUEST_ID);
    let pre_4_0 = crate::helpers::client_compat::is_player_pre_4_0(ctx.basic_comp.player_id);
    let finished_set: std::collections::HashSet<i32> = ctx
        .quest_comp
        .info
        .finished_quests
        .iter()
        .copied()
        .collect();
    let active_set: std::collections::HashSet<i32> = ctx
        .quest_comp
        .info
        .active_quests
        .iter()
        .map(|aq| aq.quest_id)
        .collect();
    let mut activity_open_cache: std::collections::HashMap<i32, bool> =
        std::collections::HashMap::new();
    let mut eligible_ids = Vec::new();
    let eval_ctx = ctx.make_eval_context();
    for q in &ctx.assets.tables.quest_data.items {
        let d = &q.Data;
        if d.Id <= 0 || d.Type == 100 {
            continue;
        }
        if !matches!(
            d.DistributeType.as_str(),
            "System" | "Passive" | "Activity"
        ) {
            continue;
        }
        if pre_4_0 && crate::helpers::client_compat::is_v4_only_quest(d.Id) {
            continue;
        }
        if !prologue_done && d.Id != PROLOGUE_QUEST_ID {
            continue;
        }
        if finished_set.contains(&d.Id) || active_set.contains(&d.Id) {
            continue;
        }
        let activity_open_opt = if d.DistributeType == "Activity" && d.ActivityId > 0 {
            Some(
                *activity_open_cache
                    .entry(d.ActivityId)
                    .or_insert_with(|| condition::is_activity_open(&eval_ctx, d.ActivityId)),
            )
        } else {
            None
        };
        if !is_eligible_quest_with_sets(
            ctx,
            d,
            true,
            Some(&finished_set),
            Some(&active_set),
            activity_open_opt,
        ) {
            continue;
        }
        if !condition::eval_quest_provide_conditions(&eval_ctx, d.ProvideType.as_ref()) {
            continue;
        }
        eligible_ids.push(d.Id);
    }

    let mut any_added = false;
    let batch_mode = eligible_ids.len() > 1;
    for qid in eligible_ids {
        if activate_quest_with_list_push(ctx, qid, push_updates, !batch_mode)? {
            any_added = true;
        }
    }
    if any_added && batch_mode && push_updates {
        let show_list = build_pre_show_quest_list(ctx);
        ctx.sink.push(
            QuestShowListNotify::MSG_ID,
            &QuestShowListNotify { QuestId: show_list },
        );
        push_ready_quest_list(ctx);
    }
    Ok(any_added)
}

pub fn is_eligible_quest<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    d: &QuestDataEntry,
    auto_only: bool,
) -> bool {
    is_eligible_quest_with_sets(ctx, d, auto_only, None, None, None)
}

fn is_eligible_quest_with_sets<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    d: &QuestDataEntry,
    auto_only: bool,
    finished_set: Option<&std::collections::HashSet<i32>>,
    active_set: Option<&std::collections::HashSet<i32>>,
    cached_activity_open: Option<bool>,
) -> bool {
    if d.Id <= 0 || d.Type == 100 {
        return false;
    }
    if d.Type == 15
        && (d.ActivityId <= 0
            || !ctx.quest_comp.info.progress.opened_activities.contains(&d.ActivityId))
    {
        return false;
    }
    let already_done_or_active = match (finished_set, active_set) {
        (Some(fs), Some(acs)) => fs.contains(&d.Id) || acs.contains(&d.Id),
        _ => {
            ctx.quest_comp.info.has_finished_quest(d.Id)
                || ctx.quest_comp.info.has_active_quest(d.Id)
        }
    };
    if already_done_or_active || !ctx.assets.quest_nodes.has_owner(d.Id) {
        return false;
    }

    if auto_only
        && ctx
            .scene
            .as_deref()
            .is_some_and(|s| s.session_destroyed_quests.contains(&d.Id))
    {
        return false;
    }

    if auto_only {
        let is_sys = d.DistributeType == "System";
        let is_passive = d.DistributeType == "Passive";
        let is_activity = d.DistributeType == "Activity"
            && (d.ActivityId == 0
                || cached_activity_open
                    .unwrap_or_else(|| condition::is_activity_open(&ctx.make_eval_context(), d.ActivityId)));
        if !is_sys && !is_passive && !is_activity {
            return false;
        }

        let explicitly_opened = is_activity
            && d.ActivityId > 0
            && ctx.quest_comp.info.progress.opened_activities.contains(&d.ActivityId);
        let is_standard_quest = (1..=4).contains(&d.Type) || d.Type == 7 || d.Type == 9;
        let is_instance_sys_quest = d.Type == 11
            && is_sys
            && d.DungeonId > 8
            && ctx
                .scene
                .as_deref()
                .is_some_and(|s| s.instance_id == d.DungeonId);
        if !is_standard_quest && !explicitly_opened && !is_instance_sys_quest {
            let has_meaningful_cond = (|| -> bool {
                let Some(Value::Object(pt)) = &d.ProvideType else {
                    return false;
                };
                let Some(Value::Array(cv)) = pt.get("Conditions") else {
                    return false;
                };
                if cv.is_empty() {
                    return false;
                }
                for item in cv {
                    let Value::Object(obj) = item else {
                        return true;
                    };
                    let Some(ctype) = json_str(obj.get("Type")) else {
                        return true;
                    };
                    if ctype == "OpenDate" || ctype == "Gender" {
                        continue;
                    }
                    if ctype == "ExploreLevel" {
                        let req_lv = json_int(obj.get("ExploreLevel")).unwrap_or(1);
                        if d.Type == 11 && req_lv <= 5 {
                            continue;
                        }
                    }
                    return true;
                }
                false
            })();
            if !has_meaningful_cond {
                return false;
            }
        }
        if d.Type == 1
            && !main_story_tree_pre_nodes_satisfied_with_finished(ctx, d.Id, finished_set)
        {
            return false;
        }
    }
    true
}

fn main_story_tree_pre_nodes_satisfied_with_finished<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    quest_id: i32,
    finished_set: Option<&std::collections::HashSet<i32>>,
) -> bool {
    let tree_nodes = ctx.assets.quest_tree_nodes();
    let tree_idx = ctx.assets.quest_tree_index();
    let Some(matching_indices) = tree_idx.main_by_quest.get(&quest_id) else {
        return true;
    };
    // Some chapters duplicate the same QuestArray onto a wrapper node (e.g. 110070 -> 112000);
    // unlock once at least one tree node for this quest has all external prerequisites finished.
    matching_indices.iter().any(|&idx| {
        let tn = &tree_nodes[idx];
        tn.PreNode.iter().all(|&pre_id| {
            let Some(&pre_idx) = tree_idx.by_id.get(&pre_id) else {
                return true;
            };
            let pre_tn = &tree_nodes[pre_idx];
            let reqs: &[i32] = if !pre_tn.CompleteQuestID.is_empty() {
                &pre_tn.CompleteQuestID
            } else if let Some(last_q) = pre_tn.QuestArray.last() {
                std::slice::from_ref(last_q)
            } else {
                &[]
            };
            if reqs.is_empty() || pre_tn.QuestArray.contains(&quest_id) {
                return true;
            }
            reqs.iter().all(|&req_q| match finished_set {
                Some(fs) => fs.contains(&req_q),
                None => ctx.quest_comp.info.has_finished_quest(req_q),
            })
        })
    })
}

pub fn activate_quest<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
    push_updates: bool,
) -> io::Result<bool> {
    activate_quest_with_list_push(ctx, quest_id, push_updates, true)
}

fn activate_quest_with_list_push<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
    push_updates: bool,
    push_global_lists: bool,
) -> io::Result<bool> {
    if crate::helpers::client_compat::is_player_pre_4_0(ctx.basic_comp.player_id)
        && crate::helpers::client_compat::is_v4_only_quest(quest_id)
    {
        return Ok(false);
    }
    let Some(_guard) = TransitionDepthGuard::try_enter() else {
        return Ok(false);
    };
    if ctx.quest_comp.info.has_active_quest(quest_id)
        || ctx.quest_comp.info.has_finished_quest(quest_id)
    {
        return Ok(false);
    }

    ctx.quest_comp.info.get_or_add_active_quest(quest_id);

    if push_updates {
        ctx.sink.push(
            QuestListNotify::MSG_ID,
            &QuestListNotify {
                Quests: vec![PbQuestInfo {
                    QuestId: quest_id,
                    Status: Some(QuestState::InProgress),
                }],
            },
        );
        if push_global_lists {
            let show_list = build_pre_show_quest_list(ctx);
            ctx.sink.push(
                QuestShowListNotify::MSG_ID,
                &QuestShowListNotify { QuestId: show_list },
            );
            push_ready_quest_list(ctx);
        }
        ctx.sink.push(
            BehaviorTreeInfoNotify::MSG_ID,
            &BehaviorTreeInfoNotify {
                TreeInfos: vec![init_tree_info(quest_id, Default::default(), Vec::new())],
            },
        );
    }

    if let Some(q) = ctx.assets.tables.quest_data.get_data_by_id(&quest_id) {
        execute_actions(ctx, quest_id, 0, &q.Data.ActiveActions)?;
        execute_actions(ctx, quest_id, 0, &q.Data.AcceptActions)?;
    }

    advance_quest_tree(ctx, quest_id, push_updates)?;
    Ok(true)
}

pub fn advance_quest_tree<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
    push_updates: bool,
) -> io::Result<()> {
    if super::is_login_reentry_pending(ctx, quest_id) {
        return Ok(());
    }
    let Some(_adv_guard) = QuestAdvanceGuard::try_enter(quest_id) else {
        return Ok(());
    };
    let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(quest_id) else {
        let _ = take_pending_readvance(quest_id);
        return Ok(());
    };
    let Some(root) = find_root_node(&nodes).or_else(|| nodes.first()) else {
        let _ = take_pending_readvance(quest_id);
        return Ok(());
    };
    for _pass in 0..8 {
        let _ = take_pending_readvance(quest_id);
        let mut steps = 0usize;
        let res = step_node(ctx, quest_id, &nodes, root, push_updates, &mut steps)?;
        if res == StepResult::Completed && ctx.quest_comp.info.has_active_quest(quest_id) {
            succeed_quest(ctx, quest_id)?;
            break;
        }
        if !ctx.quest_comp.info.has_active_quest(quest_id) || !take_pending_readvance(quest_id) {
            break;
        }
    }
    let _ = take_pending_readvance(quest_id);
    Ok(())
}

fn actions_have_transition_or_teleport(acts: Option<&Value>) -> bool {
    let is_deferred_name = |name: Option<&str>| {
        matches!(
            name,
            Some(
                "SetPlayerPos"
                    | "ServerSetPlayerPos"
                    | "TeleportDungeon"
                    | "TeleportDungeonPos"
                    | "PlayerMoveToPoint"
                    | "VehicleTeleport"
                    | "SwitchDataLayers"
                    | "SwitchSubLevels"
                    | "EnableLevelPlay"
            )
        )
    };
    match acts {
        Some(Value::Array(arr)) => arr
            .iter()
            .any(|act| is_deferred_name(act.get("Name").and_then(Value::as_str))),
        Some(Value::Object(obj)) => is_deferred_name(obj.get("Name").and_then(Value::as_str)),
        _ => false,
    }
}

fn node_has_transition_or_teleport(node: &NodeEntry) -> bool {
    actions_have_transition_or_teleport(node.data.get("EnterActions"))
        || actions_have_transition_or_teleport(node.data.get("Actions"))
        || actions_have_transition_or_teleport(node.data.get("FinishActions"))
        || actions_have_transition_or_teleport(node.data.get("Action"))
}

pub fn step_node<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
    nodes: &[NodeEntry],
    node: &NodeEntry,
    push_updates: bool,
    steps: &mut usize,
) -> io::Result<StepResult> {
    let mut defer_next_reach = false;
    step_node_inner(
        ctx,
        quest_id,
        nodes,
        node,
        push_updates,
        steps,
        &mut defer_next_reach,
    )
}

fn subtree_contains_any_active(nodes: &[NodeEntry], root_id: i32, active_nodes: &[i32]) -> bool {
    for &aid in active_nodes {
        let mut cur = aid;
        for _ in 0..32 {
            if cur == root_id {
                return true;
            }
            let Some(parent) = nodes.iter().find(|n| n.id == cur).map(|n| n.parent_id) else {
                break;
            };
            if parent == 0 {
                break;
            }
            cur = parent;
        }
    }
    false
}

fn step_node_inner<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
    nodes: &[NodeEntry],
    node: &NodeEntry,
    push_updates: bool,
    steps: &mut usize,
    defer_next_reach: &mut bool,
) -> io::Result<StepResult> {
    let Some(aq) = ctx.quest_comp.info.find_active_quest(quest_id) else {
        return Ok(StepResult::QuestEnded);
    };
    if aq.is_node_finished(node.id) {
        if has_blocking_active_flow_for_node(ctx, quest_id, node.id) {
            return Ok(StepResult::Running);
        }
        return Ok(StepResult::Completed);
    }

    if *steps >= MAX_STEPS_PER_ADVANCE {
        return Ok(StepResult::Running);
    }
    *steps += 1;

    if let Some(suspend_res) =
        check_node_occupation_and_save(ctx, BtType::BtTypeQuest, quest_id, node, push_updates)?
    {
        return Ok(suspend_res);
    }

    if matches!(
        node.node_type.as_str(),
        "Sequence" | "Select" | "ParallelSelect" | "Parallel" | "ConditionSelector" | "Repeater"
    ) {
        let _ = run_node_fix_processor_for_bt(
            ctx,
            BtType::BtTypeQuest,
            quest_id,
            node,
            &["Default", "OnActivated"],
            push_updates,
        )?;
        if !ctx.quest_comp.info.has_active_quest(quest_id) {
            return Ok(StepResult::QuestEnded);
        }
    }

    match node.node_type.as_str() {
        "Sequence" => {
            let seq_active_nodes: Vec<i32> = ctx
                .quest_comp
                .info
                .find_active_quest(quest_id)
                .map(|aq| aq.active_nodes.clone())
                .unwrap_or_default();
            let skip_until_child_id = if seq_active_nodes.is_empty() {
                // Cold-login SaveConfig rollback: resume at the rolled-back checkpoint instead of
                // restarting the Sequence from its first child (kept until that block finishes).
                let anchors: Vec<i32> = ctx
                    .quest_comp
                    .login_restore
                    .resume_anchors
                    .iter()
                    .filter(|&&(qid, _)| qid == quest_id)
                    .map(|&(_, bid)| bid)
                    .filter(|&bid| {
                        !ctx.quest_comp
                            .info
                            .find_active_quest(quest_id)
                            .is_some_and(|aq| aq.is_node_finished(bid))
                    })
                    .collect();
                if anchors.is_empty() {
                    None
                } else {
                    nodes
                        .iter()
                        .filter(|c| c.parent_id == node.id)
                        .find(|c| subtree_contains_any_active(nodes, c.id, &anchors))
                        .map(|c| c.id)
                }
            } else {
                nodes
                    .iter()
                    .filter(|c| c.parent_id == node.id)
                    .find(|c| subtree_contains_any_active(nodes, c.id, &seq_active_nodes))
                    .map(|c| c.id)
            };
            let mut reached_active_branch = skip_until_child_id.is_none();
            for child in nodes {
                if child.parent_id != node.id {
                    continue;
                }
                if !reached_active_branch {
                    if Some(child.id) == skip_until_child_id {
                        reached_active_branch = true;
                    } else {
                        continue;
                    }
                }
                let was_finished = ctx
                    .quest_comp
                    .info
                    .find_active_quest(quest_id)
                    .is_some_and(|aq| aq.is_node_finished(child.id));
                let child_res = step_node_inner(
                    ctx,
                    quest_id,
                    nodes,
                    child,
                    push_updates,
                    steps,
                    defer_next_reach,
                )?;
                match child_res {
                    StepResult::Running | StepResult::Failed | StepResult::QuestEnded => {
                        return Ok(child_res);
                    }
                    StepResult::Completed => {
                        if !was_finished && node_has_transition_or_teleport(child) {
                            *defer_next_reach = true;
                        }
                        if !was_finished
                            && (has_pending_wait_for_quest(ctx, quest_id)
                                || has_blocking_active_flow_for_node(ctx, quest_id, child.id))
                        {
                            return Ok(StepResult::Running);
                        }
                        continue;
                    }
                }
            }
            finish_non_child_node(ctx, quest_id, node, push_updates)?;
            Ok(StepResult::Completed)
        }
        "Select" => {
            let mut any_child = false;
            for child in nodes {
                if child.parent_id != node.id {
                    continue;
                }
                any_child = true;
                let child_res = step_node_inner(
                    ctx,
                    quest_id,
                    nodes,
                    child,
                    push_updates,
                    steps,
                    defer_next_reach,
                )?;
                match child_res {
                    StepResult::QuestEnded | StepResult::Running => return Ok(child_res),
                    StepResult::Completed => {
                        finish_non_child_node(ctx, quest_id, node, push_updates)?;
                        return Ok(StepResult::Completed);
                    }
                    StepResult::Failed => continue,
                }
            }
            if any_child && node.parent_id != 0 {
                return Ok(StepResult::Failed);
            }
            finish_non_child_node(ctx, quest_id, node, push_updates)?;
            Ok(StepResult::Completed)
        }
        "ParallelSelect" | "Parallel" => {
            let is_parallel_all = node.node_type == "Parallel";
            let eligible_children = nodes
                .iter()
                .filter(|c| c.parent_id == node.id && c.node_type != "QuestFailed")
                .count() as i32;
            let needed_sel = if node.count > 0 {
                node.count
            } else {
                eligible_children
            };
            let mut finished_count = 0i32;
            let mut failed_count = 0i32;
            let mut total_children = 0i32;
            let mut any_ended = false;
            let mut monitors: Vec<&NodeEntry> = Vec::new();

            for child in nodes {
                if child.parent_id != node.id {
                    continue;
                }
                if child.node_type == "QuestFailed" {
                    monitors.push(child);
                    continue;
                }
                total_children += 1;
                let Some(cur_aq) = ctx.quest_comp.info.find_active_quest(quest_id) else {
                    return Ok(StepResult::QuestEnded);
                };
                if cur_aq.is_node_finished(child.id) {
                    finished_count += 1;
                    continue;
                }
                let child_res = step_node_inner(
                    ctx,
                    quest_id,
                    nodes,
                    child,
                    push_updates,
                    steps,
                    defer_next_reach,
                )?;
                match child_res {
                    StepResult::QuestEnded => {
                        any_ended = true;
                        break;
                    }
                    StepResult::Completed => {
                        finished_count += 1;
                        if !is_parallel_all && finished_count >= needed_sel {
                            break;
                        }
                    }
                    StepResult::Failed => {
                        failed_count += 1;
                    }
                    StepResult::Running => {}
                }
            }
            if any_ended || !ctx.quest_comp.info.has_active_quest(quest_id) {
                return Ok(StepResult::QuestEnded);
            }
            let needed = if is_parallel_all {
                total_children
            } else if eligible_children == 0 {
                0
            } else {
                needed_sel
            };
            if is_parallel_all && failed_count > 0 {
                return Ok(StepResult::Failed);
            }
            if finished_count >= needed {
                if !is_parallel_all {
                    deactivate_subtree(ctx, quest_id, nodes, node.id, push_updates)?;
                }
                finish_non_child_node(ctx, quest_id, node, push_updates)?;
                return Ok(StepResult::Completed);
            }
            if !is_parallel_all
                && node.parent_id != 0
                && total_children > 0
                && (total_children - failed_count) < needed
            {
                return Ok(StepResult::Failed);
            }
            // Evaluate QuestFailed monitors only if the Parallel/ParallelSelect remains open.
            for monitor in monitors {
                let pre_sig = ctx
                    .quest_comp
                    .info
                    .find_active_quest(quest_id)
                    .map(|aq| (aq.finished_nodes.len(), aq.active_nodes.clone()));
                let Some((fin_len, _)) = pre_sig.as_ref().map(|s| (s.0, ())) else {
                    return Ok(StepResult::QuestEnded);
                };
                let _ = fin_len;
                if ctx
                    .quest_comp
                    .info
                    .find_active_quest(quest_id)
                    .is_some_and(|aq| aq.is_node_finished(monitor.id))
                {
                    continue;
                }
                let mon_res = step_node_inner(
                    ctx,
                    quest_id,
                    nodes,
                    monitor,
                    push_updates,
                    steps,
                    defer_next_reach,
                )?;
                if mon_res == StepResult::QuestEnded || !ctx.quest_comp.info.has_active_quest(quest_id) {
                    return Ok(StepResult::QuestEnded);
                }
                let post_sig = ctx
                    .quest_comp
                    .info
                    .find_active_quest(quest_id)
                    .map(|aq| (aq.finished_nodes.len(), aq.active_nodes.clone()));
                if post_sig != pre_sig {
                    break;
                }
            }
            Ok(StepResult::Running)
        }
        "AlwaysPending" | "AlwaysFalse" => {
            for child in nodes {
                if child.parent_id != node.id {
                    continue;
                }
                if step_node_inner(
                    ctx,
                    quest_id,
                    nodes,
                    child,
                    push_updates,
                    steps,
                    defer_next_reach,
                )?
                    == StepResult::QuestEnded
                {
                    return Ok(StepResult::QuestEnded);
                }
            }
            Ok(StepResult::Running)
        }
        "AlwaysTrue" => {
            for child in nodes {
                if child.parent_id != node.id {
                    continue;
                }
                let res = step_node_inner(
                    ctx,
                    quest_id,
                    nodes,
                    child,
                    push_updates,
                    steps,
                    defer_next_reach,
                )?;
                if res == StepResult::QuestEnded || res == StepResult::Running {
                    return Ok(res);
                }
            }
            finish_non_child_node(ctx, quest_id, node, push_updates)?;
            Ok(StepResult::Completed)
        }
        "QuestSucceed" => {
            if push_updates {
                ctx.sink.push(
                    UpdateNodeStatusNotify::MSG_ID,
                    &UpdateNodeStatusNotify {
                        TreeOwnerId: quest_id,
                        TreeIncId: i64::from(quest_id),
                        NodeId: node.id,
                        Status: Some(NodeStatus::CompletedSuccess),
                    },
                );
                if let Some(Value::Array(acts)) = node.data.get("FinishActions")
                    && !acts.is_empty()
                {
                    let _ = push_bt_level_events(
                        ctx,
                        quest_id,
                        node.id,
                        GameCtxType::SuccessNodeAction,
                        acts,
                    );
                }
            }
            run_node_finish_effects_with_updates(ctx, quest_id, node, push_updates)?;
            succeed_quest(ctx, quest_id)?;
            Ok(StepResult::QuestEnded)
        }
        "QuestFailed" => step_quest_failed_node(ctx, quest_id, node, push_updates),
        "Action" | "ActionWithResult" => {
            let is_action_with_result = node.node_type == "ActionWithResult";
            let mut single_buf = [Value::Null];
            let items: Vec<Value> =
                extract_node_action_items(&node.data, &mut single_buf).to_vec();
            let mut action_failed =
                is_action_with_result && action_node_signaled_failure(ctx, quest_id, node, &items);
            if !action_failed && !items.is_empty() {
                let start_idx = ctx
                    .scene
                    .as_deref()
                    .and_then(|sc| sc.get_action_node_next_idx(BtType::BtTypeQuest, quest_id, node.id))
                    .unwrap_or(0);
                if start_idx > 0
                    && ctx.scene.as_deref().is_some_and(|sc| {
                        sc.has_pending_or_deferred_flow_for_bt_node(
                            BtType::BtTypeQuest,
                            quest_id,
                            node.id,
                        ) || sc.has_pending_bt_wait_for_node(
                            BtType::BtTypeQuest,
                            quest_id,
                            node.id,
                        )
                    })
                {
                    return Ok(StepResult::Running);
                }
                let has_sync_flow_before_end = items.len() > 1
                    && items[..items.len() - 1]
                        .iter()
                        .any(is_sync_play_flow_action);
                if start_idx == 0 && push_updates {
                    ctx.sink.push(
                        UpdateNodeStatusNotify::MSG_ID,
                        &UpdateNodeStatusNotify {
                            TreeOwnerId: quest_id,
                            TreeIncId: i64::from(quest_id),
                            NodeId: node.id,
                            Status: Some(NodeStatus::Activate),
                        },
                    );
                    if !has_sync_flow_before_end {
                        push_bt_level_events(
                            ctx,
                            quest_id,
                            node.id,
                            GameCtxType::ActionGroupNodeAction,
                            &items,
                        )?;
                    }
                }
                let mut cursor = start_idx;
                while cursor < items.len() {
                    let (end_idx, _) = next_action_slice_end(&items, cursor);
                    if has_sync_flow_before_end && push_updates {
                        push_bt_level_events_for_slice(
                            ctx,
                            BtType::BtTypeQuest,
                            quest_id,
                            node.id,
                            GameCtxType::ActionGroupNodeAction,
                            &items,
                            cursor,
                            end_idx,
                        )?;
                    }
                    let slice = &items[cursor..=end_idx];
                    let exec_res = execute_actions_with_client_events(
                        ctx,
                        quest_id,
                        node.id,
                        slice,
                        push_updates,
                    );
                    if is_action_with_result {
                        if exec_res.is_err()
                            || action_node_signaled_failure(ctx, quest_id, node, slice)
                        {
                            action_failed = true;
                            break;
                        }
                    } else {
                        exec_res?;
                    }
                    cursor = end_idx + 1;
                    if let Some(scene) = ctx.scene.as_deref_mut()
                        && scene.has_pending_or_deferred_flow_for_bt_node(
                            BtType::BtTypeQuest,
                            quest_id,
                            node.id,
                        )
                    {
                        scene.set_action_node_next_idx(
                            BtType::BtTypeQuest,
                            quest_id,
                            node.id,
                            cursor,
                        );
                        return Ok(StepResult::Running);
                    }
                }
                if !action_failed && let Some(scene) = ctx.scene.as_deref_mut() {
                    if scene.has_pending_or_deferred_flow_for_bt_node(
                        BtType::BtTypeQuest,
                        quest_id,
                        node.id,
                    ) {
                        scene.set_action_node_next_idx(
                            BtType::BtTypeQuest,
                            quest_id,
                            node.id,
                            items.len(),
                        );
                        return Ok(StepResult::Running);
                    }
                    if push_updates
                        && start_idx < items.len()
                        && crate::helpers::quest_types::actions_contain_add_trial_character(&items)
                        && scene.has_unactivated_current_role()
                    {
                        scene.enqueue_bt_client_ready_wait(
                            now_millis() + crate::helpers::quest_types::TRIAL_ROLE_READY_WAIT_MS,
                            BtType::BtTypeQuest,
                            quest_id,
                            node.id,
                        );
                        scene.set_action_node_next_idx(
                            BtType::BtTypeQuest,
                            quest_id,
                            node.id,
                            items.len(),
                        );
                        return Ok(StepResult::Running);
                    }
                    scene.remove_action_node_next_idx(BtType::BtTypeQuest, quest_id, node.id);
                }
            }
            if action_failed {
                if let Some(scene) = ctx.scene.as_deref_mut() {
                    scene.release_occupations_for_node_bt(BtType::BtTypeQuest, quest_id, node.id);
                    scene.remove_action_node_next_idx(BtType::BtTypeQuest, quest_id, node.id);
                }
                if push_updates {
                    ctx.sink.push(
                        UpdateNodeStatusNotify::MSG_ID,
                        &UpdateNodeStatusNotify {
                            TreeOwnerId: quest_id,
                            TreeIncId: i64::from(quest_id),
                            NodeId: node.id,
                            Status: Some(NodeStatus::CompletedFailed),
                        },
                    );
                }
                return Ok(StepResult::Failed);
            }
            finish_non_child_node(ctx, quest_id, node, push_updates)?;
            Ok(StepResult::Completed)
        }
        "Condition" => {
            let wait_true = node
                .data
                .get("WaitUntilTrue")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let ok = if let Some(cb) = node.data.get("Condition") {
                condition::eval_inline_condition_block(
                    &ctx.make_eval_context_for_quest(quest_id),
                    cb,
                )
            } else {
                true
            };
            if ok {
                finish_non_child_node(ctx, quest_id, node, push_updates)?;
                return Ok(StepResult::Completed);
            }
            Ok(if wait_true {
                StepResult::Running
            } else {
                StepResult::Failed
            })
        }
        "ConditionSelector" => {
            let mut active_slot_cid: Option<i32> = None;
            let pending_client_results =
                json_bool(node.data.get("PendingClientResults")).unwrap_or(false);
            if let Some(Value::Array(slots)) = node.data.get("Slots") {
                let existing_active = ctx.quest_comp.info.find_active_quest(quest_id).and_then(|aq| {
                    slots.iter().find_map(|slot| {
                        let cid = slot
                            .as_object()?
                            .get("Node")?
                            .as_object()?
                            .get("Id")
                            .and_then(|v| json_int(Some(v)))?;
                        is_node_or_subtree_active(aq, nodes, cid).then_some(cid)
                    })
                });
                let mut failed_active: Option<i32> = None;
                if let Some(cid) = existing_active
                    && let Some(cnode) = find_node_by_id(nodes, cid)
                {
                    let res = step_node_inner(
                        ctx,
                        quest_id,
                        nodes,
                        cnode,
                        push_updates,
                        steps,
                        defer_next_reach,
                    )?;
                    match res {
                        StepResult::Completed => {
                            deactivate_other_selector_slots(
                                ctx,
                                quest_id,
                                nodes,
                                slots,
                                Some(cid),
                                push_updates,
                            )?;
                            finish_non_child_node(ctx, quest_id, node, push_updates)?;
                            return Ok(StepResult::Completed);
                        }
                        StepResult::Running | StepResult::QuestEnded => {
                            deactivate_other_selector_slots(
                                ctx,
                                quest_id,
                                nodes,
                                slots,
                                Some(cid),
                                push_updates,
                            )?;
                            return Ok(res);
                        }
                        StepResult::Failed => {
                            let paused_in_slot = pending_client_results
                                && ctx.scene.as_deref().is_some_and(|s| {
                                    let paused = s.paused_action_node_ids_for_bt(
                                        BtType::BtTypeQuest,
                                        quest_id,
                                    );
                                    crate::helpers::save_block::has_paused_node_in_subtree(
                                        nodes,
                                        cid,
                                        &paused,
                                    )
                                });
                            if paused_in_slot {
                                return Ok(StepResult::Running);
                            }
                            failed_active = Some(cid);
                        }
                    }
                }
                for slot in slots {
                    let Value::Object(sobj) = slot else {
                        continue;
                    };
                    let Some(Value::Object(sn)) = sobj.get("Node") else {
                        continue;
                    };
                    let Some(cid) = json_int(sn.get("Id")) else {
                        continue;
                    };
                    if failed_active == Some(cid) {
                        continue;
                    }
                    let pass = sobj.get("Condition").is_none_or(|sc| {
                        condition::eval_inline_condition_block(
                            &ctx.make_eval_context_for_quest(quest_id),
                            sc,
                        )
                    });
                    if !pass {
                        continue;
                    }
                    let Some(cnode) = find_node_by_id(nodes, cid) else {
                        continue;
                    };
                    let res = step_node_inner(
                        ctx,
                        quest_id,
                        nodes,
                        cnode,
                        push_updates,
                        steps,
                        defer_next_reach,
                    )?;
                    match res {
                        StepResult::Completed => {
                            deactivate_other_selector_slots(
                                ctx,
                                quest_id,
                                nodes,
                                slots,
                                Some(cid),
                                push_updates,
                            )?;
                            finish_non_child_node(ctx, quest_id, node, push_updates)?;
                            return Ok(StepResult::Completed);
                        }
                        StepResult::Running | StepResult::QuestEnded => {
                            active_slot_cid = Some(cid);
                            deactivate_other_selector_slots(
                                ctx,
                                quest_id,
                                nodes,
                                slots,
                                Some(cid),
                                push_updates,
                            )?;
                            if res == StepResult::QuestEnded {
                                return Ok(res);
                            }
                            break;
                        }
                        StepResult::Failed => continue,
                    }
                }
                if active_slot_cid.is_none() {
                    deactivate_other_selector_slots(ctx, quest_id, nodes, slots, None, push_updates)?;
                    if slots.len() <= 1 {
                        finish_non_child_node(ctx, quest_id, node, push_updates)?;
                        return Ok(StepResult::Completed);
                    }
                    if find_node_by_id(nodes, node.parent_id)
                        .is_some_and(|p| p.node_type == "Select")
                    {
                        return Ok(StepResult::Failed);
                    }
                }
            } else {
                finish_non_child_node(ctx, quest_id, node, push_updates)?;
                return Ok(StepResult::Completed);
            }
            Ok(StepResult::Running)
        }
        "Repeater" => {
            let cd_key = repeater_cooldown_key(-quest_id, node.id);
            let max_repeat = node
                .data
                .get("MaxRepeatTimes")
                .and_then(|v| json_int(Some(v)))
                .unwrap_or(0);
            let mut ran_exit_selector_slot = false;
            let mut exit_slot_attempts = 0u8;
            while *steps < MAX_STEPS_PER_ADVANCE {
                let cur_cnt = ctx
                    .scene
                    .as_deref()
                    .and_then(|s| s.repeater_counts.get(&cd_key).copied())
                    .unwrap_or(0);
                let ec_ok = node.data.get("ExitCondition").is_some_and(|ec| {
                    condition::eval_inline_condition_block(
                        &ctx.make_eval_context_for_quest(quest_id),
                        ec,
                    )
                });
                let max_ok = max_repeat > 0 && cur_cnt >= max_repeat;
                let exit_ok = ec_ok || max_ok;
                let exit_slot_cid = if ec_ok
                    && !max_ok
                    && !ran_exit_selector_slot
                    && exit_slot_attempts < 2
                {
                    quest_repeater_has_ready_exit_selector_slot(ctx, quest_id, nodes, node.id)
                } else {
                    None
                };
                if exit_ok && exit_slot_cid.is_none() {
                    if let Some(scene) = ctx.scene.as_deref_mut() {
                        scene.lp_repeater_cooldowns.remove(&cd_key);
                        scene.repeater_counts.remove(&cd_key);
                    }
                    deactivate_subtree(ctx, quest_id, nodes, node.id, push_updates)?;
                    finish_non_child_node(ctx, quest_id, node, push_updates)?;
                    return Ok(StepResult::Completed);
                }
                if exit_slot_cid.is_some() {
                    exit_slot_attempts += 1;
                } else if let Some(scene) = ctx.scene.as_deref()
                    && let Some(&ready_ms) = scene.lp_repeater_cooldowns.get(&cd_key)
                    && now_millis() < ready_ms
                {
                    return Ok(StepResult::Running);
                }
                let mut any_child = false;
                let mut child_completed = false;
                for child in nodes {
                    if child.parent_id != node.id {
                        continue;
                    }
                    any_child = true;
                    let res = step_node_inner(
                        ctx,
                        quest_id,
                        nodes,
                        child,
                        push_updates,
                        steps,
                        defer_next_reach,
                    )?;
                    if res == StepResult::QuestEnded {
                        return Ok(StepResult::QuestEnded);
                    }
                    if res == StepResult::Completed {
                        child_completed = true;
                        break;
                    }
                    if let Some(target_cid) = exit_slot_cid
                        && is_quest_subtree_child_quests_finished(ctx, quest_id, nodes, target_cid)
                    {
                        if let Some(scene) = ctx.scene.as_deref_mut() {
                            scene.lp_repeater_cooldowns.remove(&cd_key);
                            scene.repeater_counts.remove(&cd_key);
                        }
                        deactivate_subtree(ctx, quest_id, nodes, node.id, push_updates)?;
                        finish_non_child_node(ctx, quest_id, node, push_updates)?;
                        return Ok(StepResult::Completed);
                    }
                    return Ok(StepResult::Running);
                }
                if !any_child {
                    if let Some(scene) = ctx.scene.as_deref_mut() {
                        scene.lp_repeater_cooldowns.remove(&cd_key);
                        scene.repeater_counts.remove(&cd_key);
                    }
                    finish_non_child_node(ctx, quest_id, node, push_updates)?;
                    return Ok(StepResult::Completed);
                }
                if !child_completed {
                    return Ok(StepResult::Running);
                }
                let new_cnt = ctx
                    .scene
                    .as_deref_mut()
                    .map(|scene| {
                        let next = scene.repeater_counts.get(&cd_key).copied().unwrap_or(0) + 1;
                        scene.repeater_counts.insert(cd_key, next);
                        next
                    })
                    .unwrap_or(0);
                let iter_wait_ms = executed_quest_subtree_wait_delay_ms(ctx, quest_id, nodes, node.id);
                if let Some(target_cid) = exit_slot_cid
                    && ctx
                        .quest_comp
                        .info
                        .find_active_quest(quest_id)
                        .is_some_and(|aq| aq.finished_nodes.contains(&target_cid))
                {
                    ran_exit_selector_slot = true;
                }
                reset_quest_subtree_finished_nodes(ctx, quest_id, nodes, node.id);
                if max_repeat > 0 && new_cnt >= max_repeat {
                    if let Some(scene) = ctx.scene.as_deref_mut() {
                        scene.lp_repeater_cooldowns.remove(&cd_key);
                        scene.repeater_counts.remove(&cd_key);
                    }
                    finish_non_child_node(ctx, quest_id, node, push_updates)?;
                    return Ok(StepResult::Completed);
                }
                if exit_slot_cid.is_none()
                    && !ran_exit_selector_slot
                    && iter_wait_ms > 0
                    && let Some(scene) = ctx.scene.as_deref_mut()
                {
                    scene
                        .lp_repeater_cooldowns
                        .insert(cd_key, now_millis() + iter_wait_ms);
                    return Ok(StepResult::Running);
                }
            }
            Ok(StepResult::Running)
        }
        "ChildQuest" => step_child_quest(ctx, quest_id, nodes, node, push_updates, defer_next_reach),
        _ => {
            finish_non_child_node(ctx, quest_id, node, push_updates)?;
            Ok(StepResult::Completed)
        }
    }
}

fn executed_quest_subtree_wait_delay_ms<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    quest_id: i32,
    nodes: &[NodeEntry],
    parent_id: i32,
) -> i64 {
    let Some(aq) = ctx.quest_comp.info.find_active_quest(quest_id) else {
        return 0;
    };
    let mut total_ms = 0i64;
    for child in nodes {
        if child.parent_id != parent_id || !aq.finished_nodes.contains(&child.id) {
            continue;
        }
        if let Value::Object(obj) = &child.data {
            total_ms += action_list_wait_delay_ms(obj.get("Actions"));
            total_ms += action_list_wait_delay_ms(obj.get("FinishActions"));
            if let Some(single) = obj.get("Action") {
                total_ms += wait_action_delay_ms(single);
            }
        }
        total_ms += executed_quest_subtree_wait_delay_ms(ctx, quest_id, nodes, child.id);
    }
    total_ms
}

fn quest_repeater_has_ready_exit_selector_slot<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    quest_id: i32,
    nodes: &[NodeEntry],
    repeater_id: i32,
) -> Option<i32> {
    let aq = ctx.quest_comp.info.find_active_quest(quest_id)?;
    let cs = nodes
        .iter()
        .find(|n| n.parent_id == repeater_id && n.node_type == "ConditionSelector")?;
    let Some(Value::Array(slots)) = cs.data.get("Slots") else {
        return None;
    };
    let mut matched_cid: Option<i32> = None;
    for slot in slots {
        let Value::Object(sobj) = slot else {
            continue;
        };
        let Some(cid) = sobj
            .get("Node")
            .and_then(Value::as_object)
            .and_then(|sn| json_int(sn.get("Id")))
        else {
            continue;
        };
        let pass = sobj.get("Condition").is_none_or(|sc| {
            condition::eval_inline_condition_block(&ctx.make_eval_context_for_quest(quest_id), sc)
        });
        if pass {
            matched_cid = Some(cid);
            break;
        }
    }
    let slot_cid = matched_cid?;
    let mut stack = vec![slot_cid];
    let mut visited = 0usize;
    let mut found_ready_with_actions = false;
    while let Some(nid) = stack.pop() {
        let Some(n) = find_node_by_id(nodes, nid) else {
            continue;
        };
        visited += 1;
        if visited > 64 {
            return None;
        }
        if matches!(n.node_type.as_str(), "AlwaysFalse" | "QuestFailed") {
            continue;
        }
        if n.node_type == "ChildQuest" {
            if aq.finished_nodes.contains(&n.id) {
                continue;
            }
            if !should_auto_complete_child_quest(ctx, quest_id, n) {
                return None;
            }
            let obj = n.data.as_object();
            let has_acts = obj.is_some_and(|o| {
                o.get("EnterActions")
                    .and_then(Value::as_array)
                    .is_some_and(|a| !a.is_empty())
                    || o.get("FinishActions")
                        .and_then(Value::as_array)
                        .is_some_and(|a| !a.is_empty())
            });
            let has_blocking_flow = obj
                .and_then(|o| o.get("EnterActions"))
                .and_then(Value::as_array)
                .is_some_and(|arr| arr.iter().any(is_sync_play_flow_action));
            if has_blocking_flow {
                return None;
            }
            if has_acts {
                found_ready_with_actions = true;
            }
        } else {
            for child in nodes {
                if child.parent_id == nid {
                    stack.push(child.id);
                }
            }
        }
    }
    found_ready_with_actions.then_some(slot_cid)
}

fn is_quest_subtree_child_quests_finished<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    quest_id: i32,
    nodes: &[NodeEntry],
    root_id: i32,
) -> bool {
    let Some(aq) = ctx.quest_comp.info.find_active_quest(quest_id) else {
        return false;
    };
    let mut stack = vec![root_id];
    let mut visited = 0usize;
    let mut saw_child_quest = false;
    while let Some(nid) = stack.pop() {
        let Some(n) = find_node_by_id(nodes, nid) else {
            continue;
        };
        visited += 1;
        if visited > 64 {
            return false;
        }
        if matches!(n.node_type.as_str(), "AlwaysFalse" | "QuestFailed") {
            continue;
        }
        if n.node_type == "ChildQuest" {
            saw_child_quest = true;
            if !aq.finished_nodes.contains(&n.id) {
                return false;
            }
        } else {
            for child in nodes {
                if child.parent_id == nid {
                    stack.push(child.id);
                }
            }
        }
    }
    saw_child_quest
}

pub fn is_low_memory_scene_switch_node(node: &NodeEntry) -> bool {
    get_child_condition(&node.data).is_some_and(|cond| {
        json_str(cond.get("Type")) == Some("ProgramSpecialProcess")
            && cond
                .get("SpecialProcess")
                .and_then(Value::as_object)
                .is_some_and(|sp| json_str(sp.get("Type")) == Some("LowMemorySceneSwitch"))
    })
}

pub fn maybe_push_low_memory_scene_switch_notify<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    node: &NodeEntry,
) -> bool {
    let Some(cond) = get_child_condition(&node.data) else {
        return false;
    };
    if json_str(cond.get("Type")) != Some("ProgramSpecialProcess") {
        return false;
    }
    let Some(sp) = cond.get("SpecialProcess").and_then(Value::as_object) else {
        return false;
    };
    if json_str(sp.get("Type")) != Some("LowMemorySceneSwitch") {
        return false;
    }
    let mut img_path = String::new();
    let mut is_switch_hlod = false;
    if let Some(Value::Array(ops)) = sp.get("Operations") {
        for op in ops {
            let Some(obj) = op.as_object() else {
                continue;
            };
            match json_str(obj.get("Type")) {
                Some("AssignLoadingBackground") if img_path.is_empty() => {
                    if let Some(p) = json_str(obj.get("ImagePath")) {
                        img_path = p.to_string();
                    }
                }
                Some("DisableHLOD") => {
                    is_switch_hlod = json_bool(obj.get("IsDisable")).unwrap_or(true);
                }
                _ => {}
            }
        }
    }
    ctx.sink.push(
        LowMemoryChangeSceneStartNotify::MSG_ID,
        &LowMemoryChangeSceneStartNotify {
            IsSwitchHLOD: is_switch_hlod,
            AssignLoadingBackgroundImagePath: img_path.into_bytes(),
        },
    );
    true
}

fn step_child_quest<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
    nodes: &[NodeEntry],
    node: &NodeEntry,
    push_updates: bool,
    defer_next_reach: &mut bool,
) -> io::Result<StepResult> {
    let Some(aq_ptr) = ctx.quest_comp.info.find_active_quest_mut(quest_id) else {
        return Ok(StepResult::QuestEnded);
    };
    let newly_entered = aq_ptr.mark_node_active(node.id);

    if newly_entered {
        let prev_deferred_reach = std::mem::take(defer_next_reach);
        if push_updates {
            push_ancestor_activations(ctx, quest_id, nodes, node.parent_id);
            push_node_status(
                ctx,
                quest_id,
                node.id,
                NodeStatus::Activate,
                ChildQuestNodeStatus::Progress,
            )?;
        }
        let mut defer_same_tick_reach = false;
        if let Some(Value::Array(acts)) = node.data.get("EnterActions") {
            defer_same_tick_reach = actions_have_transition_or_teleport(node.data.get("EnterActions"));
            let mut cbs = super::action_callbacks::<S>();
            if push_updates {
                cbs.bt_level_event = Some(crate::scene::PendingBtLevelEventMeta {
                    ctx_type: GameCtxType::ChildQuestNodeEnterAction,
                    full_actions: acts.clone(),
                    start_offset: 0,
                    condition_index: None,
                });
            } else {
                // Suppress PlayFlow during NoopSink pre-passes so ghost active flows cannot block post-load flows.
                cbs.start_flow = None;
                cbs.start_flow_state = None;
            }
            quest_actions::execute_action_list(ctx, &mut cbs, quest_id, node.id, acts)?;
        }
        on_enter_child_quest_special(ctx, quest_id, node, push_updates)?;
        let enter_fp = run_node_fix_processor_for_bt(
            ctx,
            BtType::BtTypeQuest,
            quest_id,
            node,
            &["OnStartAction", "OnActivated"],
            push_updates,
        )?;
        if !ctx.quest_comp.info.has_active_quest(quest_id) {
            return Ok(StepResult::QuestEnded);
        }
        if enter_fp.finish_condition {
            complete_child_quest_without_advance(ctx, quest_id, node, push_updates)?;
            if has_blocking_active_flow_for_node(ctx, quest_id, node.id) {
                return Ok(StepResult::Running);
            }
            return Ok(StepResult::Completed);
        }
        let is_reach_area = super::triggers::get_child_condition(&node.data)
            .and_then(|c| json_str(c.get("Type")))
            == Some("ReachArea");
        let scene_loading = ctx.scene.as_deref().is_some_and(|s| {
            s.pending_transition_instance_id.is_some()
                || (is_reach_area
                    && (s.is_scene_loading_or_transitioning()
                        || s.is_client_teleport_in_flight(now_millis())))
        });
        if defer_same_tick_reach || (is_reach_area && prev_deferred_reach) || scene_loading {
            return Ok(StepResult::Running);
        }
    }

    let can_dispatch_low_mem = push_updates
        && ctx
            .scene
            .as_deref()
            .is_some_and(|s| s.scene_loading_finished && !s.is_scene_loading_or_transitioning());
    if can_dispatch_low_mem && is_low_memory_scene_switch_node(node) {
        if !newly_entered {
            let _ = maybe_push_low_memory_scene_switch_notify(ctx, node);
        }
        if let Some(pc) = ctx.progress_comp.as_deref_mut()
            && pc.info.mark_claim(&format!("quest_psp:{quest_id}:{}", node.id))
        {
            ctx.save_progress_dirty()?;
        }
    }

    let mut satisfied_now = should_auto_complete_child_quest(ctx, quest_id, node);
    if !satisfied_now {
        let fp = run_node_fix_processor_for_bt(
            ctx,
            BtType::BtTypeQuest,
            quest_id,
            node,
            &["OnProgress", "Default"],
            push_updates,
        )?;
        if !ctx.quest_comp.info.has_active_quest(quest_id) {
            return Ok(StepResult::QuestEnded);
        }
        if fp.finish_condition {
            satisfied_now = true;
        } else if fp.ran_any {
            satisfied_now = should_auto_complete_child_quest(ctx, quest_id, node);
        }
    }
    if satisfied_now {
        complete_child_quest_without_advance(ctx, quest_id, node, push_updates)?;
        if has_blocking_active_flow_for_node(ctx, quest_id, node.id) {
            return Ok(StepResult::Running);
        }
        return Ok(StepResult::Completed);
    }
    if let Some(scene) = ctx.scene.as_deref_mut() {
        scene.arm_stuck_checks_for_node(
            BtType::BtTypeQuest,
            quest_id,
            node.id,
            &node.data,
            now_millis(),
        );
    }
    Ok(StepResult::Running)
}

fn has_pending_wait_for_quest<S: PushSink + ?Sized>(ctx: &QuestContext<'_, S>, quest_id: i32) -> bool {
    ctx.scene.as_deref().is_some_and(|s| {
        s.pending_deferred_actions.iter().any(|e| {
            e.bt_type == BtType::BtTypeQuest && e.quest_id == quest_id && e.wait_due_ms.is_some()
        })
    })
}

fn has_blocking_active_flow_for_node<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    quest_id: i32,
    node_id: i32,
) -> bool {
    ctx.scene.as_deref().is_some_and(|s| {
        s.has_pending_or_deferred_flow_for_bt_node(BtType::BtTypeQuest, quest_id, node_id)
    })
}

fn action_node_signaled_failure<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    quest_id: i32,
    node: &NodeEntry,
    items: &[Value],
) -> bool {
    if node.data.get("Result").and_then(Value::as_bool) == Some(false)
        || node
            .data
            .get("Action")
            .and_then(|a| a.get("Result"))
            .and_then(Value::as_bool)
            == Some(false)
        || items.iter().any(|item| {
            item.get("Result").and_then(Value::as_bool) == Some(false)
                || item.get("Success").and_then(Value::as_bool) == Some(false)
        })
    {
        return true;
    }
    ctx.progress_comp
        .as_deref()
        .is_some_and(|pc| pc.info.get_key_int(&format!("action_result:{quest_id}:{}", node.id)) < 0)
}

pub fn ensure_active_quest_timers_scheduled<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<()> {
    let now_ms = now_millis();
    let active_snap = ctx.quest_comp.info.active_quests.clone();
    let mut newly_scheduled: Vec<(i32, i32, String, i64)> = Vec::new();
    if let Some(scene) = ctx.scene.as_deref_mut() {
        for aq in &active_snap {
            let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(aq.quest_id) else {
                continue;
            };
            for &nid in &aq.active_nodes {
                if scene.quest_timers.contains(aq.quest_id, nid) {
                    continue;
                }
                let Some(node) = find_node_by_id(&nodes, nid) else {
                    continue;
                };
                if node.node_type != "ChildQuest" {
                    continue;
                }
                let Some(cond) = get_child_condition(&node.data) else {
                    continue;
                };
                if let Some(delay_ms) = parse_timer_delay_ms(cond)
                    && delay_ms > 0
                {
                    let due_ms = now_ms + delay_ms;
                    let flow_due_ms = scene.wall_to_flow_timestamp(due_ms, now_ms);
                    let ttype = child_quest_timer_type(cond);
                    scene.quest_timers.upsert(QuestTimerEntry {
                        quest_id: aq.quest_id,
                        node_id: nid,
                        due_ms,
                    });
                    scene.upsert_bt_timer(
                        aq.quest_id,
                        i64::from(aq.quest_id),
                        nid,
                        ttype,
                        due_ms,
                    );
                    newly_scheduled.push((
                        aq.quest_id,
                        nid,
                        ttype.to_string(),
                        flow_due_ms,
                    ));
                }
            }
        }
    }
    for (qid, nid, timer_type, due_ms) in newly_scheduled {
        push_bt_timer_info(ctx.sink, BtType::BtTypeQuest, qid, nid, &timer_type, due_ms);
    }
    if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx) {
        level_play::ensure_active_timers_scheduled(&mut lp_ctx)?;
    }
    Ok(())
}

pub fn on_timers_due<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    now_ms: i64,
) -> io::Result<()> {
    if ctx.scene.is_none() {
        return Ok(());
    }
    let mut progressed = false;

    loop {
        let due = ctx.scene.as_deref_mut().and_then(|s| {
            let bt_timers = &s.bt_timers;
            s.quest_timers.pop_due_unless(now_ms, |e| {
                crate::scene::Scene::slice_has_paused_bt_timer(
                    bt_timers,
                    BtType::BtTypeQuest,
                    e.quest_id,
                    e.node_id,
                )
            })
        });
        let Some(due) = due else {
            break;
        };
        let Some(aq) = ctx.quest_comp.info.find_active_quest(due.quest_id) else {
            continue;
        };
        if !aq.is_node_active(due.node_id) {
            continue;
        }
        let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(due.quest_id) else {
            continue;
        };
        let Some(node) = find_node_by_id(&nodes, due.node_id).cloned() else {
            continue;
        };
        complete_child_quest(ctx, due.quest_id, &nodes, &node)?;
        progressed = true;
    }

    loop {
        let due = ctx.scene.as_deref_mut().and_then(|s| {
            let bt_timers = &s.bt_timers;
            s.lp_timers.pop_due_unless(now_ms, |e| {
                crate::scene::Scene::slice_has_paused_bt_timer(
                    bt_timers,
                    BtType::BtTypeLevelPlay,
                    e.quest_id,
                    e.node_id,
                )
            })
        });
        let Some(due) = due else {
            break;
        };
        if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx)
            && level_play::on_timer_due(&mut lp_ctx, due.quest_id, due.node_id)?
        {
            progressed = true;
        }
    }

    loop {
        let due = ctx.scene.as_deref_mut().and_then(|s| {
            let bt_timers = &s.bt_timers;
            s.fail_timers.pop_due_unless(now_ms, |e| {
                let (real_node_id, _) = decode_fail_timer_key(e.node_id);
                crate::scene::Scene::slice_has_paused_bt_timer(
                    bt_timers,
                    BtType::BtTypeQuest,
                    e.quest_id,
                    real_node_id,
                )
            })
        });
        let Some(due) = due else {
            break;
        };
        let (real_node_id, timer_kind) = decode_fail_timer_key(due.node_id);
        let Some(aq) = ctx.quest_comp.info.find_active_quest(due.quest_id).cloned() else {
            continue;
        };
        let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(due.quest_id) else {
            continue;
        };
        let Some(fnode) = find_node_by_id(&nodes, real_node_id) else {
            continue;
        };
        if aq.is_node_finished(fnode.id)
            || (fnode.parent_id > 0 && aq.is_node_finished(fnode.parent_id))
        {
            continue;
        }
        let monitor_nodes = active_monitor_nodes_for_quest(ctx, due.quest_id, &aq);
        if !is_subtree_active_for_monitor(&nodes, &monitor_nodes, fnode.parent_id) {
            continue;
        }
        let blocking_quest_flow_active = ctx.scene.as_deref().is_some_and(|s| {
            s.has_any_active_blocking_flow()
                || (s.active_flow_inc_id != 0
                    && s.active_flow_bt_type == BtType::BtTypeQuest
                    && s.active_flow_quest_id == due.quest_id)
        });
        let has_spatial_fail = timer_kind == FailTimerKind::Main
            && fnode
                .data
                .get("FailedCondition")
                .and_then(Value::as_object)
                .is_some_and(|fc| {
                    !fc.contains_key("Timer")
                        && !fc.contains_key("SneakPlayCondition")
                        && (fc.contains_key("EntityDistanceLimiting")
                            || fc.contains_key("RangeLimiting"))
                });
        let is_spatial_timer = has_spatial_fail
            || matches!(
                timer_kind,
                FailTimerKind::RangeLimiting | FailTimerKind::EntityDistance
            );
        if blocking_quest_flow_active && is_spatial_timer {
            continue;
        }
        let fail_reason = if is_spatial_timer {
            FailReason::OutRangeFail
        } else {
            FailReason::TimeoutFail
        };
        rollback_quest_to_node(ctx, due.quest_id, real_node_id, fail_reason, false)?;
        progressed = true;
    }

    loop {
        let due = ctx.scene.as_deref_mut().and_then(|s| {
            let bt_timers = &s.bt_timers;
            s.lp_fail_timers.pop_due_unless(now_ms, |e| {
                crate::scene::Scene::slice_has_paused_bt_timer(
                    bt_timers,
                    BtType::BtTypeLevelPlay,
                    e.quest_id,
                    e.node_id,
                )
            })
        });
        let Some(due) = due else {
            break;
        };
        if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx)
            && level_play::on_fail_timer_due(&mut lp_ctx, due.quest_id, due.node_id)?
        {
            progressed = true;
        }
    }

    let due_repeaters: Vec<i64> = ctx
        .scene
        .as_deref_mut()
        .map(|scene| {
            let keys: Vec<i64> = scene
                .lp_repeater_cooldowns
                .iter()
                .filter_map(|(&k, &ready_ms)| (ready_ms <= now_ms).then_some(k))
                .collect();
            for k in &keys {
                scene.lp_repeater_cooldowns.remove(k);
            }
            keys
        })
        .unwrap_or_default();
    for cd_key in due_repeaters {
        let owner = (cd_key >> 32) as i32;
        if owner < 0 {
            let qid = -owner;
            if ctx.quest_comp.info.has_active_quest(qid) {
                advance_quest_tree(ctx, qid, true)?;
                progressed = true;
            }
        } else if owner > 0
            && !ctx.quest_comp.info.completed_level_plays.contains(&owner)
            && ctx.quest_comp.info.progress.entered_level_plays.contains(&owner)
            && let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx)
        {
            let _ = crate::helpers::level_play::step_entered_tree_by_id(&mut lp_ctx, owner)?;
        }
    }

    let due_role_grace_lps: Vec<i32> = ctx
        .scene
        .as_deref_mut()
        .map(|s| s.pop_due_lp_role_exit_grace_owners(now_ms))
        .unwrap_or_default();
    for owner in due_role_grace_lps {
        if owner > 0
            && !ctx.quest_comp.info.completed_level_plays.contains(&owner)
            && ctx.quest_comp.info.progress.entered_level_plays.contains(&owner)
            && let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx)
        {
            let _ = crate::helpers::level_play::step_entered_tree_by_id(&mut lp_ctx, owner)?;
        }
    }

    let mut drained_any_wait = false;
    for pass in 0..16 {
        let due_wait_actions = ctx
            .scene
            .as_deref_mut()
            .map(|s| s.pop_due_wait_actions_with_filter(now_ms, pass == 0))
            .unwrap_or_default();
        if due_wait_actions.is_empty() {
            break;
        }
        drained_any_wait = true;
        let mut lp_wait_recheck_ids = Vec::new();
        let mut quest_wait_recheck_ids = Vec::new();
        for entry in due_wait_actions {
            let mut cbs = super::action_callbacks::<S>();
            cbs.bt_type = entry.bt_type;
            cbs.self_entity_config_id = entry.self_entity_config_id;
            let meta_opt = entry.level_event_meta.clone();
            cbs.bt_level_event = meta_opt.clone();
            if entry.bt_type == BtType::BtTypeLevelPlay && entry.quest_id > 0 {
                lp_wait_recheck_ids.push(entry.quest_id);
            } else if entry.bt_type == BtType::BtTypeQuest && entry.quest_id > 0 {
                append_unique_int(&mut quest_wait_recheck_ids, entry.quest_id);
            }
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
                push_bt_level_events_for_slice_with_cond(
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
            progressed = true;
        }
        for qid in quest_wait_recheck_ids {
            if ctx.quest_comp.info.has_active_quest(qid) {
                advance_quest_tree(ctx, qid, true)?;
            }
        }
        if !lp_wait_recheck_ids.is_empty()
            && let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx)
        {
            for lpid in lp_wait_recheck_ids {
                let _ = crate::helpers::level_play::step_entered_tree_by_id(&mut lp_ctx, lpid)?;
            }
        }
    }
    let should_clear_black_screen = ctx.scene.as_deref().is_some_and(|s| {
        s.client_black_screen_open
            && !s.client_black_screen_keep_after_tree_end
            && now_ms >= s.client_black_screen_min_hold_until_ms
            && !s.has_any_active_blocking_flow()
            && !s.has_pending_black_screen_transition()
            && !s.is_scene_loading_or_transitioning()
            && !s.has_any_paused_action_node()
            && !super::should_defer_auto_black_screen_clear(
                ctx.assets,
                ctx.quest_comp,
                ctx.progress_comp.as_deref(),
                s,
                now_ms,
            )
            && (drained_any_wait
                || (s.client_black_screen_auto_clearable
                    && s.client_black_screen_opened_ms > 0
                    && now_ms.saturating_sub(s.client_black_screen_opened_ms) >= 3_500))
    });
    if should_clear_black_screen {
        if let Some(scene) = ctx.scene.as_deref_mut() {
            scene.clear_client_black_screen_flags();
            scene.record_fade_out_pushed();
        }
        ctx.sink.push(
            FlowServerSkipNotify::MSG_ID,
            &FlowServerSkipNotify {
                FadeOutScreen: true,
                ..Default::default()
            },
        );
    }

    if let Some(lp_ctx_check) = LevelPlayContext::from_quest_ctx(ctx) {
        drop(lp_ctx_check);
    }
    if crate::helpers::alert::tick_alert_areas(ctx, now_ms)? {
        progressed = true;
    }
    let due_state_changes = ctx
        .scene
        .as_deref_mut()
        .map(|s| s.drain_due_state_changes(now_ms))
        .unwrap_or_default();
    if !due_state_changes.is_empty() {
        let cbs = crate::helpers::quest_engine::action_callbacks::<S>();
        let map_id = ctx.scene.as_deref().map_or(0, |s| s.instance_id);
        for item in due_state_changes {
            let cur_state = ctx
                .quest_comp
                .info
                .get_entity_state_in_map(
                    map_id,
                    item.entity_config_id,
                    quest_actions::is_multi_map_entity(ctx.assets, item.entity_config_id),
                )
                .unwrap_or("");
            if item.expected_from_state.is_empty() || cur_state == item.expected_from_state {
                let _ = crate::helpers::quest_actions::apply_entity_state_change(
                    ctx,
                    &cbs,
                    item.entity_config_id as i32,
                    &item.target_state,
                );
                crate::helpers::quest_engine::events::on_condition_state_changed(ctx)?;
                progressed = true;
            }
        }
    }
    let due_delayed_actions = ctx
        .scene
        .as_deref_mut()
        .map(|s| s.drain_due_delayed_actions(now_ms))
        .unwrap_or_default();
    if !due_delayed_actions.is_empty() {
        for batch in due_delayed_actions {
            let mut cbs = crate::helpers::quest_engine::action_callbacks::<S>();
            cbs.bt_type = batch.bt_type;
            quest_actions::execute_state_actions_with_wait(
                ctx,
                &mut cbs,
                batch.owner_id,
                batch.node_id,
                batch.self_entity_config_id,
                &batch.actions,
            )?;
            progressed = true;
        }
    }
    if ctx
        .scene
        .as_deref()
        .and_then(|s| s.world_controller_next_due_ms)
        .is_some_and(|due| due <= now_ms)
    {
        if let Some(scene) = ctx.scene.as_deref_mut() {
            scene.world_controller_next_due_ms = None;
        }
        crate::helpers::world_controllers::tick_world_controllers(ctx)?;
        progressed = true;
    }
    let popped_ban_lifts = ctx
        .scene
        .as_deref_mut()
        .map(|s| s.pop_due_ban_input_lifts(now_ms))
        .unwrap_or_default();
    if !popped_ban_lifts.is_empty() {
        let should_clear_ban = ctx.scene.as_deref().is_some_and(|scene| {
            let cur_owner = scene.operation_restriction_owner_quest;
            let still_has_same_owner = cur_owner != 0
                && scene
                    .ban_input_lift_deadlines
                    .iter()
                    .any(|&(_, oid, _)| oid == cur_owner);
            !still_has_same_owner
                && (cur_owner == 0
                    || popped_ban_lifts.iter().any(|&(_, oid)| oid == cur_owner))
        });
        if should_clear_ban {
            quest_actions::clear_operation_restriction_if_active(ctx);
            progressed = true;
        }
    }

    let aq_snap: Vec<(i32, Vec<i32>)> = ctx
        .quest_comp
        .info
        .active_quests
        .iter()
        .map(|aq| (aq.quest_id, aq.active_nodes.clone()))
        .collect();
    for (qid, active_ids) in aq_snap {
        if !active_ids.is_empty()
            && let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(qid)
            && tick_stuck_checks_for_bt(ctx, BtType::BtTypeQuest, qid, &nodes, &active_ids, now_ms)?
        {
            progressed = true;
        }
    }
    let lp_snap = ctx.quest_comp.info.progress.entered_level_plays.clone();
    for lp_id in lp_snap {
        if let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id) {
            let active_ids: Vec<i32> = nodes
                .iter()
                .filter(|n| {
                    crate::helpers::level_play::is_lp_node_active_pub(
                        ctx.progress_comp.as_deref(),
                        lp_id,
                        n.id,
                    )
                })
                .map(|n| n.id)
                .collect();
            if !active_ids.is_empty()
                && tick_stuck_checks_for_bt(
                    ctx,
                    BtType::BtTypeLevelPlay,
                    lp_id,
                    &nodes,
                    &active_ids,
                    now_ms,
                )?
            {
                progressed = true;
            }
        }
    }

    if progressed {
        finalize_progression(ctx)?;
    }
    Ok(())
}

fn tick_stuck_checks_for_bt<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    bt_type: BtType,
    owner_id: i32,
    nodes: &[NodeEntry],
    active_ids: &[i32],
    now_ms: i64,
) -> io::Result<bool> {
    let mut fired_any = false;
    let bt_key = bt_type as u8;
    for &nid in active_ids {
        let Some(node) = find_node_by_id(nodes, nid) else {
            continue;
        };
        let Some(Value::Array(checks)) = node.data.get("StuckCheck") else {
            continue;
        };
        for (idx, entry) in checks.iter().enumerate() {
            let Some(obj) = entry.as_object() else {
                continue;
            };
            let max_times = json_int(obj.get("MaxTriggerTimes")).unwrap_or(1).max(1);
            let interval_ms = json_float(obj.get("TriggerInterval"))
                .map(|s| (f64::from(s) * 1000.0).round().max(1_000.0) as i64)
                .unwrap_or(10_000);
            let state_key = (bt_key, owner_id, nid, idx);
            let should_eval = {
                let Some(scene) = ctx.scene.as_deref_mut() else {
                    break;
                };
                match scene.stuck_check_states.get(&state_key).copied() {
                    None => {
                        scene
                            .stuck_check_states
                            .insert(state_key, (now_ms + interval_ms, 0));
                        false
                    }
                    Some((due_ms, fired)) => fired < max_times && now_ms >= due_ms,
                }
            };
            if !should_eval {
                continue;
            }
            let cond_ok = {
                let eval_ctx = ctx.make_eval_context_for_bt(bt_type, owner_id);
                let range_ok = match obj.get("RangeEntities") {
                    Some(Value::Array(arr)) if !arr.is_empty() => {
                        let range_cond = serde_json::json!({
                            "Type": "CheckInRange",
                            "RangeEntities": Value::Array(arr.clone()),
                            "InRange": true
                        });
                        condition::eval_single_inline_condition(&eval_ctx, &range_cond)
                    }
                    _ => true,
                };
                range_ok
                    && obj.get("Condition").is_none_or(|c| {
                        c.is_null() || condition::eval_inline_condition_block(&eval_ctx, c)
                    })
            };
            if let Some(scene) = ctx.scene.as_deref_mut()
                && let Some(st) = scene.stuck_check_states.get_mut(&state_key)
            {
                st.0 = now_ms + interval_ms;
                if cond_ok {
                    st.1 += 1;
                }
            }
            if cond_ok && let Some(Value::Array(acts)) = obj.get("Actions") {
                let mut cbs = crate::helpers::quest_engine::action_callbacks::<S>();
                cbs.bt_type = bt_type;
                quest_actions::execute_action_list(ctx, &mut cbs, owner_id, nid, acts)?;
                fired_any = true;
            }
        }
    }
    Ok(fired_any)
}

fn on_enter_child_quest_special<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
    node: &NodeEntry,
    push_updates: bool,
) -> io::Result<()> {
    if quest_id == PROLOGUE_QUEST_ID && matches!(node.id, 155 | 10 | 14 | 91 | 182 | 131) {
        let mut sc = ctx.scene.as_deref_mut();
        let mut rc = ctx.role_comp.as_deref_mut();
        if let (Some(scene), Some(role_comp)) = (sc.as_deref_mut(), rc.as_deref_mut()) {
            let _ = crate::helpers::trial_roles::sync_prologue_yangyang_live(
                scene,
                ctx.fs,
                ctx.assets,
                ctx.sink,
                ctx.events,
                role_comp,
                ctx.weapon_comp,
                ctx.echo_comp,
                ctx.quest_comp,
            );
        }
    }
    if let Some(cond) = get_child_condition(&node.data)
        && json_str(cond.get("Type")) == Some("AwakeAndLoadEntity")
    {
        let _ = quest_actions::ensure_awake_and_load_targets_awakened(ctx, cond);
    }
    if !should_auto_complete_child_quest(ctx, quest_id, node) {
        hide_revealed_do_interact_replacements_while_active(ctx, node)?;
        spawn_node_target_entities(ctx, quest_id, node);
        if let Some(scene) = ctx.scene.as_deref_mut() {
            push_do_interact_options_for_node(scene, ctx.sink, quest_id, node, None)?;
        }
    }

    let Some(cond) = get_child_condition(&node.data) else {
        return Ok(());
    };
    let Some(ctype) = json_str(cond.get("Type")) else {
        return Ok(());
    };

    if let Some(delay_ms) = parse_timer_delay_ms(cond) {
        let mut new_due_ms = None;
        if delay_ms > 0
            && let Some(scene) = ctx.scene.as_deref_mut()
            && !scene.quest_timers.contains(quest_id, node.id)
        {
            let now_ms = now_millis();
            let due_ms = now_ms + delay_ms;
            scene.quest_timers.upsert(QuestTimerEntry {
                quest_id,
                node_id: node.id,
                due_ms,
            });
            scene.upsert_bt_timer(
                quest_id,
                i64::from(quest_id),
                node.id,
                child_quest_timer_type(cond),
                due_ms,
            );
            new_due_ms = Some(scene.wall_to_flow_timestamp(due_ms, now_ms));
        }
        if push_updates && let Some(due_ms) = new_due_ms {
            push_bt_timer_info(
                ctx.sink,
                BtType::BtTypeQuest,
                quest_id,
                node.id,
                child_quest_timer_type(cond),
                due_ms,
            );
        }
        return Ok(());
    }

    if ctype == "PlayFlow"
        && !(quest_id == PROLOGUE_QUEST_ID && node.id == 19)
        && let Some(Value::Object(flow_val)) = cond.get("Flow")
    {
        let can_start_now = ctx
            .scene
            .as_deref()
            .is_some_and(|s| !s.is_scene_loading_or_transitioning())
            && super::should_auto_start_play_flow_for_quest(ctx, quest_id)
            && super::play_flow_node_matches_current_scene(ctx, quest_id, None, node, flow_val);
        let already_running = ctx.scene.as_deref().is_some_and(|s| {
            s.is_flow_active_for_node(BtType::BtTypeQuest, quest_id, node.id)
                || s.async_flows.iter().any(|af| {
                    af.bt_type == BtType::BtTypeQuest
                        && af.quest_id == quest_id
                        && af.node_id == node.id
                })
        });
        if can_start_now && !already_running {
            start_flow_from_obj(ctx, quest_id, node.id, flow_val)?;
        }
    } else if push_updates
        && ctx
            .scene
            .as_deref()
            .is_some_and(|s| s.scene_loading_finished && !s.is_scene_loading_or_transitioning())
        && maybe_push_low_memory_scene_switch_notify(ctx, node)
    {
        // LowMemorySceneSwitch only arms ForceClientTravel + LoadingTexturePathOverride on the
        // client until the next SetPlayerPos/LoadWorld finishes, so quest progression cannot wait
        // on LowMemoryChangeSceneFinishRequest before advancing to the node that triggers travel.
    }
    Ok(())
}

pub fn complete_child_quest<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
    _nodes: &[NodeEntry],
    node: &NodeEntry,
) -> io::Result<()> {
    complete_child_quest_without_advance(ctx, quest_id, node, true)?;
    if has_blocking_active_flow_for_node(ctx, quest_id, node.id) {
        return Ok(());
    }
    advance_quest_tree(ctx, quest_id, true)
}

fn has_other_active_quest_timer_of_type(
    scene: &Scene,
    nodes: &[NodeEntry],
    quest_id: i32,
    exclude_node_id: i32,
    timer_type: &str,
) -> bool {
    scene.quest_timers.entries().iter().any(|e| {
        e.quest_id == quest_id
            && e.node_id != exclude_node_id
            && find_node_by_id(nodes, e.node_id).and_then(child_quest_timer_type_opt)
                == Some(timer_type)
    }) || scene.fail_timers.entries().iter().any(|e| {
        let (real_node_id, kind) = decode_fail_timer_key(e.node_id);
        e.quest_id == quest_id
            && real_node_id != exclude_node_id
            && find_node_by_id(nodes, real_node_id)
                .is_some_and(|n| fail_timer_type_for_kind(&n.data, kind) == timer_type)
    })
}

#[allow(clippy::too_many_arguments)]
fn notify_quest_node_timer_stopped<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
    nodes: &[NodeEntry],
    node: &NodeEntry,
    child_cancelled: bool,
    fail_cancelled: bool,
    was_active: bool,
    push_updates: bool,
) {
    let tree_inc_id = i64::from(quest_id);
    if (child_cancelled || was_active)
        && let Some(tt) = child_quest_timer_type_opt(node)
    {
        if let Some(scene) = ctx.scene.as_deref_mut() {
            scene.remove_bt_timer(quest_id, tree_inc_id, tt);
        }
        let still_running = ctx.scene.as_deref().is_some_and(|s| {
            has_other_active_quest_timer_of_type(s, nodes, quest_id, node.id, tt)
        });
        if push_updates && !still_running {
            push_bt_timer_cancel(ctx.sink, BtType::BtTypeQuest, quest_id, node.id, tt);
        }
    }
    let fail_tt = if fail_cancelled {
        Some(quest_failed_timer_type(&node.data))
    } else if was_active {
        quest_failed_timer_type_opt(node)
    } else {
        None
    };
    if let Some(tt) = fail_tt {
        if let Some(scene) = ctx.scene.as_deref_mut() {
            scene.remove_bt_timer(quest_id, tree_inc_id, tt);
        }
        let still_running = ctx.scene.as_deref().is_some_and(|s| {
            has_other_active_quest_timer_of_type(s, nodes, quest_id, node.id, tt)
        });
        if push_updates && !still_running {
            push_bt_timer_cancel(ctx.sink, BtType::BtTypeQuest, quest_id, node.id, tt);
        }
    }
}

pub(super) fn cancel_and_notify_all_quest_timers<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
    push_updates: bool,
) {
    let Some(scene) = ctx.scene.as_deref_mut() else {
        return;
    };
    let tree_inc_id = i64::from(quest_id);
    let cancelled_child = scene.quest_timers.cancel_quest_returning(quest_id);
    let cancelled_fail = scene.fail_timers.cancel_quest_returning(quest_id);
    let mut cancelled_bt: Vec<(String, i32)> = Vec::new();
    scene.bt_timers.retain(|t| {
        if t.owner_id == quest_id && t.inc_id == tree_inc_id {
            cancelled_bt.push((t.timer_type.clone(), t.node_id));
            false
        } else {
            true
        }
    });
    if !push_updates
        || (cancelled_child.is_empty() && cancelled_fail.is_empty() && cancelled_bt.is_empty())
    {
        return;
    }
    let nodes = ctx
        .assets
        .quest_nodes
        .get_owner_nodes(quest_id)
        .unwrap_or_default();
    let mut seen_types: HashSet<String> = HashSet::new();
    for entry in cancelled_child {
        if let Some(tt) =
            find_node_by_id(&nodes, entry.node_id).and_then(child_quest_timer_type_opt)
            && seen_types.insert(tt.to_string())
        {
            push_bt_timer_cancel(ctx.sink, BtType::BtTypeQuest, quest_id, entry.node_id, tt);
        }
    }
    for entry in cancelled_fail {
        let (real_node_id, kind) = decode_fail_timer_key(entry.node_id);
        let tt = find_node_by_id(&nodes, real_node_id)
            .map_or("CountDownChallenge", |n| fail_timer_type_for_kind(&n.data, kind));
        if seen_types.insert(tt.to_string()) {
            push_bt_timer_cancel(ctx.sink, BtType::BtTypeQuest, quest_id, real_node_id, tt);
        }
    }
    for (tt, node_id) in cancelled_bt {
        if seen_types.insert(tt.clone()) {
            push_bt_timer_cancel(ctx.sink, BtType::BtTypeQuest, quest_id, node_id, &tt);
        }
    }
}

pub fn complete_child_quest_without_advance<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
    node: &NodeEntry,
    push_updates: bool,
) -> io::Result<()> {
    let cancelled = ctx
        .scene
        .as_deref_mut()
        .is_some_and(|scene| scene.quest_timers.cancel(quest_id, node.id));
    remove_do_interact_options_for_node(ctx, quest_id, node.id);
    if !ctx.quest_comp.info.mark_node_finished(quest_id, node.id) {
        return Ok(());
    }
    if cancelled || child_quest_timer_type_opt(node).is_some() {
        let nodes = ctx
            .assets
            .quest_nodes
            .get_owner_nodes(quest_id)
            .unwrap_or_default();
        notify_quest_node_timer_stopped(
            ctx,
            quest_id,
            &nodes,
            node,
            cancelled,
            false,
            true,
            push_updates,
        );
    }
    if push_updates {
        push_node_status(
            ctx,
            quest_id,
            node.id,
            NodeStatus::CompletedSuccess,
            ChildQuestNodeStatus::Finished,
        )?;
    }
    run_node_finish_effects_with_updates(ctx, quest_id, node, push_updates)?;
    grant_quest_node_reward_once(ctx, quest_id, node.id, node.reward_id)?;
    let _ = run_node_fix_processor_for_bt(
        ctx,
        BtType::BtTypeQuest,
        quest_id,
        node,
        &["OnFinishAction"],
        push_updates,
    )?;
    if let Some(scene) = ctx.scene.as_deref_mut() {
        scene.clear_fix_actions_for_node(BtType::BtTypeQuest, quest_id, node.id);
        scene.clear_stuck_checks_for_node(BtType::BtTypeQuest, quest_id, node.id);
    }
    crate::helpers::level_ai::evaluate_spawned_level_ai_entities(ctx)
}

pub(crate) fn grant_quest_node_reward_once<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
    node_id: i32,
    reward_id: i32,
) -> io::Result<()> {
    if reward_id <= 0 {
        return Ok(());
    }
    if quest_id > 0 && node_id > 0 {
        let claim_key = format!("qreward:{quest_id}:{node_id}");
        let newly_claimed = ctx
            .progress_comp
            .as_deref_mut()
            .is_none_or(|pc| pc.info.mark_claim(&claim_key));
        if !newly_claimed {
            return Ok(());
        }
        if ctx.progress_comp.is_some() {
            ctx.save_progress_dirty()?;
        }
    }
    let _ = reward::grant_drop_package(&mut ctx.make_reward_context(), reward_id, 6003)?;
    Ok(())
}

pub fn finish_non_child_node<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
    node: &NodeEntry,
    push_updates: bool,
) -> io::Result<()> {
    if let Some(scene) = ctx.scene.as_deref_mut() {
        scene.release_occupations_for_node_bt(BtType::BtTypeQuest, quest_id, node.id);
        scene.clear_stuck_checks_for_node(BtType::BtTypeQuest, quest_id, node.id);
    }
    grant_quest_node_reward_once(ctx, quest_id, node.id, node.reward_id)?;
    if !ctx.quest_comp.info.has_active_quest(quest_id) {
        return Ok(());
    }
    ctx.quest_comp.info.mark_node_finished(quest_id, node.id);

    if push_updates {
        ctx.sink.push(
            UpdateNodeStatusNotify::MSG_ID,
            &UpdateNodeStatusNotify {
                TreeOwnerId: quest_id,
                TreeIncId: i64::from(quest_id),
                NodeId: node.id,
                Status: Some(NodeStatus::CompletedSuccess),
            },
        );
    }
    if let Some(Value::Object(occ)) = node.data.get("OccupationConfig")
        && let Some(Value::Array(exit_acts)) = occ.get("ExitActions")
        && !exit_acts.is_empty()
    {
        execute_actions(ctx, quest_id, node.id, exit_acts)?;
    }
    run_node_finish_effects_with_updates(ctx, quest_id, node, push_updates)?;
    crate::helpers::level_ai::evaluate_spawned_level_ai_entities(ctx)
}

pub fn run_node_finish_effects<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
    node: &NodeEntry,
) -> io::Result<()> {
    run_node_finish_effects_with_updates(ctx, quest_id, node, true)
}

fn run_node_finish_effects_with_updates<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
    node: &NodeEntry,
    push_updates: bool,
) -> io::Result<()> {
    if let Some(Value::Array(acts)) = node.data.get("FinishActions") {
        let mut cbs = super::action_callbacks::<S>();
        if push_updates && node.node_type == "ChildQuest" {
            cbs.bt_level_event = Some(crate::scene::PendingBtLevelEventMeta {
                ctx_type: GameCtxType::ChildQuestNodeFinishAction,
                full_actions: acts.clone(),
                start_offset: 0,
                condition_index: None,
            });
        } else if push_updates && node.node_type == "QuestSucceed" {
            cbs.client_level_events_pushed = true;
        }
        quest_actions::execute_action_list(ctx, &mut cbs, quest_id, node.id, acts)?;
    }
    cleanup_finished_do_interact_temp_entities(ctx, node)?;
    Ok(())
}

pub fn check_node_occupation_and_save_pub<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    bt_type: BtType,
    owner_id: i32,
    node: &NodeEntry,
    push_updates: bool,
) -> io::Result<bool> {
    Ok(check_node_occupation_and_save(ctx, bt_type, owner_id, node, push_updates)?.is_some())
}

pub fn eval_quest_failed_condition_pub<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    owner_id: i32,
    node: &NodeEntry,
    player_pos_opt: Option<[f32; 3]>,
    fail_queue: &mut QuestTimerQueue,
) -> io::Result<Option<FailReason>> {
    eval_quest_failed_condition(
        ctx,
        BtType::BtTypeQuest,
        owner_id,
        node,
        player_pos_opt,
        fail_queue,
    )
}

pub fn eval_quest_failed_condition_for_bt_pub<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    bt_type: BtType,
    owner_id: i32,
    node: &NodeEntry,
    player_pos_opt: Option<[f32; 3]>,
    fail_queue: &mut QuestTimerQueue,
) -> io::Result<Option<FailReason>> {
    eval_quest_failed_condition(ctx, bt_type, owner_id, node, player_pos_opt, fail_queue)
}

fn check_node_occupation_and_save<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    bt_type: BtType,
    quest_id: i32,
    node: &NodeEntry,
    push_updates: bool,
) -> io::Result<Option<StepResult>> {
    if ctx.scene.is_none() || !node.data.is_object() {
        return Ok(None);
    }

    if let Some(Value::Object(occ)) = node.data.get("OccupationConfig") {
        let reclaim = json_bool(occ.get("ReclaimOccupationWhenEnter")).unwrap_or(false);
        if let Some(Value::Array(occ_list)) = occ.get("Occupations")
            && !occ_list.is_empty()
            && let Some(scene) = ctx.scene.as_deref_mut()
        {
            let bt_inc_id = crate::helpers::quest_types::bt_tree_inc_id(bt_type, quest_id);
            let mut conflicts = Vec::new();
            for item in occ_list {
                let Some(res_name) = json_str(Some(item)) else {
                    continue;
                };
                if !reclaim
                    && let Some(conf) = scene.find_occupation_conflict_for_bt(
                        res_name,
                        bt_type,
                        quest_id,
                        bt_inc_id,
                    )
                {
                    conflicts.push(OccupationPbInfo {
                        ResourceName: conf.resource_name.as_bytes().to_vec(),
                        NodeId: conf.node_id,
                        IncId: conf.inc_id,
                    });
                }
            }
            if !conflicts.is_empty() {
                if push_updates {
                    ctx.sink.push(
                        BtSuspendNotify::MSG_ID,
                        &BtSuspendNotify {
                            NodeId: node.id,
                            SuspendType: SuspendType::Occupation.to_i32(),
                            OccupationInfo: conflicts,
                            TreeOwnerId: quest_id,
                            TreeIncId: bt_inc_id,
                            IsScreenOccupy: false,
                        },
                    );
                }
                return Ok(Some(StepResult::Running));
            }
            for item in occ_list {
                let Some(res_name) = json_str(Some(item)) else {
                    continue;
                };
                scene.upsert_occupation(
                    bt_type,
                    quest_id,
                    bt_inc_id,
                    node.id,
                    res_name,
                );
            }
        }
    }

    if let Some(Value::Object(save_val)) = node.data.get("SaveConfig") {
        if let Some(scene) = ctx.scene.as_deref_mut() {
            match bt_type {
                BtType::BtTypeLevelPlay => {
                    if scene.last_server_rollback_lp_id == quest_id {
                        if scene.rollback_enter_lp_ckpt_id == 0 {
                            scene.rollback_enter_lp_ckpt_id = node.id;
                        } else if scene.rollback_enter_lp_ckpt_id != node.id {
                            scene.clear_server_rollback_enter_state(bt_type, quest_id);
                        }
                    }
                }
                _ => {
                    if scene.last_server_rollback_quest_id == quest_id {
                        if scene.rollback_enter_quest_ckpt_id == 0 {
                            scene.rollback_enter_quest_ckpt_id = node.id;
                        } else if scene.rollback_enter_quest_ckpt_id != node.id {
                            scene.clear_server_rollback_enter_state(bt_type, quest_id);
                        }
                    }
                }
            }
        }
        let lp_save_key = (bt_type == BtType::BtTypeLevelPlay)
            .then(|| format!("lp_save_entered:{quest_id}:{}", node.id));
        let already_entered_lp = lp_save_key.as_ref().is_some_and(|key| {
            ctx.progress_comp
                .as_deref()
                .is_some_and(|pc| pc.info.has_claim(key))
        });
        let already_entered_quest = bt_type == BtType::BtTypeQuest
            && ctx.quest_comp.info.find_active_quest(quest_id).is_some_and(|aq| {
                ctx.assets
                    .quest_nodes
                    .get_owner_nodes(quest_id)
                    .ok()
                    .is_some_and(|nodes| {
                        crate::helpers::save_block::has_entered_descendant(
                            &nodes,
                            node.id,
                            &aq.active_nodes,
                            &aq.finished_nodes,
                        )
                    })
            });
        let already_entered = already_entered_lp || already_entered_quest;
        let newly_entered = !already_entered
            && ctx
                .scene
                .as_deref_mut()
                .is_some_and(|scene| scene.mark_save_node_entered_for_bt(bt_type, quest_id, node.id));
        if newly_entered {
            if let Some(ref key) = lp_save_key
                && ctx
                    .progress_comp
                    .as_deref_mut()
                    .is_some_and(|pc| pc.info.mark_claim(key))
            {
                let _ = ctx.save_progress_dirty();
            }
            if let Some(Value::Array(init_acts)) = save_val.get("InitConditionActions")
                && !init_acts.is_empty()
            {
                let mut cbs = super::action_callbacks::<S>();
                cbs.bt_type = bt_type;
                for (cond_idx, entry) in init_acts.iter().enumerate() {
                    let Some(obj) = entry.as_object() else {
                        continue;
                    };
                    if obj.get("Name").is_some() {
                        quest_actions::execute_action(ctx, &mut cbs, quest_id, node.id, entry)?;
                        continue;
                    }
                    let cond_ok = {
                        let eval_ctx = ctx.make_eval_context_for_bt(bt_type, quest_id);
                        obj.get("Condition").is_none_or(|c| {
                            c.is_null() || condition::eval_inline_condition_block(&eval_ctx, c)
                        })
                    };
                    if cond_ok
                        && let Some(Value::Array(acts)) =
                            obj.get("Action").or_else(|| obj.get("Actions"))
                    {
                        if push_updates {
                            let cond_i32 = i32::try_from(cond_idx).ok();
                            cbs.bt_level_event = Some(crate::scene::PendingBtLevelEventMeta {
                                ctx_type: GameCtxType::CompositionConditionEnterAction,
                                full_actions: acts.clone(),
                                start_offset: 0,
                                condition_index: cond_i32,
                            });
                            push_bt_level_events_first_slice_with_cond(
                                ctx,
                                bt_type,
                                quest_id,
                                node.id,
                                GameCtxType::CompositionConditionEnterAction,
                                cond_i32,
                                acts,
                            )?;
                        }
                        quest_actions::execute_action_list(ctx, &mut cbs, quest_id, node.id, acts)?;
                        cbs.bt_level_event = None;
                    }
                }
            }
            if let Some(Value::Array(enter_acts)) = save_val.get("EnterActions")
                && !enter_acts.is_empty()
            {
                let mut cbs = super::action_callbacks::<S>();
                cbs.bt_type = bt_type;
                if push_updates {
                    cbs.bt_level_event = Some(crate::scene::PendingBtLevelEventMeta {
                        ctx_type: GameCtxType::CompositionEnterAction,
                        full_actions: enter_acts.clone(),
                        start_offset: 0,
                        condition_index: None,
                    });
                    push_bt_level_events_first_slice(
                        ctx,
                        bt_type,
                        quest_id,
                        node.id,
                        GameCtxType::CompositionEnterAction,
                        enter_acts,
                    )?;
                }
                quest_actions::execute_action_list(ctx, &mut cbs, quest_id, node.id, enter_acts)?;
            }
        } else if already_entered
            && let Some(scene) = ctx.scene.as_deref_mut()
        {
            scene.mark_save_node_entered_for_bt(bt_type, quest_id, node.id);
        }
    }

    Ok(None)
}

const FAIL_TIMER_RANGE_OFFSET: i32 = 1_000_000_000;
const FAIL_TIMER_DIST_OFFSET: i32 = 1_500_000_000;
const FAIL_TIMER_SNEAK_OFFSET: i32 = 1_800_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FailTimerKind {
    Main,
    RangeLimiting,
    EntityDistance,
    Sneak,
}

pub(crate) fn encode_fail_timer_key(node_id: i32, kind: FailTimerKind) -> i32 {
    match kind {
        FailTimerKind::Main => node_id,
        FailTimerKind::RangeLimiting => node_id.saturating_add(FAIL_TIMER_RANGE_OFFSET),
        FailTimerKind::EntityDistance => node_id.saturating_add(FAIL_TIMER_DIST_OFFSET),
        FailTimerKind::Sneak => node_id.saturating_add(FAIL_TIMER_SNEAK_OFFSET),
    }
}

pub(crate) fn decode_fail_timer_key(key_node_id: i32) -> (i32, FailTimerKind) {
    if key_node_id >= FAIL_TIMER_SNEAK_OFFSET {
        (key_node_id - FAIL_TIMER_SNEAK_OFFSET, FailTimerKind::Sneak)
    } else if key_node_id >= FAIL_TIMER_DIST_OFFSET {
        (
            key_node_id - FAIL_TIMER_DIST_OFFSET,
            FailTimerKind::EntityDistance,
        )
    } else if key_node_id >= FAIL_TIMER_RANGE_OFFSET {
        (
            key_node_id - FAIL_TIMER_RANGE_OFFSET,
            FailTimerKind::RangeLimiting,
        )
    } else {
        (key_node_id, FailTimerKind::Main)
    }
}

pub(crate) fn fail_timer_type_for_kind<'a>(node_data: &'a Value, kind: FailTimerKind) -> &'a str {
    match kind {
        FailTimerKind::RangeLimiting => "FailedNodeOutRangeTimerType",
        FailTimerKind::EntityDistance => "NpcFarAwayOutRangeTimerType",
        FailTimerKind::Main | FailTimerKind::Sneak => quest_failed_timer_type(node_data),
    }
}

pub(crate) fn find_fail_timer_due_ms(
    queue: &QuestTimerQueue,
    owner_id: i32,
    node_id: i32,
    timer_type: &str,
) -> Option<i64> {
    let kinds: &[FailTimerKind] = match timer_type {
        "FailedNodeOutRangeTimerType" => &[FailTimerKind::RangeLimiting],
        "NpcFarAwayOutRangeTimerType" => &[FailTimerKind::EntityDistance],
        "" => &[
            FailTimerKind::Main,
            FailTimerKind::RangeLimiting,
            FailTimerKind::EntityDistance,
            FailTimerKind::Sneak,
        ],
        _ => &[FailTimerKind::Main, FailTimerKind::Sneak],
    };
    for &kind in kinds {
        if let Some(due) = queue.get_due_ms(owner_id, encode_fail_timer_key(node_id, kind)) {
            return Some(due);
        }
    }
    None
}

pub(crate) fn shift_fail_timer_due_ms(
    queue: &mut QuestTimerQueue,
    owner_id: i32,
    node_id: i32,
    timer_type: &str,
    delta_ms: i64,
) -> bool {
    let kinds: &[FailTimerKind] = match timer_type {
        "FailedNodeOutRangeTimerType" => &[FailTimerKind::RangeLimiting],
        "NpcFarAwayOutRangeTimerType" => &[FailTimerKind::EntityDistance],
        "" => &[
            FailTimerKind::Main,
            FailTimerKind::RangeLimiting,
            FailTimerKind::EntityDistance,
            FailTimerKind::Sneak,
        ],
        _ => &[FailTimerKind::Main, FailTimerKind::Sneak],
    };
    let mut shifted = false;
    for &kind in kinds {
        let key_id = encode_fail_timer_key(node_id, kind);
        if queue.shift_due_ms_for(owner_id, key_id, delta_ms).is_some() {
            shifted = true;
        }
    }
    shifted
}

pub(crate) fn cancel_fail_timers_for_node(
    queue: &mut QuestTimerQueue,
    owner_id: i32,
    node_id: i32,
) -> bool {
    let c_main = queue.cancel(owner_id, encode_fail_timer_key(node_id, FailTimerKind::Main));
    let c_range = queue.cancel(
        owner_id,
        encode_fail_timer_key(node_id, FailTimerKind::RangeLimiting),
    );
    let c_dist = queue.cancel(
        owner_id,
        encode_fail_timer_key(node_id, FailTimerKind::EntityDistance),
    );
    let c_sneak = queue.cancel(owner_id, encode_fail_timer_key(node_id, FailTimerKind::Sneak));
    c_main || c_range || c_dist || c_sneak
}

fn eval_quest_failed_condition<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    bt_type: BtType,
    quest_id: i32,
    node: &NodeEntry,
    player_pos_opt: Option<[f32; 3]>,
    fail_queue: &mut QuestTimerQueue,
) -> io::Result<Option<FailReason>> {
    let Some(Value::Object(fc)) = node.data.get("FailedCondition") else {
        return Ok(None);
    };
    let blocking_quest_flow_active = bt_type == BtType::BtTypeQuest
        && ctx.scene.as_deref().is_some_and(|s| {
            let now_ms = now_millis();
            s.has_any_active_blocking_flow()
                || s.is_scene_loading_or_transitioning()
                || s.is_client_teleport_in_flight(now_ms)
                || (s.active_flow_inc_id != 0
                    && s.active_flow_bt_type == BtType::BtTypeQuest
                    && s.active_flow_quest_id == quest_id)
        });

    let main_timer_key = encode_fail_timer_key(node.id, FailTimerKind::Main);
    let range_timer_key = encode_fail_timer_key(node.id, FailTimerKind::RangeLimiting);
    let dist_timer_key = encode_fail_timer_key(node.id, FailTimerKind::EntityDistance);
    let sneak_timer_key = if fc.contains_key("Timer") {
        encode_fail_timer_key(node.id, FailTimerKind::Sneak)
    } else {
        node.id
    };

    if let Some(Value::Object(tval)) = fc.get("Timer") {
        let secs = json_float(tval.get("Time")).unwrap_or(0.0);
        if secs.is_finite() && secs > 0.0 && !fail_queue.contains(quest_id, main_timer_key) {
            let delay_ms = (f64::from(secs) * 1000.0).round() as i64;
            fail_queue.upsert(QuestTimerEntry {
                quest_id,
                node_id: main_timer_key,
                due_ms: now_millis() + delay_ms,
            });
        }
    }

    if let Some(Value::Object(rl_val)) = fc.get("RangeLimiting") {
        if blocking_quest_flow_active {
            fail_queue.cancel(quest_id, range_timer_key);
        } else {
            let pt_obj = rl_val.get("Point").and_then(|p| p.as_object());
        let range = json_float(rl_val.get("Range")).unwrap_or(0.0);
        let has_point = pt_obj.is_some_and(|pt| {
            let px = json_float(pt.get("X")).unwrap_or(0.0);
            let py = json_float(pt.get("Y")).unwrap_or(0.0);
            let pz = json_float(pt.get("Z")).unwrap_or(0.0);
            range > 0.0 && (px != 0.0 || py != 0.0 || pz != 0.0)
        });
        let range_entities = rl_val
            .get("RangeEntities")
            .and_then(|v| v.as_array())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let has_entities = !range_entities.is_empty();
        if has_point || has_entities {
            let ppos_opt = player_pos_opt.or_else(|| {
                condition::current_player_pos_3d(&ctx.make_eval_context_for_bt(bt_type, quest_id))
            });
            if let Some(ppos) = ppos_opt
                && let Some(scene_ref) = ctx.scene.as_deref()
            {
                let point_inside = if has_point && let Some(pt) = pt_obj {
                    let px = json_float(pt.get("X")).unwrap_or(0.0);
                    let py = json_float(pt.get("Y")).unwrap_or(0.0);
                    let pz = json_float(pt.get("Z")).unwrap_or(0.0);
                    let dx = ppos[0] - px;
                    let dy = ppos[1] - py;
                    let dz = ppos[2] - pz;
                    (dx * dx + dy * dy + dz * dz) <= (range * range)
                } else {
                    false
                };
                let map_id = ctx.assets.resolve_map_config_id(scene_ref.instance_id);
                let mut any_valid_entity = false;
                let mut entity_inside = false;
                for reid_val in range_entities {
                    let Some(reid) = reid_val.as_i64().filter(|&v| v > 0) else {
                        continue;
                    };
                    let Some(lcfg) = ctx.assets.find_level_entity(map_id, reid) else {
                        continue;
                    };
                    let mut comps = lcfg.ComponentsData.clone();
                    if let Some(tpl) = ctx.assets.find_template_config(&lcfg.BlueprintType) {
                        tpl.ComponentsData.merge_into(&mut comps);
                    }
                    let Some(rc) = comps.RangeComponent.as_ref().filter(|rc| !rc.Disabled.unwrap_or(false)) else {
                        continue;
                    };
                    let Some(shape) = rc.Shape.as_ref() else {
                        continue;
                    };
                    let (ent_pos, ent_rot) = if let Ok(reid32) = i32::try_from(reid)
                        && let Some(nid) = scene_ref.find_entity_net_id_by_config_id(reid32)
                        && let Some(ent) = scene_ref.entity(nid)
                        && let Some(loc) = ent.position
                    {
                        (loc.location, loc.rotation)
                    } else if let Some(wpos) = entity_world_pos(&lcfg) {
                        (wpos, sonoro_gamesv_data::asset_indexes::entity_world_rot(&lcfg))
                    } else {
                        continue;
                    };
                    any_valid_entity = true;
                    let extra = rc.ExtraRange.unwrap_or(0.0).max(0.0);
                    if condition::is_pos_inside_range_shape_with_extra(
                        ppos, ent_pos, ent_rot, shape, 0.0, 0.0, extra,
                    ) {
                        entity_inside = true;
                        break;
                    }
                }
                if (has_point || any_valid_entity)
                    && let Some(scene) = ctx.scene.as_deref_mut()
                {
                    let inside = point_inside || entity_inside;
                    let entered_marker_id = node.id + 1_000_000_000;
                    if inside {
                        scene.mark_save_node_entered_for_bt(bt_type, quest_id, entered_marker_id);
                        if rl_val.get("OverRangeCountdown").is_some() {
                            fail_queue.cancel(quest_id, range_timer_key);
                        }
                    } else if scene.has_save_node_entered_for_bt(bt_type, quest_id, entered_marker_id) {
                        let countdown = json_float(rl_val.get("OverRangeCountdown")).unwrap_or(0.0);
                        if countdown > 0.0 {
                            if !fail_queue.contains(quest_id, range_timer_key) {
                                let delay_ms = (f64::from(countdown) * 1000.0).round() as i64;
                                fail_queue.upsert(QuestTimerEntry {
                                    quest_id,
                                    node_id: range_timer_key,
                                    due_ms: now_millis() + delay_ms,
                                });
                            }
                        } else {
                            return Ok(Some(FailReason::OutRangeFail));
                        }
                    }
                }
            }
        }
        }
    }

    if let Some(Value::Object(cv_val)) = fc.get("CompareVar")
        && super::triggers::eval_compare_var_list_bt(ctx, bt_type, quest_id, cv_val)
    {
        return Ok(Some(FailReason::CompareVarFail));
    }

    if let Some(Value::Object(edl_val)) = fc.get("EntityDistanceLimiting") {
        if blocking_quest_flow_active {
            fail_queue.cancel(quest_id, dist_timer_key);
        } else {
            let target_eid = json_int(edl_val.get("EntityId")).unwrap_or(0);
            let max_dist = json_float(edl_val.get("MaxDistance")).unwrap_or(0.0);
            if target_eid > 0 && max_dist > 0.0 {
                let riding_target = ctx
                    .progress_comp
                    .as_deref()
                    .is_some_and(|pc| pc.info.get_key_int("vehicle:cur") == i64::from(target_eid))
                    || ctx.scene.as_deref().is_some_and(|sc| {
                        sc.find_entity_net_id_by_config_id(target_eid)
                            .and_then(|nid| sc.entity(nid))
                            .and_then(|e| e.vehicle.as_ref())
                            .is_some_and(|v| v.occupied)
                    });
                let entered_marker_id = node.id + 1_500_000_000;
                if riding_target {
                    if let Some(scene) = ctx.scene.as_deref_mut() {
                        scene.mark_save_node_entered_for_bt(bt_type, quest_id, entered_marker_id);
                        if edl_val.get("OverMaxCountdown").is_some() {
                            fail_queue.cancel(quest_id, dist_timer_key);
                        }
                    }
                } else {
                    let missing_after_tracking = ctx.scene.as_deref().is_some_and(|sc| {
                        if sc.find_entity_net_id_by_config_id(target_eid).is_some() {
                            return false;
                        }
                        let hidden = ctx.quest_comp.info.is_entity_hidden_in_map(
                            sc.instance_id,
                            target_eid,
                            quest_actions::is_multi_map_entity(ctx.assets, i64::from(target_eid)),
                        );
                        hidden || sc.has_save_node_entered_for_bt(bt_type, quest_id, entered_marker_id)
                    });
                    if missing_after_tracking {
                        fail_queue.cancel(quest_id, dist_timer_key);
                    } else {
                        let ppos_opt = player_pos_opt.or_else(|| {
                            condition::current_player_pos_3d(&ctx.make_eval_context_for_bt(bt_type, quest_id))
                        });
                        let epos_opt = resolve_scene_or_asset_entity_pos_3d(ctx, target_eid);
                        if let (Some(ppos), Some(epos)) = (ppos_opt, epos_opt)
                            && let Some(scene) = ctx.scene.as_deref_mut()
                        {
                            let dx = ppos[0] - epos[0];
                            let dy = ppos[1] - epos[1];
                            let dz = ppos[2] - epos[2];
                            let inside = (dx * dx + dy * dy + dz * dz) <= (max_dist * max_dist);
                            if inside {
                                scene.mark_save_node_entered_for_bt(bt_type, quest_id, entered_marker_id);
                                if edl_val.get("OverMaxCountdown").is_some() {
                                    fail_queue.cancel(quest_id, dist_timer_key);
                                }
                            } else if scene.has_save_node_entered_for_bt(bt_type, quest_id, entered_marker_id) {
                                let countdown = json_float(edl_val.get("OverMaxCountdown")).unwrap_or(0.0);
                                if countdown > 0.0 {
                                    if !fail_queue.contains(quest_id, dist_timer_key) {
                                        let delay_ms = (f64::from(countdown) * 1000.0).round() as i64;
                                        fail_queue.upsert(QuestTimerEntry {
                                            quest_id,
                                            node_id: dist_timer_key,
                                            due_ms: now_millis() + delay_ms,
                                        });
                                    }
                                } else {
                                    return Ok(Some(FailReason::OutRangeFail));
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if let Some(Value::Object(edc_val)) = fc.get("EntityDeathCondition")
        && let Some(Value::Array(eids_val)) = edc_val.get("EntityIds")
    {
        for v in eids_val {
            let Some(eid) = json_int(Some(v)) else {
                continue;
            };
            if eid <= 0 {
                continue;
            }
            if bt_type == BtType::BtTypeLevelPlay {
                if ctx
                    .scene
                    .as_deref()
                    .is_some_and(|s| s.has_lp_killed_entity(quest_id, eid))
                {
                    return Ok(Some(FailReason::EntityDieFail));
                }
            } else if ctx
                .quest_comp
                .info
                .find_active_quest(quest_id)
                .is_some_and(|aq| aq.has_killed_entity(eid))
            {
                return Ok(Some(FailReason::EntityDieFail));
            }
            if let Some(hp_pct) = entity_hp_percent(ctx, eid)
                && hp_pct <= 0.0
            {
                return Ok(Some(FailReason::EntityDieFail));
            }
        }
    }

    if let Some(Value::Object(esc_val)) = fc.get("EntityStateCondition")
        && let Some(Value::Array(conds_val)) = esc_val.get("Conditions")
    {
        for item in conds_val {
            let Value::Object(obj) = item else {
                continue;
            };
            let Some(eid) = json_int(obj.get("EntityId")) else {
                continue;
            };
            let Some(want_state) = json_str(obj.get("State")) else {
                continue;
            };
            if eid > 0 && entity_has_state_tag(ctx, eid, want_state) {
                return Ok(Some(FailReason::EntityStateFail));
            }
        }
    }

    if let Some(Value::Object(dl_val)) = fc.get("CheckDataLayer") {
        let dl_id = json_int(dl_val.get("DataLayerId")).unwrap_or(0);
        if dl_id > 0 {
            let want_load = json_bool(dl_val.get("IsLoad")).unwrap_or(true);
            let is_loaded = ctx.quest_comp.info.world.loaded_datalayers.contains(&dl_id)
                && !ctx.quest_comp.info.world.unloaded_datalayers.contains(&dl_id);
            if is_loaded == want_load {
                return Ok(Some(FailReason::DataLayerFail));
            }
        }
    }

    if let Some(Value::Object(tr_val)) = fc.get("TimeRange") {
        let st_obj = tr_val.get("StartTime").and_then(|v| v.as_object());
        let et_obj = tr_val.get("EndTime").and_then(|v| v.as_object());
        if let (Some(st), Some(et)) = (st_obj, et_obj) {
            let start_m =
                json_int(st.get("Hours")).unwrap_or(0) * 60 + json_int(st.get("Minutes")).unwrap_or(0);
            let end_m =
                json_int(et.get("Hours")).unwrap_or(0) * 60 + json_int(et.get("Minutes")).unwrap_or(0);
            if start_m != end_m {
                let ch = if ctx.quest_comp.info.env.time_locked {
                    ctx.quest_comp.info.env.time_lock_hour
                } else if let Some(s) = ctx.scene.as_deref() {
                    s.instance.map_time.hour
                } else {
                    ctx.quest_comp.info.env.time_lock_hour
                };
                let cm = if ctx.quest_comp.info.env.time_locked {
                    ctx.quest_comp.info.env.time_lock_minute
                } else if let Some(s) = ctx.scene.as_deref() {
                    s.instance.map_time.minute
                } else {
                    ctx.quest_comp.info.env.time_lock_minute
                };
                let cur_m = ch * 60 + cm;
                let in_window = if start_m < end_m {
                    cur_m >= start_m && cur_m <= end_m
                } else {
                    cur_m >= start_m || cur_m <= end_m
                };
                if !in_window {
                    return Ok(Some(FailReason::TimeRange));
                }
            }
        }
    }

    if let Some(Value::Object(pm_val)) = fc.get("PlayerMotionStateCondition")
        && ctx.scene.as_deref().is_some_and(|s| s.has_player_motion)
    {
        let motion = json_str(pm_val.get("MotionState")).unwrap_or("");
        let cmp = json_str(pm_val.get("Compare")).unwrap_or("Eq");
        if let Some(matched) = condition::eval_player_motion_state(
            &ctx.make_eval_context_for_bt(bt_type, quest_id),
            motion,
        ) {
            let fail = if cmp == "Ne" || cmp == "NotEq" {
                !matched
            } else {
                matched
            };
            if fail {
                return Ok(Some(FailReason::PlayerMotionState));
            }
        }
    }

    if let Some(Value::Object(pmm_val)) = fc.get("PlayerMovementModeCondition")
        && let Some(scene) = ctx.scene.as_deref()
        && scene.has_player_movement_mode
    {
        let mode = json_str(pmm_val.get("Mode")).unwrap_or("");
        let cmp = json_str(pmm_val.get("Compare")).unwrap_or("Eq");
        let in_mode = match mode {
            "WingSuitFly" => scene.player_movement_mode == 5 || scene.player_movement_mode >= 6,
            "Rail" | "Ski" => scene.player_movement_mode >= 6,
            _ => false,
        };
        let fail = if cmp == "Ne" || cmp == "NotEq" {
            !in_mode
        } else {
            in_mode
        };
        if fail {
            return Ok(Some(FailReason::PlayerLevelPlayMoveStateFail));
        }
    }

    if (json_bool(fc.get("IsTeamDeathFailure")).unwrap_or(false)
        || json_bool(fc.get("IsNonAiTeamDeathFailure")).unwrap_or(false))
        && let Some(scene) = ctx.scene.as_deref()
        && let Ok(fi) = usize::try_from(scene.formation_info.cur_formation)
        && let Some(form) = scene.formation_info.formations.get(fi)
        && scene.current_role_entity_id() > 0
        && role::formation_living_status(scene, form)
            == sonoro_proto::enums::LivingStatus::Dead
    {
        return Ok(Some(FailReason::CharacterDieFail));
    }

    if let Some(Value::Array(cdf_val)) = fc.get("CheckDungeonFailure")
        && let Some(scene) = ctx.scene.as_deref()
    {
        for v in cdf_val {
            if let Some(did) = json_int(Some(v))
                && did > 0
                && scene.has_failed_dungeon(did)
            {
                return Ok(Some(FailReason::InstFail));
            }
        }
    }

    if let Some(Value::Object(ea_val)) = fc.get("EntityAlert")
        && let Some(Value::Array(eids_val)) = ea_val.get("EntityIds")
        && let Some(scene) = ctx.scene.as_deref()
    {
        for v in eids_val {
            let Some(target_cfg) = json_int(Some(v)) else {
                continue;
            };
            if target_cfg <= 0 {
                continue;
            }
            for s in &scene.entities {
                if s.config.config_id == target_cfg
                    && scene.fsm_hate_states.get(&s.net_id).copied().unwrap_or(false)
                {
                    return Ok(Some(FailReason::DefaultFail));
                }
            }
        }
    }

    if let Some(Value::Object(sp_val)) = fc.get("SneakPlayCondition") {
        if ctx.scene.as_deref().is_some_and(|s| s.active_sneak_id > 0) {
            let secs = json_float(sp_val.get("Time")).unwrap_or(0.0);
            if secs.is_finite() && secs > 0.0 && !fail_queue.contains(quest_id, sneak_timer_key) {
                let delay_ms = (f64::from(secs) * 1000.0).round() as i64;
                fail_queue.upsert(QuestTimerEntry {
                    quest_id,
                    node_id: sneak_timer_key,
                    due_ms: now_millis() + delay_ms,
                });
            }
        } else {
            fail_queue.cancel(quest_id, sneak_timer_key);
        }
    }

    Ok(None)
}

fn resolve_scene_or_asset_entity_pos_3d<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    cfg_id: i32,
) -> Option<[f32; 3]> {
    if cfg_id <= 0 {
        return None;
    }
    let scene = ctx.scene.as_deref()?;
    for s in &scene.entities {
        if s.config.config_id == cfg_id
            && let Some(p) = s.position
        {
            return Some(p.location);
        }
    }
    ctx.assets
        .find_level_entity(scene.instance_id, i64::from(cfg_id))
        .and_then(|lcfg| entity_world_pos(&lcfg))
}

pub(super) fn resolve_monster_add_time_secs(mc: &Map<String, Value>, killed_cfg_id: i32) -> f32 {
    if killed_cfg_id > 0
        && let Some(Value::Array(special)) = mc.get("SpecialTime")
    {
        for item in special {
            if json_int(item.get("EntityId")) == Some(killed_cfg_id)
                && let Some(add) = json_float(item.get("AddTime"))
            {
                return add;
            }
        }
    }
    json_float(mc.get("NormalAddTime")).unwrap_or(0.0)
}

fn extend_fail_timers_on_kill_in_queue(
    timers: &mut QuestTimerQueue,
    store: &sonoro_gamesv_data::lazy_node_store::LazyNodeStore,
    killed_cfg_id: i32,
) -> Vec<(i32, i32, String, i64)> {
    let mut extended = Vec::new();
    let items: Vec<QuestTimerEntry> = timers.entries().to_vec();
    for entry in items {
        let (real_node_id, kind) = decode_fail_timer_key(entry.node_id);
        if kind != FailTimerKind::Main {
            continue;
        }
        let Ok(nodes) = store.get_owner_nodes(entry.quest_id) else {
            continue;
        };
        let Some(node) = find_node_by_id(&nodes, real_node_id) else {
            continue;
        };
        let Some(Value::Object(mc)) = node
            .data
            .get("FailedCondition")
            .and_then(|v| v.get("AddTimeConfig"))
            .and_then(|v| v.get("MonsterConfig"))
        else {
            continue;
        };
        let add_secs = resolve_monster_add_time_secs(mc, killed_cfg_id);
        if add_secs <= 0.0 {
            continue;
        }
        let add_ms = (f64::from(add_secs) * 1000.0).round() as i64;
        let new_due_ms = entry.due_ms + add_ms;
        timers.upsert(QuestTimerEntry {
            quest_id: entry.quest_id,
            node_id: entry.node_id,
            due_ms: new_due_ms,
        });
        extended.push((
            entry.quest_id,
            entry.node_id,
            quest_failed_timer_type(&node.data).to_string(),
            new_due_ms,
        ));
    }
    extended
}

pub fn extend_fail_timers_on_kill<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    killed_cfg_id: i32,
) -> bool {
    let (ext_q, ext_lp) = {
        let Some(scene) = ctx.scene.as_deref_mut() else {
            return false;
        };
        let now_ms = now_millis();
        let (mut ext_q, mut ext_lp) = (
            extend_fail_timers_on_kill_in_queue(
                &mut scene.fail_timers,
                &ctx.assets.quest_nodes,
                killed_cfg_id,
            ),
            extend_fail_timers_on_kill_in_queue(
                &mut scene.lp_fail_timers,
                &ctx.assets.level_play_nodes,
                killed_cfg_id,
            ),
        );
        for (_, _, _, due_ms) in ext_q.iter_mut().chain(ext_lp.iter_mut()) {
            *due_ms = scene.wall_to_flow_timestamp(*due_ms, now_ms);
        }
        (ext_q, ext_lp)
    };
    push_extended_fail_timers(ctx.sink, BtType::BtTypeQuest, &ext_q);
    push_extended_fail_timers(ctx.sink, BtType::BtTypeLevelPlay, &ext_lp);
    !ext_q.is_empty() || !ext_lp.is_empty()
}

fn push_extended_fail_timers<S: PushSink + ?Sized>(
    sink: &mut S,
    bt_type: BtType,
    entries: &[(i32, i32, String, i64)],
) {
    for (owner_id, node_id, timer_type, due_ms) in entries {
        push_bt_timer_info(sink, bt_type, *owner_id, *node_id, timer_type, *due_ms);
    }
}

fn extend_fail_timers_on_entity_state_in_queue(
    timers: &mut QuestTimerQueue,
    store: &sonoro_gamesv_data::lazy_node_store::LazyNodeStore,
    entity_config_id: i32,
    state_name: &str,
) -> Vec<(i32, i32, String, i64)> {
    if timers.entries().is_empty() {
        return Vec::new();
    }
    let mut extended = Vec::new();
    let items: Vec<QuestTimerEntry> = timers.entries().to_vec();
    for entry in items {
        let (real_node_id, kind) = decode_fail_timer_key(entry.node_id);
        if kind != FailTimerKind::Main {
            continue;
        }
        let Ok(nodes) = store.get_owner_nodes(entry.quest_id) else {
            continue;
        };
        let Some(node) = find_node_by_id(&nodes, real_node_id) else {
            continue;
        };
        let Some(Value::Array(sc_list)) = node
            .data
            .get("FailedCondition")
            .and_then(|v| v.get("AddTimeConfig"))
            .and_then(|v| v.get("StateConfig"))
        else {
            continue;
        };
        let mut add_secs = 0.0f32;
        for sc_item in sc_list {
            let Some(Value::Object(cond)) = sc_item.get("Condition") else {
                continue;
            };
            let eid = json_int(cond.get("EntityId")).unwrap_or(0);
            let want_st = json_str(cond.get("State")).unwrap_or("");
            if (eid == 0 || eid == entity_config_id)
                && (want_st.is_empty() || want_st == state_name)
            {
                add_secs += json_float(sc_item.get("AddTime")).unwrap_or(0.0);
            }
        }
        if add_secs <= 0.0 {
            continue;
        }
        let add_ms = (f64::from(add_secs) * 1000.0).round() as i64;
        let new_due_ms = entry.due_ms + add_ms;
        timers.upsert(QuestTimerEntry {
            quest_id: entry.quest_id,
            node_id: entry.node_id,
            due_ms: new_due_ms,
        });
        extended.push((
            entry.quest_id,
            entry.node_id,
            quest_failed_timer_type(&node.data).to_string(),
            new_due_ms,
        ));
    }
    extended
}

pub fn extend_fail_timers_on_entity_state<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    entity_config_id: i32,
    state_name: &str,
) -> bool {
    let (ext_q, ext_lp) = {
        let Some(scene) = ctx.scene.as_deref_mut() else {
            return false;
        };
        let now_ms = now_millis();
        let (mut ext_q, mut ext_lp) = (
            extend_fail_timers_on_entity_state_in_queue(
                &mut scene.fail_timers,
                &ctx.assets.quest_nodes,
                entity_config_id,
                state_name,
            ),
            extend_fail_timers_on_entity_state_in_queue(
                &mut scene.lp_fail_timers,
                &ctx.assets.level_play_nodes,
                entity_config_id,
                state_name,
            ),
        );
        for (_, _, _, due_ms) in ext_q.iter_mut().chain(ext_lp.iter_mut()) {
            *due_ms = scene.wall_to_flow_timestamp(*due_ms, now_ms);
        }
        (ext_q, ext_lp)
    };
    push_extended_fail_timers(ctx.sink, BtType::BtTypeQuest, &ext_q);
    push_extended_fail_timers(ctx.sink, BtType::BtTypeLevelPlay, &ext_lp);
    !ext_q.is_empty() || !ext_lp.is_empty()
}

fn evaluate_quest_failed_node<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
    node: &NodeEntry,
    pos_opt: Option<[f32; 3]>,
    push_updates: bool,
) -> io::Result<Option<FailReason>> {
    let tracked_kinds = [
        FailTimerKind::Main,
        FailTimerKind::RangeLimiting,
        FailTimerKind::EntityDistance,
        FailTimerKind::Sneak,
    ];
    let had_timers: [bool; 4] = tracked_kinds.map(|kind| {
        let key_id = encode_fail_timer_key(node.id, kind);
        ctx.scene
            .as_deref()
            .is_some_and(|s| s.fail_timers.contains(quest_id, key_id))
    });
    let fail_reason = {
        let mut fail_timers =
            std::mem::take(&mut ctx.scene.as_deref_mut().expect("scene").fail_timers);
        let res = eval_quest_failed_condition(
            ctx,
            BtType::BtTypeQuest,
            quest_id,
            node,
            pos_opt,
            &mut fail_timers,
        );
        if let Some(scene) = ctx.scene.as_deref_mut() {
            scene.fail_timers = fail_timers;
        }
        res?
    };
    if fail_reason.is_none() {
        let mut activated_node = false;
        for (idx, kind) in tracked_kinds.into_iter().enumerate() {
            let key_id = encode_fail_timer_key(node.id, kind);
            let now_due = ctx
                .scene
                .as_deref()
                .and_then(|s| s.fail_timers.get_due_ms(quest_id, key_id));
            let ttype = fail_timer_type_for_kind(&node.data, kind);
            if !had_timers[idx] && let Some(raw_due) = now_due {
                if let Some(scene) = ctx.scene.as_deref_mut() {
                    scene.upsert_bt_timer(quest_id, i64::from(quest_id), node.id, ttype, raw_due);
                }
                if push_updates
                    && let Some(flow_due_ms) = ctx
                        .scene
                        .as_deref()
                        .map(|s| s.wall_to_flow_timestamp(raw_due, now_millis()))
                {
                    if !activated_node {
                        push_bt_node_activate(ctx.sink, BtType::BtTypeQuest, quest_id, node.id);
                        activated_node = true;
                    }
                    push_bt_timer_info(
                        ctx.sink,
                        BtType::BtTypeQuest,
                        quest_id,
                        node.id,
                        ttype,
                        flow_due_ms,
                    );
                }
            } else if had_timers[idx] && now_due.is_none() {
                if let Some(scene) = ctx.scene.as_deref_mut() {
                    scene.remove_bt_timer(quest_id, i64::from(quest_id), ttype);
                }
                if push_updates {
                    push_bt_timer_cancel(ctx.sink, BtType::BtTypeQuest, quest_id, node.id, ttype);
                }
            }
        }
    }
    Ok(fail_reason)
}

fn step_quest_failed_node<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
    node: &NodeEntry,
    push_updates: bool,
) -> io::Result<StepResult> {
    if ctx.scene.is_none() {
        return Ok(StepResult::Running);
    }
    let fail_reason = evaluate_quest_failed_node(ctx, quest_id, node, None, push_updates)?;
    if let Some(reason) = fail_reason {
        rollback_quest_to_node(ctx, quest_id, node.id, reason, !push_updates)?;
        return Ok(if ctx.quest_comp.info.has_active_quest(quest_id) {
            StepResult::Running
        } else {
            StepResult::QuestEnded
        });
    }
    Ok(StepResult::Running)
}

pub fn active_monitor_nodes_for_quest<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    quest_id: i32,
    aq: &ActiveQuest,
) -> Vec<i32> {
    let mut out = aq.active_nodes.clone();
    if let Some(scene) = ctx.scene.as_deref() {
        for nid in scene.paused_action_node_ids_for_bt(BtType::BtTypeQuest, quest_id) {
            if !out.contains(&nid) {
                out.push(nid);
            }
        }
        if scene.active_flow_inc_id != 0
            && scene.active_flow_bt_type == BtType::BtTypeQuest
            && scene.active_flow_quest_id == quest_id
            && scene.active_flow_node_id > 0
            && !aq.is_node_finished(scene.active_flow_node_id)
            && !out.contains(&scene.active_flow_node_id)
        {
            out.push(scene.active_flow_node_id);
        }
    }
    out
}

pub fn is_subtree_active_for_monitor(
    nodes: &[NodeEntry],
    active_nodes: &[i32],
    parent_id: i32,
) -> bool {
    if parent_id <= 0 {
        return true;
    }
    for &nid in active_nodes {
        let mut cur = nid;
        for _ in 0..32 {
            if cur <= 0 {
                break;
            }
            if cur == parent_id {
                return true;
            }
            let Some(n) = find_node_by_id(nodes, cur) else {
                break;
            };
            cur = n.parent_id;
        }
    }
    false
}

pub fn check_active_quest_failed_monitors<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    pos_opt: Option<[f32; 3]>,
) -> io::Result<bool> {
    if ctx.scene.is_none() {
        return Ok(false);
    }
    let aq_snapshot = ctx.quest_comp.info.active_quests.clone();
    let mut changed = false;
    for aq in aq_snapshot {
        let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(aq.quest_id) else {
            continue;
        };
        let monitor_nodes = active_monitor_nodes_for_quest(ctx, aq.quest_id, &aq);
        for node in nodes.iter() {
            if node.node_type != "QuestFailed" {
                continue;
            }
            if aq.is_node_finished(node.id)
                || (node.parent_id > 0 && aq.is_node_finished(node.parent_id))
            {
                continue;
            }
            if !is_subtree_active_for_monitor(&nodes, &monitor_nodes, node.parent_id) {
                continue;
            }
            let fail_reason = evaluate_quest_failed_node(ctx, aq.quest_id, node, pos_opt, true)?;
            if let Some(reason) = fail_reason {
                rollback_quest_to_node(ctx, aq.quest_id, node.id, reason, false)?;
                changed = true;
                break;
            }
        }
    }
    Ok(changed)
}

pub fn rollback_quest_to_node<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
    fail_node_id: i32,
    reason: FailReason,
    client_initiated: bool,
) -> io::Result<()> {
    rollback_quest_to_node_with_pos(ctx, quest_id, fail_node_id, reason, client_initiated, true)
}

pub fn rollback_quest_to_node_with_pos<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
    fail_node_id: i32,
    reason: FailReason,
    client_initiated: bool,
    rollback_pos: bool,
) -> io::Result<()> {
    let Some(_rollback_guard) = QuestRollbackGuard::try_enter(quest_id) else {
        return Ok(());
    };
    if !ctx.quest_comp.info.has_active_quest(quest_id) {
        return Ok(());
    }
    crate::helpers::alert::auto_disable_for_quest(ctx, quest_id)?;
    let nodes = ctx
        .assets
        .quest_nodes
        .get_owner_nodes(quest_id)
        .unwrap_or_default();

    if let Some(scene) = ctx.scene.as_deref_mut() {
        scene.quest_timers.cancel_quest(quest_id);
        scene.fail_timers.cancel_quest(quest_id);
        scene.release_occupations_for_tree_bt(BtType::BtTypeQuest, quest_id, i64::from(quest_id));
        scene.clear_save_nodes_for_bt(BtType::BtTypeQuest, quest_id);
        scene.clear_action_node_progress_for_bt(BtType::BtTypeQuest, quest_id);
        scene.clear_deferred_actions_for_bt(BtType::BtTypeQuest, quest_id);
        scene.remove_bt_timers_for_bt(BtType::BtTypeQuest, quest_id);
        scene.clear_repeater_state_for_bt(BtType::BtTypeQuest, quest_id);
        scene.clear_fix_actions_for_bt(BtType::BtTypeQuest, quest_id);
        scene.clear_stuck_checks_for_bt(BtType::BtTypeQuest, quest_id);
        if !client_initiated && reason != FailReason::GiveUpFail {
            scene.last_server_rollback_quest_id = quest_id;
            scene.last_server_rollback_dedupe_quest_id = quest_id;
            scene.last_server_rollback_ms = now_millis();
            scene.rollback_enter_quest_ckpt_id = 0;
        }
        let restriction_active = scene.operation_restriction_active;
        let restriction_owner = scene.operation_restriction_owner_quest;
        let is_foreground_quest = ctx.quest_comp.info.tracked_quest_id == quest_id
            || ctx.quest_comp.info.focus_quest_id == quest_id;
        // Only lift operation restrictions that this quest owns (or, for the tracked/focused
        // quest, client-side ones of unknown origin). Rolling back an unrelated background
        // quest (e.g. a TimeRange fail after SetTime) must not wipe restrictions applied by
        // another quest or by a grapple-hook HookAction on the client.
        let should_clear_restriction = (restriction_active && restriction_owner == quest_id)
            || (is_foreground_quest
                && (!restriction_active
                    || restriction_owner == 0
                    || restriction_owner == quest_id));
        interrupt_active_flow_for_quest(ctx, quest_id);
        if should_clear_restriction {
            if let Some(scene) = ctx.scene.as_deref_mut() {
                scene.operation_restriction_active = false;
                scene.operation_restriction_owner_quest = 0;
            }
            quest_actions::clear_persisted_operation_restriction(ctx);
            ctx.sink.push(
                OperationRestrictionNotify::MSG_ID,
                &OperationRestrictionNotify {
                    IsNull: true,
                    Params: Vec::new(),
                },
            );
        }
    }

    // Compute pre-order DFS execution positions so sequence/checkpoint comparisons reflect
    // actual tree traversal order instead of raw table row indices.
    let mut dfs_order: Vec<i32> = Vec::with_capacity(nodes.len());
    let mut stack: Vec<i32> = nodes
        .iter()
        .filter(|n| n.parent_id == 0)
        .map(|n| n.id)
        .rev()
        .collect();
    while let Some(nid) = stack.pop() {
        if dfs_order.contains(&nid) {
            continue;
        }
        dfs_order.push(nid);
        for child in nodes.iter().rev() {
            if child.parent_id == nid {
                stack.push(child.id);
            }
        }
    }
    for n in nodes.iter() {
        if !dfs_order.contains(&n.id) {
            dfs_order.push(n.id);
        }
    }
    let seq_of = |nid: i32| -> Option<usize> { dfs_order.iter().position(|&id| id == nid) };
    let fail_seq = if fail_node_id > 0 {
        seq_of(fail_node_id)
    } else {
        None
    };
    let fail_node_ref = if fail_node_id > 0 {
        find_node_by_id(&nodes, fail_node_id)
    } else {
        None
    };
    let allow_temp_ckpt = crate::helpers::save_block::should_allow_temp_checkpoint(fail_node_ref);

    let (latest_ckpt_id, latest_ckpt_seq) = {
        let Some(aq) = ctx.quest_comp.info.find_active_quest(quest_id) else {
            return Ok(());
        };
        let mut best_id = 0;
        let mut best_seq = None;
        for &fid in aq.finished_nodes.iter().chain(aq.active_nodes.iter()) {
            let Some(fseq) = seq_of(fid) else {
                continue;
            };
            let candidate_id = crate::helpers::save_block::find_enclosing_checkpoint(
                &nodes,
                fid,
                allow_temp_ckpt,
            );
            let Some(cid) = candidate_id else {
                continue;
            };
            let Some(cseq) = seq_of(cid) else {
                continue;
            };
            let within_fail = fail_seq.is_none_or(|fs| fseq <= fs && cseq <= fs);
            if within_fail && best_seq.is_none_or(|bs| cseq > bs) {
                best_id = cid;
                best_seq = Some(cseq);
            }
        }
        (best_id, best_seq)
    };
    if !client_initiated
        && reason != FailReason::GiveUpFail
        && let Some(scene) = ctx.scene.as_deref_mut()
    {
        scene.rollback_enter_quest_ckpt_id = latest_ckpt_id;
    }

    let ckpt_is_active_block = latest_ckpt_id > 0
        && ctx.quest_comp.info.find_active_quest(quest_id).is_some_and(|aq| {
            !aq.is_node_finished(latest_ckpt_id)
                || (fail_node_id > 0
                    && crate::helpers::save_block::is_in_block(&nodes, fail_node_id, latest_ckpt_id))
                || aq.active_nodes.iter().any(|&aid| {
                    crate::helpers::save_block::is_in_block(&nodes, aid, latest_ckpt_id)
                })
        });

    let fail_node_opt = if fail_node_id > 0 {
        find_node_by_id(&nodes, fail_node_id).cloned()
    } else {
        None
    };
    let failed_tp_obj = fail_node_opt
        .as_ref()
        .and_then(|n| n.data.get("FailedCondition"))
        .and_then(|fc| fc.get("FailedTeleport"))
        .and_then(Value::as_object);
    let mut force_closed_node_id = 0i32;
    let fcr_lookup_id = if fail_node_id > 0 {
        fail_node_id
    } else {
        latest_ckpt_id
    };
    let inst_now = ctx.scene.as_deref().map_or(8, |s| s.instance_id);
    let cur_ppos = ctx
        .scene
        .as_deref()
        .and_then(|s| s.instance.players.first().map(|p| p.location));
    let force_closed_target = crate::helpers::save_block::resolve_force_closed_return_pose(
        &nodes,
        fcr_lookup_id,
        ctx.assets,
        inst_now,
        cur_ppos,
    );
    let has_pos_rollback = failed_tp_obj.is_some()
        || (ckpt_is_active_block
            && crate::helpers::save_block::pos_rollback_of(&nodes, latest_ckpt_id).is_some())
        || force_closed_target.is_some();

    let mut revive_target: Option<([f32; 3], Option<[f32; 3]>, Option<[f32; 3]>)> = None;
    if let Some(ft) = failed_tp_obj {
        let flip_grav = ft.get("GravityFlip").and_then(Value::as_bool).unwrap_or(false);
        let inst_id = ctx.scene.as_deref().map_or(8, |s| s.instance_id);
        let mut tpos: Option<[f32; 3]> = None;
        let mut trot: Option<[f32; 3]> = None;
        let mut tgrav: Option<[f32; 3]> = None;
        if let Some(peid) = json_int(ft.get("PositionEntityId")).filter(|&id| id > 0)
            && let Some(cfg) = ctx.assets.find_level_entity(inst_id, i64::from(peid))
            && let Some(pos) = entity_world_pos(&cfg)
        {
            let rot = sonoro_gamesv_data::asset_indexes::entity_world_rot(&cfg);
            tpos = Some(pos);
            trot = Some(rot);
            tgrav = crate::helpers::gravity::resolve_rollback_gravity_with_assets(
                ctx.assets,
                inst_id,
                &cfg,
                rot,
                flip_grav,
            );
        } else if let Some(pos_obj) = ft.get("Position").and_then(Value::as_object)
            && let (Some(x), Some(y), Some(z)) = (
                crate::helpers::quest_types::json_float(pos_obj.get("X")),
                crate::helpers::quest_types::json_float(pos_obj.get("Y")),
                crate::helpers::quest_types::json_float(pos_obj.get("Z")),
            )
            && (x != 0.0 || y != 0.0 || z != 0.0)
        {
            let yaw = crate::helpers::quest_types::json_float(pos_obj.get("A")).unwrap_or(0.0);
            tpos = Some([x, y, z]);
            trot = Some([0.0, 0.0, yaw]);
        }
        if let Some(pos) = tpos {
            revive_target = Some((pos, trot, tgrav));
            if rollback_pos {
                let _ = quest_actions::apply_quest_rollback_teleport(ctx, pos, trot, tgrav);
            }
        }
    } else if ckpt_is_active_block
        && let Some(rb) = crate::helpers::save_block::pos_rollback_of(&nodes, latest_ckpt_id)
        && let Some(inst_id) = ctx.scene.as_deref().map(|s| s.instance_id)
        && let Some(cfg) = ctx
            .assets
            .find_level_entity(inst_id, i64::from(rb.position_entity_id))
        && let Some(pos) = entity_world_pos(&cfg)
    {
        let rot = sonoro_gamesv_data::asset_indexes::entity_world_rot(&cfg);
        let grav = crate::helpers::gravity::resolve_rollback_gravity_with_assets(
            ctx.assets,
            inst_id,
            &cfg,
            rot,
            rb.gravity_flip,
        );
        revive_target = Some((pos, Some(rot), grav));
        if rollback_pos {
            let _ = quest_actions::apply_quest_rollback_teleport(ctx, pos, Some(rot), grav);
        }
    } else if let Some((fc_nid, pos, rot_opt)) = force_closed_target {
        force_closed_node_id = fc_nid;
        revive_target = Some((pos, rot_opt, None));
        if rollback_pos {
            let _ = quest_actions::apply_quest_rollback_teleport(ctx, pos, rot_opt, None);
        }
    }

    if !client_initiated {
        ctx.sink.push(
            BtRollbackStartNotify::MSG_ID,
            &BtRollbackStartNotify {
                TreeOwnerId: quest_id,
                TreeIncId: i64::from(quest_id),
                IsRollbackSubLevel: false,
                IsRollbackPos: rollback_pos && has_pos_rollback,
            },
        );
        ctx.sink.push(
            BtRollbackNotify::MSG_ID,
            &BtRollbackNotify {
                TreeOwnerId: quest_id,
                TreeIncId: i64::from(quest_id),
                FailNodeId: fail_node_id,
                FailReason: Some(reason),
                BtRollbackInfo: Some(BtRollbackInfo {
                    FailRollbackData: Some(FailRollbackData {
                        FailNodeId: fail_node_id,
                        FailReason: Some(reason),
                    }),
                    ForceClosedRollbackData: (force_closed_node_id > 0).then_some(
                        sonoro_proto::pb::ForceClosedRollbackData {
                            ForceClosedNodeId: force_closed_node_id,
                        },
                    ),
                }),
            },
        );
    }

    if let Some(scene) = ctx.scene.as_deref_mut()
        && (reason == FailReason::CharacterDieFail || role::is_cur_formation_wiped(scene))
        && let Some(role_comp) = ctx.role_comp.as_deref_mut()
    {
        let _ = role::push_revive_notify_and_heal_with_dirty(
            ctx.sink,
            scene,
            ctx.assets,
            ctx.fs,
            role_comp,
            Some(&ctx.map_comp.info),
            ctx.events,
            1,
            revive_target,
            ctx.dirty_saves.as_deref_mut(),
        );
    }

    if let Some(ref fn_entry) = fail_node_opt {
        if fn_entry.node_type == "QuestFailed"
            && let Some(Value::Array(acts)) = fn_entry.data.get("FinishActions")
        {
            push_bt_level_events(
                ctx,
                quest_id,
                fn_entry.id,
                GameCtxType::FailedNodeAction,
                acts,
            )?;
        }
        run_node_finish_effects(ctx, quest_id, fn_entry)?;
    }

    let active_copy = ctx
        .quest_comp
        .info
        .find_active_quest(quest_id)
        .map(|aq| aq.active_nodes.clone())
        .unwrap_or_default();

    for &aid in &active_copy {
        remove_do_interact_options_for_node(ctx, quest_id, aid);
        if let Some(aq_ptr) = ctx.quest_comp.info.find_active_quest_mut(quest_id) {
            aq_ptr.mark_node_inactive(aid);
        }
    }

    let reset_ids: Vec<i32> = ctx
        .quest_comp
        .info
        .find_active_quest(quest_id)
        .map(|aq| {
            aq.finished_nodes
                .iter()
                .copied()
                .filter(|&fid| match (latest_ckpt_id, latest_ckpt_seq) {
                    (cid, Some(cseq)) if cid > 0 => {
                        if ckpt_is_active_block {
                            fid != cid
                                && (crate::helpers::save_block::is_in_block(&nodes, fid, cid)
                                    || seq_of(fid).is_none_or(|fs| fs > cseq))
                        } else {
                            fid != cid
                                && !crate::helpers::save_block::is_in_block(&nodes, fid, cid)
                                && seq_of(fid).is_none_or(|fs| fs > cseq)
                        }
                    }
                    _ => true,
                })
                .collect()
        })
        .unwrap_or_default();

    for &rid in &reset_ids {
        remove_do_interact_options_for_node(ctx, quest_id, rid);
        ctx.quest_comp
            .info
            .forget_child_quest_finished(quest_id, rid);
        if let Some(rnode) = find_node_by_id(&nodes, rid)
            && let Some(progress) = ctx.progress_comp.as_deref_mut()
        {
            for tid in super::extract_node_target_entity_ids(rnode) {
                progress
                    .info
                    .remove_claim(&format!("interact_done:{quest_id}:{rid}:{tid}"));
            }
        }
    }

    let surviving_ids = if let Some(aq_ptr) = ctx.quest_comp.info.find_active_quest_mut(quest_id) {
        aq_ptr.killed_entities.clear();
        if latest_ckpt_id > 0 {
            aq_ptr.finished_nodes.retain(|fid| !reset_ids.contains(fid));
        } else {
            aq_ptr.finished_nodes.clear();
        }
        aq_ptr.finished_nodes.clone()
    } else {
        Vec::new()
    };

    cleanup_rolled_back_quest_entities(
        ctx,
        &nodes,
        &active_copy,
        &reset_ids,
        &surviving_ids,
    )?;

    if let Some(aq) = ctx.quest_comp.info.find_active_quest(quest_id).cloned() {
        let tree_info = build_tree_info(ctx, &aq);
        ctx.sink.push(
            BtRollbackInfoNotify::MSG_ID,
            &BtRollbackInfoNotify {
                TreeOwnerId: quest_id,
                TreeIncId: i64::from(quest_id),
                TreeInfo: Some(tree_info),
            },
        );
    }
    ctx.sink.push(
        QuestRollBackEndNotify::MSG_ID,
        &QuestRollBackEndNotify {
            TreeIncId: i64::from(quest_id),
            QuestId: quest_id,
        },
    );

    advance_quest_tree(ctx, quest_id, true)
}

fn collect_guest_ids_in_json(val: &Value, out: &mut Vec<i32>) {
    match val {
        Value::Object(obj) => {
            if obj.get("Name").and_then(Value::as_str) == Some("AddGuestCharacter")
                && let Some(p) = obj.get("Params").and_then(Value::as_object)
                && let Some(gid) = json_int(p.get("GuestCharacterId"))
                    .or_else(|| json_int(p.get("GuestId")))
                    .filter(|&g| g > 0)
            {
                append_unique_int(out, gid);
            }
            for child in obj.values() {
                collect_guest_ids_in_json(child, out);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_guest_ids_in_json(item, out);
            }
        }
        _ => {}
    }
}

fn collect_flow_refs_in_json(val: &Value, out: &mut Vec<(String, i32, i32)>) {
    match val {
        Value::Object(obj) => {
            if obj.get("Name").and_then(Value::as_str) == Some("PlayFlow")
                && let Some(p) = obj.get("Params").and_then(Value::as_object)
                && let (Some(fname), Some(fid), Some(sid)) = (
                    json_str(p.get("FlowListName")),
                    json_int(p.get("FlowId")),
                    json_int(p.get("StateId")),
                )
            {
                let key = (fname.to_string(), fid, sid);
                if !out.contains(&key) {
                    out.push(key);
                }
            }
            if obj.get("Type").and_then(Value::as_str) == Some("PlayFlow")
                && let Some(f) = obj.get("Flow").and_then(Value::as_object)
                && let (Some(fname), Some(fid), Some(sid)) = (
                    json_str(f.get("FlowListName")),
                    json_int(f.get("FlowId")),
                    json_int(f.get("StateId")),
                )
            {
                let key = (fname.to_string(), fid, sid);
                if !out.contains(&key) {
                    out.push(key);
                }
            }
            for child in obj.values() {
                collect_flow_refs_in_json(child, out);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_flow_refs_in_json(item, out);
            }
        }
        _ => {}
    }
}

fn collect_change_lift_target_ids(val: &Value, out: &mut Vec<i32>) {
    match val {
        Value::Object(obj) => {
            if obj.get("Name").and_then(Value::as_str) == Some("ChangeLiftTarget")
                && let Some(p) = obj.get("Params").and_then(Value::as_object)
                && let Some(eid) = json_int(p.get("EntityId")).filter(|&id| id > 0)
            {
                append_unique_int(out, eid);
            }
            for child in obj.values() {
                collect_change_lift_target_ids(child, out);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_change_lift_target_ids(item, out);
            }
        }
        _ => {}
    }
}

fn collect_node_awakened_and_guests(
    assets: &sonoro_gamesv_data::Assets,
    node: &NodeEntry,
    awake_out: &mut Vec<i32>,
    guests_out: &mut Vec<i32>,
    lift_out: &mut Vec<i32>,
) {
    let mut raw_awake = Vec::new();
    lazy_flow_store::collect_awake_entity_ids(&node.data, &mut raw_awake);
    collect_guest_ids_in_json(&node.data, guests_out);
    collect_change_lift_target_ids(&node.data, lift_out);
    let mut flow_refs = Vec::new();
    collect_flow_refs_in_json(&node.data, &mut flow_refs);
    for (fname, fid, sid) in flow_refs {
        if let Ok(Some(state_val)) = assets.flow_states.get_flow_state(&fname, fid, sid) {
            lazy_flow_store::collect_awake_entity_ids(&state_val, &mut raw_awake);
            collect_guest_ids_in_json(&state_val, guests_out);
            collect_change_lift_target_ids(&state_val, lift_out);
        }
    }
    for eid in raw_awake {
        if eid > 0 {
            append_unique_int(awake_out, eid);
        }
    }
}

fn cleanup_rolled_back_quest_entities<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    nodes: &[NodeEntry],
    active_ids: &[i32],
    reset_ids: &[i32],
    surviving_ids: &[i32],
) -> io::Result<()> {
    let active_veh_nids: Vec<i64> = ctx
        .scene
        .as_deref()
        .map(|scene| {
            let cur_veh_cfg = ctx
                .progress_comp
                .as_deref()
                .map_or(0, |pc| pc.info.get_key_int("vehicle:cur"));
            scene
                .entities
                .iter()
                .filter(|s| {
                    s.vehicle.is_some_and(|v| v.occupied)
                        || (cur_veh_cfg > 0 && i64::from(s.config.config_id) == cur_veh_cfg)
                })
                .map(|s| s.net_id)
                .collect()
        })
        .unwrap_or_default();
    if !active_veh_nids.is_empty() {
        quest_actions::detach_npc_passengers_from_vehicles(ctx, &active_veh_nids);
    }
    if let (Some(scene), Some(pc)) = (ctx.scene.as_deref_mut(), ctx.progress_comp.as_deref_mut()) {
        role::dismount_active_vehicle_with_dirty(
            ctx.sink,
            Some(scene),
            pc,
            ctx.assets,
            ctx.fs,
            ctx.basic_comp.player_id,
            ctx.dirty_saves.as_deref_mut(),
        );
    }

    let mut rolled_back_awake = Vec::new();
    let mut rolled_back_guests = Vec::new();
    let mut rolled_back_lifts = Vec::new();
    for &nid in active_ids.iter().chain(reset_ids.iter()) {
        if let Some(node) = find_node_by_id(nodes, nid) {
            collect_node_awakened_and_guests(
                ctx.assets,
                node,
                &mut rolled_back_awake,
                &mut rolled_back_guests,
                &mut rolled_back_lifts,
            );
        }
    }

    let mut surviving_awake = Vec::new();
    let mut surviving_guests = Vec::new();
    let mut surviving_lifts = Vec::new();
    for &sid in surviving_ids {
        if let Some(node) = find_node_by_id(nodes, sid) {
            collect_node_awakened_and_guests(
                ctx.assets,
                node,
                &mut surviving_awake,
                &mut surviving_guests,
                &mut surviving_lifts,
            );
        }
    }

    let map_id = ctx.scene.as_deref().map_or(0, |s| s.instance_id);
    let mut to_despawn = Vec::new();
    for eid in rolled_back_awake {
        if surviving_awake.contains(&eid) {
            continue;
        }
        let is_live_npc_or_vehicle = ctx.scene.as_deref().is_some_and(|scene| {
            scene.entities.iter().any(|s| {
                s.config.config_id == eid
                    && (s.config.entity_type == EntityType::Npc || s.vehicle.is_some())
            })
        });
        let is_quest_awakened_cfg = ctx
            .assets
            .find_level_entity(map_id, i64::from(eid))
            .is_some_and(|cfg| {
                cfg.InSleep
                    || cfg.IsHidden
                    || cfg.ComponentsData.has_extra(ExtraKind::VehicleComponent)
                    || ctx
                        .assets
                        .find_blueprint_config(&cfg.BlueprintType)
                        .is_some_and(|bp| matches!(bp.EntityLogic, EntityLogic::Npc | EntityLogic::Vehicle))
                    || ctx
                        .assets
                        .find_template_config(&cfg.BlueprintType)
                        .is_some_and(|tpl| tpl.ComponentsData.has_extra(ExtraKind::VehicleComponent))
            });
        if is_live_npc_or_vehicle || is_quest_awakened_cfg {
            let multi_map = quest_actions::is_multi_map_entity(ctx.assets, i64::from(eid));
            ctx.quest_comp
                .info
                .clear_entity_visibility_in_map(map_id, eid, multi_map);
            ctx.quest_comp
                .info
                .clear_entity_state_in_map(map_id, i64::from(eid), multi_map);
            if let Some(pc) = ctx.progress_comp.as_deref_mut()
                && crate::helpers::entity_motion::clear_entity_motion_and_hook_progress(
                    &mut pc.info,
                    Some(ctx.assets),
                    map_id,
                    i64::from(eid),
                )
            {
                let _ = pc;
                let _ = ctx.save_progress_dirty();
            }
            append_unique_int(&mut to_despawn, eid);
        }
    }
    if !to_despawn.is_empty() {
        quest_actions::remove_entities_by_config_ids(ctx, &to_despawn, true)?;
    }

    for gid in rolled_back_guests {
        if surviving_guests.contains(&gid) {
            continue;
        }
        if ctx.quest_comp.info.world.active_guests.contains(&gid) {
            remove_int_value(&mut ctx.quest_comp.info.world.active_guests, gid);
            ctx.sink.push(
                RemoveGuestNotify::MSG_ID,
                &RemoveGuestNotify { GuestId: gid },
            );
        }
    }
    for lid in rolled_back_lifts {
        if surviving_lifts.contains(&lid) {
            continue;
        }
        if let Some(pc) = ctx.progress_comp.as_deref_mut() {
            crate::helpers::entity_motion::clear_scoped_lift_progress(
                &mut pc.info,
                Some(ctx.assets),
                map_id,
                i64::from(lid),
            );
        }
        let init_floor = crate::helpers::entity_motion::resolve_initial_lift_floor(
            ctx.assets,
            map_id,
            i64::from(lid),
        )
        .unwrap_or(1);
        let reset_nid = ctx.scene.as_deref_mut().and_then(|scene| {
            let nid = scene.find_entity_net_id_by_config_id(lid)?;
            let storage = scene.entity_mut(nid)?;
            let prev = storage.world_item.lift.map(|l| l.location);
            storage.world_item.lift = Some(LiftComponent {
                location: init_floor,
            });
            (prev != Some(init_floor)).then_some(nid)
        });
        if let Some(nid) = reset_nid {
            ctx.sink.push(
                ElevatorMoveNotify::MSG_ID,
                &ElevatorMoveNotify {
                    EntityId: nid,
                    Location: init_floor,
                    ..Default::default()
                },
            );
        }
    }
    Ok(())
}

pub fn succeed_quest<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
) -> io::Result<()> {
    let Some(_guard) = TransitionDepthGuard::try_enter() else {
        return Ok(());
    };
    if !ctx.quest_comp.info.has_active_quest(quest_id) {
        return Ok(());
    }
    crate::helpers::alert::auto_disable_for_quest(ctx, quest_id)?;
    cancel_and_notify_all_quest_timers(ctx, quest_id, true);
    if let Some(scene) = ctx.scene.as_deref_mut() {
        scene.release_occupations_for_tree_bt(BtType::BtTypeQuest, quest_id, i64::from(quest_id));
        scene.clear_save_nodes_for_bt(BtType::BtTypeQuest, quest_id);
        scene.clear_action_node_progress_for_bt(BtType::BtTypeQuest, quest_id);
        scene.clear_deferred_actions_for_bt(BtType::BtTypeQuest, quest_id);
        scene.clear_repeater_state_for_bt(BtType::BtTypeQuest, quest_id);
        scene.clear_fix_actions_for_bt(BtType::BtTypeQuest, quest_id);
        scene.clear_stuck_checks_for_bt(BtType::BtTypeQuest, quest_id);
    }
    super::triggers::remove_do_interact_options_for_bt(ctx, BtType::BtTypeQuest, quest_id);

    let was_tracked = ctx.quest_comp.info.tracked_quest_id == quest_id;
    let quest_opt = ctx.assets.tables.quest_data.get_data_by_id(&quest_id);
    let is_daily_quest = quest_opt.as_ref().is_some_and(|q| q.Data.Type == 4)
        || ctx.quest_comp.info.daily.daily_quests.contains(&quest_id);
    if let Some(ref q) = quest_opt
        && q.Data.RewardId > 0
    {
        let _ = reward::grant_drop_package(&mut ctx.make_reward_context(), q.Data.RewardId, 6003)?;
    }
    if is_daily_quest {
        append_unique_int(&mut ctx.quest_comp.info.daily.claimed_daily_rewards, quest_id);
    }

    ctx.quest_comp.info.finish_quest(quest_id);

    if let Some(ref q) = quest_opt {
        execute_actions(ctx, quest_id, 0, &q.Data.FinishActions)?;
    }

    ctx.sink.push(
        QuestFinishListNotify::MSG_ID,
        &QuestFinishListNotify {
            QuestId: vec![quest_id],
        },
    );
    ctx.sink.push(
        QuestListNotify::MSG_ID,
        &QuestListNotify {
            Quests: vec![PbQuestInfo {
                QuestId: quest_id,
                Status: Some(QuestState::Finish),
            }],
        },
    );

    if ctx.quest_comp.info.daily.daily_quests.contains(&quest_id) {
        push_daily_and_branch_notifies(ctx);
    }

    let _ = refresh_available_quests(ctx, true)?;
    let _ = recheck_pending_conditions(ctx)?;

    let cur_tracked = ctx.quest_comp.info.tracked_quest_id;
    let needs_track_recovery =
        was_tracked || (cur_tracked > 0 && !ctx.quest_comp.info.has_active_quest(cur_tracked));
    if (needs_track_recovery || cur_tracked <= 0)
        && let Some(next_qid) = super::triggers::resolve_successive_track_quest(ctx, quest_id)
    {
        let allow_from_untracked = cur_tracked > 0
            || was_tracked
            || ctx
                .assets
                .tables
                .quest_data
                .get_data_by_id(&next_qid)
                .is_some_and(|q| q.Data.IsAutoTrack || q.Data.IsAutoCoverCurTrack);
        if allow_from_untracked {
            tracing::info!(
                target: "quest_engine",
                "player({}) quest {} finished: tracked_quest_id {} -> {}",
                ctx.basic_comp.player_id,
                quest_id,
                cur_tracked,
                next_qid
            );
            ctx.quest_comp.info.tracked_quest_id = next_qid;
        }
    }

    let target_wl = {
        let eval_ctx = ctx.make_eval_context();
        reward::compute_unlocked_world_level(
            ctx.assets,
            ctx.basic_comp.info.attributes.level,
            Some(&eval_ctx),
        )
    };
    if reward::apply_world_level_promotion(ctx.basic_comp, target_wl) {
        ctx.save_basic_dirty()?;
        ctx.sink.push(
            PlayerAttrNotify::MSG_ID,
            &PlayerAttrNotify {
                Attributes: vec![
                    PlayerAttr {
                        Key: Some(PlayerAttrKey::OriginWorldLevel),
                        ValueType: Some(PlayerAttrType::Int32),
                        Value: Some(PlayerAttrValueOneof::Int32Value(
                            ctx.basic_comp.info.attributes.origin_world_level,
                        )),
                    },
                    PlayerAttr {
                        Key: Some(PlayerAttrKey::CurWorldLevel),
                        ValueType: Some(PlayerAttrType::Int32),
                        Value: Some(PlayerAttrValueOneof::Int32Value(
                            ctx.basic_comp.info.attributes.cur_world_level,
                        )),
                    },
                ],
            },
        );
    }
    if QUEST_TRANSITION_DEPTH.with(|d| d.get()) <= 1
        && REFRESH_LOOP_DEPTH.with(|d| d.get()) == 0
    {
        quest_actions::push_func_open(ctx);
        crate::handlers::misc::push_level_play_and_map_mark_sync(ctx);
    }
    Ok(())
}

fn is_node_or_subtree_active(
    aq: &ActiveQuest,
    nodes: &[NodeEntry],
    root_id: i32,
) -> bool {
    if aq.is_node_active(root_id) || aq.is_node_finished(root_id) {
        return true;
    }
    nodes
        .iter()
        .any(|n| n.parent_id == root_id && is_node_or_subtree_active(aq, nodes, n.id))
}

fn deactivate_other_selector_slots<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
    nodes: &[NodeEntry],
    slots: &[Value],
    keep_cid: Option<i32>,
    push_updates: bool,
) -> io::Result<()> {
    let mut to_deactivate = Vec::new();
    if let Some(aq) = ctx.quest_comp.info.find_active_quest(quest_id) {
        for slot in slots {
            let Some(cid) = slot
                .as_object()
                .and_then(|s| s.get("Node"))
                .and_then(|n| n.as_object())
                .and_then(|n| json_int(n.get("Id")))
            else {
                continue;
            };
            if Some(cid) != keep_cid && is_node_or_subtree_active(aq, nodes, cid) {
                to_deactivate.push(cid);
            }
        }
    }
    for cid in to_deactivate {
        deactivate_subtree(ctx, quest_id, nodes, cid, push_updates)?;
        let (cancelled_child, cancelled_fail) = if let Some(scene) = ctx.scene.as_deref_mut() {
            let cc = scene.quest_timers.cancel(quest_id, cid);
            let cf = cancel_fail_timers_for_node(&mut scene.fail_timers, quest_id, cid);
            scene.release_occupations_for_node_bt(BtType::BtTypeQuest, quest_id, cid);
            scene.remove_action_node_next_idx(BtType::BtTypeQuest, quest_id, cid);
            (cc, cf)
        } else {
            (false, false)
        };
        remove_do_interact_options_for_node(ctx, quest_id, cid);
        let was_active = ctx
            .quest_comp
            .info
            .find_active_quest_mut(quest_id)
            .is_some_and(|aq| aq.mark_node_inactive(cid));
        if let Some(cnode) = find_node_by_id(nodes, cid) {
            notify_quest_node_timer_stopped(
                ctx,
                quest_id,
                nodes,
                cnode,
                cancelled_child,
                cancelled_fail,
                was_active,
                push_updates,
            );
        }
        if push_updates && was_active {
            push_node_status(
                ctx,
                quest_id,
                cid,
                NodeStatus::Destroy,
                ChildQuestNodeStatus::NotActive,
            )?;
        }
        if let Some(aq_ptr) = ctx.quest_comp.info.find_active_quest_mut(quest_id) {
            remove_int_value(&mut aq_ptr.finished_nodes, cid);
        }
        reset_quest_subtree_finished_nodes(ctx, quest_id, nodes, cid);
    }
    Ok(())
}

fn reset_quest_subtree_finished_nodes<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
    nodes: &[NodeEntry],
    parent_id: i32,
) {
    let mut reset_nodes = Vec::new();
    if let Some(aq_ptr) = ctx.quest_comp.info.find_active_quest_mut(quest_id) {
        reset_subtree_recursive(aq_ptr, nodes, parent_id, &mut reset_nodes);
    }
    for nid in reset_nodes {
        if let Some(scene) = ctx.scene.as_deref_mut() {
            scene.quest_timers.cancel(quest_id, nid);
            cancel_fail_timers_for_node(&mut scene.fail_timers, quest_id, nid);
            scene.release_occupations_for_node_bt(BtType::BtTypeQuest, quest_id, nid);
            scene.remove_action_node_next_idx(BtType::BtTypeQuest, quest_id, nid);
            scene.clear_fix_actions_for_node(BtType::BtTypeQuest, quest_id, nid);
        }
        remove_do_interact_options_for_node(ctx, quest_id, nid);
        ctx.quest_comp
            .info
            .forget_child_quest_finished(quest_id, nid);
        if let Some(node) = find_node_by_id(nodes, nid)
            && let Some(progress) = ctx.progress_comp.as_deref_mut()
        {
            for tid in super::extract_node_target_entity_ids(node) {
                progress
                    .info
                    .remove_claim(&format!("interact_done:{quest_id}:{nid}:{tid}"));
            }
        }
    }
}

fn reset_subtree_recursive(
    aq_ptr: &mut ActiveQuest,
    nodes: &[NodeEntry],
    parent_id: i32,
    out_ids: &mut Vec<i32>,
) {
    for n in nodes {
        if n.parent_id != parent_id {
            continue;
        }
        out_ids.push(n.id);
        remove_int_value(&mut aq_ptr.finished_nodes, n.id);
        aq_ptr.mark_node_inactive(n.id);
        reset_subtree_recursive(aq_ptr, nodes, n.id, out_ids);
    }
}

pub fn deactivate_subtree<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    quest_id: i32,
    nodes: &[NodeEntry],
    parent_id: i32,
    push_updates: bool,
) -> io::Result<()> {
    if !ctx.quest_comp.info.has_active_quest(quest_id) {
        return Ok(());
    }
    for n in nodes {
        if n.parent_id != parent_id {
            continue;
        }
        let (cancelled_child, cancelled_fail) = if let Some(scene) = ctx.scene.as_deref_mut() {
            let cc = scene.quest_timers.cancel(quest_id, n.id);
            let cf = cancel_fail_timers_for_node(&mut scene.fail_timers, quest_id, n.id);
            scene.release_occupations_for_node_bt(BtType::BtTypeQuest, quest_id, n.id);
            scene.remove_action_node_next_idx(BtType::BtTypeQuest, quest_id, n.id);
            scene.clear_fix_actions_for_node(BtType::BtTypeQuest, quest_id, n.id);
            (cc, cf)
        } else {
            (false, false)
        };
        remove_do_interact_options_for_node(ctx, quest_id, n.id);
        let was_active = ctx
            .quest_comp
            .info
            .find_active_quest_mut(quest_id)
            .is_some_and(|aq| aq.mark_node_inactive(n.id));
        notify_quest_node_timer_stopped(
            ctx,
            quest_id,
            nodes,
            n,
            cancelled_child,
            cancelled_fail,
            was_active,
            push_updates,
        );
        let is_child_quest = n.node_type == "ChildQuest";
        if push_updates {
            if was_active && is_child_quest {
                push_node_status(
                    ctx,
                    quest_id,
                    n.id,
                    NodeStatus::Destroy,
                    ChildQuestNodeStatus::NotActive,
                )?;
            } else if was_active || !is_child_quest {
                ctx.sink.push(
                    UpdateNodeStatusNotify::MSG_ID,
                    &UpdateNodeStatusNotify {
                        TreeOwnerId: quest_id,
                        TreeIncId: i64::from(quest_id),
                        NodeId: n.id,
                        Status: Some(NodeStatus::Destroy),
                    },
                );
            }
        }
        deactivate_subtree(ctx, quest_id, nodes, n.id, push_updates)?;
    }
    Ok(())
}

pub fn finalize_progression<S: PushSink + ?Sized>(ctx: &mut QuestContext<'_, S>) -> io::Result<()> {
    let is_top_level = FINALIZING_DEPTH.with(|d| d.get()) == 0;
    if is_top_level {
        let _guard = FinalizingGuard::enter();
        let _ = step_pending_control_nodes(ctx);
        let _ = super::triggers::reevaluate_in_range_triggers(ctx);
        if let Some(mut lp_ctx) = crate::helpers::level_play::LevelPlayContext::from_quest_ctx(ctx) {
            let _ = crate::helpers::level_play::on_condition_state_changed(&mut lp_ctx);
        }
    }
    ensure_tracked_focus_valid(ctx);
    let tracked = ctx.quest_comp.info.tracked_quest_id;
    if let Some(scene) = ctx.scene.as_deref_mut() {
        scene.current_quest_id = tracked;
    }
    sync_scene_current_node(ctx);

    ctx.sink
        .push(TraceQuestNotify::MSG_ID, &TraceQuestNotify { QuestId: tracked });
    ctx.save_quest_dirty()
}

pub fn on_alert_state_changed<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<()> {
    let mut changed = recheck_pending_conditions(ctx)?;
    if check_active_quest_failed_monitors(ctx, None)? {
        changed = true;
    }
    if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(ctx) {
        let _ = level_play::on_condition_state_changed(&mut lp_ctx)?;
    }
    if changed {
        finalize_progression(ctx)?;
    }
    Ok(())
}

fn collect_set_entity_visible_targets(acts: &[Value], want_visible: bool) -> Vec<i32> {
    let mut ids = Vec::new();
    for item in acts {
        let Some(obj) = item.as_object() else {
            continue;
        };
        if json_str(obj.get("Name")) != Some("SetEntityVisible") {
            continue;
        }
        let Some(params) = obj.get("Params").and_then(Value::as_object) else {
            continue;
        };
        let vis = json_bool(params.get("Visible")).unwrap_or(true);
        if vis != want_visible {
            continue;
        }
        for key in ["EntityIds", "EntityId", "EntityConfigId"] {
            match params.get(key) {
                Some(Value::Array(arr)) => {
                    for v in arr {
                        if let Some(eid) = json_int(Some(v)).filter(|&e| e > 0 && !ids.contains(&e))
                        {
                            ids.push(eid);
                        }
                    }
                }
                Some(v) => {
                    if let Some(eid) = json_int(Some(v)).filter(|&e| e > 0 && !ids.contains(&e)) {
                        ids.push(eid);
                    }
                }
                None => {}
            }
        }
    }
    ids
}

fn collect_finish_action_preserved_entity_ids(acts: &[Value]) -> Vec<i32> {
    let mut ids = Vec::new();
    for item in acts {
        let Some(obj) = item.as_object() else {
            continue;
        };
        if !matches!(
            json_str(obj.get("Name")),
            Some("PlayRegisteredMontage" | "AwakeEntity" | "ChangeEntityState")
        ) {
            continue;
        }
        let Some(params) = obj.get("Params").and_then(Value::as_object) else {
            continue;
        };
        for key in ["EntityIds", "EntityId", "EntityConfigId"] {
            match params.get(key) {
                Some(Value::Array(arr)) => {
                    for v in arr {
                        if let Some(eid) = json_int(Some(v)).filter(|&e| e > 0 && !ids.contains(&e))
                        {
                            ids.push(eid);
                        }
                    }
                }
                Some(v) => {
                    if let Some(eid) = json_int(Some(v)).filter(|&e| e > 0 && !ids.contains(&e)) {
                        ids.push(eid);
                    }
                }
                None => {}
            }
        }
    }
    ids
}

fn do_interact_add_option_entity_ids(node: &NodeEntry) -> Vec<i32> {
    let mut ids = Vec::new();
    let Some(cond) = get_child_condition(&node.data) else {
        return ids;
    };
    if json_str(cond.get("Type")) != Some("DoInteract") {
        return ids;
    }
    let Some(Value::Array(opts)) = cond.get("AddOptions") else {
        return ids;
    };
    for opt in opts {
        if let Some(eid) = opt
            .as_object()
            .and_then(|o| json_int(o.get("EntityId")))
            .filter(|&e| e > 0 && !ids.contains(&e))
        {
            ids.push(eid);
        }
    }
    ids
}

fn is_temporary_do_interact_entity<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    inst_id: i32,
    eid: i32,
) -> bool {
    ctx.assets
        .find_level_entity(inst_id, i64::from(eid))
        .or_else(|| ctx.assets.find_level_entity(8, i64::from(eid)))
        .is_some_and(|cfg| {
            cfg.BlueprintType.starts_with("Quest") || cfg.InSleep || cfg.IsHidden
        })
}

fn hide_revealed_do_interact_replacements_while_active<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    node: &NodeEntry,
) -> io::Result<()> {
    let Some(cond) = get_child_condition(&node.data) else {
        return Ok(());
    };
    if json_str(cond.get("Type")) != Some("DoInteract") {
        return Ok(());
    }
    let Some(Value::Array(fin_acts)) = node.data.get("FinishActions") else {
        return Ok(());
    };
    let reveal_on_finish = collect_set_entity_visible_targets(fin_acts, true);
    if reveal_on_finish.is_empty() {
        return Ok(());
    }
    let own_opts = do_interact_add_option_entity_ids(node);
    let active_targets = super::collect_active_quest_target_ids(ctx);
    let inst_id = ctx.scene.as_deref().map_or(8, |s| s.instance_id);
    let mut to_hide = Vec::new();
    for eid in reveal_on_finish {
        if own_opts.contains(&eid) || active_targets.contains(&eid) {
            continue;
        }
        let multi_map = quest_actions::is_multi_map_entity(ctx.assets, i64::from(eid));
        ctx.quest_comp
            .info
            .clear_entity_visibility_in_map(inst_id, eid, multi_map);
        let default_hidden = ctx
            .assets
            .find_level_entity(inst_id, i64::from(eid))
            .or_else(|| ctx.assets.find_level_entity(8, i64::from(eid)))
            .is_some_and(|cfg| cfg.IsHidden || cfg.InSleep);
        if !default_hidden {
            ctx.quest_comp
                .info
                .set_entity_hidden_in_map(inst_id, eid, multi_map);
        }
        to_hide.push(eid);
    }
    if !to_hide.is_empty() {
        quest_actions::push_quest_entity_visibility_updates(ctx, &to_hide, false);
    }
    Ok(())
}

fn cleanup_finished_do_interact_temp_entities<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    node: &NodeEntry,
) -> io::Result<()> {
    let opt_ids = do_interact_add_option_entity_ids(node);
    if opt_ids.is_empty() {
        return Ok(());
    }
    let finish_actions = node.data.get("FinishActions").and_then(Value::as_array);
    let reveal_on_finish = finish_actions
        .map(|acts| collect_set_entity_visible_targets(acts, true))
        .unwrap_or_default();
    if reveal_on_finish.is_empty() {
        return Ok(());
    }
    let referenced_on_finish = finish_actions
        .map(|acts| collect_finish_action_preserved_entity_ids(acts))
        .unwrap_or_default();
    let active_targets = super::collect_active_quest_target_ids(ctx);
    let inst_id = ctx.scene.as_deref().map_or(8, |s| s.instance_id);
    let mut to_hide = Vec::new();
    for eid in opt_ids {
        if reveal_on_finish.contains(&eid)
            || referenced_on_finish.contains(&eid)
            || active_targets.contains(&eid)
        {
            continue;
        }
        if is_temporary_do_interact_entity(ctx, inst_id, eid) {
            ctx.quest_comp.info.clear_entity_visibility_in_map(
                inst_id,
                eid,
                quest_actions::is_multi_map_entity(ctx.assets, i64::from(eid)),
            );
            to_hide.push(eid);
        }
    }
    if !to_hide.is_empty() {
        quest_actions::push_quest_entity_visibility_updates(ctx, &to_hide, false);
    }
    Ok(())
}

pub fn reconcile_do_interact_doorway_visibility<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<()> {
    let active_snap = snapshot_active_quest_ids(ctx);
    for qid in &active_snap {
        let Some(aq) = ctx.quest_comp.info.find_active_quest(*qid).cloned() else {
            continue;
        };
        let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(*qid) else {
            continue;
        };
        for &nid in &aq.active_nodes {
            if let Some(node) = find_node_by_id(&nodes, nid) {
                hide_revealed_do_interact_replacements_while_active(ctx, node)?;
            }
        }
        for &fid in &aq.finished_nodes {
            if let Some(node) = find_node_by_id(&nodes, fid)
                && node
                    .data
                    .get("FinishActions")
                    .and_then(Value::as_array)
                    .is_some_and(|acts| !collect_set_entity_visible_targets(acts, true).is_empty())
            {
                cleanup_finished_do_interact_temp_entities(ctx, node)?;
            }
        }
    }

    let inst_id = ctx.scene.as_deref().map_or(8, |s| s.instance_id);
    let has_shown_temp = ctx
        .quest_comp
        .info
        .world
        .shown_entities
        .iter()
        .copied()
        .chain(
            ctx.quest_comp
                .info
                .world
                .scoped_shown_entities
                .iter()
                .filter(|r| r.map_id == inst_id)
                .map(|r| r.entity_id),
        )
        .any(|eid| {
            ctx.assets
                .find_level_entity(inst_id, i64::from(eid))
                .or_else(|| ctx.assets.find_level_entity(8, i64::from(eid)))
                .is_some_and(|cfg| cfg.BlueprintType.starts_with("Quest"))
        });
    if has_shown_temp {
        let finished_ids = ctx.quest_comp.info.finished_quests.clone();
        for qid in finished_ids {
            let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(qid) else {
                continue;
            };
            for node in nodes.iter() {
                if node.node_type == "ChildQuest"
                    && node
                        .data
                        .get("FinishActions")
                        .and_then(Value::as_array)
                        .is_some_and(|acts| {
                            !collect_set_entity_visible_targets(acts, true).is_empty()
                        })
                {
                    cleanup_finished_do_interact_temp_entities(ctx, node)?;
                }
            }
        }
    }
    Ok(())
}
