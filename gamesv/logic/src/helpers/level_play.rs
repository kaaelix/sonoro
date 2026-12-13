use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::io;

use serde_json::{Map, Value};
use sonoro_common::fs::FileSystem;
use sonoro_gamesv_data::Assets;
use sonoro_gamesv_data::asset_indexes::{entity_world_pos, entity_world_rot};
use sonoro_gamesv_data::lazy_node_store::NodeEntry;
use sonoro_gamesv_data::tables::entity_components::range::ShapeConfig;
use sonoro_gamesv_data::tables::level_entity_config::LevelEntityConfig;
use sonoro_gamesv_data::tables::level_play_data::{LevelPlayData, LevelPlayZaxisConfig};
use sonoro_gamesv_fs::progress_info::ProgressInfo;
use sonoro_gamesv_fs::quest_info::append_unique_int;
use sonoro_gamesv_fs::quest_info::remove_int_value;
use sonoro_proto::enums::{
    BtType, ChildQuestNodeStatus, EAttributeType, FailReason, GameCtxType, NodeStatus,
};
use sonoro_proto::pb::{
    BehaviorTreeInfoNotify, BtRollbackInfo, BtRollbackInfoNotify, BtRollbackNotify,
    BtRollbackStartNotify, BtVarUpdateNotify, ChildQuestNodeInfo, ChildQuestNodeProgress,
    ChildQuestNodeProgressProgressOneof, EnterLevelPlayNotify, EntityAddNotify,
    EntityRemoveDynamicInteractNotify, EntityRemoveInfo,
    EntityRemoveNotify, FailRollbackData, GameCtxPbCtxInfoOneof, KillProgress,
    LeaveLevelPlayNotify, LevelPlayDestroyActionCtxPb, LevelPlayFirstNotify, LevelPlayInfo,
    LevelPlayInfoNotify, LevelPlayOpenActionCtxPb, LevelPlayRewardActionCtxPb,
    LevelPlayStateNotify, NodeInfo, NodeInfoExtraInfoOneof, TimerInfoPb, TreeInfo,
    UpdateNodeProgressNotify, UpdateNodeStatusNotify, UpdateTimerInfoNotify, VarDefinePb,
    VarDefinePbValueOneof,
};

use crate::component::entity::small::{
    ConfigComponent, ConfigType, EntityState, EntityType, MonsterCaptureComponent,
    PositionComponent, StateTagComponent,
};
use crate::component::entity::{EntityComponentStorage, TagComponent};
use crate::component::player::{
    PlayerBasicComponent, PlayerEchoComponent, PlayerGuideComponent, PlayerInventoryComponent,
    PlayerMailComponent, PlayerMapComponent, PlayerProgressComponent, PlayerQuestComponent,
    PlayerRoleComponent, PlayerSceneComponent, PlayerWeaponComponent,
};
use crate::event_queue::EventQueue;
use crate::helpers::attributes;
use crate::helpers::condition::{self, EvalContext};
use crate::helpers::gameplay_tags;
use crate::helpers::prologue_quest;
use crate::helpers::quest_actions;
use crate::helpers::quest_engine;
use crate::helpers::quest_types::{
    ActivityNotifyFn, DeferredBtVar, QuestContext, json_bool, json_float, json_int, json_str,
    repeater_cooldown_key, subtree_wait_delay_ms,
};
use crate::helpers::reward::{self, RewardContext, RewardItem};
use crate::scene::{Scene, now_millis};
use crate::schedulers::quest_timer_queue::QuestTimerEntry;
use crate::sink::PushSink;

const NORMAL_MONSTER_RESPAWN_MS: i64 = 60_000;
const BOSS_MONSTER_RESPAWN_MS: i64 = 180_000;
const COLLECTIBLE_RESPAWN_MS: i64 = 300_000;
const ANIMAL_RESPAWN_MS: i64 = 60_000;
const MAX_STEPS_PER_ADVANCE: usize = 512;

thread_local! {
    static LP_ADVANCE_ACTIVE: RefCell<Vec<i32>> = const { RefCell::new(Vec::new()) };
    static LP_PENDING_READVANCE: RefCell<Vec<i32>> = const { RefCell::new(Vec::new()) };
    static LP_ROLLBACK_ACTIVE: RefCell<Vec<i32>> = const { RefCell::new(Vec::new()) };
    static LP_REPEATER_TRANSIENT_DEPTH: Cell<u32> = const { Cell::new(0) };
    static LP_PASSIVE_QUEST_SYNC_ACTIVE: Cell<bool> = const { Cell::new(false) };
}

struct RepeaterTransientGuard;
impl RepeaterTransientGuard {
    fn enter() -> Self {
        LP_REPEATER_TRANSIENT_DEPTH.with(|d| d.set(d.get().saturating_add(1)));
        Self
    }
}
impl Drop for RepeaterTransientGuard {
    fn drop(&mut self) {
        LP_REPEATER_TRANSIENT_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

struct PassiveQuestLpSyncGuard;
impl PassiveQuestLpSyncGuard {
    fn try_enter() -> Option<Self> {
        LP_PASSIVE_QUEST_SYNC_ACTIVE.with(|active| {
            if active.get() {
                None
            } else {
                active.set(true);
                Some(Self)
            }
        })
    }
}
impl Drop for PassiveQuestLpSyncGuard {
    fn drop(&mut self) {
        LP_PASSIVE_QUEST_SYNC_ACTIVE.with(|active| active.set(false));
    }
}

#[inline]
fn is_lp_repeater_transient() -> bool {
    LP_REPEATER_TRANSIENT_DEPTH.with(|d| d.get() > 0)
}

fn run_lp_fix_processor<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    node: &NodeEntry,
    allowed_timings: &[&str],
    push_updates: bool,
) -> io::Result<quest_engine::FixProcessorOutcome> {
    if is_lp_repeater_transient() || node.data.get("FixProcessor").is_none() {
        return Ok(quest_engine::FixProcessorOutcome::default());
    }
    let mut qctx = ctx.as_quest_ctx();
    quest_engine::run_node_fix_processor_for_bt(
        &mut qctx,
        BtType::BtTypeLevelPlay,
        lp_id,
        node,
        allowed_timings,
        push_updates,
    )
}

/// Returns `true` when every leaf `ChildQuest` in the `Repeater` subtree is a
/// synchronous condition check (e.g. `CheckConditionGroup` / `CompareVar`), with no
/// branching `ConditionSelector`, so post-initial iterations can avoid spamming UI notifies.
fn is_lp_background_poll_repeater(nodes: &[NodeEntry], repeater_id: i32) -> bool {
    let mut stack = vec![repeater_id];
    let mut saw_child_quest = false;
    let mut visited = 0usize;
    while let Some(pid) = stack.pop() {
        for n in nodes {
            if n.parent_id != pid {
                continue;
            }
            visited += 1;
            if visited > 64 {
                return false;
            }
            if n.node_type == "ConditionSelector" {
                return false;
            }
            if n.node_type == "ChildQuest" {
                saw_child_quest = true;
                let ctype = quest_engine::get_child_condition_pub(&n.data)
                    .and_then(|c| json_str(c.get("Type")))
                    .unwrap_or("");
                if !matches!(ctype, "CheckConditionGroup" | "CompareVar") {
                    return false;
                }
            } else {
                stack.push(n.id);
            }
        }
    }
    saw_child_quest
}

fn executed_lp_subtree_wait_delay_ms(
    progress_comp: Option<&PlayerProgressComponent>,
    lp_id: i32,
    nodes: &[NodeEntry],
    parent_id: i32,
) -> i64 {
    let mut total_ms = 0i64;
    for child in nodes {
        if child.parent_id != parent_id || !is_level_play_node_marked(progress_comp, lp_id, child.id)
        {
            continue;
        }
        if let Value::Object(obj) = &child.data {
            total_ms += crate::helpers::quest_types::action_list_wait_delay_ms(obj.get("Actions"));
            total_ms +=
                crate::helpers::quest_types::action_list_wait_delay_ms(obj.get("FinishActions"));
            if let Some(single) = obj.get("Action") {
                total_ms += crate::helpers::quest_types::wait_action_delay_ms(single);
            }
        }
        total_ms += executed_lp_subtree_wait_delay_ms(progress_comp, lp_id, nodes, child.id);
    }
    total_ms
}

fn has_non_empty_action_list(val: Option<&Value>) -> bool {
    val.and_then(Value::as_array).is_some_and(|a| !a.is_empty())
}

fn lp_repeater_has_ready_exit_selector_slot<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    nodes: &[NodeEntry],
    repeater_id: i32,
    player_pos_opt: Option<[f32; 3]>,
) -> Option<i32> {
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
            let qctx = ctx.as_quest_ctx();
            quest_engine::triggers::eval_inline_condition_bt(
                &qctx,
                BtType::BtTypeLevelPlay,
                lp_id,
                sc,
            )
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
        let Some(n) = find_lp_node_by_id(nodes, nid) else {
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
            if is_level_play_node_marked(ctx.progress_comp.as_deref(), lp_id, n.id) {
                continue;
            }
            if !is_lp_child_quest_satisfied_now(ctx, lp_id, n, player_pos_opt) {
                return None;
            }
            let obj = n.data.as_object();
            let has_acts = obj.is_some_and(|o| {
                has_non_empty_action_list(o.get("EnterActions"))
                    || has_non_empty_action_list(o.get("FinishActions"))
            });
            let has_blocking_flow = obj.is_some_and(|o| {
                ["EnterActions", "FinishActions"].into_iter().any(|field| {
                    o.get(field)
                        .and_then(Value::as_array)
                        .is_some_and(|arr| {
                            arr.iter()
                                .any(quest_engine::triggers::is_sync_play_flow_action)
                        })
                })
            });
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

fn is_lp_subtree_child_quests_finished(
    progress_comp: Option<&PlayerProgressComponent>,
    lp_id: i32,
    nodes: &[NodeEntry],
    root_id: i32,
) -> bool {
    let mut stack = vec![root_id];
    let mut visited = 0usize;
    let mut saw_child_quest = false;
    while let Some(nid) = stack.pop() {
        let Some(n) = find_lp_node_by_id(nodes, nid) else {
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
            if !is_level_play_node_marked(progress_comp, lp_id, n.id) {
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

struct LpRollbackGuard {
    lp_id: i32,
}
impl LpRollbackGuard {
    fn try_enter(lp_id: i32) -> Option<Self> {
        LP_ROLLBACK_ACTIVE.with(|list| {
            let mut v = list.borrow_mut();
            if v.contains(&lp_id) {
                return None;
            }
            v.push(lp_id);
            Some(Self { lp_id })
        })
    }
}
impl Drop for LpRollbackGuard {
    fn drop(&mut self) {
        LP_ROLLBACK_ACTIVE.with(|list| {
            list.borrow_mut().retain(|&id| id != self.lp_id);
        });
    }
}

struct LpAdvanceGuard {
    lp_id: i32,
}

impl LpAdvanceGuard {
    fn try_enter(lp_id: i32) -> Option<Self> {
        LP_ADVANCE_ACTIVE.with(|s| {
            let mut active = s.borrow_mut();
            if active.contains(&lp_id) {
                return None;
            }
            active.push(lp_id);
            Some(Self { lp_id })
        })
    }
}

impl Drop for LpAdvanceGuard {
    fn drop(&mut self) {
        LP_ADVANCE_ACTIVE.with(|s| {
            let mut active = s.borrow_mut();
            if let Some(pos) = active.iter().rposition(|&id| id == self.lp_id) {
                active.swap_remove(pos);
            }
        });
    }
}

fn mark_lp_pending_readvance(lp_id: i32) {
    LP_PENDING_READVANCE.with(|s| {
        let mut pending = s.borrow_mut();
        if !pending.contains(&lp_id) {
            pending.push(lp_id);
        }
    });
}

fn take_lp_pending_readvance(lp_id: i32) -> bool {
    LP_PENDING_READVANCE.with(|s| {
        let mut pending = s.borrow_mut();
        if let Some(pos) = pending.iter().rposition(|&id| id == lp_id) {
            pending.swap_remove(pos);
            true
        } else {
            false
        }
    })
}

fn has_pending_wait_for_lp_node<S: PushSink + ?Sized>(
    ctx: &LevelPlayContext<'_, S>,
    lp_id: i32,
    node_id: i32,
) -> bool {
    if ctx
        .scene
        .has_pending_or_deferred_flow_for_bt_node(BtType::BtTypeLevelPlay, lp_id, node_id)
    {
        return true;
    }
    let map_id = ctx.scene.instance_id;
    ctx.scene.pending_deferred_actions.iter().any(|e| {
        e.bt_type == BtType::BtTypeLevelPlay
            && e.quest_id == lp_id
            && e.node_id == node_id
            && (e.wait_due_ms.is_some() || e.flow_inc_id.is_some())
            && !(!e.actions.is_empty()
                && e.actions
                    .iter()
                    .all(|a| quest_actions::action_awakens_only_qte_entities(ctx.assets, map_id, a)))
    })
}

fn next_lp_action_slice_end(
    items: &[Value],
    start_idx: usize,
    split_on_wait: bool,
) -> (usize, bool, i64) {
    for (offset, act) in items[start_idx..].iter().enumerate() {
        if quest_engine::triggers::is_sync_play_flow_action(act) {
            return (start_idx + offset, true, 0);
        }
        if split_on_wait {
            let idx = start_idx + offset;
            let delay_ms = crate::helpers::quest_types::wait_action_delay_ms(act).max(
                crate::helpers::quest_types::switch_sub_levels_teleport_defer_ms(items, idx),
            );
            if delay_ms > 0 {
                return (idx, false, delay_ms.clamp(100, 60_000));
            }
        }
    }
    (items.len().saturating_sub(1), false, 0)
}

fn clear_lp_scene_runtime_state(scene: &mut Scene, lp_id: i32) -> Vec<crate::scene::DynamicInteractOption> {
    scene.sent_lp_bt_trees.remove(&lp_id);
    scene.lp_open_actions_fired.remove(&lp_id);
    scene.lp_added_player_buffs.remove(&lp_id);
    scene.lp_timers.cancel_quest(lp_id);
    scene.fail_timers.cancel_quest(lp_id);
    scene.lp_fail_timers.cancel_quest(lp_id);
    scene.remove_bt_timers_for_bt(BtType::BtTypeLevelPlay, lp_id);
    scene.release_occupations_for_tree_bt(
        BtType::BtTypeLevelPlay,
        lp_id,
        crate::helpers::quest_types::bt_tree_inc_id(BtType::BtTypeLevelPlay, lp_id),
    );
    scene.clear_save_nodes_for_bt(BtType::BtTypeLevelPlay, lp_id);
    scene.clear_action_node_progress_for_bt(BtType::BtTypeLevelPlay, lp_id);
    scene.clear_deferred_actions_for_bt(BtType::BtTypeLevelPlay, lp_id);
    scene.clear_lp_killed_entities(lp_id);
    scene.clear_repeater_state_for_bt(BtType::BtTypeLevelPlay, lp_id);
    scene.clear_role_exit_grace_for_owner(lp_id);
    scene.clear_fix_actions_for_bt(BtType::BtTypeLevelPlay, lp_id);
    let mut removed = Vec::new();
    let mut i = scene.dynamic_interact_options.len();
    while i > 0 {
        i -= 1;
        let opt = &scene.dynamic_interact_options[i];
        if opt.bt_type == BtType::BtTypeLevelPlay && opt.quest_id == lp_id {
            removed.push(scene.dynamic_interact_options.swap_remove(i));
        }
    }
    removed
}

pub fn clear_lp_progress_runtime_keys(pc_info: &mut ProgressInfo, lp_id: i32) -> bool {
    let kill_pfx = format!("lp_kill:{lp_id}:");
    let interact_pfx = format!("lp_interact:{lp_id}:");
    let score_pfx = format!("lp_score:{lp_id}:");
    let psp_pfx = format!("quest_psp:{lp_id}:");
    let claimed_key = format!("lp_reward_claimed:{lp_id}");
    let reward_cnt_pfx = format!("lp:reward_cnt:{lp_id}");
    let matches_key = |k: &str| {
        k.starts_with(&kill_pfx)
            || k.starts_with(&interact_pfx)
            || k.starts_with(&score_pfx)
            || k.starts_with(&psp_pfx)
            || k == claimed_key
            || k == reward_cnt_pfx
    };
    let before_claims = pc_info.dynamic.claims.len();
    pc_info.retain_claims(|c| !matches_key(c));
    let mut dirty = pc_info.dynamic.claims.len() != before_claims;
    for kv in &mut pc_info.dynamic.ints {
        if matches_key(&kv.key) && kv.val != 0 {
            kv.val = 0;
            dirty = true;
        }
    }
    dirty
}

fn push_removed_dynamic_interacts<S: PushSink + ?Sized>(
    sink: &mut S,
    removed: Vec<crate::scene::DynamicInteractOption>,
) {
    for opt in removed {
        sink.push(
            EntityRemoveDynamicInteractNotify::MSG_ID,
            &EntityRemoveDynamicInteractNotify {
                OptionGuid: opt.option_guid.into_bytes(),
                EntityId: opt.entity_net_id,
            },
        );
    }
}

fn restore_lp_added_player_buffs<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
) {
    if let Some(buffs) = ctx.scene.lp_added_player_buffs.remove(&lp_id)
        && !buffs.is_empty()
    {
        let mut qctx = ctx.as_quest_ctx();
        quest_actions::remove_player_buffs_by_ids(&mut qctx, &buffs);
    }
}

fn run_lp_lifecycle_actions<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    ctx_type: GameCtxType,
    ctx_info: GameCtxPbCtxInfoOneof,
    actions: &[Value],
) {
    if actions.is_empty() {
        return;
    }
    let arr = Value::Array(actions.to_vec());
    run_level_play_actions(ctx, lp_id, 0, Some(&arr), None);
    let mut qctx = ctx.as_quest_ctx();
    quest_engine::triggers::push_entity_level_events(&mut qctx, ctx_type, ctx_info, actions);
}

fn run_lp_open_actions_if_needed<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp: &LevelPlayData,
) {
    if lp.Data.LevelPlayOpenActions.is_empty()
        || !ctx.scene.lp_open_actions_fired.insert(lp.LevelPlayId)
    {
        return;
    }
    run_lp_lifecycle_actions(
        ctx,
        lp.LevelPlayId,
        GameCtxType::LevelPlayOpenAction,
        GameCtxPbCtxInfoOneof::LevelPlayOpenAction(LevelPlayOpenActionCtxPb {
            LevelPlayId: lp.LevelPlayId,
        }),
        &lp.Data.LevelPlayOpenActions,
    );
}

fn run_lp_close_actions<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
) {
    ctx.scene.lp_open_actions_fired.remove(&lp_id);
    if let Some(lp) = ctx
        .assets
        .tables
        .level_play_data
        .get_data_by_id(&lp_id)
        .map(|c| c.into_owned())
        && !lp.Data.LevelPlayCloseActions.is_empty()
    {
        run_lp_lifecycle_actions(
            ctx,
            lp_id,
            GameCtxType::LevelPlayDestroyAction,
            GameCtxPbCtxInfoOneof::LevelPlayDestroyAction(LevelPlayDestroyActionCtxPb {
                LevelPlayId: lp_id,
            }),
            &lp.Data.LevelPlayCloseActions,
        );
    }
}

fn compute_lp_refresh_due_ms(rc_val: &Value, now_ms: i64) -> Option<i64> {
    let rc = rc_val.as_object()?;
    match json_str(rc.get("Type"))? {
        "FixedDateTime" => {
            if json_str(rc.get("UpdateType")) == Some("Weekly") {
                let now_secs = now_ms.div_euclid(1000);
                // Logical day rolls at 04:00; 1970-01-01 was Thursday (weekday index 3, Mon=0).
                let logical_day = (now_secs - 4 * 3600).div_euclid(86_400);
                let weekday = (logical_day + 3).rem_euclid(7);
                let days_until_monday = 7 - weekday;
                let target_day = logical_day + days_until_monday;
                let target_secs = target_day * 86_400 + 4 * 3600;
                Some(target_secs * 1000)
            } else {
                let daily_rule = serde_json::json!({
                    "Type": "FixedDateTime",
                    "Hours": 4,
                    "Minutes": 0,
                    "Seconds": 0,
                });
                crate::helpers::world_controllers::compute_refresh_due_ms(&daily_rule, now_ms, 86_400)
            }
        }
        "Completed" | "ChildDestroy" => {
            let secs = i64::from(json_int(rc.get("MinRefreshCd")).unwrap_or(0)).max(1);
            Some(now_ms.saturating_add(secs * 1000))
        }
        "CustomRefresh" => {
            let secs = i64::from(json_int(rc.get("CompletedRefreshTime")).unwrap_or(0)).max(1);
            Some(now_ms.saturating_add(secs * 1000))
        }
        "CustomOnlineRefresh" => {
            let single = rc.get("SingleOnlineRefresh").and_then(Value::as_object);
            let secs = single
                .and_then(|s| json_int(s.get("CompletedRefreshTime")).or_else(|| json_int(s.get("AwardedRefreshTime"))))
                .unwrap_or(0);
            if secs <= 0 {
                return None;
            }
            Some(now_ms.saturating_add(i64::from(secs) * 1000))
        }
        "ChildDestroyOrAwarded" => {
            let cd = rc
                .get("ChildDestroyRefreshCd")
                .and_then(|v| v.get("MinRefreshCd"))
                .and_then(|v| json_int(Some(v)))
                .or_else(|| {
                    rc.get("AwardedRefreshCd")
                        .and_then(|v| v.get("MinRefreshCd"))
                        .and_then(|v| json_int(Some(v)))
                })
                .unwrap_or(0);
            if cd <= 0 {
                return None;
            }
            Some(now_ms.saturating_add(i64::from(cd) * 1000))
        }
        _ => None,
    }
}

pub fn compute_lp_awarded_refresh_due_ms(rc_val: &Value, now_ms: i64) -> Option<i64> {
    let rc = rc_val.as_object()?;
    match json_str(rc.get("Type"))? {
        "CustomOnlineRefresh" => {
            let secs = rc
                .get("SingleOnlineRefresh")
                .and_then(Value::as_object)
                .and_then(|s| json_int(s.get("AwardedRefreshTime")))
                .unwrap_or(0);
            (secs > 0).then(|| now_ms.saturating_add(i64::from(secs) * 1000))
        }
        "ChildDestroyOrAwarded" => {
            let cd = rc
                .get("AwardedRefreshCd")
                .and_then(|v| v.get("MinRefreshCd"))
                .and_then(|v| json_int(Some(v)))
                .unwrap_or(0);
            (cd > 0).then(|| now_ms.saturating_add(i64::from(cd) * 1000))
        }
        _ => None,
    }
}

fn refresh_due_level_plays<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
) -> io::Result<()> {
    let now_ms = now_millis();
    let due_lps: Vec<i32> = ctx
        .progress_comp
        .as_deref()
        .map(|pc| {
            pc.info
                .dynamic
                .ints
                .iter()
                .filter_map(|e| {
                    let rest = e.key.strip_prefix("lp_refresh_due:")?;
                    (e.val > 0 && now_ms >= e.val)
                        .then(|| rest.parse::<i32>().ok())
                        .flatten()
                })
                .collect()
        })
        .unwrap_or_default();
    if due_lps.is_empty() {
        return Ok(());
    }

    let mut pc_dirty = false;
    for lp_id in due_lps {
        let refresh_key = format!("lp_refresh_due:{lp_id}");
        if let Some(pc) = ctx.progress_comp.as_deref_mut() {
            pc.info.set_key_int(&refresh_key, 0);
            pc.info.set_key_int(&format!("lp_state:{lp_id}"), 2);
            clear_lp_progress_runtime_keys(&mut pc.info, lp_id);
            pc_dirty = true;
        }
        clear_lp_bt_booted(ctx, lp_id, &mut pc_dirty);
        clear_lp_awake_node(ctx, lp_id, None, &mut pc_dirty);
        if let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id) {
            for node in nodes.iter() {
                clear_lp_node_finished(ctx, lp_id, node.id, &mut pc_dirty);
            }
        }
        let removed_dyn = clear_lp_scene_runtime_state(ctx.scene, lp_id);
        push_removed_dynamic_interacts(ctx.sink, removed_dyn);
        let lp_idx = ctx
            .assets
            .tables
            .level_play_data
            .items
            .iter()
            .position(|x| x.LevelPlayId == lp_id);
        if let Some(idx) = lp_idx {
            let lp = &ctx.assets.tables.level_play_data.items[idx];
            let mut reset_eids = Vec::new();
            if let Some(rc) = &lp.Data.LevelPlayRewardConfig
                && rc.RewardEntityId > 0
            {
                let _ = remove_int_value(&mut ctx.quest_comp.info.opened_chests, rc.RewardEntityId);
                reset_eids.push(rc.RewardEntityId);
            }
            for ch in &lp.Data.Children {
                if let Some(cid) = parse_lp_ref_id(ch) {
                    let _ = remove_int_value(&mut ctx.quest_comp.info.opened_chests, cid);
                    if !reset_eids.contains(&cid) {
                        reset_eids.push(cid);
                    }
                }
            }
            let target_map_id = if lp.Data.InstanceId > 0 {
                lp.Data.InstanceId
            } else if lp.Data.LevelId > 0 {
                lp.Data.LevelId
            } else {
                ctx.scene.instance_id
            };
            let same_scene = matches_scene_instance(ctx.assets, lp, ctx.scene.instance_id);
            if !reset_eids.is_empty() {
                let cur_map_id = ctx.scene.instance_id;
                if same_scene {
                    let mut qctx = ctx.as_quest_ctx();
                    let _ = quest_actions::remove_entities_by_config_ids(&mut qctx, &reset_eids, true);
                }
                for eid in reset_eids {
                    let multi_map = quest_actions::is_multi_map_entity(ctx.assets, i64::from(eid));
                    ctx.quest_comp
                        .info
                        .clear_entity_state_in_map(target_map_id, i64::from(eid), multi_map);
                    ctx.quest_comp
                        .info
                        .unmark_entity_shown_in_map(target_map_id, eid, multi_map);
                    if same_scene && cur_map_id != target_map_id {
                        ctx.quest_comp
                            .info
                            .clear_entity_state_in_map(cur_map_id, i64::from(eid), multi_map);
                        ctx.quest_comp
                            .info
                            .unmark_entity_shown_in_map(cur_map_id, eid, multi_map);
                    }
                }
            }
        }
        ctx.quest_comp.info.completed_level_plays.retain(|&id| id != lp_id);
        let _ = remove_int_value(&mut ctx.quest_comp.info.progress.entered_level_plays, lp_id);
        ctx.sink.push(
            LevelPlayStateNotify::MSG_ID,
            &LevelPlayStateNotify {
                State: 2,
                CompleteNumber: 0,
                Id: lp_id,
            },
        );
    }
    if pc_dirty && ctx.progress_comp.is_some() {
        ctx.save_progress_dirty()?;
    }
    ctx.save_quest_dirty()?;
    Ok(())
}

pub struct LevelPlayContext<'a, S: PushSink + ?Sized> {
    pub assets: &'a Assets,
    pub fs: &'a FileSystem,
    pub sink: &'a mut S,
    pub scene: &'a mut Scene,
    pub scene_comp: Option<&'a mut PlayerSceneComponent>,
    pub events: &'a mut EventQueue,
    pub basic_comp: &'a mut PlayerBasicComponent,
    pub inventory_comp: &'a mut PlayerInventoryComponent,
    pub weapon_comp: &'a mut PlayerWeaponComponent,
    pub echo_comp: &'a mut PlayerEchoComponent,
    pub map_comp: &'a mut PlayerMapComponent,
    pub quest_comp: &'a mut PlayerQuestComponent,
    pub role_comp: Option<&'a mut PlayerRoleComponent>,
    pub guide_comp: Option<&'a mut PlayerGuideComponent>,
    pub mail_comp: Option<&'a mut PlayerMailComponent>,
    pub progress_comp: Option<&'a mut PlayerProgressComponent>,
    pub dirty_saves: Option<&'a mut crate::schedulers::DirtySaveQueue>,
    pub activity_notify: Option<ActivityNotifyFn<S>>,
}

pub struct ResolvedEntityConfig {
    pub blueprint_type: String,
    pub components: sonoro_gamesv_data::tables::entity_components::Components,
}

impl<'a, S: PushSink + ?Sized> LevelPlayContext<'a, S> {
    pub fn from_quest_ctx<'b>(
        qctx: &'b mut QuestContext<'a, S>,
    ) -> Option<LevelPlayContext<'b, S>> {
        let scene = qctx.scene.as_deref_mut()?;
        Some(LevelPlayContext {
            assets: qctx.assets,
            fs: qctx.fs,
            sink: qctx.sink,
            scene,
            scene_comp: qctx.scene_comp.as_deref_mut(),
            events: qctx.events,
            basic_comp: qctx.basic_comp,
            inventory_comp: qctx.inventory_comp,
            weapon_comp: qctx.weapon_comp,
            echo_comp: qctx.echo_comp,
            map_comp: qctx.map_comp,
            quest_comp: qctx.quest_comp,
            role_comp: qctx.role_comp.as_deref_mut(),
            guide_comp: qctx.guide_comp.as_deref_mut(),
            mail_comp: qctx.mail_comp.as_deref_mut(),
            progress_comp: qctx.progress_comp.as_deref_mut(),
            dirty_saves: qctx.dirty_saves.as_deref_mut(),
            activity_notify: qctx.activity_notify,
        })
    }

    pub fn as_quest_ctx(&mut self) -> QuestContext<'_, S> {
        QuestContext {
            assets: self.assets,
            fs: self.fs,
            sink: self.sink,
            scene: Some(self.scene),
            scene_comp: self.scene_comp.as_deref_mut(),
            events: self.events,
            basic_comp: self.basic_comp,
            inventory_comp: self.inventory_comp,
            weapon_comp: self.weapon_comp,
            echo_comp: self.echo_comp,
            map_comp: self.map_comp,
            quest_comp: self.quest_comp,
            role_comp: self.role_comp.as_deref_mut(),
            guide_comp: self.guide_comp.as_deref_mut(),
            mail_comp: self.mail_comp.as_deref_mut(),
            progress_comp: self.progress_comp.as_deref_mut(),
            dirty_saves: self.dirty_saves.as_deref_mut(),
            activity_notify: self.activity_notify,
        }
    }

    pub fn as_reward_ctx(&mut self) -> RewardContext<'_, S> {
        RewardContext {
            fs: self.fs,
            assets: self.assets,
            sink: self.sink,
            basic_comp: self.basic_comp,
            inventory_comp: self.inventory_comp,
            weapon_comp: self.weapon_comp,
            echo_comp: self.echo_comp,
            progress_comp: self.progress_comp.as_deref_mut(),
            quest_comp: Some(self.quest_comp),
            map_comp: Some(self.map_comp),
            role_comp: self.role_comp.as_deref(),
            guide_comp: self.guide_comp.as_deref(),
            dirty_saves: self.dirty_saves.as_deref_mut(),
        }
    }

    pub fn save_quest_dirty(&mut self) -> io::Result<()> {
        if let Some(ds) = self.dirty_saves.as_deref_mut() {
            ds.mark_quest_dirty();
            Ok(())
        } else {
            self.quest_comp.save(self.fs)
        }
    }

    pub fn save_progress_dirty(&mut self) -> io::Result<()> {
        if let Some(ds) = self.dirty_saves.as_deref_mut() {
            ds.mark_progress_dirty();
            Ok(())
        } else if let Some(pc) = self.progress_comp.as_deref() {
            pc.save(self.fs)
        } else {
            Ok(())
        }
    }

    pub fn save_map_dirty(&mut self) -> io::Result<()> {
        if let Some(ds) = self.dirty_saves.as_deref_mut() {
            ds.mark_map_dirty();
            Ok(())
        } else {
            self.map_comp.save(self.fs)
        }
    }

    pub fn save_scene_instance_dirty(&mut self) -> io::Result<()> {
        if let Some(ds) = self.dirty_saves.as_deref_mut() {
            ds.mark_scene_instance_dirty();
            Ok(())
        } else {
            self.scene.save_instance(self.fs)
        }
    }

    pub fn save_entity_dirty(&mut self, entity: crate::events::EntityHandle) -> io::Result<()> {
        if let Some(ds) = self.dirty_saves.as_deref_mut() {
            ds.mark_entity_dirty(entity.net_id);
            Ok(())
        } else {
            self.scene.save_entity(self.fs, entity)
        }
    }

    pub fn make_eval_context(&self) -> EvalContext<'_> {
        self.make_eval_context_for_lp(0)
    }

    pub fn make_eval_context_for_lp(&self, lp_id: i32) -> EvalContext<'_> {
        EvalContext {
            assets: Some(self.assets),
            basic_comp: self.basic_comp,
            echo_comp: self.echo_comp,
            inventory_comp: self.inventory_comp,
            map_comp: self.map_comp,
            quest_comp: self.quest_comp,
            role_comp: self.role_comp.as_deref(),
            weapon_comp: Some(&*self.weapon_comp),
            guide_comp: self.guide_comp.as_deref(),
            progress_comp: self.progress_comp.as_deref(),
            scene: Some(&*self.scene),
            owner_quest_id: lp_id,
            owner_is_level_play: true,
            target_role_id: 0,
            self_entity_config_id: 0,
        }
    }
}

pub fn resolve_entity_config(
    assets: &Assets,
    scene_map_id: i32,
    config_id: i64,
) -> Option<ResolvedEntityConfig> {
    if config_id <= 0 {
        return None;
    }
    if let Some(cfg) = assets
        .find_level_entity(scene_map_id, config_id)
        .or_else(|| assets.find_level_entity_any_map(config_id))
    {
        let mut components = cfg.ComponentsData.clone();
        if let Some(tpl) = assets.find_template_config(&cfg.BlueprintType) {
            tpl.ComponentsData.merge_into(&mut components);
        }
        return Some(ResolvedEntityConfig {
            blueprint_type: cfg.BlueprintType.clone(),
            components,
        });
    }
    let tid = i32::try_from(config_id).ok()?;
    let tpl = assets.tables.template_config.get_data_by_id(&tid)?;
    Some(ResolvedEntityConfig {
        blueprint_type: tpl.BlueprintType.clone(),
        components: tpl.ComponentsData.clone(),
    })
}

fn is_recall_level_play(assets: &Assets, lp: &LevelPlayData) -> bool {
    if lp.Data.Key.contains("回顾_") {
        return true;
    }
    if assets.indexes.has_recall_index {
        return assets.indexes.recall_lp_ids.contains(&lp.LevelPlayId);
    }
    assets
        .tables
        .recall_config
        .items
        .iter()
        .any(|rc| rc.LevelPlayIds.contains(&lp.LevelPlayId))
}

fn is_recall_instance(assets: &Assets, instance_id: i32) -> bool {
    if assets
        .tables
        .instance_dungeon
        .get_data_by_id(&instance_id)
        .is_some_and(|d| d.InstType == 6)
    {
        return true;
    }
    if assets.indexes.has_recall_index {
        return assets.indexes.recall_dungeon_ids.contains(&instance_id);
    }
    assets
        .tables
        .recall_config
        .items
        .iter()
        .any(|rc| rc.DungeonIds.contains(&instance_id))
}

fn recall_lp_matches_scene(assets: &Assets, lp: &LevelPlayData, scene_instance_id: i32) -> bool {
    let lp_is_recall = is_recall_level_play(assets, lp);
    let inst_is_recall = is_recall_instance(assets, scene_instance_id);
    if lp_is_recall {
        if !inst_is_recall {
            return false;
        }
        if lp.Data.InstanceId != 0 {
            return lp.Data.InstanceId == scene_instance_id;
        }
        if assets.indexes.has_recall_index {
            if assets.indexes.recall_lp_ids.contains(&lp.LevelPlayId) {
                return assets
                    .indexes
                    .recall_lp_dungeons
                    .contains(&(lp.LevelPlayId, scene_instance_id));
            }
            return true;
        }
        let matching_configs: Vec<_> = assets
            .tables
            .recall_config
            .items
            .iter()
            .filter(|rc| rc.LevelPlayIds.contains(&lp.LevelPlayId))
            .collect();
        if !matching_configs.is_empty() {
            return matching_configs
                .iter()
                .any(|rc| rc.DungeonIds.contains(&scene_instance_id));
        }
        return true;
    }
    if inst_is_recall {
        return lp.Data.InstanceId == scene_instance_id;
    }
    true
}

pub fn matches_scene_instance_pub(assets: &Assets, lp: &LevelPlayData, scene_instance_id: i32) -> bool {
    matches_scene_instance(assets, lp, scene_instance_id)
}

fn matches_scene_instance(assets: &Assets, lp: &LevelPlayData, scene_instance_id: i32) -> bool {
    if !recall_lp_matches_scene(assets, lp, scene_instance_id) {
        return false;
    }
    let map_id = assets.resolve_map_config_id(scene_instance_id);
    // Map 100 is the developer test/sample level; never run its entries on live maps.
    if lp.Data.LevelId == 100 {
        return map_id == 100;
    }
    let expected_inst = if lp.Data.InstanceId != 0 {
        lp.Data.InstanceId
    } else {
        lp.Data.LevelId
    };
    if expected_inst == 0 {
        return true;
    }
    // Editor exports default `InstanceId = 8` on prototype/sub-map LevelPlays whose `LevelId` belongs to another map.
    if expected_inst == 8 && lp.Data.LevelId > 0 && lp.Data.LevelId != map_id {
        return false;
    }
    if expected_inst == scene_instance_id {
        return true;
    }
    if map_id != expected_inst {
        return false;
    }
    if lp.Data.Type == "Dungeon"
        && lp.Data.InstanceId == 0
        && scene_instance_id != map_id
    {
        let mut has_any_pack = false;
        let mut matches_pack = false;
        for r in &lp.Data.Reference {
            if let Some(eid) = parse_ref_entity_id(r)
                && let Some(cfg) = assets.find_level_entity(map_id, i64::from(eid))
                && let Some(pid) = cfg
                    .ComponentsData
                    .BaseInfoComponent
                    .as_ref()
                    .and_then(|bi| bi.PackId)
                    .filter(|&p| p > 0)
            {
                has_any_pack = true;
                if pid == scene_instance_id {
                    matches_pack = true;
                    break;
                }
            }
        }
        if has_any_pack {
            return matches_pack;
        }
    }
    true
}

fn json_array_contains_int(arr_opt: Option<&Value>, needle: i32) -> bool {
    let Some(Value::Array(items)) = arr_opt else {
        return false;
    };
    items.iter().any(|item| json_int(Some(item)) == Some(needle))
}

fn is_target_still_alive_in_scene(scene: &Scene, cfg_id: i32, exclude_net_id: i64) -> bool {
    scene.entities.iter().any(|s| {
        s.net_id != exclude_net_id
            && !scene.rewarded_kills.contains(&s.net_id)
            && !s.dead_notified
            && s.config.config_id == cfg_id
            && s.attribute
                .as_ref()
                .is_none_or(|a| attributes::get_attr_value(a, EAttributeType::Life) > 0)
    })
}

fn is_level_play_monster_entity(assets: &Assets, map_id: i32, cfg_id: i32) -> bool {
    let Some(lcfg) = assets
        .find_level_entity(map_id, i64::from(cfg_id))
        .or_else(|| assets.find_level_entity_any_map(i64::from(cfg_id)))
    else {
        return false;
    };
    if let Some(bp) = assets.find_blueprint_config(&lcfg.BlueprintType) {
        return matches!(
            bp.EntityLogic,
            sonoro_gamesv_data::tables::blueprint_config::EntityLogic::Monster
        );
    }
    lcfg.BlueprintType.contains("Monster")
}

fn parse_lp_ref_id(r: &str) -> Option<i32> {
    sonoro_gamesv_data::asset_indexes::parse_ref_suffix_id(r)
        .or_else(|| r.trim().parse::<i32>().ok().filter(|&v| v > 0))
}

fn resolve_lp_kill_targets(
    assets: &Assets,
    map_id: i32,
    lp: &LevelPlayData,
    cond: &Map<String, Value>,
) -> Vec<i32> {
    let mut targets = quest_engine::resolve_kill_targets_for_condition(assets, map_id, cond);
    if !targets.is_empty() {
        return targets;
    }
    for r in &lp.Data.Reference {
        let Some(rcfg) = parse_lp_ref_id(r) else {
            continue;
        };
        let mc_targets = assets.spawn_monster_targets(map_id, i64::from(rcfg));
        if !mc_targets.is_empty() {
            for tid in mc_targets {
                if !targets.contains(&tid) {
                    targets.push(tid);
                }
            }
        } else if is_level_play_monster_entity(assets, map_id, rcfg) && !targets.contains(&rcfg) {
            targets.push(rcfg);
        }
    }
    targets
}

fn build_lp_kill_progress<S: PushSink + ?Sized>(
    ctx: &LevelPlayContext<'_, S>,
    lp: &LevelPlayData,
    node: &NodeEntry,
) -> Option<ChildQuestNodeProgress> {
    let cond = quest_engine::get_child_condition_pub(&node.data)?;
    let ctype = json_str(cond.get("Type"))?;
    if ctype != "Kill" && ctype != "MonsterCreator" {
        return None;
    }
    let targets = resolve_lp_kill_targets(ctx.assets, ctx.scene.instance_id, lp, cond);
    if targets.is_empty() {
        return None;
    }
    let killed_ids: Vec<i32> = targets
        .iter()
        .copied()
        .filter(|&tid| {
            ctx.progress_comp
                .as_deref()
                .is_some_and(|pc| pc.info.has_claim(&lp_key("lp_kill", lp.LevelPlayId, tid)))
        })
        .collect();
    let killed = killed_ids.len() as i32;
    let total = targets.len() as i32;
    Some(ChildQuestNodeProgress {
        Progress: Some(ChildQuestNodeProgressProgressOneof::Kill(KillProgress {
            MonId: killed_ids,
            PrefabNum: total,
            CurrNum: killed,
            TotalNum: total,
        })),
    })
}

fn ensure_entity_spawned<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    config_id: i32,
) {
    if config_id <= 0 {
        return;
    }
    if ctx.quest_comp.info.has_opened_chest(config_id) {
        return;
    }
    let map_id = ctx.scene.instance_id;
    let multi_map = quest_actions::is_multi_map_entity(ctx.assets, i64::from(config_id));
    if !ctx
        .quest_comp
        .info
        .is_entity_shown_in_map(map_id, config_id, multi_map)
    {
        ctx.quest_comp
            .info
            .set_entity_shown_in_map(map_id, config_id, multi_map);
        let _ = ctx.save_quest_dirty();
    }
    if let Some(net_id) = ctx.scene.find_entity_net_id_by_config_id(config_id) {
        let mut pack = Vec::new();
        if ctx.scene.set_entity_visibility(net_id, true, &mut pack) {
            let now_ms = crate::scene::now_millis();
            if let Some(storage) = ctx.scene.entity(net_id) {
                let pb = storage.to_proto(ctx.assets, now_ms);
                ctx.scene.push_entity_add(ctx.sink, vec![pb], false);
            }
            if !pack.is_empty() {
                ctx.scene.push_combat_receive_pack(ctx.sink, pack);
            }
        }
        return;
    }
    prologue_quest::spawn_quest_entity(
        ctx.events,
        ctx.scene,
        ctx.fs,
        ctx.assets,
        ctx.sink,
        ctx.basic_comp,
        i64::from(config_id),
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LpStepResult {
    Running,
    Completed,
    Failed,
    TreeSucceeded,
    TreeFailed,
}

fn with_lp_key<R>(prefix: &str, a: i32, b: i32, f: impl FnOnce(&str) -> R) -> R {
    use std::io::Write;
    let mut buf = [0u8; 64];
    let mut cur = std::io::Cursor::new(&mut buf[..]);
    if write!(cur, "{prefix}:{a}:{b}").is_ok() {
        let len = cur.position() as usize;
        if let Ok(s) = std::str::from_utf8(&buf[..len]) {
            return f(s);
        }
    }
    let owned = format!("{prefix}:{a}:{b}");
    f(&owned)
}

fn lp_key(prefix: &str, a: i32, b: i32) -> String {
    format!("{prefix}:{a}:{b}")
}

fn is_lp_node_active(
    progress_comp: Option<&PlayerProgressComponent>,
    lp_id: i32,
    node_id: i32,
) -> bool {
    let Some(pc) = progress_comp else {
        return false;
    };
    with_lp_key("lp_act", lp_id, node_id, |k| pc.info.get_key_int(k) != 0)
}

fn set_lp_node_active<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    node_id: i32,
    active: bool,
    dirty_pc: &mut bool,
) {
    let Some(pc) = ctx.progress_comp.as_deref_mut() else {
        return;
    };
    let val = i64::from(active);
    let differs = with_lp_key("lp_act", lp_id, node_id, |k| pc.info.get_key_int(k) != val);
    if differs {
        let key = lp_key("lp_act", lp_id, node_id);
        pc.info.set_key_int(&key, val);
        *dirty_pc = true;
    }
}

fn is_level_play_node_marked(
    progress_comp: Option<&PlayerProgressComponent>,
    lp_id: i32,
    node_id: i32,
) -> bool {
    let Some(pc) = progress_comp else {
        return false;
    };
    with_lp_key("lp_node", lp_id, node_id, |k| {
        pc.info.has_claim(k) || pc.info.get_key_int(k) != 0
    })
}

fn mark_lp_node_finished<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    node_id: i32,
    dirty_pc: &mut bool,
) {
    let Some(pc) = ctx.progress_comp.as_deref_mut() else {
        return;
    };
    let node_key = lp_key("lp_node", lp_id, node_id);
    if pc.info.mark_claim(&node_key) {
        *dirty_pc = true;
    }
    if pc.info.get_key_int(&node_key) == 0 {
        pc.info.set_key_int(&node_key, 1);
        *dirty_pc = true;
    }
    let act_key = lp_key("lp_act", lp_id, node_id);
    if pc.info.get_key_int(&act_key) != 0 {
        pc.info.set_key_int(&act_key, 0);
        *dirty_pc = true;
    }
}

fn clear_lp_node_finished<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    node_id: i32,
    dirty_pc: &mut bool,
) {
    set_lp_node_active(ctx, lp_id, node_id, false, dirty_pc);
    ctx.scene
        .clear_save_node_entered_for_bt(BtType::BtTypeLevelPlay, lp_id, node_id);
    let Some(pc) = ctx.progress_comp.as_deref_mut() else {
        return;
    };
    let node_key = lp_key("lp_node", lp_id, node_id);
    if pc.info.remove_claim(&node_key) {
        *dirty_pc = true;
    }
    if pc.info.get_key_int(&node_key) != 0 {
        pc.info.set_key_int(&node_key, 0);
        *dirty_pc = true;
    }
    let save_key = lp_key("lp_save_entered", lp_id, node_id);
    if pc.info.remove_claim(&save_key) {
        *dirty_pc = true;
    }
}

fn is_lp_bt_booted(progress_comp: Option<&PlayerProgressComponent>, lp_id: i32) -> bool {
    let Some(pc) = progress_comp else {
        return false;
    };
    pc.info.has_claim(&format!("lp_bt:{lp_id}"))
}

fn mark_lp_bt_booted<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    dirty_pc: &mut bool,
) {
    let Some(pc) = ctx.progress_comp.as_deref_mut() else {
        return;
    };
    if pc.info.mark_claim(&format!("lp_bt:{lp_id}")) {
        *dirty_pc = true;
    }
}

fn find_lp_node_by_id(nodes: &[NodeEntry], node_id: i32) -> Option<&NodeEntry> {
    nodes.iter().find(|n| n.id == node_id)
}

fn find_lp_root_node(nodes: &[NodeEntry]) -> Option<&NodeEntry> {
    nodes.iter().find(|n| n.parent_id == 0)
}

fn resolve_level_play_anchor_pos<S: PushSink + ?Sized>(
    ctx: &LevelPlayContext<'_, S>,
    lp: &LevelPlayData,
) -> Option<[f32; 3]> {
    let mut cfg_id = lp.Data.LevelPlayEntityId;
    if cfg_id <= 0
        && let Some(rc) = &lp.Data.LevelPlayRewardConfig
    {
        cfg_id = rc.RewardEntityId;
    }
    if cfg_id <= 0 {
        return None;
    }
    for s in &ctx.scene.entities {
        if s.config.config_id == cfg_id
            && let Some(pos) = s.position
        {
            return Some(pos.location);
        }
    }
    let map_id = if lp.Data.LevelId > 0 {
        lp.Data.LevelId
    } else {
        ctx.scene.instance_id
    };
    let resolved_map = ctx.assets.resolve_map_config_id(map_id);
    if let Some(&cached_pos) = ctx.assets.indexes.non_spawnable_enter_entity_pos.get(
        &sonoro_gamesv_data::asset_indexes::MapEntityKey {
            map_id: resolved_map,
            entity_id: i64::from(cfg_id),
        },
    ) {
        return Some(cached_pos);
    }
    ctx.assets
        .find_level_entity(map_id, i64::from(cfg_id))
        .and_then(|cfg| entity_world_pos(&cfg))
}

fn is_pos_within_lp_bounds(
    anchor: [f32; 3],
    pos: [f32; 3],
    radius: f32,
    zaxis: Option<&LevelPlayZaxisConfig>,
) -> bool {
    let dx = pos[0] - anchor[0];
    let dy = pos[1] - anchor[1];
    let dz = pos[2] - anchor[2];
    if let Some(z) = zaxis
        && (z.Up > 0.0 || z.Down > 0.0)
    {
        if (z.Up > 0.0 && dz > z.Up) || (z.Down > 0.0 && dz < -z.Down) {
            return false;
        }
        return (dx * dx + dy * dy) <= (radius * radius);
    }
    (dx * dx + dy * dy + dz * dz) <= (radius * radius)
}

fn current_player_pos<S: PushSink + ?Sized>(ctx: &LevelPlayContext<'_, S>) -> Option<[f32; 3]> {
    let cur_eid = ctx.scene.current_role_entity_id();
    if cur_eid > 0
        && let Some(s) = ctx.scene.entity(cur_eid)
        && let Some(pos) = s.position
    {
        return Some(pos.location);
    }
    ctx.scene.instance.players.first().map(|p| p.location)
}

fn is_player_within_reach_area<S: PushSink + ?Sized>(
    ctx: &LevelPlayContext<'_, S>,
    lp_id: i32,
    node_data: &Value,
    cond: &Map<String, Value>,
    pos: [f32; 3],
) -> bool {
    matches_reach_area_inner(ctx, lp_id, node_data, cond, pos)
}

fn matches_reach_area_inner<S: PushSink + ?Sized>(
    ctx: &LevelPlayContext<'_, S>,
    lp_id: i32,
    node_data: &Value,
    cond: &Map<String, Value>,
    pos: [f32; 3],
) -> bool {
    if let Some(pre) = cond.get("PreConditions")
        && !condition::eval_inline_condition_block(&ctx.make_eval_context_for_lp(lp_id), pre)
    {
        return false;
    }

    let mut is_player_target = true;
    let mut check_pos = pos;
    if let Some(target_eid) = json_int(cond.get("EntityId"))
        && target_eid > 0
    {
        is_player_target = false;
        let found = ctx.scene.entities.iter().find_map(|s| {
            (s.config.config_id == target_eid)
                .then(|| s.position.map(|p| p.location))
                .flatten()
        });
        let Some(p) = found else {
            return false;
        };
        check_pos = p;
    }

    let raw_range = json_float(cond.get("Range")).unwrap_or(1000.0);
    let range = raw_range.max(600.0);

    if let Some(Value::Array(entities)) = cond.get("RangeEntities")
        && !entities.is_empty()
    {
        return entities.iter().any(|ev| {
            let Some(eid) = json_int(Some(ev)) else {
                return false;
            };
            check_reach_entity_range(ctx, eid, check_pos, range, is_player_target)
        });
    }
    if let Some(reid) = json_int(cond.get("RangeEntityId"))
        && reid > 0
    {
        return check_reach_entity_range(ctx, reid, check_pos, range, is_player_target);
    }
    let mut has_explicit_target = false;
    if let Some(Value::Object(pt)) = cond.get("Pos") {
        has_explicit_target = true;
        if check_point(pt, check_pos, range) {
            return true;
        }
    }
    if let Some(Value::Object(center)) = cond.get("Center") {
        has_explicit_target = true;
        if check_point(center, check_pos, range) {
            return true;
        }
    }
    if let Some(Value::Array(items)) = cond.get("Locations")
        && !items.is_empty()
    {
        has_explicit_target = true;
        if check_point_array(Some(&Value::Array(items.clone())), check_pos, range) {
            return true;
        }
    }
    if !has_explicit_target
        && let Some(Value::Object(obj)) = Some(node_data)
        && let Some(Value::Object(tt)) = obj.get("TrackTarget")
        && let Some(Value::Object(track_type)) = tt.get("TrackType")
        && check_point_array(track_type.get("Locations"), check_pos, range)
    {
        return true;
    }
    false
}

fn check_reach_entity_range<S: PushSink + ?Sized>(
    ctx: &LevelPlayContext<'_, S>,
    eid: i32,
    check_pos: [f32; 3],
    default_range: f32,
    is_player_target: bool,
) -> bool {
    if is_player_target && ctx.scene.player_reported_range_state.get(&eid) == Some(&true) {
        return true;
    }
    let mut ent_pos: Option<[f32; 3]> = None;
    let mut ent_rot = [0.0f32; 3];
    for s in &ctx.scene.entities {
        if s.config.config_id == eid
            && let Some(p) = s.position
        {
            ent_pos = Some(p.location);
            ent_rot = p.rotation;
            break;
        }
    }
    let mut shape = ShapeConfig::default();
    if let Some(lcfg) = ctx.assets.find_level_entity(ctx.scene.instance_id, i64::from(eid)) {
        if ent_pos.is_none() {
            ent_pos = entity_world_pos(&lcfg);
            ent_rot = entity_world_rot(&lcfg);
        }
        if let Some(sh) = ctx.assets.merged_entity_range_shape(&lcfg) {
            shape = sh;
        }
    }
    let Some(base) = ent_pos else {
        return false;
    };
    let capsule_margin = if is_player_target {
        crate::helpers::gravity::PLAYER_CAPSULE_HALF_HEIGHT
    } else {
        0.0
    };
    condition::is_pos_inside_range_shape_with_extra(
        check_pos,
        base,
        ent_rot,
        &shape,
        default_range,
        600.0,
        capsule_margin,
    )
}

fn check_point_array(arr_opt: Option<&Value>, pos: [f32; 3], range: f32) -> bool {
    let Some(Value::Array(items)) = arr_opt else {
        return false;
    };
    items
        .iter()
        .any(|pt| matches!(pt, Value::Object(obj) if check_point(obj, pos, range)))
}

fn check_point(pt: &Map<String, Value>, pos: [f32; 3], range: f32) -> bool {
    let Some(tx) = json_float(pt.get("X")) else {
        return false;
    };
    let Some(ty) = json_float(pt.get("Y")) else {
        return false;
    };
    let tz = json_float(pt.get("Z")).unwrap_or(pos[2]);
    let dx = pos[0] - tx;
    let dy = pos[1] - ty;
    let dz = pos[2] - tz;
    dx * dx + dy * dy + dz * dz <= range * range
}

#[allow(clippy::too_many_arguments)]
pub fn sync_active_dynamic_interact_options<S: PushSink + ?Sized>(
    scene: &mut Scene,
    assets: &Assets,
    sink: &mut S,
    quest_info: &sonoro_gamesv_fs::quest_info::QuestInfo,
    progress_comp: Option<&PlayerProgressComponent>,
) -> io::Result<()> {
    sync_dynamic_interact_options_for_entity_mode(
        scene,
        assets,
        sink,
        quest_info,
        progress_comp,
        None,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn sync_dynamic_interact_options_for_entity<S: PushSink + ?Sized>(
    scene: &mut Scene,
    assets: &Assets,
    sink: &mut S,
    quest_info: &sonoro_gamesv_fs::quest_info::QuestInfo,
    progress_comp: Option<&PlayerProgressComponent>,
    cfg_id: i64,
) -> io::Result<()> {
    sync_dynamic_interact_options_for_entity_mode(
        scene,
        assets,
        sink,
        quest_info,
        progress_comp,
        Some(cfg_id),
        true,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn sync_dynamic_interact_options_for_entity_mode<S: PushSink + ?Sized>(
    scene: &mut Scene,
    assets: &Assets,
    sink: &mut S,
    quest_info: &sonoro_gamesv_fs::quest_info::QuestInfo,
    progress_comp: Option<&PlayerProgressComponent>,
    filter_cfg_id: Option<i64>,
    push_notifies: bool,
) -> io::Result<()> {
    if filter_cfg_id.is_some_and(|id| id <= 0) {
        return Ok(());
    }
    for &lp_id in &quest_info.progress.entered_level_plays {
        if quest_info.completed_level_plays.contains(&lp_id) {
            continue;
        }
        let Ok(nodes) = assets.level_play_nodes.get_owner_nodes(lp_id) else {
            continue;
        };
        for node in nodes.iter() {
            if !is_lp_node_active(progress_comp, lp_id, node.id) {
                continue;
            }
            quest_engine::push_do_interact_options_for_bt_node_mode(
                scene,
                sink,
                BtType::BtTypeLevelPlay,
                lp_id,
                node,
                filter_cfg_id,
                push_notifies,
            )?;
        }
    }
    Ok(())
}

fn condition_references_level_play_id(cond: &Map<String, Value>, lp_id: i32) -> bool {
    if json_int(cond.get("LevelPlayId")) == Some(lp_id) {
        return true;
    }
    if json_array_contains_int(cond.get("LevelPlayIds"), lp_id) {
        return true;
    }
    if let Some(Value::Array(items)) = cond.get("Conditions") {
        for item in items {
            if let Value::Object(obj) = item
                && condition_references_level_play_id(obj, lp_id)
            {
                return true;
            }
        }
    }
    false
}

fn append_condition_level_play_ids(out: &mut Vec<i32>, cond: &Map<String, Value>) {
    if let Some(lp_id) = json_int(cond.get("LevelPlayId"))
        && lp_id > 0
    {
        let _ = append_unique_int(out, lp_id);
    }
    if let Some(Value::Array(items)) = cond.get("LevelPlayIds") {
        for item in items {
            if let Some(lp_id) = json_int(Some(item))
                && lp_id > 0
            {
                let _ = append_unique_int(out, lp_id);
            }
        }
    }
}

fn is_quest_checking_level_play<S: PushSink + ?Sized>(
    ctx: &LevelPlayContext<'_, S>,
    lp_id: i32,
) -> bool {
    for aq in &ctx.quest_comp.info.active_quests {
        if aq.active_nodes.is_empty() {
            continue;
        }
        let Ok(nodes) = ctx.assets.quest_nodes.get_owner_nodes(aq.quest_id) else {
            continue;
        };
        for &nid in &aq.active_nodes {
            let Some(node) = find_lp_node_by_id(&nodes, nid) else {
                continue;
            };
            if node.node_type != "ChildQuest" {
                continue;
            }
            let Some(cond) = quest_engine::get_child_condition_pub(&node.data) else {
                continue;
            };
            if json_str(cond.get("Type")) != Some("CheckLevelPlay") {
                continue;
            }
            if condition_references_level_play_id(cond, lp_id) {
                return true;
            }
        }
    }
    false
}

pub fn is_parkour_challenge_lp(lp_id: i32) -> bool {
    matches!(
        lp_id,
        124_000_078..=124_000_081 | 135_000_010 | 135_000_011
    )
}

fn eval_level_play_condition_block<S: PushSink + ?Sized>(
    ctx: &LevelPlayContext<'_, S>,
    lp_id: i32,
    cond_val_opt: Option<&Value>,
    player_pos_opt: Option<[f32; 3]>,
) -> bool {
    let Some(cond_val) = cond_val_opt else {
        return true;
    };
    let Some(obj) = cond_val.as_object() else {
        return true;
    };
    let Some(conds) = obj.get("Conditions").and_then(Value::as_array) else {
        return true;
    };
    if conds.is_empty() {
        return true;
    }

    let is_or = json_int(obj.get("Type")).unwrap_or(0) == 1;
    let eval_ctx = ctx.make_eval_context_for_lp(lp_id);
    let player_pos = player_pos_opt.or_else(|| current_player_pos(ctx));

    for cond in conds {
        let passed = match cond.as_object().and_then(|c| json_str(c.get("Type"))) {
            Some("ReachArea") => cond.as_object().is_some_and(|cobj| {
                player_pos.is_some_and(|pos| matches_reach_area_inner(ctx, lp_id, &Value::Null, cobj, pos))
            }),
            _ => condition::eval_single_provide_condition(&eval_ctx, cond),
        };
        if is_or && passed {
            return true;
        }
        if !is_or && !passed {
            return false;
        }
    }
    !is_or
}

fn eval_level_play_open_condition<S: PushSink + ?Sized>(
    ctx: &LevelPlayContext<'_, S>,
    lp: &LevelPlayData,
    player_pos_opt: Option<[f32; 3]>,
) -> bool {
    eval_level_play_condition_block(
        ctx,
        lp.LevelPlayId,
        lp.Data.LevelPlayOpenCondition.as_ref(),
        player_pos_opt,
    )
}

fn can_enter_level_play<S: PushSink + ?Sized>(
    ctx: &LevelPlayContext<'_, S>,
    lp: &LevelPlayData,
    player_pos_opt: Option<[f32; 3]>,
) -> bool {
    let lp_id = lp.LevelPlayId;
    if lp_id <= 0 || ctx.quest_comp.info.completed_level_plays.contains(&lp_id) {
        return false;
    }
    if !matches_scene_instance(ctx.assets, lp, ctx.scene.instance_id) {
        return false;
    }
    let explicitly_activated = ctx
        .progress_comp
        .as_deref()
        .is_some_and(|pc| pc.info.get_key_int(&format!("lp_state:{lp_id}")) == 2)
        || is_quest_checking_level_play(ctx, lp_id);

    if lp.Data.Type == "Quest" {
        if explicitly_activated {
            return true;
        }
        if !sonoro_gamesv_data::asset_indexes::is_condition_gated_passive_quest_lp(lp) {
            return false;
        }
    }
    if !explicitly_activated && ctx.scene.suppressed_auto_enter_lps.contains(&lp_id) {
        return false;
    }
    if !explicitly_activated && lp.Data.Key.starts_with("玩法样例") {
        return false;
    }
    if !ctx
        .quest_comp
        .info
        .has_finished_quest(crate::helpers::quest_engine::PROLOGUE_QUEST_ID)
    {
        return false;
    }

    let active_type = lp
        .Data
        .LevelPlayActive
        .as_ref()
        .map_or(0, |act| act.ActiveType);
    if !explicitly_activated {
        match active_type {
            // 1 = Action, 4 = UI: never auto-entered passively on proximity.
            1 | 4 => return false,
            // 2 = System: auto-enter unlocked system/challenge events (Parkour checks unlock).
            2 => {
                if is_parkour_challenge_lp(lp_id)
                    && !condition::is_parkour_unlocked(&ctx.make_eval_context())
                {
                    return false;
                }
            }
            // 3 = Condition: ActiveCondition must hold in addition to OpenCondition.
            3 => {
                let active_cond = lp
                    .Data
                    .LevelPlayActive
                    .as_ref()
                    .and_then(|act| act.ActiveCondition.as_ref());
                if !eval_level_play_condition_block(ctx, lp_id, active_cond, player_pos_opt) {
                    return false;
                }
            }
            _ => {}
        }
    }

    if !eval_level_play_open_condition(ctx, lp, player_pos_opt) {
        return false;
    }
    true
}

fn extract_phantom_role_exit_check(
    assets: &Assets,
    scene: &Scene,
    val: &Value,
) -> Option<i32> {
    let obj = val.as_object()?;
    if json_str(obj.get("Type")) == Some("CheckCurrentRole") {
        let cmp = json_str(obj.get("Compare")).unwrap_or("Eq");
        if matches!(cmp, "Ne" | "NotEq" | "!=")
            && let Some(role_id) = json_int(obj.get("RoleId"))
            && role_id > 0
        {
            let is_phantom_in_scene = scene.phantom_role_entity_ids.iter().copied().any(|eid| {
                scene.entity(eid).is_some_and(|s| {
                    s.config.config_id == role_id
                        || crate::helpers::condition::resolve_role_base_id(
                            Some(assets),
                            s.config.config_id,
                        ) == role_id
                })
            });
            if is_phantom_in_scene {
                return Some(role_id);
            }
        }
        return None;
    }
    if json_str(obj.get("Type")) == Some("CheckConditionGroup")
        && let Some(inner) = obj.get("Condition")
    {
        return extract_phantom_role_exit_check(assets, scene, inner);
    }
    if json_int(obj.get("Type")).unwrap_or(0) == 0
        && let Some(conds) = obj.get("Conditions").and_then(Value::as_array)
    {
        for c in conds {
            if let Some(rid) = extract_phantom_role_exit_check(assets, scene, c) {
                return Some(rid);
            }
        }
    }
    None
}

fn apply_lp_phantom_role_exit_grace<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    node_id: i32,
    cond_val: &Value,
    raw_ok: bool,
) -> bool {
    let Some(role_id) = extract_phantom_role_exit_check(ctx.assets, ctx.scene, cond_val) else {
        return raw_ok;
    };
    if !raw_ok {
        let assets = ctx.assets;
        ctx.scene.mark_role_exit_grace_entered(|rid| {
            rid == role_id
                || crate::helpers::condition::resolve_role_base_id(Some(assets), rid) == role_id
        });
        return false;
    }
    ctx.scene
        .arm_or_check_role_exit_grace(lp_id, node_id, role_id, now_millis())
}

fn is_lp_child_quest_satisfied_now<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    node: &NodeEntry,
    player_pos_opt: Option<[f32; 3]>,
) -> bool {
    let Some(cond) = quest_engine::get_child_condition_pub(&node.data) else {
        return true;
    };
    let Some(ctype) = json_str(cond.get("Type")) else {
        return true;
    };
    if ctype == "ReachArea" {
        let Some(pos) = player_pos_opt.or_else(|| current_player_pos(ctx)) else {
            return false;
        };
        return is_player_within_reach_area(ctx, lp_id, &node.data, cond, pos);
    }
    let raw_ok = {
        let qctx = ctx.as_quest_ctx();
        quest_engine::triggers::eval_child_condition_auto_bt(
            &qctx,
            BtType::BtTypeLevelPlay,
            lp_id,
            node,
        )
    };
    let cond_val = Value::Object(cond.clone());
    let ok = apply_lp_phantom_role_exit_grace(ctx, lp_id, node.id, &cond_val, raw_ok);
    if ok && raw_ok {
        ctx.scene.clear_role_exit_grace_for_node(lp_id, node.id);
    }
    ok
}

fn build_level_play_tree_info<S: PushSink + ?Sized>(
    ctx: &LevelPlayContext<'_, S>,
    lp_id: i32,
    nodes: &[NodeEntry],
) -> TreeInfo {
    let lp_opt = ctx.assets.tables.level_play_data.get_data_by_id(&lp_id);
    let mut tree_nodes = std::collections::BTreeMap::new();
    let mut timer_infos = Vec::new();
    for node in nodes {
        let finished = is_level_play_node_marked(ctx.progress_comp.as_deref(), lp_id, node.id);
        let active = !finished && is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, node.id);
        if !finished && !active {
            continue;
        }
        let status = if finished {
            NodeStatus::CompletedSuccess
        } else {
            NodeStatus::Activate
        };
        let now_ms = now_millis();
        let extra = if node.node_type == "ChildQuest" {
            if active
                && let Some(due_ms) = ctx.scene.lp_timers.get_due_ms(lp_id, node.id)
            {
                let timer_type = quest_engine::get_child_condition_pub(&node.data)
                    .and_then(|c| c.get("TimerType"))
                    .and_then(Value::as_str)
                    .unwrap_or("WaitTime");
                timer_infos.push(TimerInfoPb {
                    TimerType: timer_type.as_bytes().to_vec(),
                    NodeId: node.id,
                    EndTime: ctx.scene.wall_to_flow_timestamp(due_ms, now_ms),
                    PauseTime: 0,
                });
            }
            let progress = if active {
                lp_opt
                    .as_ref()
                    .and_then(|lp| build_lp_kill_progress(ctx, lp, node))
            } else {
                None
            };
            Some(NodeInfoExtraInfoOneof::ChildQuestNodeInfo(
                ChildQuestNodeInfo {
                    Status: Some(if finished {
                        ChildQuestNodeStatus::Finished
                    } else {
                        ChildQuestNodeStatus::Progress
                    }),
                    Progress: progress,
                },
            ))
        } else {
            if active
                && node.node_type == "QuestFailed"
                && let Some(due_ms) = ctx.scene.lp_fail_timers.get_due_ms(lp_id, node.id)
            {
                let timer_type = node
                    .data
                    .get("FailedCondition")
                    .and_then(|fc| fc.get("Timer"))
                    .and_then(|t| t.get("TimerType"))
                    .and_then(Value::as_str)
                    .unwrap_or("CountDownChallenge");
                timer_infos.push(TimerInfoPb {
                    TimerType: timer_type.as_bytes().to_vec(),
                    NodeId: node.id,
                    EndTime: ctx.scene.wall_to_flow_timestamp(due_ms, now_ms),
                    PauseTime: 0,
                });
            }
            None
        };
        tree_nodes.insert(
            node.id,
            NodeInfo {
                ExtraInfo: extra,
                Status: Some(status),
            },
        );
    }

    TreeInfo {
        TreeOwnerId: lp_id,
        TreeIncId: crate::helpers::quest_types::bt_tree_inc_id(BtType::BtTypeLevelPlay, lp_id),
        BtType: Some(BtType::BtTypeLevelPlay),
        BlackboardId: lp_id,
        Nodes: tree_nodes,
        TimerInfos: timer_infos,
        ..Default::default()
    }
}

fn push_level_play_behavior_tree_info<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    nodes: &[NodeEntry],
) -> io::Result<()> {
    let tree_info = build_level_play_tree_info(ctx, lp_id, nodes);
    ctx.sink.push(
        BehaviorTreeInfoNotify::MSG_ID,
        &BehaviorTreeInfoNotify {
            TreeInfos: vec![tree_info],
        },
    );
    ctx.scene.sent_lp_bt_trees.insert(lp_id);
    Ok(())
}

fn ensure_lp_bt_tree_synced<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    nodes: &[NodeEntry],
) -> bool {
    if ctx.scene.sent_lp_bt_trees.contains(&lp_id) {
        return true;
    }
    if let Some(lp) = ctx.assets.tables.level_play_data.get_data_by_id(&lp_id)
        && !matches_scene_instance(ctx.assets, &lp, ctx.scene.instance_id)
    {
        return false;
    }
    ctx.sink.push(
        LevelPlayStateNotify::MSG_ID,
        &LevelPlayStateNotify {
            Id: lp_id,
            State: 2,
            CompleteNumber: 0,
        },
    );
    ctx.sink.push(
        EnterLevelPlayNotify::MSG_ID,
        &EnterLevelPlayNotify {
            Id: lp_id,
            State: 2,
            CanGetReward: can_get_level_play_reward(ctx, lp_id),
        },
    );
    let _ = push_level_play_behavior_tree_info(ctx, lp_id, nodes);
    true
}

fn finish_lp_non_child_node<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    node: &NodeEntry,
    push_updates: bool,
    dirty_pc: &mut bool,
    mut deferred_bt_vars: Option<&mut Vec<DeferredBtVar>>,
) {
    ctx.scene.release_occupations_for_node_bt(BtType::BtTypeLevelPlay, lp_id, node.id);
    ctx.scene.clear_stuck_checks_for_node(BtType::BtTypeLevelPlay, lp_id, node.id);
    if node.reward_id > 0 {
        let _ = reward::grant_drop_package(&mut ctx.as_reward_ctx(), node.reward_id, 6003);
    }
    mark_lp_node_finished(ctx, lp_id, node.id, dirty_pc);
    if push_updates && ctx.scene.sent_lp_bt_trees.contains(&lp_id) {
        ctx.sink.push(
            UpdateNodeStatusNotify::MSG_ID,
            &UpdateNodeStatusNotify {
                TreeOwnerId: lp_id,
                TreeIncId: crate::helpers::quest_types::bt_tree_inc_id(BtType::BtTypeLevelPlay, lp_id),
                NodeId: node.id,
                Status: Some(NodeStatus::CompletedSuccess),
            },
        );
    }
    if let Value::Object(obj) = &node.data {
        if let Some(Value::Object(occ)) = obj.get("OccupationConfig")
            && let Some(exit_acts) = occ.get("ExitActions")
        {
            run_level_play_actions(
                ctx,
                lp_id,
                node.id,
                Some(exit_acts),
                deferred_bt_vars.as_deref_mut(),
            );
        }
        run_level_play_actions(ctx, lp_id, node.id, obj.get("FinishActions"), deferred_bt_vars);
    }
}

fn reset_lp_subtree_finished_nodes<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    nodes: &[NodeEntry],
    parent_id: i32,
    dirty_pc: &mut bool,
) {
    for n in nodes {
        if n.parent_id != parent_id {
            continue;
        }
        ctx.scene.lp_timers.cancel(lp_id, n.id);
        quest_engine::tree::cancel_fail_timers_for_node(&mut ctx.scene.lp_fail_timers, lp_id, n.id);
        ctx.scene
            .release_occupations_for_node_bt(BtType::BtTypeLevelPlay, lp_id, n.id);
        ctx.scene
            .remove_action_node_next_idx(BtType::BtTypeLevelPlay, lp_id, n.id);
        ctx.scene
            .clear_fix_actions_for_node(BtType::BtTypeLevelPlay, lp_id, n.id);
        ctx.scene.clear_role_exit_grace_for_node(lp_id, n.id);
        let mut qctx = ctx.as_quest_ctx();
        quest_engine::remove_do_interact_options_for_bt_node(
            &mut qctx,
            BtType::BtTypeLevelPlay,
            lp_id,
            n.id,
        );
        set_lp_node_active(ctx, lp_id, n.id, false, dirty_pc);
        clear_lp_node_finished(ctx, lp_id, n.id, dirty_pc);
        reset_lp_subtree_finished_nodes(ctx, lp_id, nodes, n.id, dirty_pc);
    }
}

fn is_lp_node_or_subtree_active<S: PushSink + ?Sized>(
    ctx: &LevelPlayContext<'_, S>,
    lp_id: i32,
    nodes: &[NodeEntry],
    root_id: i32,
) -> bool {
    let pc = ctx.progress_comp.as_deref();
    if is_lp_node_active(pc, lp_id, root_id) || is_level_play_node_marked(pc, lp_id, root_id) {
        return true;
    }
    nodes
        .iter()
        .any(|n| n.parent_id == root_id && is_lp_node_or_subtree_active(ctx, lp_id, nodes, n.id))
}

fn deactivate_other_lp_selector_slots<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    nodes: &[NodeEntry],
    slots: &[Value],
    keep_cid: Option<i32>,
    push_updates: bool,
    dirty_pc: &mut bool,
) {
    let mut to_deactivate = Vec::new();
    for slot in slots {
        let Some(cid) = slot
            .as_object()
            .and_then(|s| s.get("Node"))
            .and_then(|n| n.as_object())
            .and_then(|n| json_int(n.get("Id")))
        else {
            continue;
        };
        if Some(cid) != keep_cid && is_lp_node_or_subtree_active(ctx, lp_id, nodes, cid) {
            to_deactivate.push(cid);
        }
    }
    for cid in to_deactivate {
        deactivate_lp_subtree(ctx, lp_id, nodes, cid, push_updates, dirty_pc);
        let cancelled_child = ctx.scene.lp_timers.cancel(lp_id, cid);
        let cancelled_fail =
            quest_engine::tree::cancel_fail_timers_for_node(&mut ctx.scene.lp_fail_timers, lp_id, cid);
        ctx.scene
            .release_occupations_for_node_bt(BtType::BtTypeLevelPlay, lp_id, cid);
        ctx.scene
            .remove_action_node_next_idx(BtType::BtTypeLevelPlay, lp_id, cid);
        let was_active = is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, cid);
        if let Some(cnode) = find_lp_node_by_id(nodes, cid) {
            notify_lp_node_timer_stopped(
                ctx,
                lp_id,
                nodes,
                cnode,
                cancelled_child,
                cancelled_fail,
                was_active,
                push_updates,
            );
        }
        set_lp_node_active(ctx, lp_id, cid, false, dirty_pc);
        clear_lp_node_finished(ctx, lp_id, cid, dirty_pc);
        let mut qctx = ctx.as_quest_ctx();
        quest_engine::remove_do_interact_options_for_bt_node(
            &mut qctx,
            BtType::BtTypeLevelPlay,
            lp_id,
            cid,
        );
        if push_updates && was_active && ctx.scene.sent_lp_bt_trees.contains(&lp_id) {
            ctx.sink.push(
                UpdateNodeStatusNotify::MSG_ID,
                &UpdateNodeStatusNotify {
                    TreeOwnerId: lp_id,
                    TreeIncId: crate::helpers::quest_types::bt_tree_inc_id(
                        BtType::BtTypeLevelPlay,
                        lp_id,
                    ),
                    NodeId: cid,
                    Status: Some(NodeStatus::Destroy),
                },
            );
        }
        reset_lp_subtree_finished_nodes(ctx, lp_id, nodes, cid, dirty_pc);
    }
}

fn deactivate_lp_subtree<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    nodes: &[NodeEntry],
    parent_id: i32,
    push_updates: bool,
    dirty_pc: &mut bool,
) {
    for n in nodes {
        if n.parent_id != parent_id {
            continue;
        }
        let cancelled_child = ctx.scene.lp_timers.cancel(lp_id, n.id);
        let cancelled_fail =
            quest_engine::tree::cancel_fail_timers_for_node(&mut ctx.scene.lp_fail_timers, lp_id, n.id);
        ctx.scene.release_occupations_for_node_bt(BtType::BtTypeLevelPlay, lp_id, n.id);
        ctx.scene.remove_action_node_next_idx(BtType::BtTypeLevelPlay, lp_id, n.id);
        ctx.scene.clear_fix_actions_for_node(BtType::BtTypeLevelPlay, lp_id, n.id);
        ctx.scene.clear_role_exit_grace_for_node(lp_id, n.id);
        let was_active = is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, n.id);
        notify_lp_node_timer_stopped(
            ctx,
            lp_id,
            nodes,
            n,
            cancelled_child,
            cancelled_fail,
            was_active,
            push_updates,
        );
        set_lp_node_active(ctx, lp_id, n.id, false, dirty_pc);
        let is_child = n.node_type == "ChildQuest";
        let tree_synced = ctx.scene.sent_lp_bt_trees.contains(&lp_id);
        let mut qctx = ctx.as_quest_ctx();
        quest_engine::remove_do_interact_options_for_bt_node(
            &mut qctx,
            BtType::BtTypeLevelPlay,
            lp_id,
            n.id,
        );
        if push_updates && tree_synced {
            if was_active && is_child {
                let _ = quest_engine::push_bt_child_node_status(
                    &mut qctx,
                    BtType::BtTypeLevelPlay,
                    lp_id,
                    n,
                    NodeStatus::Destroy,
                    ChildQuestNodeStatus::NotActive,
                );
            } else if was_active || !is_child {
                ctx.sink.push(
                    UpdateNodeStatusNotify::MSG_ID,
                    &UpdateNodeStatusNotify {
                        TreeOwnerId: lp_id,
                        TreeIncId: crate::helpers::quest_types::bt_tree_inc_id(BtType::BtTypeLevelPlay, lp_id),
                        NodeId: n.id,
                        Status: Some(NodeStatus::Destroy),
                    },
                );
            }
        }
        deactivate_lp_subtree(ctx, lp_id, nodes, n.id, push_updates, dirty_pc);
    }
}

#[allow(clippy::too_many_arguments)]
fn complete_lp_child_quest<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    node: &NodeEntry,
    push_updates: bool,
    dirty_pc: &mut bool,
    deferred_bt_vars: Option<&mut Vec<DeferredBtVar>>,
) -> io::Result<()> {
    let cancelled = ctx.scene.lp_timers.cancel(lp_id, node.id);
    ctx.scene.clear_stuck_checks_for_node(BtType::BtTypeLevelPlay, lp_id, node.id);
    if is_level_play_node_marked(ctx.progress_comp.as_deref(), lp_id, node.id) {
        return Ok(());
    }
    mark_lp_node_finished(ctx, lp_id, node.id, dirty_pc);
    if *dirty_pc
        && !is_lp_repeater_transient()
        && let Some(pc) = ctx.progress_comp.as_deref_mut()
    {
        let _ = ctx.save_progress_dirty();
        *dirty_pc = false;
    }

    let can_push = if push_updates {
        if ctx.scene.sent_lp_bt_trees.contains(&lp_id) {
            true
        } else {
            let nodes = ctx
                .assets
                .level_play_nodes
                .get_owner_nodes(lp_id)
                .unwrap_or_default();
            ensure_lp_bt_tree_synced(ctx, lp_id, &nodes)
        }
    } else {
        false
    };

    if cancelled || quest_engine::triggers::child_quest_timer_type_opt(node).is_some() {
        let nodes = ctx
            .assets
            .level_play_nodes
            .get_owner_nodes(lp_id)
            .unwrap_or_default();
        notify_lp_node_timer_stopped(ctx, lp_id, &nodes, node, cancelled, false, true, can_push);
    }

    {
        let mut qctx = ctx.as_quest_ctx();
        quest_engine::remove_do_interact_options_for_bt_node(
            &mut qctx,
            BtType::BtTypeLevelPlay,
            lp_id,
            node.id,
        );
        if can_push {
            quest_engine::push_bt_child_node_status(
                &mut qctx,
                BtType::BtTypeLevelPlay,
                lp_id,
                node,
                NodeStatus::CompletedSuccess,
                ChildQuestNodeStatus::Finished,
            )?;
        }
    }

    if let Value::Object(obj) = &node.data {
        run_level_play_actions_with_level_event_ctx(
            ctx,
            lp_id,
            node.id,
            obj.get("FinishActions"),
            deferred_bt_vars,
            can_push.then_some(GameCtxType::ChildQuestNodeFinishAction),
        );
    }
    let _ = run_lp_fix_processor(ctx, lp_id, node, &["OnFinishAction"], can_push)?;
    ctx.scene
        .clear_fix_actions_for_node(BtType::BtTypeLevelPlay, lp_id, node.id);
    Ok(())
}

pub fn is_lp_node_active_pub(
    progress_comp: Option<&PlayerProgressComponent>,
    lp_id: i32,
    node_id: i32,
) -> bool {
    is_lp_node_active(progress_comp, lp_id, node_id)
}

pub fn is_lp_node_marked_pub(
    progress_comp: Option<&PlayerProgressComponent>,
    lp_id: i32,
    node_id: i32,
) -> bool {
    is_level_play_node_marked(progress_comp, lp_id, node_id)
}

pub fn is_lp_subtree_active(
    progress_comp: Option<&PlayerProgressComponent>,
    lp_id: i32,
    nodes: &[NodeEntry],
    parent_id: i32,
) -> bool {
    if parent_id <= 0 {
        return true;
    }
    if is_lp_node_active(progress_comp, lp_id, parent_id) {
        return true;
    }
    for n in nodes {
        if !is_lp_node_active(progress_comp, lp_id, n.id) {
            continue;
        }
        let mut cur = n.parent_id;
        let mut hops = 0usize;
        while cur > 0 && hops < 64 {
            if cur == parent_id {
                return true;
            }
            cur = find_lp_node_by_id(nodes, cur).map_or(0, |p| p.parent_id);
            hops += 1;
        }
    }
    false
}

fn activate_lp_node_if_needed<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    node_id: i32,
    push_updates: bool,
    dirty_pc: &mut bool,
) {
    if is_level_play_node_marked(ctx.progress_comp.as_deref(), lp_id, node_id)
        || is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, node_id)
    {
        return;
    }
    set_lp_node_active(ctx, lp_id, node_id, true, dirty_pc);
    if push_updates && ctx.scene.sent_lp_bt_trees.contains(&lp_id) {
        ctx.sink.push(
            UpdateNodeStatusNotify::MSG_ID,
            &UpdateNodeStatusNotify {
                TreeOwnerId: lp_id,
                TreeIncId: crate::helpers::quest_types::bt_tree_inc_id(BtType::BtTypeLevelPlay, lp_id),
                NodeId: node_id,
                Status: Some(NodeStatus::Activate),
            },
        );
    }
}

fn push_lp_timer_info<S: PushSink + ?Sized>(
    sink: &mut S,
    lp_id: i32,
    node_id: i32,
    timer_type: &str,
    due_ms: i64,
) {
    sink.push(
        UpdateTimerInfoNotify::MSG_ID,
        &UpdateTimerInfoNotify {
            TreeOwnerId: lp_id,
            TreeIncId: crate::helpers::quest_types::bt_tree_inc_id(BtType::BtTypeLevelPlay, lp_id),
            TimerInfo: Some(TimerInfoPb {
                TimerType: timer_type.as_bytes().to_vec(),
                NodeId: node_id,
                EndTime: due_ms,
                PauseTime: 0,
            }),
        },
    );
}

fn has_other_active_lp_timer_of_type(
    scene: &Scene,
    nodes: &[NodeEntry],
    lp_id: i32,
    exclude_node_id: i32,
    timer_type: &str,
) -> bool {
    scene.lp_timers.entries().iter().any(|e| {
        e.quest_id == lp_id
            && e.node_id != exclude_node_id
            && find_lp_node_by_id(nodes, e.node_id)
                .and_then(quest_engine::triggers::child_quest_timer_type_opt)
                == Some(timer_type)
    }) || scene.lp_fail_timers.entries().iter().any(|e| {
        let (real_node_id, kind) = quest_engine::tree::decode_fail_timer_key(e.node_id);
        e.quest_id == lp_id
            && real_node_id != exclude_node_id
            && find_lp_node_by_id(nodes, real_node_id)
                .is_some_and(|n| quest_engine::tree::fail_timer_type_for_kind(&n.data, kind) == timer_type)
    })
}

#[allow(clippy::too_many_arguments)]
fn notify_lp_node_timer_stopped<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    nodes: &[NodeEntry],
    node: &NodeEntry,
    child_cancelled: bool,
    fail_cancelled: bool,
    was_active: bool,
    push_updates: bool,
) {
    let tree_inc_id = crate::helpers::quest_types::bt_tree_inc_id(BtType::BtTypeLevelPlay, lp_id);
    if (child_cancelled || was_active)
        && let Some(tt) = quest_engine::triggers::child_quest_timer_type_opt(node)
    {
        ctx.scene.remove_bt_timer(lp_id, tree_inc_id, tt);
        if push_updates && !has_other_active_lp_timer_of_type(ctx.scene, nodes, lp_id, node.id, tt)
        {
            push_lp_timer_info(ctx.sink, lp_id, node.id, tt, 0);
        }
    }
    let fail_tt = if fail_cancelled {
        Some(quest_engine::triggers::quest_failed_timer_type(&node.data))
    } else if was_active {
        quest_engine::triggers::quest_failed_timer_type_opt(node)
    } else {
        None
    };
    if let Some(tt) = fail_tt {
        ctx.scene.remove_bt_timer(lp_id, tree_inc_id, tt);
        if push_updates && !has_other_active_lp_timer_of_type(ctx.scene, nodes, lp_id, node.id, tt)
        {
            push_lp_timer_info(ctx.sink, lp_id, node.id, tt, 0);
        }
    }
}

fn cancel_and_notify_all_lp_timers<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    push_updates: bool,
) {
    let tree_inc_id = crate::helpers::quest_types::bt_tree_inc_id(BtType::BtTypeLevelPlay, lp_id);
    let cancelled_child = ctx.scene.lp_timers.cancel_quest_returning(lp_id);
    let cancelled_fail = ctx.scene.lp_fail_timers.cancel_quest_returning(lp_id);
    let mut cancelled_bt: Vec<(String, i32)> = Vec::new();
    ctx.scene.bt_timers.retain(|t| {
        if t.owner_id == lp_id && t.inc_id == tree_inc_id {
            cancelled_bt.push((t.timer_type.clone(), t.node_id));
            false
        } else {
            true
        }
    });
    if !push_updates || !ctx.scene.sent_lp_bt_trees.contains(&lp_id) {
        return;
    }
    if cancelled_child.is_empty() && cancelled_fail.is_empty() && cancelled_bt.is_empty() {
        return;
    }
    let nodes = ctx
        .assets
        .level_play_nodes
        .get_owner_nodes(lp_id)
        .unwrap_or_default();
    let mut seen_types: HashSet<String> = HashSet::new();
    for entry in cancelled_child {
        if let Some(tt) = find_lp_node_by_id(&nodes, entry.node_id)
            .and_then(quest_engine::triggers::child_quest_timer_type_opt)
            && seen_types.insert(tt.to_string())
        {
            push_lp_timer_info(ctx.sink, lp_id, entry.node_id, tt, 0);
        }
    }
    for entry in cancelled_fail {
        let (real_node_id, kind) = quest_engine::tree::decode_fail_timer_key(entry.node_id);
        let tt = find_lp_node_by_id(&nodes, real_node_id).map_or("CountDownChallenge", |n| {
            quest_engine::tree::fail_timer_type_for_kind(&n.data, kind)
        });
        if seen_types.insert(tt.to_string()) {
            push_lp_timer_info(ctx.sink, lp_id, real_node_id, tt, 0);
        }
    }
    for (tt, node_id) in cancelled_bt {
        if seen_types.insert(tt.clone()) {
            push_lp_timer_info(ctx.sink, lp_id, node_id, &tt, 0);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn step_level_play_node<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    nodes: &[NodeEntry],
    node: &NodeEntry,
    defer_bt_notifies: bool,
    push_updates: bool,
    player_pos_opt: Option<[f32; 3]>,
    newly_activated: &mut Vec<NodeEntry>,
    newly_actions: &mut Vec<NodeEntry>,
    deferred_bt_vars: &mut Option<&mut Vec<DeferredBtVar>>,
    dirty_pc: &mut bool,
    steps: &mut usize,
) -> io::Result<LpStepResult> {
    if ctx.quest_comp.info.completed_level_plays.contains(&lp_id) {
        return Ok(LpStepResult::TreeSucceeded);
    }
    if is_level_play_node_marked(ctx.progress_comp.as_deref(), lp_id, node.id) {
        if has_pending_wait_for_lp_node(ctx, lp_id, node.id) {
            return Ok(LpStepResult::Running);
        }
        if node.node_type == "QuestSucceed"
            && lp_succeed_should_finish_tree(ctx.progress_comp.as_deref(), lp_id, nodes, node.id)
        {
            if !defer_bt_notifies {
                complete_level_play_inner(ctx, lp_id, false)?;
            }
            return Ok(LpStepResult::TreeSucceeded);
        }
        return Ok(LpStepResult::Completed);
    }
    if *steps >= MAX_STEPS_PER_ADVANCE {
        return Ok(LpStepResult::Running);
    }
    *steps += 1;

    {
        let mut qctx = ctx.as_quest_ctx();
        if quest_engine::check_node_occupation_and_save_pub(
            &mut qctx,
            BtType::BtTypeLevelPlay,
            lp_id,
            node,
            push_updates,
        )? {
            return Ok(LpStepResult::Running);
        }
    }

    if matches!(
        node.node_type.as_str(),
        "Sequence" | "Select" | "Parallel" | "ParallelSelect" | "ConditionSelector" | "Repeater"
    ) {
        let _ = run_lp_fix_processor(
            ctx,
            lp_id,
            node,
            &["Default", "OnActivated"],
            push_updates && !defer_bt_notifies,
        )?;
        if ctx.quest_comp.info.completed_level_plays.contains(&lp_id) {
            return Ok(LpStepResult::TreeSucceeded);
        }
    }

    match node.node_type.as_str() {
        "Sequence" => {
            activate_lp_node_if_needed(ctx, lp_id, node.id, false, dirty_pc);
            // Always run non-QuestSucceed children before QuestSucceed so peer branches
            // (e.g., ParallelSelect / ChildQuest) execute before Sequence completion.
            for pass_succeed in [false, true] {
                for child in nodes {
                    if child.parent_id != node.id
                        || (child.node_type == "QuestSucceed") != pass_succeed
                    {
                        continue;
                    }
                    if !is_level_play_node_marked(ctx.progress_comp.as_deref(), lp_id, child.id)
                        && !is_lp_node_or_subtree_active(ctx, lp_id, nodes, child.id)
                        && ctx
                            .scene
                            .has_active_blocking_flow_for_bt(BtType::BtTypeLevelPlay, lp_id)
                    {
                        return Ok(LpStepResult::Running);
                    }
                    let res = step_level_play_node(
                        ctx,
                        lp_id,
                        nodes,
                        child,
                        defer_bt_notifies,
                        push_updates,
                        player_pos_opt,
                        newly_activated,
                        newly_actions,
                        deferred_bt_vars,
                        dirty_pc,
                        steps,
                    )?;
                    match res {
                        LpStepResult::Running
                        | LpStepResult::Failed
                        | LpStepResult::TreeSucceeded
                        | LpStepResult::TreeFailed => return Ok(res),
                        LpStepResult::Completed => {
                            if has_pending_wait_for_lp_node(ctx, lp_id, child.id) {
                                return Ok(LpStepResult::Running);
                            }
                            continue;
                        }
                    }
                }
            }
            finish_lp_non_child_node(
                ctx,
                lp_id,
                node,
                push_updates,
                dirty_pc,
                deferred_bt_vars.as_deref_mut(),
            );
            Ok(LpStepResult::Completed)
        }
        "Select" => {
            let mut any_child = false;
            for child in nodes {
                if child.parent_id != node.id {
                    continue;
                }
                any_child = true;
                let res = step_level_play_node(
                    ctx,
                    lp_id,
                    nodes,
                    child,
                    defer_bt_notifies,
                    push_updates,
                    player_pos_opt,
                    newly_activated,
                    newly_actions,
                    deferred_bt_vars,
                    dirty_pc,
                    steps,
                )?;
                match res {
                    LpStepResult::TreeSucceeded
                    | LpStepResult::TreeFailed
                    | LpStepResult::Running => return Ok(res),
                    LpStepResult::Completed => {
                        finish_lp_non_child_node(
                            ctx,
                            lp_id,
                            node,
                            push_updates,
                            dirty_pc,
                            deferred_bt_vars.as_deref_mut(),
                        );
                        return Ok(LpStepResult::Completed);
                    }
                    LpStepResult::Failed => continue,
                }
            }
            if any_child && node.parent_id != 0 {
                return Ok(LpStepResult::Failed);
            }
            finish_lp_non_child_node(
                ctx,
                lp_id,
                node,
                push_updates,
                dirty_pc,
                deferred_bt_vars.as_deref_mut(),
            );
            Ok(LpStepResult::Completed)
        }
        "Parallel" | "ParallelSelect" => {
            activate_lp_node_if_needed(ctx, lp_id, node.id, push_updates && !defer_bt_notifies, dirty_pc);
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
            if !is_parallel_all && eligible_children > 0 {
                let ready_marked = nodes
                    .iter()
                    .filter(|c| {
                        c.parent_id == node.id
                            && c.node_type != "QuestFailed"
                            && is_level_play_node_marked(ctx.progress_comp.as_deref(), lp_id, c.id)
                            && !has_pending_wait_for_lp_node(ctx, lp_id, c.id)
                    })
                    .count() as i32;
                if ready_marked >= needed_sel {
                    deactivate_lp_subtree(ctx, lp_id, nodes, node.id, push_updates, dirty_pc);
                    finish_lp_non_child_node(
                        ctx,
                        lp_id,
                        node,
                        push_updates,
                        dirty_pc,
                        deferred_bt_vars.as_deref_mut(),
                    );
                    return Ok(LpStepResult::Completed);
                }
            }
            let mut finished_count = 0i32;
            let mut failed_count = 0i32;
            let mut total_children = 0i32;
            let mut ended_res: Option<LpStepResult> = None;

            for child in nodes {
                if child.parent_id != node.id {
                    continue;
                }
                let is_monitor = child.node_type == "QuestFailed";
                if !is_monitor {
                    total_children += 1;
                }
                if is_level_play_node_marked(ctx.progress_comp.as_deref(), lp_id, child.id) {
                    if !is_monitor && !has_pending_wait_for_lp_node(ctx, lp_id, child.id) {
                        finished_count += 1;
                        if !is_parallel_all && finished_count >= needed_sel {
                            break;
                        }
                    }
                    continue;
                }
                let res = step_level_play_node(
                    ctx,
                    lp_id,
                    nodes,
                    child,
                    defer_bt_notifies,
                    push_updates,
                    player_pos_opt,
                    newly_activated,
                    newly_actions,
                    deferred_bt_vars,
                    dirty_pc,
                    steps,
                )?;
                match res {
                    LpStepResult::TreeSucceeded | LpStepResult::TreeFailed => {
                        ended_res = Some(res);
                        break;
                    }
                    LpStepResult::Completed => {
                        if !is_monitor && !has_pending_wait_for_lp_node(ctx, lp_id, child.id) {
                            finished_count += 1;
                            if !is_parallel_all && finished_count >= needed_sel {
                                break;
                            }
                        }
                    }
                    LpStepResult::Failed => {
                        if !is_monitor {
                            failed_count += 1;
                        }
                    }
                    LpStepResult::Running => {}
                }
            }
            if let Some(er) = ended_res {
                return Ok(er);
            }
            if ctx.quest_comp.info.completed_level_plays.contains(&lp_id) {
                return Ok(LpStepResult::TreeSucceeded);
            }
            let needed = if is_parallel_all {
                total_children
            } else if eligible_children == 0 {
                0
            } else {
                needed_sel
            };
            if is_parallel_all && failed_count > 0 {
                return Ok(LpStepResult::Failed);
            }
            if finished_count >= needed {
                if !is_parallel_all {
                    deactivate_lp_subtree(ctx, lp_id, nodes, node.id, push_updates, dirty_pc);
                }
                finish_lp_non_child_node(
                    ctx,
                    lp_id,
                    node,
                    push_updates,
                    dirty_pc,
                    deferred_bt_vars.as_deref_mut(),
                );
                return Ok(LpStepResult::Completed);
            }
            if !is_parallel_all
                && node.parent_id != 0
                && total_children > 0
                && (total_children - failed_count) < needed
            {
                return Ok(LpStepResult::Failed);
            }
            Ok(LpStepResult::Running)
        }
        "AlwaysPending" | "AlwaysFalse" => {
            for child in nodes {
                if child.parent_id != node.id {
                    continue;
                }
                let res = step_level_play_node(
                    ctx,
                    lp_id,
                    nodes,
                    child,
                    defer_bt_notifies,
                    push_updates,
                    player_pos_opt,
                    newly_activated,
                    newly_actions,
                    deferred_bt_vars,
                    dirty_pc,
                    steps,
                )?;
                if matches!(res, LpStepResult::TreeSucceeded | LpStepResult::TreeFailed) {
                    return Ok(res);
                }
            }
            Ok(LpStepResult::Running)
        }
        "AlwaysTrue" => {
            for child in nodes {
                if child.parent_id != node.id {
                    continue;
                }
                let res = step_level_play_node(
                    ctx,
                    lp_id,
                    nodes,
                    child,
                    defer_bt_notifies,
                    push_updates,
                    player_pos_opt,
                    newly_activated,
                    newly_actions,
                    deferred_bt_vars,
                    dirty_pc,
                    steps,
                )?;
                if matches!(
                    res,
                    LpStepResult::TreeSucceeded | LpStepResult::TreeFailed | LpStepResult::Running
                ) {
                    return Ok(res);
                }
            }
            finish_lp_non_child_node(
                ctx,
                lp_id,
                node,
                push_updates,
                dirty_pc,
                deferred_bt_vars.as_deref_mut(),
            );
            Ok(LpStepResult::Completed)
        }
        "QuestSucceed" => {
            let already_marked =
                is_level_play_node_marked(ctx.progress_comp.as_deref(), lp_id, node.id);
            mark_lp_node_finished(ctx, lp_id, node.id, dirty_pc);
            if *dirty_pc && let Some(pc) = ctx.progress_comp.as_deref_mut() {
                let _ = ctx.save_progress_dirty();
                *dirty_pc = false;
            }
            let finishes_tree =
                lp_succeed_should_finish_tree(ctx.progress_comp.as_deref(), lp_id, nodes, node.id);
            if !already_marked {
                let booted = is_lp_bt_booted(ctx.progress_comp.as_deref(), lp_id);
                if !defer_bt_notifies {
                    ctx.scene
                        .clear_deferred_actions_for_bt(BtType::BtTypeLevelPlay, lp_id);
                    execute_lp_quest_succeed_effects(
                        ctx,
                        lp_id,
                        node,
                        push_updates && booted,
                        true,
                        deferred_bt_vars.as_deref_mut(),
                    );
                } else if !finishes_tree {
                    execute_lp_quest_succeed_effects(
                        ctx,
                        lp_id,
                        node,
                        false,
                        true,
                        deferred_bt_vars.as_deref_mut(),
                    );
                }
            }
            if !finishes_tree {
                return Ok(LpStepResult::Completed);
            }
            if !defer_bt_notifies {
                if has_pending_wait_for_lp_node(ctx, lp_id, node.id) {
                    return Ok(LpStepResult::Running);
                }
                complete_level_play_inner(ctx, lp_id, false)?;
            }
            Ok(LpStepResult::TreeSucceeded)
        }
        "QuestFailed" => {
            activate_lp_node_if_needed(ctx, lp_id, node.id, push_updates && !defer_bt_notifies, dirty_pc);
            let tracked_kinds = [
                quest_engine::tree::FailTimerKind::Main,
                quest_engine::tree::FailTimerKind::RangeLimiting,
                quest_engine::tree::FailTimerKind::EntityDistance,
                quest_engine::tree::FailTimerKind::Sneak,
            ];
            let had_timers: [bool; 4] = tracked_kinds.map(|kind| {
                let key_id = quest_engine::tree::encode_fail_timer_key(node.id, kind);
                ctx.scene.lp_fail_timers.contains(lp_id, key_id)
            });
            // QuestFailed monitor node checks active failure conditions
            let fail_reason = {
                let mut lp_fail_timers = std::mem::take(&mut ctx.scene.lp_fail_timers);
                let res = {
                    let mut qctx = ctx.as_quest_ctx();
                    quest_engine::eval_quest_failed_condition_for_bt_pub(
                        &mut qctx,
                        BtType::BtTypeLevelPlay,
                        lp_id,
                        node,
                        player_pos_opt,
                        &mut lp_fail_timers,
                    )
                };
                ctx.scene.lp_fail_timers = lp_fail_timers;
                res?
            };
            if push_updates && !defer_bt_notifies {
                for (idx, kind) in tracked_kinds.into_iter().enumerate() {
                    let key_id = quest_engine::tree::encode_fail_timer_key(node.id, kind);
                    let now_due = ctx.scene.lp_fail_timers.get_due_ms(lp_id, key_id);
                    let timer_type = quest_engine::tree::fail_timer_type_for_kind(&node.data, kind);
                    if !had_timers[idx]
                        && let Some(due_ms) = now_due
                    {
                        let flow_due_ms = ctx.scene.wall_to_flow_timestamp(due_ms, now_millis());
                        push_lp_timer_info(ctx.sink, lp_id, node.id, timer_type, flow_due_ms);
                    } else if had_timers[idx] && now_due.is_none() {
                        push_lp_timer_info(ctx.sink, lp_id, node.id, timer_type, 0);
                    }
                }
            }
            if let Some(reason) = fail_reason.or_else(|| {
                let auto_failed = json_bool(node.data.get("AutoFailed")).unwrap_or(false);
                let in_sequence = find_lp_node_by_id(nodes, node.parent_id)
                    .is_some_and(|p| p.node_type == "Sequence");
                let has_passive_fc = node
                    .data
                    .get("FailedCondition")
                    .and_then(Value::as_object)
                    .is_some_and(|fc| {
                        fc.contains_key("Timer")
                            || fc.contains_key("RangeLimiting")
                            || fc.contains_key("EntityDistanceLimiting")
                            || fc.contains_key("EntityStateCondition")
                            || fc.contains_key("CheckEntityState")
                            || fc.contains_key("DataLayer")
                            || fc.contains_key("CheckDataLayer")
                            || fc.contains_key("CompareVar")
                            || fc.contains_key("EntityDeathCondition")
                            || fc.contains_key("TimeRange")
                            || fc.contains_key("PlayerMotionStateCondition")
                            || fc.contains_key("PlayerMovementModeCondition")
                            || fc.contains_key("CheckDungeonFailure")
                            || fc.contains_key("EntityAlert")
                            || fc.contains_key("SneakPlayCondition")
                            || json_bool(fc.get("IsTransferFailure")).unwrap_or(false)
                            || json_bool(fc.get("IsTeamDeathFailure")).unwrap_or(false)
                            || json_bool(fc.get("IsNonAiTeamDeathFailure")).unwrap_or(false)
                            || json_bool(fc.get("IsLeaveDungeonFailure")).unwrap_or(false)
                            || json_bool(fc.get("SwitchGameDifficulty")).unwrap_or(false)
                            || json_bool(fc.get("CanGiveUp")).unwrap_or(false)
                    });
                if auto_failed || (in_sequence && !has_passive_fc) {
                    Some(FailReason::DefaultFail)
                } else {
                    None
                }
            }) {
                if let Some(fa) = node.data.get("FinishActions") {
                    let push_fail_events = push_updates
                        && !defer_bt_notifies
                        && ctx.scene.sent_lp_bt_trees.contains(&lp_id);
                    if push_fail_events
                        && let Some(acts) = fa.as_array()
                        && !acts.is_empty()
                    {
                        let mut qctx = ctx.as_quest_ctx();
                        let _ = quest_engine::triggers::push_bt_level_events_first_slice(
                            &mut qctx,
                            BtType::BtTypeLevelPlay,
                            lp_id,
                            node.id,
                            GameCtxType::FailedNodeAction,
                            acts,
                        );
                    }
                    run_level_play_actions_with_level_event_ctx(
                        ctx,
                        lp_id,
                        node.id,
                        Some(fa),
                        deferred_bt_vars.as_deref_mut(),
                        push_fail_events.then_some(GameCtxType::FailedNodeAction),
                    );
                }
                on_bt_rollback(ctx, lp_id, node.id, reason)?;
                return Ok(LpStepResult::TreeFailed);
            }
            Ok(LpStepResult::Running)
        }
        "Action" | "ActionWithResult" => {
            let is_action_with_result = node.node_type == "ActionWithResult";
            let act_items: Vec<Value> = match &node.data {
                Value::Object(obj) => match obj.get("Actions") {
                    Some(Value::Array(arr)) => arr.clone(),
                    _ => match obj.get("Action") {
                        Some(single @ Value::Object(_)) => vec![single.clone()],
                        _ => Vec::new(),
                    },
                },
                _ => Vec::new(),
            };
            let mut action_failed = is_action_with_result
                && lp_action_node_signaled_failure(ctx, lp_id, node, &act_items);
            if !action_failed && !act_items.is_empty() {
                let start_idx = ctx
                    .scene
                    .get_action_node_next_idx(BtType::BtTypeLevelPlay, lp_id, node.id)
                    .unwrap_or(0);
                let split_on_wait = !is_lp_repeater_transient()
                    && !act_items.is_empty()
                    && act_items.iter().enumerate().any(|(i, a)| {
                        crate::helpers::quest_types::wait_action_delay_ms(a) > 0
                            || crate::helpers::quest_types::switch_sub_levels_teleport_defer_ms(
                                &act_items, i,
                            ) > 0
                    });
                let has_sync_flow_before_end = act_items.len() > 1
                    && act_items[..act_items.len() - 1]
                        .iter()
                        .any(quest_engine::triggers::is_sync_play_flow_action);
                let split_client_slices = split_on_wait || has_sync_flow_before_end;
                if start_idx > 0
                    && (ctx.scene.has_pending_or_deferred_flow_for_bt_node(
                        BtType::BtTypeLevelPlay,
                        lp_id,
                        node.id,
                    ) || has_pending_wait_for_lp_node(ctx, lp_id, node.id))
                {
                    set_lp_node_active(ctx, lp_id, node.id, true, dirty_pc);
                    return Ok(LpStepResult::Running);
                }
                if start_idx == 0 {
                    if push_updates {
                        ctx.sink.push(
                            UpdateNodeStatusNotify::MSG_ID,
                            &UpdateNodeStatusNotify {
                                TreeOwnerId: lp_id,
                                TreeIncId: crate::helpers::quest_types::bt_tree_inc_id(
                                    BtType::BtTypeLevelPlay,
                                    lp_id,
                                ),
                                NodeId: node.id,
                                Status: Some(NodeStatus::Activate),
                            },
                        );
                        if !split_client_slices {
                            let mut qctx = ctx.as_quest_ctx();
                            let _ = quest_engine::push_bt_level_events_for_type(
                                &mut qctx,
                                BtType::BtTypeLevelPlay,
                                lp_id,
                                node.id,
                                GameCtxType::ActionGroupNodeAction,
                                &act_items,
                            );
                        }
                    }
                    if defer_bt_notifies {
                        newly_actions.push(node.clone());
                    }
                }
                let mut cursor = start_idx;
                while cursor < act_items.len() {
                    let (end_idx, _stopped_flow, wait_delay_ms) =
                        next_lp_action_slice_end(&act_items, cursor, split_on_wait);
                    if split_client_slices && push_updates {
                        let mut qctx = ctx.as_quest_ctx();
                        let _ = quest_engine::triggers::push_bt_level_events_for_slice(
                            &mut qctx,
                            BtType::BtTypeLevelPlay,
                            lp_id,
                            node.id,
                            GameCtxType::ActionGroupNodeAction,
                            &act_items,
                            cursor,
                            end_idx,
                        );
                    }
                    let slice = &act_items[cursor..=end_idx];
                    let items_val = Value::Array(slice.to_vec());
                    let exec_res = run_level_play_actions_res_full(
                        ctx,
                        lp_id,
                        node.id,
                        Some(&items_val),
                        deferred_bt_vars.as_deref_mut(),
                        None,
                        push_updates,
                    );
                    if is_action_with_result {
                        if exec_res.is_err()
                            || lp_action_node_signaled_failure(ctx, lp_id, node, slice)
                        {
                            action_failed = true;
                            break;
                        }
                    } else {
                        exec_res?;
                    }
                    cursor = end_idx + 1;
                    if ctx.scene.has_pending_or_deferred_flow_for_bt_node(
                        BtType::BtTypeLevelPlay,
                        lp_id,
                        node.id,
                    ) {
                        ctx.scene.set_action_node_next_idx(
                            BtType::BtTypeLevelPlay,
                            lp_id,
                            node.id,
                            cursor,
                        );
                        set_lp_node_active(ctx, lp_id, node.id, true, dirty_pc);
                        return Ok(LpStepResult::Running);
                    }
                    if split_on_wait && wait_delay_ms > 0 {
                        ctx.scene.enqueue_bt_node_wait(
                            now_millis() + wait_delay_ms,
                            BtType::BtTypeLevelPlay,
                            lp_id,
                            node.id,
                        );
                        ctx.scene.set_action_node_next_idx(
                            BtType::BtTypeLevelPlay,
                            lp_id,
                            node.id,
                            cursor,
                        );
                        set_lp_node_active(ctx, lp_id, node.id, true, dirty_pc);
                        return Ok(LpStepResult::Running);
                    }
                }
                if !action_failed && has_pending_wait_for_lp_node(ctx, lp_id, node.id) {
                    ctx.scene.set_action_node_next_idx(
                        BtType::BtTypeLevelPlay,
                        lp_id,
                        node.id,
                        act_items.len(),
                    );
                    set_lp_node_active(ctx, lp_id, node.id, true, dirty_pc);
                    return Ok(LpStepResult::Running);
                }
                if !action_failed
                    && push_updates
                    && !is_lp_repeater_transient()
                    && start_idx < act_items.len()
                    && crate::helpers::quest_types::actions_contain_add_trial_character(&act_items)
                    && ctx.scene.has_unactivated_current_role()
                {
                    ctx.scene.enqueue_bt_client_ready_wait(
                        now_millis() + crate::helpers::quest_types::TRIAL_ROLE_READY_WAIT_MS,
                        BtType::BtTypeLevelPlay,
                        lp_id,
                        node.id,
                    );
                    ctx.scene.set_action_node_next_idx(
                        BtType::BtTypeLevelPlay,
                        lp_id,
                        node.id,
                        act_items.len(),
                    );
                    set_lp_node_active(ctx, lp_id, node.id, true, dirty_pc);
                    return Ok(LpStepResult::Running);
                }
                if !action_failed {
                    ctx.scene.remove_action_node_next_idx(
                        BtType::BtTypeLevelPlay,
                        lp_id,
                        node.id,
                    );
                }
            }
            if action_failed {
                ctx.scene.release_occupations_for_node_bt(
                    BtType::BtTypeLevelPlay,
                    lp_id,
                    node.id,
                );
                ctx.scene.remove_action_node_next_idx(
                    BtType::BtTypeLevelPlay,
                    lp_id,
                    node.id,
                );
                set_lp_node_active(ctx, lp_id, node.id, false, dirty_pc);
                if push_updates {
                    ctx.sink.push(
                        UpdateNodeStatusNotify::MSG_ID,
                        &UpdateNodeStatusNotify {
                            TreeOwnerId: lp_id,
                            TreeIncId: crate::helpers::quest_types::bt_tree_inc_id(
                                BtType::BtTypeLevelPlay,
                                lp_id,
                            ),
                            NodeId: node.id,
                            Status: Some(NodeStatus::CompletedFailed),
                        },
                    );
                }
                return Ok(LpStepResult::Failed);
            }
            finish_lp_non_child_node(
                ctx,
                lp_id,
                node,
                push_updates,
                dirty_pc,
                deferred_bt_vars.as_deref_mut(),
            );
            Ok(LpStepResult::Completed)
        }
        "Condition" => {
            let wait_true = node
                .data
                .get("WaitUntilTrue")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let ok = if let Some(cb) = node.data.get("Condition") {
                let qctx = ctx.as_quest_ctx();
                quest_engine::triggers::eval_inline_condition_bt(
                    &qctx,
                    BtType::BtTypeLevelPlay,
                    lp_id,
                    cb,
                )
            } else {
                true
            };
            if ok {
                finish_lp_non_child_node(
                    ctx,
                    lp_id,
                    node,
                    push_updates,
                    dirty_pc,
                    deferred_bt_vars.as_deref_mut(),
                );
                return Ok(LpStepResult::Completed);
            }
            Ok(if wait_true {
                LpStepResult::Running
            } else {
                LpStepResult::Failed
            })
        }
        "ConditionSelector" => {
            let mut active_slot_cid: Option<i32> = None;
            let pending_client_results =
                json_bool(node.data.get("PendingClientResults")).unwrap_or(false);
            if let Some(Value::Array(slots)) = node.data.get("Slots") {
                let existing_active = slots.iter().find_map(|slot| {
                    let cid = slot
                        .as_object()?
                        .get("Node")?
                        .as_object()?
                        .get("Id")
                        .and_then(|v| json_int(Some(v)))?;
                    is_lp_node_or_subtree_active(ctx, lp_id, nodes, cid).then_some(cid)
                });
                let mut failed_active: Option<i32> = None;
                if let Some(cid) = existing_active
                    && let Some(cnode) = find_lp_node_by_id(nodes, cid)
                {
                    let res = step_level_play_node(
                        ctx,
                        lp_id,
                        nodes,
                        cnode,
                        defer_bt_notifies,
                        push_updates,
                        player_pos_opt,
                        newly_activated,
                        newly_actions,
                        deferred_bt_vars,
                        dirty_pc,
                        steps,
                    )?;
                    match res {
                        LpStepResult::Completed => {
                            deactivate_other_lp_selector_slots(
                                ctx,
                                lp_id,
                                nodes,
                                slots,
                                Some(cid),
                                push_updates,
                                dirty_pc,
                            );
                            finish_lp_non_child_node(
                                ctx,
                                lp_id,
                                node,
                                push_updates,
                                dirty_pc,
                                deferred_bt_vars.as_deref_mut(),
                            );
                            return Ok(LpStepResult::Completed);
                        }
                        LpStepResult::Running
                        | LpStepResult::TreeSucceeded
                        | LpStepResult::TreeFailed => {
                            deactivate_other_lp_selector_slots(
                                ctx,
                                lp_id,
                                nodes,
                                slots,
                                Some(cid),
                                push_updates,
                                dirty_pc,
                            );
                            return Ok(res);
                        }
                        LpStepResult::Failed => {
                            let paused_in_slot = pending_client_results && {
                                let paused = ctx
                                    .scene
                                    .paused_action_node_ids_for_bt(BtType::BtTypeLevelPlay, lp_id);
                                crate::helpers::save_block::has_paused_node_in_subtree(
                                    nodes,
                                    cid,
                                    &paused,
                                )
                            };
                            if paused_in_slot {
                                return Ok(LpStepResult::Running);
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
                    let pass = if let Some(sc) = sobj.get("Condition") {
                        let qctx = ctx.as_quest_ctx();
                        quest_engine::triggers::eval_inline_condition_bt(
                            &qctx,
                            BtType::BtTypeLevelPlay,
                            lp_id,
                            sc,
                        )
                    } else {
                        true
                    };
                    if !pass {
                        continue;
                    }
                    let Some(cnode) = find_lp_node_by_id(nodes, cid) else {
                        continue;
                    };
                    let res = step_level_play_node(
                        ctx,
                        lp_id,
                        nodes,
                        cnode,
                        defer_bt_notifies,
                        push_updates,
                        player_pos_opt,
                        newly_activated,
                        newly_actions,
                        deferred_bt_vars,
                        dirty_pc,
                        steps,
                    )?;
                    match res {
                        LpStepResult::Completed => {
                            deactivate_other_lp_selector_slots(
                                ctx,
                                lp_id,
                                nodes,
                                slots,
                                Some(cid),
                                push_updates,
                                dirty_pc,
                            );
                            finish_lp_non_child_node(
                                ctx,
                                lp_id,
                                node,
                                push_updates,
                                dirty_pc,
                                deferred_bt_vars.as_deref_mut(),
                            );
                            return Ok(LpStepResult::Completed);
                        }
                        LpStepResult::Running
                        | LpStepResult::TreeSucceeded
                        | LpStepResult::TreeFailed => {
                            deactivate_other_lp_selector_slots(
                                ctx,
                                lp_id,
                                nodes,
                                slots,
                                Some(cid),
                                push_updates,
                                dirty_pc,
                            );
                            active_slot_cid = Some(cid);
                            if matches!(res, LpStepResult::TreeSucceeded | LpStepResult::TreeFailed) {
                                return Ok(res);
                            }
                            break;
                        }
                        LpStepResult::Failed => continue,
                    }
                }
                if active_slot_cid.is_none() {
                    deactivate_other_lp_selector_slots(
                        ctx,
                        lp_id,
                        nodes,
                        slots,
                        None,
                        push_updates,
                        dirty_pc,
                    );
                    if slots.len() <= 1 {
                        finish_lp_non_child_node(
                            ctx,
                            lp_id,
                            node,
                            push_updates,
                            dirty_pc,
                            deferred_bt_vars.as_deref_mut(),
                        );
                        return Ok(LpStepResult::Completed);
                    }
                    if find_lp_node_by_id(nodes, node.parent_id)
                        .is_some_and(|p| p.node_type == "Select")
                    {
                        return Ok(LpStepResult::Failed);
                    }
                }
            }
            Ok(LpStepResult::Running)
        }
        "Repeater" => {
            let cd_key = repeater_cooldown_key(lp_id, node.id);
            let max_repeat = node
                .data
                .get("MaxRepeatTimes")
                .and_then(|v| json_int(Some(v)))
                .unwrap_or(0);
            let is_bg_poll = subtree_wait_delay_ms(nodes, node.id) > 0
                && is_lp_background_poll_repeater(nodes, node.id);
            let mut ran_exit_selector_slot = false;
            let mut exit_slot_attempts = 0u8;
            while *steps < MAX_STEPS_PER_ADVANCE {
                let cur_cnt = ctx.scene.repeater_counts.get(&cd_key).copied().unwrap_or(0);
                let ec_ok = if let Some(ec) = node.data.get("ExitCondition") {
                    let raw_ok = {
                        let qctx = ctx.as_quest_ctx();
                        quest_engine::triggers::eval_inline_condition_bt(
                            &qctx,
                            BtType::BtTypeLevelPlay,
                            lp_id,
                            ec,
                        )
                    };
                    apply_lp_phantom_role_exit_grace(ctx, lp_id, node.id, ec, raw_ok)
                } else {
                    false
                };
                let max_ok = max_repeat > 0 && cur_cnt >= max_repeat;
                let exit_ok = ec_ok || max_ok;
                let exit_slot_cid = if ec_ok
                    && !max_ok
                    && !ran_exit_selector_slot
                    && exit_slot_attempts < 2
                {
                    lp_repeater_has_ready_exit_selector_slot(
                        ctx,
                        lp_id,
                        nodes,
                        node.id,
                        player_pos_opt,
                    )
                } else {
                    None
                };
                if exit_ok && exit_slot_cid.is_none() {
                    ctx.scene.lp_repeater_cooldowns.remove(&cd_key);
                    ctx.scene.repeater_counts.remove(&cd_key);
                    ctx.scene.clear_role_exit_grace_for_node(lp_id, node.id);
                    deactivate_lp_subtree(ctx, lp_id, nodes, node.id, push_updates, dirty_pc);
                    finish_lp_non_child_node(
                        ctx,
                        lp_id,
                        node,
                        push_updates,
                        dirty_pc,
                        deferred_bt_vars.as_deref_mut(),
                    );
                    return Ok(LpStepResult::Completed);
                }
                if exit_slot_cid.is_some() {
                    exit_slot_attempts += 1;
                } else if let Some(&ready_ms) = ctx.scene.lp_repeater_cooldowns.get(&cd_key)
                    && now_millis() < ready_ms
                {
                    return Ok(LpStepResult::Running);
                }
                let rep_push_updates = push_updates && (!is_bg_poll || cur_cnt == 0);
                let mut any_child = false;
                let mut child_completed = false;
                let iter_wait_ms;
                {
                    let _transient_guard = is_bg_poll.then(RepeaterTransientGuard::enter);
                    let mut transient_dirty = false;
                    for child in nodes {
                        if child.parent_id != node.id {
                            continue;
                        }
                        any_child = true;
                        let res = step_level_play_node(
                            ctx,
                            lp_id,
                            nodes,
                            child,
                            defer_bt_notifies,
                            rep_push_updates,
                            player_pos_opt,
                            newly_activated,
                            newly_actions,
                            deferred_bt_vars,
                            &mut transient_dirty,
                            steps,
                        )?;
                        if matches!(res, LpStepResult::TreeSucceeded | LpStepResult::TreeFailed) {
                            if transient_dirty {
                                *dirty_pc = true;
                            }
                            return Ok(res);
                        }
                        if res == LpStepResult::Completed {
                            child_completed = true;
                            break;
                        }
                        if !is_bg_poll && transient_dirty {
                            *dirty_pc = true;
                        }
                        if let Some(target_cid) = exit_slot_cid
                            && is_lp_subtree_child_quests_finished(
                                ctx.progress_comp.as_deref(),
                                lp_id,
                                nodes,
                                target_cid,
                            )
                        {
                            drop(_transient_guard);
                            ctx.scene.lp_repeater_cooldowns.remove(&cd_key);
                            ctx.scene.repeater_counts.remove(&cd_key);
                            deactivate_lp_subtree(ctx, lp_id, nodes, node.id, push_updates, dirty_pc);
                            finish_lp_non_child_node(
                                ctx,
                                lp_id,
                                node,
                                push_updates,
                                dirty_pc,
                                deferred_bt_vars.as_deref_mut(),
                            );
                            return Ok(LpStepResult::Completed);
                        }
                        return Ok(LpStepResult::Running);
                    }
                    if !any_child {
                        if !is_bg_poll && transient_dirty {
                            *dirty_pc = true;
                        }
                        ctx.scene.lp_repeater_cooldowns.remove(&cd_key);
                        ctx.scene.repeater_counts.remove(&cd_key);
                        finish_lp_non_child_node(
                            ctx,
                            lp_id,
                            node,
                            push_updates,
                            dirty_pc,
                            deferred_bt_vars.as_deref_mut(),
                        );
                        return Ok(LpStepResult::Completed);
                    }
                    if !child_completed {
                        if !is_bg_poll && transient_dirty {
                            *dirty_pc = true;
                        }
                        return Ok(LpStepResult::Running);
                    }
                    let next_cnt = cur_cnt + 1;
                    ctx.scene.repeater_counts.insert(cd_key, next_cnt);
                    iter_wait_ms = executed_lp_subtree_wait_delay_ms(
                        ctx.progress_comp.as_deref(),
                        lp_id,
                        nodes,
                        node.id,
                    );
                    if let Some(target_cid) = exit_slot_cid
                        && is_level_play_node_marked(ctx.progress_comp.as_deref(), lp_id, target_cid)
                    {
                        ran_exit_selector_slot = true;
                    }
                    reset_lp_subtree_finished_nodes(ctx, lp_id, nodes, node.id, &mut transient_dirty);
                    if !is_bg_poll && transient_dirty {
                        *dirty_pc = true;
                    }
                    if max_repeat > 0 && next_cnt >= max_repeat {
                        drop(_transient_guard);
                        ctx.scene.lp_repeater_cooldowns.remove(&cd_key);
                        ctx.scene.repeater_counts.remove(&cd_key);
                        finish_lp_non_child_node(
                            ctx,
                            lp_id,
                            node,
                            push_updates,
                            dirty_pc,
                            deferred_bt_vars.as_deref_mut(),
                        );
                        return Ok(LpStepResult::Completed);
                    }
                }
                if exit_slot_cid.is_none() && !ran_exit_selector_slot && iter_wait_ms > 0 {
                    ctx.scene
                        .lp_repeater_cooldowns
                        .insert(cd_key, now_millis() + iter_wait_ms);
                    return Ok(LpStepResult::Running);
                }
            }
            Ok(LpStepResult::Running)
        }
        "ChildQuest" => {
            let was_active = is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, node.id);
            let show_tip_before =
                json_bool(node.data.get("ShowTipBeforeEnterActions")).unwrap_or(false);
            let mut tip_already_pushed = false;
            let mut defer_same_tick_reach = false;
            let mut pending_timer_notify: Option<(String, i64)> = None;
            let mut enter_finish_cond = false;
            if !was_active {
                if show_tip_before && !defer_bt_notifies && push_updates {
                    let mut qctx = ctx.as_quest_ctx();
                    let _ = quest_engine::push_bt_child_node_status(
                        &mut qctx,
                        BtType::BtTypeLevelPlay,
                        lp_id,
                        node,
                        NodeStatus::Activate,
                        ChildQuestNodeStatus::Progress,
                    );
                    tip_already_pushed = true;
                }
                if let Some(ea) = node.data.get("EnterActions") {
                    if let Some(arr) = ea.as_array() {
                        defer_same_tick_reach = arr.iter().any(|act| {
                            matches!(
                                act.get("Name").and_then(Value::as_str),
                                Some(
                                    "SetPlayerPos"
                                        | "TeleportDungeon"
                                        | "TeleportDungeonPos"
                                        | "PlayerMoveToPoint"
                                        | "VehicleTeleport"
                                        | "SwitchDataLayers"
                                        | "SwitchSubLevels"
                                        | "EnableLevelPlay"
                                )
                            )
                        });
                    }
                    run_level_play_actions_with_level_event_ctx(
                        ctx,
                        lp_id,
                        node.id,
                        Some(ea),
                        deferred_bt_vars.as_deref_mut(),
                        push_updates.then_some(GameCtxType::ChildQuestNodeEnterAction),
                    );
                }
                if let Some(cond) = quest_engine::get_child_condition_pub(&node.data)
                    && let Some(delay_ms) = quest_engine::parse_timer_delay_ms_pub(cond)
                    && delay_ms > 0
                    && !ctx.scene.lp_timers.contains(lp_id, node.id)
                {
                    let now_ms = now_millis();
                    let due_ms = now_ms + delay_ms;
                    ctx.scene.lp_timers.upsert(QuestTimerEntry {
                        quest_id: lp_id,
                        node_id: node.id,
                        due_ms,
                    });
                    let timer_type = quest_engine::triggers::child_quest_timer_type(cond);
                    ctx.scene.upsert_bt_timer(
                        lp_id,
                        crate::helpers::quest_types::bt_tree_inc_id(
                            BtType::BtTypeLevelPlay,
                            lp_id,
                        ),
                        node.id,
                        timer_type,
                        due_ms,
                    );
                    if push_updates && !defer_bt_notifies {
                        let flow_due_ms = ctx.scene.wall_to_flow_timestamp(due_ms, now_ms);
                        pending_timer_notify = Some((timer_type.to_string(), flow_due_ms));
                    }
                }
                let enter_fp = run_lp_fix_processor(
                    ctx,
                    lp_id,
                    node,
                    &["OnStartAction", "OnActivated"],
                    push_updates && !defer_bt_notifies,
                )?;
                if ctx.quest_comp.info.completed_level_plays.contains(&lp_id) {
                    return Ok(LpStepResult::TreeSucceeded);
                }
                enter_finish_cond = enter_fp.finish_condition;
            }

            let is_reach_area = quest_engine::get_child_condition_pub(&node.data)
                .and_then(|c| json_str(c.get("Type")))
                == Some("ReachArea");
            let scene_loading = ctx.scene.pending_transition_instance_id.is_some()
                || (is_reach_area && ctx.scene.is_scene_loading_or_transitioning());
            let can_eval_now = was_active || (!defer_same_tick_reach && !scene_loading);
            let mut satisfied_now = enter_finish_cond
                || (can_eval_now && is_lp_child_quest_satisfied_now(ctx, lp_id, node, player_pos_opt));
            if !satisfied_now && can_eval_now {
                let fp = run_lp_fix_processor(
                    ctx,
                    lp_id,
                    node,
                    &["OnProgress", "Default"],
                    push_updates && !defer_bt_notifies,
                )?;
                if ctx.quest_comp.info.completed_level_plays.contains(&lp_id) {
                    return Ok(LpStepResult::TreeSucceeded);
                }
                if fp.finish_condition {
                    satisfied_now = true;
                } else if fp.ran_any {
                    satisfied_now = is_lp_child_quest_satisfied_now(ctx, lp_id, node, player_pos_opt);
                }
            }
            if !satisfied_now
                && push_updates
                && !defer_bt_notifies
                && can_eval_now
                && ctx.scene.scene_loading_finished
                && !ctx.scene.is_scene_loading_or_transitioning()
                && quest_engine::is_low_memory_scene_switch_node(node)
            {
                let mut qctx = ctx.as_quest_ctx();
                let _ = quest_engine::maybe_push_low_memory_scene_switch_notify(&mut qctx, node);
                if let Some(pc) = ctx.progress_comp.as_deref_mut()
                    && pc.info.mark_claim(&format!("quest_psp:{lp_id}:{}", node.id))
                {
                    *dirty_pc = true;
                }
                satisfied_now = true;
            }
            if satisfied_now {
                if !was_active && !tip_already_pushed && !defer_bt_notifies && push_updates {
                    let mut qctx = ctx.as_quest_ctx();
                    let _ = quest_engine::push_bt_child_node_status(
                        &mut qctx,
                        BtType::BtTypeLevelPlay,
                        lp_id,
                        node,
                        NodeStatus::Activate,
                        ChildQuestNodeStatus::Progress,
                    );
                }
                complete_lp_child_quest(
                    ctx,
                    lp_id,
                    node,
                    push_updates,
                    dirty_pc,
                    deferred_bt_vars.as_deref_mut(),
                )?;
                if has_pending_wait_for_lp_node(ctx, lp_id, node.id) {
                    return Ok(LpStepResult::Running);
                }
                return Ok(LpStepResult::Completed);
            }

            if !was_active {
                set_lp_node_active(ctx, lp_id, node.id, true, dirty_pc);
                ctx.scene.arm_stuck_checks_for_node(
                    BtType::BtTypeLevelPlay,
                    lp_id,
                    node.id,
                    &node.data,
                    now_millis(),
                );
                if let Some(cond) = quest_engine::get_child_condition_pub(&node.data) {
                    let ctype = json_str(cond.get("Type"));
                    if matches!(ctype, Some("Kill" | "MonsterCreator")) {
                        let awake_ids = collect_lp_node_awake_wave_targets(ctx, lp_id, cond);
                        if !awake_ids.is_empty() {
                            let mut qctx = ctx.as_quest_ctx();
                            for &eid in &awake_ids {
                                quest_actions::ensure_quest_entity_awakened(&mut qctx, eid);
                            }
                            if push_updates && !defer_bt_notifies {
                                let _ = quest_actions::send_quest_entity_visibility(
                                    &mut qctx,
                                    &awake_ids,
                                    true,
                                );
                            }
                        }
                    } else if ctype == Some("AwakeAndLoadEntity") {
                        let mut qctx = ctx.as_quest_ctx();
                        let newly =
                            quest_actions::ensure_awake_and_load_targets_awakened(&mut qctx, cond);
                        if !newly.is_empty() && push_updates && !defer_bt_notifies {
                            let _ = quest_actions::send_quest_entity_visibility(
                                &mut qctx,
                                &newly,
                                true,
                            );
                        }
                    }
                }
                if defer_bt_notifies {
                    newly_activated.push(node.clone());
                } else if push_updates {
                    let mut qctx = ctx.as_quest_ctx();
                    if !tip_already_pushed {
                        let _ = quest_engine::push_bt_child_node_status(
                            &mut qctx,
                            BtType::BtTypeLevelPlay,
                            lp_id,
                            node,
                            NodeStatus::Activate,
                            ChildQuestNodeStatus::Progress,
                        );
                    }
                    let _ = quest_engine::push_do_interact_options_for_bt_node(
                        qctx.scene.as_deref_mut().expect("scene present"),
                        qctx.sink,
                        BtType::BtTypeLevelPlay,
                        lp_id,
                        node,
                        None,
                    );
                    if let Some((timer_type, flow_due_ms)) = pending_timer_notify.take() {
                        push_lp_timer_info(ctx.sink, lp_id, node.id, &timer_type, flow_due_ms);
                    }
                }
            } else if push_updates
                && !is_level_play_node_marked(ctx.progress_comp.as_deref(), lp_id, node.id)
                && let Some(cond) = quest_engine::get_child_condition_pub(&node.data)
                && matches!(json_str(cond.get("Type")), Some("Kill" | "MonsterCreator"))
            {
                let map_id = ctx.scene.instance_id;
                let now_ms = crate::scene::now_millis();
                let missing_wave_ids: Vec<i32> =
                    collect_lp_node_awake_wave_targets(ctx, lp_id, cond)
                        .into_iter()
                        .filter(|&eid| {
                            let multi_map = quest_actions::is_multi_map_entity(
                                ctx.assets,
                                i64::from(eid),
                            );
                            let shown = ctx
                                .quest_comp
                                .info
                                .is_entity_shown_in_map(map_id, eid, multi_map);
                            let dead = ctx
                                .progress_comp
                                .as_deref()
                                .is_some_and(|p| p.info.get_key_int(&format!("entity_dead:{eid}")) != 0);
                            let on_cd = ctx.scene.instance.is_on_respawn_cooldown(eid, now_ms);
                            let spawned_visible = ctx.scene.entities.iter().any(|e| {
                                e.config.config_id == eid && e.visible && e.actor_visible
                            });
                            !spawned_visible || !shown || dead || on_cd
                        })
                        .collect();
                if !missing_wave_ids.is_empty() {
                    let mut qctx = ctx.as_quest_ctx();
                    for &eid in &missing_wave_ids {
                        quest_actions::ensure_quest_entity_awakened(&mut qctx, eid);
                    }
                    if !defer_bt_notifies {
                        let _ = quest_actions::send_quest_entity_visibility(
                            &mut qctx,
                            &missing_wave_ids,
                            true,
                        );
                    }
                }
            } else if push_updates
                && !is_level_play_node_marked(ctx.progress_comp.as_deref(), lp_id, node.id)
                && let Some(cond) = quest_engine::get_child_condition_pub(&node.data)
                && json_str(cond.get("Type")) == Some("AwakeAndLoadEntity")
            {
                let mut qctx = ctx.as_quest_ctx();
                let newly = quest_actions::ensure_awake_and_load_targets_awakened(&mut qctx, cond);
                if !newly.is_empty() && !defer_bt_notifies {
                    let _ = quest_actions::send_quest_entity_visibility(&mut qctx, &newly, true);
                }
            }
            if !is_level_play_node_marked(ctx.progress_comp.as_deref(), lp_id, node.id)
                && let Some(cond) = quest_engine::get_child_condition_pub(&node.data)
                && json_str(cond.get("Type")) == Some("PlayFlow")
                && let Some(Value::Object(flow_val)) = cond.get("Flow")
                && !ctx.scene.is_scene_loading_or_transitioning()
                && !ctx.scene.is_flow_active_for_node(BtType::BtTypeLevelPlay, lp_id, node.id)
                && !ctx.scene.async_flows.iter().any(|af| {
                    af.bt_type == BtType::BtTypeLevelPlay
                        && af.quest_id == lp_id
                        && af.node_id == node.id
                })
                && !ctx.scene.has_pending_flow_for_bt_node(BtType::BtTypeLevelPlay, lp_id, node.id)
            {
                let mut qctx = ctx.as_quest_ctx();
                let _ = quest_engine::triggers::start_flow_with_mode_bt(
                    &mut qctx,
                    lp_id,
                    node.id,
                    BtType::BtTypeLevelPlay,
                    flow_val,
                    true,
                    None,
                );
            }
            Ok(LpStepResult::Running)
        }
        _ => {
            finish_lp_non_child_node(
                ctx,
                lp_id,
                node,
                push_updates,
                dirty_pc,
                deferred_bt_vars.as_deref_mut(),
            );
            Ok(LpStepResult::Completed)
        }
    }
}

fn seed_unset_lp_score_targets<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    nodes: &[NodeEntry],
    push_updates: bool,
) {
    const TARGET_VARS: [(&str, i64); 3] = [
        ("铜牌目标积分", 4),
        ("银牌目标积分", 7),
        ("金牌目标积分", 9),
    ];
    let mut needs_any = false;
    for node in nodes {
        let s = node.data.to_string();
        if TARGET_VARS.iter().any(|(k, _)| s.contains(k)) {
            needs_any = true;
            break;
        }
    }
    if !needs_any {
        return;
    }

    let mut max_score = 0i32;
    if let Some(lp) = ctx.assets.tables.level_play_data.get_data_by_id(&lp_id) {
        for r in &lp.Data.Children {
            if let Some(eid) = parse_ref_entity_id(r)
                && let Some(cfg) = ctx
                    .assets
                    .find_level_entity(ctx.scene.instance_id, i64::from(eid))
            {
                // BigCoin (Gameplay085) = 300 pts, Coin (Gameplay086) = 100 pts in WuWa parkour challenges.
                if cfg.BlueprintType == "Gameplay085" {
                    max_score += 300;
                } else if cfg.BlueprintType == "Gameplay086" {
                    max_score += 100;
                }
            }
        }
    }
    let eff_max = if max_score >= 500 { max_score } else { 1500 };

    let empty_obj = serde_json::Map::new();
    let mut pushed_vars = Vec::new();
    for (vname, tenths) in TARGET_VARS {
        let scoped = crate::helpers::quest_types::scoped_var_key_with_bt(
            Some(ctx.scene),
            BtType::BtTypeLevelPlay,
            lp_id,
            &empty_obj,
            vname,
        )
        .unwrap_or_else(|| format!("LpSelf:{lp_id}:{vname}"));
        if ctx.quest_comp.info.get_var_int(&scoped) != 0 {
            continue;
        }
        let target_val = (((i64::from(eff_max) * tenths) / 10) / 100 * 100).max(300) as i32;
        ctx.quest_comp.info.set_var_int(&scoped, target_val);
        pushed_vars.push((
            vname.as_bytes().to_vec(),
            VarDefinePb {
                VarType: 1,
                Value: Some(VarDefinePbValueOneof::Int(i64::from(target_val))),
            },
        ));
    }
    if push_updates {
        for (var_name, var_define) in pushed_vars {
            ctx.sink.push(
                BtVarUpdateNotify::MSG_ID,
                &BtVarUpdateNotify {
                    TreeOwnerId: lp_id,
                    TreeIncId: crate::helpers::quest_types::bt_tree_inc_id(BtType::BtTypeLevelPlay, lp_id),
                    VarName: var_name,
                    VarDefine: Some(var_define),
                },
            );
        }
    }
}

fn can_get_level_play_reward<S: PushSink + ?Sized>(
    ctx: &LevelPlayContext<'_, S>,
    lp_id: i32,
) -> bool {
    let Some(lp) = ctx.assets.tables.level_play_data.get_data_by_id(&lp_id) else {
        return false;
    };
    let Some(rc) = &lp.Data.LevelPlayRewardConfig else {
        return false;
    };
    if rc.Type == "None" || (rc.RewardId <= 0 && rc.FirstRewardId <= 0 && rc.RewardEntityId <= 0)
    {
        return false;
    }
    let claimed = ctx.progress_comp.as_deref().is_some_and(|pc| {
        pc.info.get_key_int(&format!("lp_reward_claimed:{lp_id}")) > 0
            || pc.info.has_claim(&format!("lp_reward_claimed:{lp_id}"))
    }) || (rc.RewardEntityId > 0 && ctx.quest_comp.info.has_opened_chest(rc.RewardEntityId));
    !claimed
}

fn step_level_play_tree<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    nodes: &[NodeEntry],
    push_updates: bool,
    player_pos_opt: Option<[f32; 3]>,
) -> io::Result<()> {
    if nodes.is_empty() || ctx.quest_comp.info.completed_level_plays.contains(&lp_id) {
        return Ok(());
    }
    let Some(_guard) = LpAdvanceGuard::try_enter(lp_id) else {
        mark_lp_pending_readvance(lp_id);
        return Ok(());
    };
    let _ = take_lp_pending_readvance(lp_id);

    let effective_push = if push_updates {
        ensure_lp_bt_tree_synced(ctx, lp_id, nodes)
    } else {
        false
    };
    seed_unset_lp_score_targets(ctx, lp_id, nodes, effective_push);

    let Some(root) = find_lp_root_node(nodes).or_else(|| nodes.first()) else {
        return Ok(());
    };
    let mut pass = 0usize;
    while pass < 4 {
        pass += 1;
        let _ = take_lp_pending_readvance(lp_id);
        if ctx.quest_comp.info.completed_level_plays.contains(&lp_id) {
            break;
        }
        let mut dirty_pc = false;
        let mut newly_activated = Vec::new();
        let mut newly_actions = Vec::new();
        let mut steps = 0usize;
        let res = step_level_play_node(
            ctx,
            lp_id,
            nodes,
            root,
            false,
            effective_push,
            player_pos_opt,
            &mut newly_activated,
            &mut newly_actions,
            &mut None,
            &mut dirty_pc,
            &mut steps,
        )?;
        if dirty_pc && ctx.progress_comp.is_some() {
            ctx.save_progress_dirty()?;
        }
        if res == LpStepResult::Completed
            && !ctx.quest_comp.info.completed_level_plays.contains(&lp_id)
        {
            complete_level_play(ctx, lp_id)?;
            break;
        }
        if !take_lp_pending_readvance(lp_id)
            || matches!(res, LpStepResult::TreeSucceeded | LpStepResult::TreeFailed)
        {
            break;
        }
    }
    Ok(())
}

fn enter_and_start_level_play<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp: &LevelPlayData,
    player_pos_opt: Option<[f32; 3]>,
    dirty_entered: &mut bool,
) -> io::Result<()> {
    let lp_id = lp.LevelPlayId;
    if ctx.quest_comp.info.completed_level_plays.contains(&lp_id) {
        return Ok(());
    }
    if ctx.quest_comp.info.progress.entered_level_plays.contains(&lp_id) {
        return Ok(());
    }

    if append_unique_int(&mut ctx.quest_comp.info.progress.entered_level_plays, lp_id) {
        *dirty_entered = true;
    }
    if let Some(pc) = ctx.progress_comp.as_deref_mut() {
        let state_key = format!("lp_state:{lp_id}");
        if pc.info.get_key_int(&state_key) != 2 {
            pc.info.set_key_int(&state_key, 2);
            let _ = ctx.save_progress_dirty();
        }
    }
    let already_synced = ctx.scene.sent_lp_bt_trees.contains(&lp_id);
    if !already_synced {
        ctx.sink.push(
            LevelPlayStateNotify::MSG_ID,
            &LevelPlayStateNotify {
                State: 2,
                CompleteNumber: 0,
                Id: lp_id,
            },
        );
        ctx.sink.push(
            EnterLevelPlayNotify::MSG_ID,
            &EnterLevelPlayNotify {
                CanGetReward: can_get_level_play_reward(ctx, lp_id),
                State: 2,
                Id: lp_id,
            },
        );
        run_lp_open_actions_if_needed(ctx, lp);
    }

    let nodes = ctx
        .assets
        .level_play_nodes
        .get_owner_nodes(lp_id)
        .unwrap_or_default();
    if nodes.is_empty() {
        if !already_synced {
            ctx.scene.sent_lp_bt_trees.insert(lp_id);
        }
        return Ok(());
    }

    let root = find_lp_root_node(&nodes).unwrap_or(&nodes[0]);
    let mut dirty_pc = false;

    if !is_lp_bt_booted(ctx.progress_comp.as_deref(), lp_id) {
        let node_refs: Vec<&NodeEntry> = nodes.iter().collect();
        let _ = reset_lp_sleep_entities_on_fresh_enter(ctx, lp, &node_refs);
        mark_lp_bt_booted(ctx, lp_id, &mut dirty_pc);
        let mut newly_activated = Vec::new();
        let mut newly_actions = Vec::new();
        let mut deferred_vars = Vec::new();
        let mut steps = 0usize;

        let res = {
            let _guard = LpAdvanceGuard::try_enter(lp_id);
            let _ = take_lp_pending_readvance(lp_id);
            let mut deferred_opt = Some(&mut deferred_vars);
            step_level_play_node(
                ctx,
                lp_id,
                &nodes,
                root,
                true,
                false,
                player_pos_opt,
                &mut newly_activated,
                &mut newly_actions,
                &mut deferred_opt,
                &mut dirty_pc,
                &mut steps,
            )?
        };
        if dirty_pc && ctx.progress_comp.is_some() {
            ctx.save_progress_dirty()?;
        }

        if res == LpStepResult::TreeFailed {
            return Ok(());
        }

        if !already_synced && !ctx.scene.sent_lp_bt_trees.contains(&lp_id) {
            let _ = push_level_play_behavior_tree_info(ctx, lp_id, &nodes);
        }

        for dv in deferred_vars {
            ctx.sink.push(
                BtVarUpdateNotify::MSG_ID,
                &BtVarUpdateNotify {
                    TreeIncId: crate::helpers::quest_types::bt_tree_inc_id(dv.bt_type, dv.owner_id),
                    VarName: dv.var_name.into_bytes(),
                    VarDefine: Some(dv.var_define),
                    TreeOwnerId: dv.owner_id,
                },
            );
        }

        for cnode in &newly_activated {
            let mut qctx = ctx.as_quest_ctx();
            let enter_acts = quest_engine::node_action_items_pub(Some(cnode), "EnterActions");
            let _ = quest_engine::push_bt_level_events_for_type(
                &mut qctx,
                BtType::BtTypeLevelPlay,
                lp_id,
                cnode.id,
                GameCtxType::ChildQuestNodeEnterAction,
                enter_acts,
            );
            let _ = quest_engine::push_do_interact_options_for_bt_node(
                qctx.scene.as_deref_mut().expect("scene present"),
                qctx.sink,
                BtType::BtTypeLevelPlay,
                lp_id,
                cnode,
                None,
            );
        }

        for act_node in &newly_actions {
            let acts = match &act_node.data {
                Value::Object(obj) => match obj.get("Actions") {
                    Some(Value::Array(arr)) => arr.as_slice(),
                    _ => match obj.get("Action") {
                        Some(single @ Value::Object(_)) => std::slice::from_ref(single),
                        _ => &[],
                    },
                },
                _ => &[],
            };
            if !acts.is_empty() {
                let next_idx_opt = ctx
                    .scene
                    .get_action_node_next_idx(BtType::BtTypeLevelPlay, lp_id, act_node.id);
                let mut qctx = ctx.as_quest_ctx();
                if let Some(next_idx) = next_idx_opt
                    && next_idx > 0
                    && next_idx <= acts.len()
                {
                    let _ = quest_engine::triggers::push_bt_level_events_for_slice(
                        &mut qctx,
                        BtType::BtTypeLevelPlay,
                        lp_id,
                        act_node.id,
                        GameCtxType::ActionGroupNodeAction,
                        acts,
                        0,
                        next_idx - 1,
                    );
                } else {
                    let _ = quest_engine::push_bt_level_events_for_type(
                        &mut qctx,
                        BtType::BtTypeLevelPlay,
                        lp_id,
                        act_node.id,
                        GameCtxType::ActionGroupNodeAction,
                        acts,
                    );
                }
            }
        }

        if res == LpStepResult::TreeSucceeded {
            complete_level_play(ctx, lp_id)?;
        } else if (res == LpStepResult::Completed || take_lp_pending_readvance(lp_id))
            && !ctx.quest_comp.info.completed_level_plays.contains(&lp_id)
        {
            step_level_play_tree(ctx, lp_id, &nodes, true, player_pos_opt)?;
        }
    } else {
        let _ = ensure_active_timers_scheduled(ctx);
        if !already_synced && !ctx.scene.sent_lp_bt_trees.contains(&lp_id) {
            let _ = push_level_play_behavior_tree_info(ctx, lp_id, &nodes);
        }
        for node in nodes.iter() {
            if is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, node.id) {
                let mut qctx = ctx.as_quest_ctx();
                let _ = quest_engine::push_do_interact_options_for_bt_node(
                    qctx.scene.as_deref_mut().expect("scene present"),
                    qctx.sink,
                    BtType::BtTypeLevelPlay,
                    lp_id,
                    node,
                    None,
                );
            }
        }
        step_level_play_tree(ctx, lp_id, &nodes, true, player_pos_opt)?;
    }
    Ok(())
}

fn lp_action_node_signaled_failure<S: PushSink + ?Sized>(
    ctx: &LevelPlayContext<'_, S>,
    lp_id: i32,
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
    ctx.progress_comp.as_deref().is_some_and(|pc| {
        pc.info
            .get_key_int(&format!("action_result:{lp_id}:{}", node.id))
            < 0
            || pc
                .info
                .get_key_int(&format!("lp_action_result:{lp_id}:{}", node.id))
                < 0
    })
}

fn run_level_play_actions_res_full<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    owner_id: i32,
    node_id: i32,
    actions_opt: Option<&Value>,
    deferred_bt_vars: Option<&mut Vec<DeferredBtVar>>,
    bt_level_event_ctx: Option<GameCtxType>,
    client_level_events_pushed: bool,
) -> io::Result<()> {
    let Some(Value::Array(items)) = actions_opt else {
        return Ok(());
    };
    if items.is_empty() {
        return Ok(());
    }
    let mut cbs = quest_engine::action_callbacks::<S>();
    cbs.bt_type = BtType::BtTypeLevelPlay;
    cbs.deferred_bt_vars = deferred_bt_vars;
    cbs.bt_level_event = bt_level_event_ctx.map(|ctx_type| crate::scene::PendingBtLevelEventMeta {
        ctx_type,
        full_actions: items.clone(),
        start_offset: 0,
        condition_index: None,
    });
    cbs.client_level_events_pushed = client_level_events_pushed;
    let mut qctx = ctx.as_quest_ctx();
    quest_actions::execute_action_list(&mut qctx, &mut cbs, owner_id, node_id, items)
}

fn run_level_play_actions_res_with_ctx<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    owner_id: i32,
    node_id: i32,
    actions_opt: Option<&Value>,
    deferred_bt_vars: Option<&mut Vec<DeferredBtVar>>,
    bt_level_event_ctx: Option<GameCtxType>,
) -> io::Result<()> {
    run_level_play_actions_res_full(
        ctx,
        owner_id,
        node_id,
        actions_opt,
        deferred_bt_vars,
        bt_level_event_ctx,
        false,
    )
}

fn run_level_play_actions_res<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    owner_id: i32,
    node_id: i32,
    actions_opt: Option<&Value>,
    deferred_bt_vars: Option<&mut Vec<DeferredBtVar>>,
) -> io::Result<()> {
    run_level_play_actions_res_with_ctx(ctx, owner_id, node_id, actions_opt, deferred_bt_vars, None)
}

fn run_level_play_actions_with_level_event_ctx<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    owner_id: i32,
    node_id: i32,
    actions_opt: Option<&Value>,
    deferred_bt_vars: Option<&mut Vec<DeferredBtVar>>,
    bt_level_event_ctx: Option<GameCtxType>,
) {
    let _ = run_level_play_actions_res_with_ctx(
        ctx,
        owner_id,
        node_id,
        actions_opt,
        deferred_bt_vars,
        bt_level_event_ctx,
    );
}

fn run_level_play_actions<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    owner_id: i32,
    node_id: i32,
    actions_opt: Option<&Value>,
    deferred_bt_vars: Option<&mut Vec<DeferredBtVar>>,
) {
    let _ = run_level_play_actions_res(ctx, owner_id, node_id, actions_opt, deferred_bt_vars);
}

fn lp_succeed_should_finish_tree(
    progress_comp: Option<&PlayerProgressComponent>,
    lp_id: i32,
    nodes: &[NodeEntry],
    succeed_node_id: i32,
) -> bool {
    let mut cur_id = succeed_node_id;
    for _ in 0..16 {
        let Some(cur) = find_lp_node_by_id(nodes, cur_id) else {
            break;
        };
        if cur.parent_id <= 0 {
            break;
        }
        let Some(parent) = find_lp_node_by_id(nodes, cur.parent_id) else {
            break;
        };
        if matches!(parent.node_type.as_str(), "Parallel" | "ParallelSelect") {
            let eligible = nodes
                .iter()
                .filter(|c| c.parent_id == parent.id && c.node_type != "QuestFailed")
                .count() as i32;
            let needed = if parent.node_type == "Parallel" || parent.count <= 0 {
                eligible
            } else {
                parent.count
            };
            if needed > 1 {
                let other_done = nodes
                    .iter()
                    .filter(|c| {
                        c.parent_id == parent.id
                            && c.id != cur_id
                            && c.node_type != "QuestFailed"
                            && is_level_play_node_marked(progress_comp, lp_id, c.id)
                    })
                    .count() as i32;
                if other_done + 1 < needed {
                    return false;
                }
            }
        }
        cur_id = parent.id;
    }
    true
}

fn execute_lp_quest_succeed_effects<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    level_play_id: i32,
    node: &NodeEntry,
    push_notify: bool,
    run_actions: bool,
    deferred_bt_vars: Option<&mut Vec<DeferredBtVar>>,
) {
    if push_notify {
        ctx.sink.push(
            UpdateNodeStatusNotify::MSG_ID,
            &UpdateNodeStatusNotify {
                TreeOwnerId: level_play_id,
                TreeIncId: crate::helpers::quest_types::bt_tree_inc_id(
                    BtType::BtTypeLevelPlay,
                    level_play_id,
                ),
                NodeId: node.id,
                Status: Some(NodeStatus::CompletedSuccess),
            },
        );
    }
    if let Some(acts) = node.data.get("FinishActions").and_then(|v| v.as_array())
        && !acts.is_empty()
    {
        if push_notify {
            let mut qctx = ctx.as_quest_ctx();
            let _ = quest_engine::triggers::push_bt_level_events_first_slice(
                &mut qctx,
                BtType::BtTypeLevelPlay,
                level_play_id,
                node.id,
                GameCtxType::SuccessNodeAction,
                acts,
            );
        }
        if run_actions {
            let fa_val = Value::Array(acts.clone());
            run_level_play_actions_with_level_event_ctx(
                ctx,
                level_play_id,
                node.id,
                Some(&fa_val),
                deferred_bt_vars,
                push_notify.then_some(GameCtxType::SuccessNodeAction),
            );
        }
    }
}

pub fn complete_level_play<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    level_play_id: i32,
) -> io::Result<()> {
    complete_level_play_inner(ctx, level_play_id, true)
}

fn complete_level_play_inner<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    level_play_id: i32,
    run_succeed_effects: bool,
) -> io::Result<()> {
    if level_play_id <= 0 {
        return Ok(());
    }
    cancel_and_notify_all_lp_timers(ctx, level_play_id, true);
    ctx.scene.fail_timers.cancel_quest(level_play_id);
    ctx.scene.release_occupations_for_tree_bt(
        BtType::BtTypeLevelPlay,
        level_play_id,
        crate::helpers::quest_types::bt_tree_inc_id(BtType::BtTypeLevelPlay, level_play_id),
    );
    ctx.scene.clear_save_nodes_for_bt(BtType::BtTypeLevelPlay, level_play_id);
    ctx.scene.clear_action_node_progress_for_bt(BtType::BtTypeLevelPlay, level_play_id);
    if run_succeed_effects {
        ctx.scene
            .clear_deferred_actions_for_bt(BtType::BtTypeLevelPlay, level_play_id);
    }
    ctx.scene.clear_lp_killed_entities(level_play_id);
    ctx.scene
        .clear_repeater_state_for_bt(BtType::BtTypeLevelPlay, level_play_id);
    ctx.scene
        .clear_fix_actions_for_bt(BtType::BtTypeLevelPlay, level_play_id);
    ctx.scene.lp_rollback_history.remove(&level_play_id);
    if ctx.quest_comp.info.completed_level_plays.contains(&level_play_id) {
        return Ok(());
    }

    let booted = is_lp_bt_booted(ctx.progress_comp.as_deref(), level_play_id);
    if let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(level_play_id) {
        for node in nodes.iter() {
            if is_lp_node_active(ctx.progress_comp.as_deref(), level_play_id, node.id) {
                let mut dirty = false;
                set_lp_node_active(ctx, level_play_id, node.id, false, &mut dirty);
                if dirty && ctx.progress_comp.is_some() {
                    let _ = ctx.save_progress_dirty();
                }
            }
            {
                let mut qctx = ctx.as_quest_ctx();
                quest_engine::remove_do_interact_options_for_bt_node(
                    &mut qctx,
                    BtType::BtTypeLevelPlay,
                    level_play_id,
                    node.id,
                );
            }
        }
        if run_succeed_effects {
            let succeed_nodes: Vec<&NodeEntry> = nodes
                .iter()
                .filter(|n| n.node_type == "QuestSucceed")
                .collect();
            let marked_succeeds: Vec<&NodeEntry> = succeed_nodes
                .iter()
                .copied()
                .filter(|n| is_level_play_node_marked(ctx.progress_comp.as_deref(), level_play_id, n.id))
                .collect();
            let targets: Vec<&NodeEntry> = if !marked_succeeds.is_empty() {
                marked_succeeds
            } else if succeed_nodes.len() == 1 {
                succeed_nodes
            } else {
                succeed_nodes
                    .into_iter()
                    .filter(|n| n.parent_id <= 1)
                    .collect()
            };
            for node in targets {
                execute_lp_quest_succeed_effects(ctx, level_play_id, node, booted, true, None);
            }
        }
    }

    let was_entered = remove_int_value(
        &mut ctx.quest_comp.info.progress.entered_level_plays,
        level_play_id,
    );
    ctx.quest_comp.info.mark_level_play_completed(level_play_id);
    ctx.save_quest_dirty()?;

    let lp_opt = ctx
        .assets
        .tables
        .level_play_data
        .get_data_by_id(&level_play_id)
        .map(|c| c.into_owned());
    restore_lp_added_player_buffs(ctx, level_play_id);
    run_lp_close_actions(ctx, level_play_id);

    let world_level = ctx.basic_comp.info.attributes.cur_world_level;
    let first_clear_now = ctx
        .progress_comp
        .as_deref_mut()
        .map_or(was_entered, |pc| {
            pc.info.mark_claim(&format!("lp:first_pass:{level_play_id}"))
        });
    let should_grant_completion_rewards = !ctx
        .progress_comp
        .as_deref()
        .is_some_and(|pc| {
            pc.info.get_key_int(&format!("lp_reward_claimed:{level_play_id}")) > 0
                || pc.info.has_claim(&format!("lp_reward_claimed:{level_play_id}"))
        });

    let mut completion_reward_ids: Vec<i32> = Vec::new();
    let mut first_completion_reward_id = 0i32;
    let mut is_auto_or_var = false;
    if let Some(lp) = lp_opt.as_ref() {
        if let Some(rc) = &lp.Data.RewardConfig {
            for &rid in &rc.CompleteRewardIds {
                if rid > 0 && !completion_reward_ids.contains(&rid) {
                    completion_reward_ids.push(rid);
                }
            }
            if rc.RewardId > 0 && !completion_reward_ids.contains(&rc.RewardId) {
                completion_reward_ids.push(rc.RewardId);
            }
            if rc.FirstRewardId > 0 {
                first_completion_reward_id = rc.FirstRewardId;
            }
        }
        if let Some(lprc) = &lp.Data.LevelPlayRewardConfig {
            if lprc.Type == "Automatic" {
                is_auto_or_var = true;
                if lprc.RewardId > 0 && !completion_reward_ids.contains(&lprc.RewardId) {
                    completion_reward_ids.push(lprc.RewardId);
                }
                if lprc.FirstRewardId > 0 && first_completion_reward_id == 0 {
                    first_completion_reward_id = lprc.FirstRewardId;
                }
            } else if lprc.Type == "Variable" {
                is_auto_or_var = true;
                for entry in &lprc.RewardConfig {
                    if let Some(obj) = entry.as_object() {
                        let matched = obj.get("Var1").and_then(Value::as_object).is_some_and(|v1| {
                            let vname = json_str(v1.get("Name")).unwrap_or("");
                            let cmp_op = json_str(obj.get("Compare")).unwrap_or("Eq");
                            let expected = obj.get("Var2").and_then(|v2| v2.get("Value"));
                            !vname.is_empty()
                                && eval_lp_actor_var_entry(
                                    ctx,
                                    level_play_id,
                                    vname,
                                    cmp_op,
                                    expected,
                                    false,
                                )
                        });
                        if matched
                            && let Some(rid) = json_int(obj.get("RewardId"))
                            && rid > 0
                            && !completion_reward_ids.contains(&rid)
                        {
                            completion_reward_ids.push(rid);
                            break;
                        }
                    }
                }
                if lprc.FirstRewardId > 0 && first_completion_reward_id == 0 {
                    first_completion_reward_id = lprc.FirstRewardId;
                }
            }
        }
    }

    if should_grant_completion_rewards
        && (!completion_reward_ids.is_empty()
            || (is_auto_or_var && first_completion_reward_id > 0))
    {
        for &rid in &completion_reward_ids {
            let drop_id = reward::resolve_exchange_reward_drop_id(ctx.assets, rid, world_level)
                .unwrap_or(rid);
            if drop_id > 0 {
                let _ = reward::grant_drop_package(&mut ctx.as_reward_ctx(), drop_id, 6003)?;
            }
        }
        if first_completion_reward_id > 0
            && is_auto_or_var
            && ctx
                .progress_comp
                .as_deref_mut()
                .is_none_or(|pc| pc.info.mark_claim(&format!("lp:first_reward:{level_play_id}")))
        {
            let drop_id = reward::resolve_exchange_reward_drop_id(
                ctx.assets,
                first_completion_reward_id,
                world_level,
            )
            .unwrap_or(first_completion_reward_id);
            if drop_id > 0 {
                let _ = reward::grant_drop_package(&mut ctx.as_reward_ctx(), drop_id, 6003)?;
            }
        }
        if let Some(pc) = ctx.progress_comp.as_deref_mut() {
            pc.info
                .set_key_int(&format!("lp_reward_claimed:{level_play_id}"), 1);
            pc.info.mark_claim(&format!("lp_reward_claimed:{level_play_id}"));
        }
    }

    let mut update_due_ms = 0i64;
    if let Some(pc) = ctx.progress_comp.as_deref_mut() {
        pc.info.set_key_int(&format!("lp_state:{level_play_id}"), 3);
        if let Some(lp) = lp_opt.as_ref()
            && lp.Data.Type != "Quest"
            && let Some(rc_val) = lp.Data.LevelPlayRefreshConfig.as_ref()
            && let Some(due_ms) = compute_lp_refresh_due_ms(rc_val, now_millis())
        {
            update_due_ms = due_ms;
            pc.info.set_key_int(&format!("lp_refresh_due:{level_play_id}"), due_ms);
        } else {
            update_due_ms = pc.info.get_key_int(&format!("lp_refresh_due:{level_play_id}"));
        }
        ctx.save_progress_dirty()?;
    }

    if first_clear_now {
        ctx.sink.push(
            LevelPlayFirstNotify::MSG_ID,
            &LevelPlayFirstNotify { Id: level_play_id },
        );
    }

    ctx.sink.push(
        LevelPlayStateNotify::MSG_ID,
        &LevelPlayStateNotify {
            State: 3,
            CompleteNumber: 1,
            Id: level_play_id,
        },
    );

    if let Some(lp) = lp_opt.as_ref()
        && let Some(rc) = &lp.Data.LevelPlayRewardConfig
        && rc.RewardEntityId > 0
    {
        ensure_entity_spawned(ctx, rc.RewardEntityId);
    }

    let has_first_passed = ctx
        .progress_comp
        .as_deref()
        .is_some_and(|pc| pc.info.has_claim(&format!("lp:first_pass:{level_play_id}")));
    let update_time_secs = if update_due_ms > 0 {
        (update_due_ms / 1000).max(0)
    } else {
        0
    };
    ctx.sink.push(
        LevelPlayInfoNotify::MSG_ID,
        &LevelPlayInfoNotify {
            LevelPlayInfo: vec![LevelPlayInfo {
                Id: level_play_id,
                IsFirst: has_first_passed,
                State: 3,
                UpdateTime: update_time_secs,
                GetRewardCount: 0,
            }],
        },
    );

    quest_actions::clear_operation_restriction_on_scene(ctx.scene, ctx.sink);

    if was_entered {
        ctx.scene.sent_lp_bt_trees.remove(&level_play_id);
        ctx.sink.push(
            LeaveLevelPlayNotify::MSG_ID,
            &LeaveLevelPlayNotify { Id: level_play_id },
        );
    }

    let inst_id = ctx.scene.instance_id;
    let is_open_world = is_open_world_instance(ctx.assets, inst_id);
    let mut qctx = ctx.as_quest_ctx();
    quest_engine::events::on_level_play_completed(&mut qctx, level_play_id)?;
    if !is_open_world {
        quest_engine::events::on_dungeon_event(&mut qctx, inst_id, true)?;
    }
    if ctx.scene.pending_transition_instance_id.is_none() {
        sync_passive_quest_level_plays_at_pos(ctx, current_player_pos(ctx))?;
    }
    Ok(())
}

fn is_open_world_instance(assets: &Assets, inst_id: i32) -> bool {
    if inst_id == 8 {
        return true;
    }
    assets
        .tables
        .instance_dungeon
        .get_data_by_id(&inst_id)
        .is_some_and(|d| d.InstType == 1 && d.InstSubType == 13)
}

fn remove_entity_from_scene_and_notify<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    net_id: i64,
) {
    let _ = ctx.scene.remove(ctx.fs, net_id);
    ctx.scene.push_entity_remove(
        ctx.sink,
        vec![EntityRemoveInfo {
            EntityId: net_id,
            Type: None,
        }],
        true,
    );
}

fn check_level_play_kill_progress<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    killed_cfg_id: i32,
    killed_net_id: i64,
) -> io::Result<()> {
    if killed_cfg_id <= 0 {
        return Ok(());
    }
    let mut candidate_indices: Vec<u32> = ctx
        .assets
        .indexes
        .level_play_indices_for_ref_entity(killed_cfg_id)
        .to_vec();
    for &entered_lp in &ctx.quest_comp.info.progress.entered_level_plays {
        if let Some(lp_idx) = ctx
            .assets
            .tables
            .level_play_data
            .items
            .iter()
            .position(|lp| lp.LevelPlayId == entered_lp)
            && !candidate_indices.contains(&(lp_idx as u32))
        {
            candidate_indices.push(lp_idx as u32);
        }
    }
    if candidate_indices.is_empty() {
        return Ok(());
    }

    let mut dirty_pc = false;
    let mut completed_ids = Vec::new();
    let mut step_ids = Vec::new();

    for lp_idx in candidate_indices {
        let lp = &ctx.assets.tables.level_play_data.items[lp_idx as usize];
        let lp_id = lp.LevelPlayId;
        if ctx.quest_comp.info.completed_level_plays.contains(&lp_id) {
            continue;
        }
        if !matches_scene_instance(ctx.assets, lp, ctx.scene.instance_id) {
            continue;
        }
        let is_entered = ctx
            .quest_comp
            .info
            .progress
            .entered_level_plays
            .contains(&lp_id);
        if !is_entered && !can_enter_level_play(ctx, lp, None) {
            continue;
        }
        let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id) else {
            continue;
        };

        let booted = is_lp_bt_booted(ctx.progress_comp.as_deref(), lp_id);
        let has_active_node = nodes
            .iter()
            .any(|n| is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, n.id));

        let mut all_targets_cleared = true;
        let mut has_matching_kill_node = false;
        let mut matched_kill_nodes = Vec::new();

        for node in nodes.iter() {
            if node.node_type != "ChildQuest" {
                continue;
            }
            if is_level_play_node_marked(ctx.progress_comp.as_deref(), lp_id, node.id) {
                continue;
            }
            if (booted || has_active_node)
                && !is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, node.id)
            {
                continue;
            }
            let Some(Value::Object(cond)) = node.data.get("Condition") else {
                continue;
            };
            let Some(ctype) = json_str(cond.get("Type")) else {
                continue;
            };
            if ctype != "Kill" && ctype != "MonsterCreator" {
                continue;
            }

            let resolved_targets =
                resolve_lp_kill_targets(ctx.assets, ctx.scene.instance_id, lp, cond);
            let in_exist = json_array_contains_int(cond.get("ExistTargets"), killed_cfg_id);
            let in_awake = json_array_contains_int(cond.get("TargetsToAwake"), killed_cfg_id);
            let in_mc =
                json_array_contains_int(cond.get("MonsterCreatorEntityIds"), killed_cfg_id);
            let in_resolved = resolved_targets.contains(&killed_cfg_id);
            if !in_exist && !in_awake && !in_mc && !in_resolved {
                continue;
            }
            has_matching_kill_node = true;

            if let Some(pc) = ctx.progress_comp.as_deref_mut()
                && pc
                    .info
                    .mark_claim(&lp_key("lp_kill", lp_id, killed_cfg_id))
            {
                dirty_pc = true;
            }
            ctx.scene.record_lp_killed_entity(lp_id, killed_cfg_id);

            let mut creators_to_wake = Vec::new();
            if let Some(Value::Array(arr)) = cond.get("MonsterCreatorEntityIds") {
                for v in arr {
                    if let Some(mc_id) = json_int(Some(v))
                        && mc_id > 0
                    {
                        creators_to_wake.push(mc_id);
                    }
                }
            }
            if creators_to_wake.is_empty() {
                for r in &lp.Data.Reference {
                    if let Some(rcfg) = parse_lp_ref_id(r)
                        && !creators_to_wake.contains(&rcfg)
                        && ctx
                            .assets
                            .has_spawn_monster_component(ctx.scene.instance_id, i64::from(rcfg))
                    {
                        creators_to_wake.push(rcfg);
                    }
                }
            }
            if !creators_to_wake.is_empty() {
                let mut next_wave_all = Vec::new();
                for mc_id in creators_to_wake {
                    let next_wave = quest_engine::ready_wave_targets_for_creator(
                        ctx.assets,
                        ctx.scene.instance_id,
                        mc_id,
                        |tid| {
                            ctx.progress_comp
                                .as_deref()
                                .is_some_and(|pc| pc.info.has_claim(&lp_key("lp_kill", lp_id, tid)))
                        },
                    );
                    for tid in next_wave {
                        if tid > 0 && !next_wave_all.contains(&tid) {
                            next_wave_all.push(tid);
                        }
                    }
                }
                if !next_wave_all.is_empty() {
                    let mut qctx = ctx.as_quest_ctx();
                    for &tid in &next_wave_all {
                        quest_actions::ensure_quest_entity_awakened(&mut qctx, tid);
                    }
                    let _ = quest_actions::send_quest_entity_visibility(
                        &mut qctx,
                        &next_wave_all,
                        true,
                    );
                }
            }

            let targets_done = if !resolved_targets.is_empty() {
                resolved_targets.iter().all(|&tid| {
                    let killed_rec = ctx
                        .progress_comp
                        .as_deref()
                        .is_some_and(|pc| pc.info.has_claim(&lp_key("lp_kill", lp_id, tid)));
                    killed_rec && !is_target_still_alive_in_scene(ctx.scene, tid, killed_net_id)
                })
            } else {
                // Dynamic target list (e.g. PrefabVar): only complete once no Reference monster remains alive.
                lp.Data.Reference.iter().all(|r| {
                    parse_lp_ref_id(r).is_none_or(|rcfg| {
                        !is_level_play_monster_entity(ctx.assets, ctx.scene.instance_id, rcfg)
                            || !is_target_still_alive_in_scene(ctx.scene, rcfg, killed_net_id)
                    })
                })
            };
            if targets_done {
                matched_kill_nodes.push(node.clone());
            } else {
                all_targets_cleared = false;
                if ctx.scene.sent_lp_bt_trees.contains(&lp_id)
                    && let Some(progress) = build_lp_kill_progress(ctx, lp, node)
                {
                    ctx.sink.push(
                        UpdateNodeProgressNotify::MSG_ID,
                        &UpdateNodeProgressNotify {
                            TreeOwnerId: lp_id,
                            TreeIncId: crate::helpers::quest_types::bt_tree_inc_id(BtType::BtTypeLevelPlay, lp_id),
                            NodeId: node.id,
                            Progress: Some(progress),
                        },
                    );
                }
            }
        }

        if has_matching_kill_node {
            for mnode in &matched_kill_nodes {
                complete_lp_child_quest(ctx, lp_id, mnode, true, &mut dirty_pc, None)?;
            }
            if !matched_kill_nodes.is_empty() {
                step_ids.push(lp_id);
            }
        }
    }

    if dirty_pc && ctx.progress_comp.is_some() {
        ctx.save_progress_dirty()?;
    }

    for lp_id in step_ids {
        if let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id) {
            step_level_play_tree(ctx, lp_id, &nodes, true, None)?;
        }
    }
    for lp_id in completed_ids {
        complete_level_play(ctx, lp_id)?;
    }
    Ok(())
}

fn record_world_respawn_cooldown<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    cfg_id: i32,
    duration_ms: i64,
) -> io::Result<()> {
    if cfg_id <= 0 || duration_ms <= 0 {
        return Ok(());
    }
    let now_ms = now_millis();
    ctx.scene
        .instance
        .set_respawn_cooldown(cfg_id, now_ms, now_ms + duration_ms);
    ctx.save_scene_instance_dirty()
}

fn resolve_valid_vision_capture_id(assets: &Assets, resolved: &ResolvedEntityConfig) -> i32 {
    if resolved
        .components
        .VisionCaptureComponent
        .as_ref()
        .is_some_and(|vc| vc.Disabled.unwrap_or(false))
    {
        return 0;
    }
    let has_calabash_entry =
        |id: i32| id > 0 && assets.tables.calabash_develop_reward.get_data_by_id(&id).is_some();

    if let Some(id) = resolved
        .components
        .VisionCaptureComponent
        .as_ref()
        .and_then(|vc| vc.VisionCaptureId)
        .filter(|&id| has_calabash_entry(id))
    {
        return id;
    }

    if let Some(tpl) = assets.find_template_config(&resolved.blueprint_type)
        && let Some(id) = tpl
            .ComponentsData
            .VisionCaptureComponent
            .as_ref()
            .filter(|vc| !vc.Disabled.unwrap_or(false))
            .and_then(|vc| vc.VisionCaptureId)
            .filter(|&id| has_calabash_entry(id))
    {
        return id;
    }

    0
}

pub fn spawn_vision_capture_phantom<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    killed_net_id: i64,
    killed_cfg_id: i32,
    blueprint_type: &str,
    vision_id: i32,
) {
    if vision_id <= 0 {
        return;
    }
    let Some(tpl) = ctx.assets.find_template_config(blueprint_type) else {
        return;
    };
    if tpl.Id <= 0 {
        return;
    }
    let tpl_id = tpl.Id;

    let mut pos = ctx
        .scene
        .instance
        .players
        .first()
        .map_or([0.0, 0.0, 0.0], |p| p.location);
    let mut rot = [0.0f32; 3];
    if let Some(s) = ctx.scene.entity(killed_net_id)
        && let Some(p) = s.position
    {
        pos = p.location;
        rot = p.rotation;
    } else if let Some(lcfg) = ctx
        .assets
        .find_level_entity(ctx.scene.instance_id, i64::from(killed_cfg_id))
    {
        if let Some(wpos) = entity_world_pos(&lcfg) {
            pos = wpos;
        }
        rot = entity_world_rot(&lcfg);
    }

    let normal_state_tag_id = gameplay_tags::id_from_name(
        &ctx.assets.tables.gameplay_tag_remap,
        "关卡.Common.状态.常态",
    )
    .unwrap_or(-1152559349);

    let mut storage = EntityComponentStorage::new(
        0,
        ConfigComponent {
            camp: 2,
            config_id: 14000056,
            config_type: ConfigType::Template,
            entity_type: EntityType::SceneItem,
            state: EntityState::Default,
        },
    );
    storage.actor_visible = true;
    storage.visible = true;
    storage.state_tag = Some(StateTagComponent {
        state_tag_id: normal_state_tag_id,
    });
    storage.tag = Some(TagComponent::default());
    storage.position = Some(PositionComponent {
        location: pos,
        rotation: rot,
    });
    storage.world_item.monster_capture = Some(MonsterCaptureComponent {
        template_id: tpl_id,
        entity_id: killed_cfg_id,
        monster_id: vision_id,
    });

    let entity = ctx.scene.spawn(storage);
    let _ = ctx.save_entity_dirty(entity);

    let player_id = ctx.scene.player_id;
    if let Some(s) = ctx.scene.entity(entity.net_id) {
        let proto_pb = s.to_proto_for_player(ctx.assets, now_millis(), player_id);
        ctx.scene.push_entity_add(ctx.sink, vec![proto_pb], false);
    }
}

pub fn on_entity_killed<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    target_net_id: i64,
    cfg_id_opt: Option<i32>,
) -> io::Result<()> {
    if !ctx.scene.rewarded_kills.insert(target_net_id) {
        return Ok(());
    }

    let mut cfg_id = cfg_id_opt.unwrap_or(0);
    if cfg_id <= 0
        && let Some(s) = ctx.scene.entity(target_net_id)
    {
        cfg_id = s.config.config_id;
    }

    if cfg_id > 0 {
        if let Some(resolved) =
            resolve_entity_config(ctx.assets, ctx.scene.instance_id, i64::from(cfg_id))
        {
            let reward_id = resolved
                .components
                .RewardComponent
                .as_ref()
                .filter(|rc| !rc.Disabled.unwrap_or(false))
                .and_then(|rc| rc.RewardId)
                .unwrap_or(0);
            let vision_id = resolve_valid_vision_capture_id(ctx.assets, &resolved);
            let is_monster = resolved.blueprint_type.contains("Monster");
            let is_boss = resolved.blueprint_type.contains("Boss")
                || resolved.blueprint_type.contains("Elite");

            if is_monster || reward_id > 0 || vision_id > 0 {
                let calabash_lvl = condition::current_calabash_level(
                    ctx.assets,
                    ctx.basic_comp,
                    ctx.echo_comp,
                );
                let _ = reward::grant_monster_drop_with_echo_option(
                    &mut ctx.as_reward_ctx(),
                    reward_id,
                    vision_id,
                    is_boss,
                    calabash_lvl,
                    false,
                )?;
                if vision_id > 0 {
                    spawn_vision_capture_phantom(
                        ctx,
                        target_net_id,
                        cfg_id,
                        &resolved.blueprint_type,
                        vision_id,
                    );
                }
            }
            let is_sleep_or_hidden = ctx
                .assets
                .find_level_entity(ctx.scene.instance_id, i64::from(cfg_id))
                .or_else(|| ctx.assets.find_level_entity_any_map(i64::from(cfg_id)))
                .is_some_and(|lcfg| lcfg.InSleep || lcfg.IsHidden);
            if is_sleep_or_hidden {
                let multi_map = quest_actions::is_multi_map_entity(ctx.assets, i64::from(cfg_id));
                if ctx.quest_comp.info.unmark_entity_shown_in_map(
                    ctx.scene.instance_id,
                    cfg_id,
                    multi_map,
                ) {
                    let _ = ctx.save_quest_dirty();
                }
            }
            let default_ms = if is_boss {
                BOSS_MONSTER_RESPAWN_MS
            } else {
                NORMAL_MONSTER_RESPAWN_MS
            };
            let now_ms = now_millis();
            let refresh_info = crate::helpers::world_controllers::resolve_entity_refresh_due_ms(
                ctx.assets,
                ctx.scene.instance_id,
                i64::from(cfg_id),
                now_ms,
                default_ms,
            );
            let maybe_due_ms = match refresh_info {
                Some((true, due)) => Some(due),
                Some((false, _)) => None,
                None if is_sleep_or_hidden => None,
                None => Some(now_ms.saturating_add(default_ms)),
            };
            if let Some(due_ms) = maybe_due_ms {
                record_world_respawn_cooldown(ctx, cfg_id, (due_ms - now_ms).max(1000))?;
            }
            check_level_play_kill_progress(ctx, cfg_id, target_net_id)?;
            let is_true_boss = resolved.blueprint_type.contains("Boss");
            if (is_monster || reward_id > 0 || vision_id > 0)
                && is_true_boss
                && !is_open_world_instance(ctx.assets, ctx.scene.instance_id)
            {
                let inst_id = ctx.scene.instance_id;
                let has_active_scene_lp = ctx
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
                                .is_some_and(|lp| matches_scene_instance(ctx.assets, &lp, inst_id))
                    });
                let has_other_alive_boss = ctx.scene.entities.iter().any(|e| {
                    e.net_id != target_net_id
                        && !ctx.scene.rewarded_kills.contains(&e.net_id)
                        && e.config.entity_type
                            == crate::component::entity::small::EntityType::Monster
                        && e.config.config_id > 0
                        && e.visible
                        && resolve_entity_config(ctx.assets, inst_id, i64::from(e.config.config_id))
                            .is_some_and(|rc| rc.blueprint_type.contains("Boss"))
                });
                if !has_active_scene_lp && !has_other_alive_boss {
                    let mut qctx = ctx.as_quest_ctx();
                    quest_engine::on_dungeon_event(&mut qctx, inst_id, true)?;
                }
            }
        } else {
            check_level_play_kill_progress(ctx, cfg_id, target_net_id)?;
        }
    }
    Ok(())
}

pub fn on_get_reward_treasure_box<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    net_id: i64,
) -> io::Result<()> {
    let Some(s) = ctx.scene.entity(net_id) else {
        return Ok(());
    };
    let cfg_id = s.config.config_id;
    if cfg_id > 0 && ctx.quest_comp.info.has_opened_chest(cfg_id) {
        return Ok(());
    }

    let mut chest_type_id = 1;
    let mut reward_id = 0;

    if let Some(resolved) =
        resolve_entity_config(ctx.assets, ctx.scene.instance_id, i64::from(cfg_id))
    {
        if let Some(tb) = &resolved.components.TreasureBoxComponent
            && let Some(tid) = tb.TypeId
        {
            chest_type_id = tid;
        }
        if let Some(rc) = &resolved.components.RewardComponent
            && let Some(rid) = rc.RewardId
        {
            reward_id = rid;
        }
    }

    let mut completed_lp_id = None;
    let mut first_reward_id = 0;
    let mut reward_complete_actions = Vec::new();
    if cfg_id > 0 {
        for &lp_idx in ctx
            .assets
            .indexes
            .level_play_indices_for_reward_entity(cfg_id)
        {
            let lp = &ctx.assets.tables.level_play_data.items[lp_idx as usize];
            if !matches_scene_instance(ctx.assets, lp, ctx.scene.instance_id) {
                continue;
            }
            if let Some(rc) = &lp.Data.LevelPlayRewardConfig {
                if reward_id == 0 && rc.RewardId > 0 {
                    reward_id = rc.RewardId;
                }
                if rc.FirstRewardId > 0 {
                    first_reward_id = rc.FirstRewardId;
                }
                if !rc.RewardCompleteActions.is_empty() {
                    reward_complete_actions = rc.RewardCompleteActions.clone();
                }
            }
            completed_lp_id = Some(lp.LevelPlayId);
            break;
        }
    }

    let is_first_lp_clear = completed_lp_id.is_some_and(|lp_id| {
        let key = format!("lp:first_reward:{lp_id}");
        ctx.progress_comp
            .as_deref_mut()
            .map_or_else(
                || !ctx.quest_comp.info.completed_level_plays.contains(&lp_id),
                |pc| pc.info.mark_claim(&key),
            )
    });

    let world_level = ctx.basic_comp.info.attributes.cur_world_level;
    let resolved_reward_drop = reward::resolve_exchange_reward_drop_id(ctx.assets, reward_id, world_level)
        .unwrap_or(reward_id);
    let _ = reward::grant_treasure_box_reward(
        &mut ctx.as_reward_ctx(),
        chest_type_id,
        resolved_reward_drop,
        crate::helpers::reward::CHEST_REWARD_REASON,
    )?;
    if is_first_lp_clear {
        if first_reward_id > 0 {
            let resolved_first_drop =
                reward::resolve_exchange_reward_drop_id(ctx.assets, first_reward_id, world_level)
                    .unwrap_or(first_reward_id);
            let _ = reward::grant_treasure_box_reward(
                &mut ctx.as_reward_ctx(),
                chest_type_id,
                resolved_first_drop,
                crate::helpers::reward::CHEST_REWARD_REASON,
            )?;
        }
        if ctx.progress_comp.is_some() {
            ctx.save_progress_dirty()?;
        }
    }
    if let Some(lp_id) = completed_lp_id {
        if let Some(pc) = ctx.progress_comp.as_deref_mut() {
            pc.info.set_key_int(&format!("lp_reward_claimed:{lp_id}"), 1);
            pc.info.mark_claim(&format!("lp_reward_claimed:{lp_id}"));
            if let Some(lp) = ctx.assets.tables.level_play_data.get_data_by_id(&lp_id)
                && let Some(rc_val) = lp.Data.LevelPlayRefreshConfig.as_ref()
                && let Some(due_ms) = compute_lp_awarded_refresh_due_ms(rc_val, now_millis())
            {
                pc.info.set_key_int(&format!("lp_refresh_due:{lp_id}"), due_ms);
            }
            let _ = ctx.save_progress_dirty();
        }
    }

    if cfg_id > 0 {
        let map_id = ctx.scene.instance_id;
        let cfg64 = i64::from(cfg_id);
        let newly_opened = ctx.quest_comp.info.mark_chest_opened(cfg_id);
        ctx.quest_comp.info.set_entity_state_in_map(
            map_id,
            cfg64,
            "关卡.Common.状态.激活",
            quest_actions::is_multi_map_entity(ctx.assets, cfg64),
        );
        ctx.save_quest_dirty()?;
        if newly_opened && let Some(pc) = ctx.progress_comp.as_deref_mut() {
            pc.info.add_key_int("explore:chest_cnt", 1);
            pc.info.add_key_int("explore:treasure_opened", 1);
            let _ = ctx.save_progress_dirty();
        }
    }

    if let Some(upd) = ctx.scene.update_entity_state_tag(
        &ctx.assets.tables.gameplay_tag_remap,
        net_id,
        "关卡.Common.状态.激活",
    ) {
        quest_actions::emit_entity_state_tag_update_checked(
            ctx.scene,
            Some(ctx.assets),
            ctx.sink,
            net_id,
            upd,
        );
    }

    if let Some(lp_id) = completed_lp_id {
        if !reward_complete_actions.is_empty() {
            run_lp_lifecycle_actions(
                ctx,
                lp_id,
                GameCtxType::LevelPlayRewardAction,
                GameCtxPbCtxInfoOneof::LevelPlayRewardAction(LevelPlayRewardActionCtxPb {
                    LevelPlayId: lp_id,
                }),
                &reward_complete_actions,
            );
        }
        complete_level_play(ctx, lp_id)?;
    }
    Ok(())
}

pub fn on_entity_interact_fallback<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    net_id: i64,
) -> io::Result<bool> {
    let Some(s) = ctx.scene.entity(net_id) else {
        return Ok(false);
    };
    let cfg_id = s.config.config_id;
    if cfg_id <= 0 {
        return Ok(false);
    }

    let Some(resolved) =
        resolve_entity_config(ctx.assets, ctx.scene.instance_id, i64::from(cfg_id))
    else {
        return Ok(false);
    };

    if resolved.components.TreasureBoxComponent.is_some()
        || resolved.blueprint_type.contains("TreasureBox")
    {
        on_get_reward_treasure_box(ctx, net_id)?;
        return Ok(true);
    }

    let is_collectible = resolved.components.RewardComponent.is_some()
        && (resolved.blueprint_type.contains("Collect")
            || resolved.blueprint_type.contains("Pick")
            || resolved.components.CollectComponent.is_some());

    if is_collectible {
        let now_ms = now_millis();
        if !ctx.quest_comp.info.has_opened_chest(cfg_id)
            && !ctx.scene.instance.is_on_respawn_cooldown(cfg_id, now_ms)
        {
            let reward_id = resolved
                .components
                .RewardComponent
                .as_ref()
                .filter(|rc| !rc.Disabled.unwrap_or(false))
                .and_then(|rc| rc.RewardId)
                .unwrap_or(0);
            if reward_id > 0 {
                let res = reward::grant_drop_package(&mut ctx.as_reward_ctx(), reward_id, 1)?;
                if res.granted_count == 0 {
                    let items = [RewardItem {
                        item_id: 2,
                        count: 200,
                    }];
                    let _ = reward::grant_items(&mut ctx.as_reward_ctx(), 0, false, &items, 1)?;
                }
            }
            let due_ms = crate::helpers::world_controllers::resolve_entity_refresh_due_ms(
                ctx.assets,
                ctx.scene.instance_id,
                i64::from(cfg_id),
                now_ms,
                COLLECTIBLE_RESPAWN_MS,
            )
            .map_or(now_ms + COLLECTIBLE_RESPAWN_MS, |(_, due)| due);
            record_world_respawn_cooldown(ctx, cfg_id, (due_ms - now_ms).max(1000))?;
        }
        remove_entity_from_scene_and_notify(ctx, net_id);
        return Ok(true);
    }

    let ref_indices: Vec<u32> = ctx
        .assets
        .indexes
        .level_play_indices_for_ref_entity(cfg_id)
        .to_vec();
    for lp_idx in ref_indices {
        let lp = &ctx.assets.tables.level_play_data.items[lp_idx as usize];
        if !can_enter_level_play(ctx, lp, None) {
            continue;
        }
        let lp_id = lp.LevelPlayId;
        let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id) else {
            continue;
        };
        let has_tree_active = nodes
            .iter()
            .any(|n| is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, n.id));
        let mut matched_node: Option<NodeEntry> = None;
        for node in nodes.iter() {
            if node.node_type != "ChildQuest" {
                continue;
            }
            if has_tree_active && !is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, node.id) {
                continue;
            }
            let Some(Value::Object(cond)) = node.data.get("Condition") else {
                continue;
            };
            if json_str(cond.get("Type")) != Some("DoInteract") {
                continue;
            }
            if json_int(cond.get("EntityId")).unwrap_or(0) == cfg_id {
                matched_node = Some(node.clone());
                break;
            }
            if let Some(Value::Array(opts)) = cond.get("AddOptions") {
                for opt_v in opts {
                    if let Value::Object(obj) = opt_v
                        && json_int(obj.get("EntityId")).unwrap_or(0) == cfg_id
                    {
                        matched_node = Some(node.clone());
                        break;
                    }
                }
                if matched_node.is_some() {
                    break;
                }
            }
        }
        if let Some(mnode) = matched_node {
            let target_eid = if net_id != 0 && ctx.scene.entity(net_id).is_some() {
                net_id
            } else {
                i64::from(cfg_id)
            };
            return on_dynamic_interact(ctx, lp_id, mnode.id, target_eid);
        }
    }

    Ok(false)
}

pub fn on_animal_drop<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    net_id: i64,
) -> io::Result<()> {
    let Some(s) = ctx.scene.entity(net_id) else {
        return Ok(());
    };
    let cfg_id = s.config.config_id;
    let reward_id = resolve_entity_config(ctx.assets, ctx.scene.instance_id, i64::from(cfg_id))
        .and_then(|r| r.components.RewardComponent)
        .and_then(|rc| rc.RewardId)
        .unwrap_or(0);

    let res = if reward_id > 0 {
        reward::grant_drop_package(&mut ctx.as_reward_ctx(), reward_id, 1)?
    } else {
        Default::default()
    };
    if res.granted_count == 0 {
        let items = [
            RewardItem {
                item_id: 42300010,
                count: 1,
            },
            RewardItem {
                item_id: 2,
                count: 100,
            },
        ];
        let _ = reward::grant_items(&mut ctx.as_reward_ctx(), 0, false, &items, 1)?;
    }
    record_world_respawn_cooldown(ctx, cfg_id, ANIMAL_RESPAWN_MS)?;
    remove_entity_from_scene_and_notify(ctx, net_id);
    Ok(())
}

pub fn on_animal_destroy<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    net_id: i64,
) -> io::Result<()> {
    let Some(s) = ctx.scene.entity(net_id) else {
        return Ok(());
    };
    let cfg_id = s.config.config_id;
    record_world_respawn_cooldown(ctx, cfg_id, ANIMAL_RESPAWN_MS)?;
    remove_entity_from_scene_and_notify(ctx, net_id);
    Ok(())
}

pub fn ensure_active_timers_scheduled<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
) -> io::Result<()> {
    let now_ms = now_millis();
    for &lp_id in &ctx.quest_comp.info.progress.entered_level_plays {
        if ctx.quest_comp.info.completed_level_plays.contains(&lp_id) {
            continue;
        }
        let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id) else {
            continue;
        };
        for node in nodes.iter() {
            if !is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, node.id) {
                continue;
            }
            if ctx.scene.lp_timers.contains(lp_id, node.id) {
                continue;
            }
            if let Some(cond) = quest_engine::get_child_condition_pub(&node.data)
                && let Some(delay_ms) = quest_engine::parse_timer_delay_ms_pub(cond)
                && delay_ms > 0
            {
                let due_ms = now_ms + delay_ms;
                ctx.scene.lp_timers.upsert(QuestTimerEntry {
                    quest_id: lp_id,
                    node_id: node.id,
                    due_ms,
                });
                ctx.scene.upsert_bt_timer(
                    lp_id,
                    crate::helpers::quest_types::bt_tree_inc_id(BtType::BtTypeLevelPlay, lp_id),
                    node.id,
                    quest_engine::triggers::child_quest_timer_type(cond),
                    due_ms,
                );
            }
        }
    }
    Ok(())
}

pub fn on_timer_due<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    node_id: i32,
) -> io::Result<bool> {
    if ctx.quest_comp.info.completed_level_plays.contains(&lp_id)
        || !ctx
            .quest_comp
            .info
            .progress
            .entered_level_plays
            .contains(&lp_id)
    {
        return Ok(false);
    }
    if !is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, node_id) {
        return Ok(false);
    }
    let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id) else {
        return Ok(false);
    };
    let Some(node) = find_lp_node_by_id(&nodes, node_id).cloned() else {
        return Ok(false);
    };
    let mut dirty_pc = false;
    ctx.scene.lp_rollback_history.remove(&lp_id);
    complete_lp_child_quest(ctx, lp_id, &node, true, &mut dirty_pc, None)?;
    if dirty_pc && ctx.progress_comp.is_some() {
        ctx.save_progress_dirty()?;
    }
    let player_pos = current_player_pos(ctx);
    step_level_play_tree(ctx, lp_id, &nodes, true, player_pos)?;
    Ok(true)
}

fn prepare_lp_fail_node_trigger<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    node_id: i32,
) -> bool {
    if lp_id <= 0
        || node_id <= 0
        || ctx.quest_comp.info.completed_level_plays.contains(&lp_id)
        || !ctx
            .quest_comp
            .info
            .progress
            .entered_level_plays
            .contains(&lp_id)
    {
        return false;
    }
    let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id) else {
        return false;
    };
    if let Some(node) = find_lp_node_by_id(&nodes, node_id) {
        if !is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, node.id)
            && !is_lp_subtree_active(ctx.progress_comp.as_deref(), lp_id, &nodes, node.parent_id)
        {
            return false;
        }
        if let Some(fa) = node.data.get("FinishActions") {
            run_level_play_actions(ctx, lp_id, node.id, Some(fa), None);
        }
    }
    true
}

pub fn on_fail_node_triggered<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    node_id: i32,
    reason: FailReason,
) -> io::Result<bool> {
    if !prepare_lp_fail_node_trigger(ctx, lp_id, node_id) {
        return Ok(false);
    }
    on_bt_rollback(ctx, lp_id, node_id, reason)?;
    Ok(true)
}

pub fn on_transfer_fail_disable<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    node_id: i32,
) -> io::Result<bool> {
    if !prepare_lp_fail_node_trigger(ctx, lp_id, node_id) {
        return Ok(false);
    }
    on_level_play_enabled(ctx, lp_id, false)?;
    Ok(true)
}

pub fn on_fail_timer_due<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    node_id: i32,
) -> io::Result<bool> {
    let (real_node_id, kind) = quest_engine::tree::decode_fail_timer_key(node_id);
    let reason = match kind {
        quest_engine::tree::FailTimerKind::RangeLimiting
        | quest_engine::tree::FailTimerKind::EntityDistance => FailReason::OutRangeFail,
        _ => FailReason::TimeoutFail,
    };
    on_fail_node_triggered(ctx, lp_id, real_node_id, reason)
}

fn collect_lp_kill_wave_awake_ids(
    assets: &Assets,
    map_id: i32,
    progress_comp: Option<&PlayerProgressComponent>,
    lp_id: i32,
    cond: &Map<String, Value>,
) -> Vec<i32> {
    let array_has_positive_int = |key: &str| {
        cond.get(key)
            .and_then(Value::as_array)
            .is_some_and(|arr| arr.iter().any(|v| json_int(Some(v)).is_some_and(|id| id > 0)))
    };
    let has_explicit_targets = json_int(cond.get("EntityId")).is_some_and(|v| v > 0)
        || array_has_positive_int("TargetsToAwake")
        || array_has_positive_int("ExistTargets")
        || array_has_positive_int("MonsterCreatorEntityIds");

    let mut extra_creators = Vec::new();
    if !has_explicit_targets
        && let Some(lp_data) = assets.tables.level_play_data.get_data_by_id(&lp_id)
    {
        for r in &lp_data.Data.Reference {
            if let Some(rid) = parse_lp_ref_id(r)
                && rid > 0
                && assets.has_spawn_monster_component(map_id, i64::from(rid))
                && !extra_creators.contains(&rid)
            {
                extra_creators.push(rid);
            }
        }
    }
    quest_engine::collect_ready_kill_or_wave_targets(assets, map_id, cond, &extra_creators, |tid| {
        progress_comp.is_some_and(|pc| pc.info.has_claim(&lp_key("lp_kill", lp_id, tid)))
    })
}

fn collect_lp_node_awake_wave_targets<S: PushSink + ?Sized>(
    ctx: &LevelPlayContext<'_, S>,
    lp_id: i32,
    cond: &Map<String, Value>,
) -> Vec<i32> {
    collect_lp_kill_wave_awake_ids(
        ctx.assets,
        ctx.scene.instance_id,
        ctx.progress_comp.as_deref(),
        lp_id,
        cond,
    )
}

pub fn collect_active_target_entity_ids(
    assets: &Assets,
    quest_comp: &PlayerQuestComponent,
    progress_comp: Option<&PlayerProgressComponent>,
    out: &mut HashSet<i32>,
) {
    for &lp_id in &quest_comp.info.progress.entered_level_plays {
        if quest_comp.info.completed_level_plays.contains(&lp_id) {
            continue;
        }
        let Ok(nodes) = assets.level_play_nodes.get_owner_nodes(lp_id) else {
            continue;
        };
        let map_id = assets
            .tables
            .level_play_data
            .get_data_by_id(&lp_id)
            .map_or(8, |lp| if lp.Data.LevelId > 0 { lp.Data.LevelId } else { 8 });
        for node in nodes.iter() {
            if !is_lp_node_active(progress_comp, lp_id, node.id) {
                continue;
            }
            let cond = quest_engine::get_child_condition_pub(&node.data);
            let is_kill_node = cond
                .and_then(|c| json_str(c.get("Type")))
                .is_some_and(|t| matches!(t, "Kill" | "KillMonster" | "MonsterCreator"));
            for eid in quest_engine::extract_node_target_entity_ids(node) {
                if is_kill_node
                    && progress_comp
                        .is_some_and(|pc| pc.info.has_claim(&lp_key("lp_kill", lp_id, eid)))
                {
                    continue;
                }
                out.insert(eid);
            }
            if is_kill_node && let Some(cond_map) = cond {
                for tid in collect_lp_kill_wave_awake_ids(assets, map_id, progress_comp, lp_id, cond_map) {
                    out.insert(tid);
                }
            }
        }
    }
}

fn parse_ref_entity_id(raw: &str) -> Option<i32> {
    parse_lp_ref_id(raw)
}

fn dungeon_level_play_matches_instance(
    assets: &Assets,
    lp: &LevelPlayData,
    inst_id: i32,
    map_id: i32,
) -> bool {
    if lp.Data.Type != "Dungeon" || (lp.Data.Id <= 0 && lp.LevelPlayId <= 0) {
        return false;
    }
    if !recall_lp_matches_scene(assets, lp, inst_id) {
        return false;
    }
    if lp.Data.InstanceId == inst_id {
        return true;
    }
    if lp.Data.InstanceId != 0 || lp.Data.LevelId != map_id {
        return false;
    }
    let has_matching_pack = lp.Data.Reference.iter().any(|r| {
        parse_ref_entity_id(r)
            .and_then(|eid| assets.find_level_entity(map_id, i64::from(eid)))
            .and_then(|cfg| cfg.ComponentsData.BaseInfoComponent.as_ref().and_then(|bi| bi.PackId))
            == Some(inst_id)
    });
    if has_matching_pack {
        return true;
    }
    let is_matched_recall = is_recall_level_play(assets, lp) && is_recall_instance(assets, inst_id);
    (inst_id == map_id || is_matched_recall)
        && assets
            .tables
            .instance_dungeon
            .get_data_by_id(&inst_id)
            .is_some_and(|d| is_matched_recall || d.InstSubType == 2)
        && !lp.Data.Reference.iter().any(|r| {
            parse_ref_entity_id(r)
                .and_then(|eid| assets.find_level_entity(map_id, i64::from(eid)))
                .and_then(|cfg| {
                    cfg.ComponentsData
                        .BaseInfoComponent
                        .as_ref()
                        .and_then(|bi| bi.PackId)
                })
                .is_some_and(|pid| pid > 0 && pid != inst_id)
        })
}

fn try_enter_non_spawnable_lp_at_pos<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp: &LevelPlayData,
    player_pos: [f32; 3],
    pre_4_0: bool,
    dirty_entered: &mut bool,
) -> io::Result<bool> {
    let lp_id = lp.LevelPlayId;
    if lp_id <= 0
        || ctx.quest_comp.info.completed_level_plays.contains(&lp_id)
        || ctx
            .quest_comp
            .info
            .progress
            .entered_level_plays
            .contains(&lp_id)
    {
        return Ok(false);
    }
    if pre_4_0 && crate::helpers::client_compat::is_v4_only_level_play(lp_id) {
        return Ok(false);
    }
    if !matches_scene_instance(ctx.assets, lp, ctx.scene.instance_id) {
        return Ok(false);
    }
    let resolved_map = ctx.assets.resolve_map_config_id(ctx.scene.instance_id);
    let pos_key = sonoro_gamesv_data::asset_indexes::MapEntityKey {
        map_id: resolved_map,
        entity_id: i64::from(lp.Data.LevelPlayEntityId),
    };
    let anchor = if let Some(&cached_pos) = ctx
        .assets
        .indexes
        .non_spawnable_enter_entity_pos
        .get(&pos_key)
    {
        cached_pos
    } else if ctx.assets.tables.assets_db().is_some() {
        return Ok(false);
    } else {
        let Some(lcfg) = ctx
            .assets
            .find_level_entity(ctx.scene.instance_id, i64::from(lp.Data.LevelPlayEntityId))
        else {
            return Ok(false);
        };
        let Some(wpos) = entity_world_pos(&lcfg) else {
            return Ok(false);
        };
        wpos
    };
    let enter_r = lp.Data.EnterRadius as f32;
    if !is_pos_within_lp_bounds(anchor, player_pos, enter_r, lp.Data.LevelPlayZaxis.as_ref()) {
        return Ok(false);
    }
    if !can_enter_level_play(ctx, lp, Some(player_pos)) {
        return Ok(false);
    }
    enter_and_start_level_play(ctx, lp, Some(player_pos), dirty_entered)?;
    Ok(true)
}

fn sync_passive_quest_level_plays_at_pos<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    player_pos_opt: Option<[f32; 3]>,
) -> io::Result<()> {
    let Some(_guard) = PassiveQuestLpSyncGuard::try_enter() else {
        return Ok(());
    };
    let Some(player_pos) = player_pos_opt.or_else(|| current_player_pos(ctx)) else {
        return Ok(());
    };
    let assets = ctx.assets;
    let pre_4_0 = crate::helpers::client_compat::is_player_pre_4_0(ctx.basic_comp.player_id);
    for _ in 0..8 {
        let mut entered_any = false;
        let mut dirty_entered = false;
        let completed_set: HashSet<i32> = ctx
            .quest_comp
            .info
            .completed_level_plays
            .iter()
            .copied()
            .collect();
        let entered_set: HashSet<i32> = ctx
            .quest_comp
            .info
            .progress
            .entered_level_plays
            .iter()
            .copied()
            .collect();
        for &lp_idx in &assets.indexes.non_spawnable_enter_lps {
            let lp = &assets.tables.level_play_data.items[lp_idx as usize];
            if completed_set.contains(&lp.LevelPlayId)
                || entered_set.contains(&lp.LevelPlayId)
                || !sonoro_gamesv_data::asset_indexes::is_condition_gated_passive_quest_lp(lp)
                || !matches_scene_instance(assets, lp, ctx.scene.instance_id)
            {
                continue;
            }
            if try_enter_non_spawnable_lp_at_pos(
                ctx,
                lp,
                player_pos,
                pre_4_0,
                &mut dirty_entered,
            )? {
                entered_any = true;
            }
        }
        if dirty_entered {
            ctx.save_quest_dirty()?;
        }
        if !entered_any {
            break;
        }
    }
    Ok(())
}

fn collect_active_quest_checked_level_play_ids(
    assets: &Assets,
    quest_comp: &PlayerQuestComponent,
    out: &mut Vec<i32>,
) {
    for aq in &quest_comp.info.active_quests {
        if aq.active_nodes.is_empty() {
            continue;
        }
        let Ok(qnodes) = assets.quest_nodes.get_owner_nodes(aq.quest_id) else {
            continue;
        };
        for &nid in &aq.active_nodes {
            let Some(qnode) = find_lp_node_by_id(&qnodes, nid) else {
                continue;
            };
            if qnode.node_type != "ChildQuest" {
                continue;
            }
            let Some(cond) = quest_engine::get_child_condition_pub(&qnode.data) else {
                continue;
            };
            if json_str(cond.get("Type")) != Some("CheckLevelPlay") {
                continue;
            }
            append_condition_level_play_ids(out, cond);
        }
    }
}

fn sync_active_quest_checked_level_plays_at_pos<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    player_pos_opt: Option<[f32; 3]>,
) -> io::Result<()> {
    let mut candidate_lps = Vec::new();
    collect_active_quest_checked_level_play_ids(ctx.assets, ctx.quest_comp, &mut candidate_lps);
    if candidate_lps.is_empty() {
        return Ok(());
    }
    let pre_4_0 = crate::helpers::client_compat::is_player_pre_4_0(ctx.basic_comp.player_id);
    let mut dirty_entered = false;
    for lp_id in candidate_lps {
        if pre_4_0 && crate::helpers::client_compat::is_v4_only_level_play(lp_id) {
            continue;
        }
        if ctx.quest_comp.info.completed_level_plays.contains(&lp_id)
            || ctx
                .quest_comp
                .info
                .progress
                .entered_level_plays
                .contains(&lp_id)
        {
            continue;
        }
        let Some(lp) = ctx
            .assets
            .tables
            .level_play_data
            .get_data_by_id(&lp_id)
            .map(|c| c.into_owned())
        else {
            continue;
        };
        if !can_enter_level_play(ctx, &lp, player_pos_opt) {
            continue;
        }
        if lp.Data.EnterRadius > 0
            && let Some(player_pos) = player_pos_opt
            && let Some(anchor) = resolve_level_play_anchor_pos(ctx, &lp)
        {
            let enter_r = lp.Data.EnterRadius as f32;
            if !is_pos_within_lp_bounds(anchor, player_pos, enter_r, lp.Data.LevelPlayZaxis.as_ref()) {
                continue;
            }
        }
        enter_and_start_level_play(ctx, &lp, player_pos_opt, &mut dirty_entered)?;
    }
    if dirty_entered {
        ctx.save_quest_dirty()?;
    }
    Ok(())
}

pub fn sync_dungeon_level_plays<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
) -> io::Result<()> {
    let inst_id = ctx.scene.instance_id;
    if inst_id <= 0 || inst_id == 8 {
        return Ok(());
    }
    let map_id = ctx.assets.resolve_map_config_id(inst_id);
    let candidates: Vec<LevelPlayData> = ctx
        .assets
        .tables
        .level_play_data
        .items
        .iter()
        .filter(|lp| {
            let lp_id = lp.LevelPlayId;
            lp_id > 0
                && lp.Data.LevelPlayEntityId == 0
                && !ctx.quest_comp.info.completed_level_plays.contains(&lp_id)
                && !ctx
                    .quest_comp
                    .info
                    .progress
                    .entered_level_plays
                    .contains(&lp_id)
                && dungeon_level_play_matches_instance(ctx.assets, lp, inst_id, map_id)
        })
        .cloned()
        .collect();
    let player_pos = current_player_pos(ctx);
    let mut dirty_entered = false;
    for lp in candidates {
        enter_and_start_level_play(ctx, &lp, player_pos, &mut dirty_entered)?;
    }
    if dirty_entered {
        ctx.save_quest_dirty()?;
    }
    Ok(())
}

pub fn leave_off_map_level_plays<S: PushSink + ?Sized>(
    assets: &Assets,
    fs: &FileSystem,
    sink: &mut S,
    mut scene_opt: Option<&mut Scene>,
    quest_comp: &mut PlayerQuestComponent,
    dirty_saves: Option<&mut crate::schedulers::DirtySaveQueue>,
    target_instance_id: i32,
) -> io::Result<()> {
    let entered_snap = quest_comp.info.progress.entered_level_plays.clone();
    let mut dirty = false;
    for lp_id in entered_snap {
        let should_leave = quest_comp.info.completed_level_plays.contains(&lp_id)
            || !assets
                .tables
                .level_play_data
                .get_data_by_id(&lp_id)
                .is_some_and(|lp| matches_scene_instance(assets, &lp, target_instance_id));
        if !should_leave {
            continue;
        }
        if let Some(scene) = scene_opt.as_deref_mut() {
            let removed = clear_lp_scene_runtime_state(scene, lp_id);
            push_removed_dynamic_interacts(sink, removed);
            quest_actions::clear_operation_restriction_on_scene(scene, sink);
        }
        sink.push(LeaveLevelPlayNotify::MSG_ID, &LeaveLevelPlayNotify { Id: lp_id });
        if remove_int_value(&mut quest_comp.info.progress.entered_level_plays, lp_id) {
            dirty = true;
        }
    }
    if dirty {
        if let Some(ds) = dirty_saves {
            ds.mark_quest_dirty();
        } else {
            quest_comp.save(fs)?;
        }
    }
    Ok(())
}

#[derive(Default)]
struct LpEntityLifecycle {
    has_any_awake: bool,
    any_active_awake: bool,
    max_reached_awake_seq: Option<usize>,
    max_done_destroy_seq: Option<usize>,
}

fn collect_lp_action_awake_destroy(
    val: &Value,
    awake_out: &mut Vec<i32>,
    destroy_out: &mut Vec<i32>,
) {
    match val {
        Value::Object(obj) => {
            if let Some(name) = obj.get("Name").and_then(Value::as_str)
                && let Some(params) = obj.get("Params").and_then(Value::as_object)
            {
                let target_out = match name {
                    "AwakeEntity" => Some(&mut *awake_out),
                    "DestroyEntity" => Some(&mut *destroy_out),
                    _ => None,
                };
                if let Some(out) = target_out {
                    if let Some(eid) = json_int(params.get("EntityId"))
                        && eid > 0
                        && !out.contains(&eid)
                    {
                        out.push(eid);
                    }
                    if let Some(Value::Array(arr)) = params.get("EntityIds") {
                        for item in arr {
                            if let Some(eid) = json_int(Some(item))
                                && eid > 0
                                && !out.contains(&eid)
                            {
                                out.push(eid);
                            }
                        }
                    }
                }
            }
            for child in obj.values() {
                collect_lp_action_awake_destroy(child, awake_out, destroy_out);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_lp_action_awake_destroy(item, awake_out, destroy_out);
            }
        }
        _ => {}
    }
}

fn collect_lp_flow_refs(val: &Value, out: &mut Vec<(String, i32, i32)>) {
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
                collect_lp_flow_refs(child, out);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_lp_flow_refs(item, out);
            }
        }
        _ => {}
    }
}

/// Cleans persisted `shown_entities` / `scoped_shown_entities` polluted by stale/future `InSleep`
/// entities (or non-entity flow/quest ref suffixes) inside entered, uncompleted LevelPlays.
pub fn sanitize_leaked_lp_shown_entities(
    assets: &Assets,
    quest_comp: &mut PlayerQuestComponent,
    progress_comp: Option<&PlayerProgressComponent>,
    scene_instance_filter: Option<i32>,
) -> Vec<i32> {
    let mut removed = Vec::new();
    let entered_snap = quest_comp.info.progress.entered_level_plays.clone();

    let mut active_targets = HashSet::new();
    collect_active_target_entity_ids(assets, quest_comp, progress_comp, &mut active_targets);
    let mut checked_quest_maps = HashSet::new();
    let mut refresh_group_parents_by_map: HashMap<i32, HashMap<i32, Vec<std::sync::Arc<LevelEntityConfig>>>> =
        HashMap::new();
    if let Some(inst) = scene_instance_filter {
        checked_quest_maps.insert(inst);
        quest_engine::collect_active_quest_targets_in_map(
            assets,
            quest_comp,
            inst,
            &mut active_targets,
        );
        let resolved = assets.resolve_map_config_id(inst);
        if checked_quest_maps.insert(resolved) {
            quest_engine::collect_active_quest_targets_in_map(
                assets,
                quest_comp,
                resolved,
                &mut active_targets,
            );
        }
    }

    for lp_id in entered_snap {
        if quest_comp.info.completed_level_plays.contains(&lp_id) {
            continue;
        }
        let Some(lp) = assets.tables.level_play_data.get_data_by_id(&lp_id) else {
            continue;
        };
        let lp_map_id = if let Some(inst) = scene_instance_filter {
            if !matches_scene_instance(assets, &lp, inst) {
                continue;
            }
            inst
        } else if lp.Data.InstanceId > 0 {
            lp.Data.InstanceId
        } else if lp.Data.LevelId > 0 {
            lp.Data.LevelId
        } else {
            8
        };
        if checked_quest_maps.insert(lp_map_id) {
            quest_engine::collect_active_quest_targets_in_map(
                assets,
                quest_comp,
                lp_map_id,
                &mut active_targets,
            );
        }

        let mut lp_entity_ids = Vec::new();
        for r in lp.Data.Reference.iter().chain(lp.Data.Children.iter()) {
            if let Some(eid) = parse_lp_ref_id(r)
                && eid > 0
                && !lp_entity_ids.contains(&eid)
            {
                lp_entity_ids.push(eid);
            }
        }

        // Strip bogus non-entity reference suffixes (e.g. `f_109000012_10` -> `10`) leaked into shown_entities.
        for r in &lp.Data.Reference {
            let rt = r.trim();
            if rt.starts_with("e_") {
                continue;
            }
            if let Some((_, tail)) = rt.rsplit_once('_')
                && !tail.starts_with('0')
                && let Ok(bogus_id) = tail.parse::<i32>()
                && bogus_id > 0
                && !lp_entity_ids.contains(&bogus_id)
                && assets
                    .find_level_entity(lp_map_id, i64::from(bogus_id))
                    .is_none()
                && quest_comp
                    .info
                    .unmark_entity_shown_in_map(lp_map_id, bogus_id, false)
                && !removed.contains(&bogus_id)
            {
                removed.push(bogus_id);
            }
        }

        let Ok(nodes) = assets.level_play_nodes.get_owner_nodes(lp_id) else {
            continue;
        };
        if nodes.is_empty() {
            continue;
        }

        let mut lifecycle: HashMap<i32, LpEntityLifecycle> = HashMap::new();
        let record_awake = |map: &mut HashMap<i32, LpEntityLifecycle>,
                            eid: i32,
                            seq: usize,
                            reached: bool,
                            active_now: bool| {
            let rec = map.entry(eid).or_default();
            rec.has_any_awake = true;
            if active_now {
                rec.any_active_awake = true;
            }
            if reached {
                rec.max_reached_awake_seq = Some(
                    rec.max_reached_awake_seq
                        .map_or(seq, |prev| prev.max(seq)),
                );
            }
        };
        let record_destroy = |map: &mut HashMap<i32, LpEntityLifecycle>, eid: i32, seq: usize| {
            let rec = map.entry(eid).or_default();
            rec.max_done_destroy_seq = Some(
                rec.max_done_destroy_seq
                    .map_or(seq, |prev| prev.max(seq)),
            );
        };

        let mut awake_buf = Vec::new();
        let mut destroy_buf = Vec::new();
        let mut flow_refs = Vec::new();
        let mut flow_awake_buf = Vec::new();
        for (seq, node) in nodes.iter().enumerate() {
            let done = is_level_play_node_marked(progress_comp, lp_id, node.id);
            let active = is_lp_node_active(progress_comp, lp_id, node.id);
            let save_entered = progress_comp.is_some_and(|pc| {
                pc.info
                    .has_claim(&lp_key("lp_save_entered", lp_id, node.id))
            });
            flow_refs.clear();

            if let Some(ea) = node.data.get("EnterActions") {
                awake_buf.clear();
                destroy_buf.clear();
                collect_lp_action_awake_destroy(ea, &mut awake_buf, &mut destroy_buf);
                let reached = done || active;
                for &eid in &awake_buf {
                    record_awake(&mut lifecycle, eid, seq, reached, active);
                }
                if reached {
                    for &eid in &destroy_buf {
                        record_destroy(&mut lifecycle, eid, seq);
                    }
                    collect_lp_flow_refs(ea, &mut flow_refs);
                }
            }
            if let Some(sc_ea) = node
                .data
                .get("SaveConfig")
                .and_then(|sc| sc.get("EnterActions"))
            {
                awake_buf.clear();
                destroy_buf.clear();
                collect_lp_action_awake_destroy(sc_ea, &mut awake_buf, &mut destroy_buf);
                let reached = done || active || save_entered;
                for &eid in &awake_buf {
                    record_awake(&mut lifecycle, eid, seq, reached, active);
                }
                if reached {
                    for &eid in &destroy_buf {
                        record_destroy(&mut lifecycle, eid, seq);
                    }
                    collect_lp_flow_refs(sc_ea, &mut flow_refs);
                }
            }
            if let Some(acts) = node.data.get("Actions") {
                awake_buf.clear();
                destroy_buf.clear();
                collect_lp_action_awake_destroy(acts, &mut awake_buf, &mut destroy_buf);
                let reached = done || active;
                for &eid in &awake_buf {
                    record_awake(&mut lifecycle, eid, seq, reached, active);
                }
                if done {
                    for &eid in &destroy_buf {
                        record_destroy(&mut lifecycle, eid, seq);
                    }
                }
                if reached {
                    collect_lp_flow_refs(acts, &mut flow_refs);
                }
            }
            if let Some(fa) = node.data.get("FinishActions") {
                awake_buf.clear();
                destroy_buf.clear();
                collect_lp_action_awake_destroy(fa, &mut awake_buf, &mut destroy_buf);
                for &eid in &awake_buf {
                    record_awake(&mut lifecycle, eid, seq, done, false);
                }
                if done {
                    for &eid in &destroy_buf {
                        record_destroy(&mut lifecycle, eid, seq);
                    }
                    collect_lp_flow_refs(fa, &mut flow_refs);
                }
            }
            if let Some(cond) = quest_engine::get_child_condition_pub(&node.data) {
                if let Some(Value::Array(arr)) = cond.get("TargetsToAwake") {
                    let reached = done || active;
                    for item in arr {
                        if let Some(eid) = json_int(Some(item))
                            && eid > 0
                        {
                            record_awake(&mut lifecycle, eid, seq, reached, active);
                        }
                    }
                }
                if done || active {
                    collect_lp_flow_refs(&Value::Object(cond.clone()), &mut flow_refs);
                }
            }
            for (fname, fid, sid) in &flow_refs {
                if let Ok(Some(state_val)) = assets.flow_states.get_flow_state(fname, *fid, *sid) {
                    flow_awake_buf.clear();
                    sonoro_gamesv_data::lazy_flow_store::collect_awake_entity_ids(
                        &state_val,
                        &mut flow_awake_buf,
                    );
                    for &eid in &flow_awake_buf {
                        if eid > 0 {
                            record_awake(&mut lifecycle, eid, seq, true, active);
                        }
                    }
                }
            }
        }

        for eid in lp_entity_ids {
            if active_targets.contains(&eid) {
                continue;
            }
            let Some(lcfg) = assets.find_level_entity(lp_map_id, i64::from(eid)) else {
                continue;
            };
            if !lcfg.InSleep {
                continue;
            }
            let multi_map = quest_actions::is_multi_map_entity(assets, i64::from(eid));
            if !quest_comp
                .info
                .is_entity_shown_in_map(lp_map_id, eid, multi_map)
            {
                continue;
            }
            let Some(rec) = lifecycle.get(&eid) else {
                let rg_map = refresh_group_parents_by_map
                    .entry(lp_map_id)
                    .or_insert_with(|| {
                        let mut by_child: HashMap<i32, Vec<std::sync::Arc<LevelEntityConfig>>> =
                            HashMap::new();
                        for ctrl in assets.world_controller_entities(lp_map_id).iter() {
                            let mut merged = ctrl.ComponentsData.clone();
                            if let Some(tpl) = assets.find_template_config(&ctrl.BlueprintType) {
                                tpl.ComponentsData.merge_into(&mut merged);
                            }
                            let Some(ref rg) = merged.RefreshGroupComponent else {
                                continue;
                            };
                            if rg.Disabled.unwrap_or(false) {
                                continue;
                            }
                            let mut child_ids = Vec::new();
                            if let Some(arr) = rg
                                .RefreshContent
                                .as_object()
                                .and_then(|o| o.get("EntityIds"))
                                .and_then(Value::as_array)
                            {
                                for v in arr {
                                    if let Some(c) = v.as_i64().and_then(|x| i32::try_from(x).ok())
                                        && c > 0
                                        && !child_ids.contains(&c)
                                    {
                                        child_ids.push(c);
                                    }
                                }
                            }
                            for &x in &rg.EntityIds {
                                if let Ok(c) = i32::try_from(x)
                                    && c > 0
                                    && !child_ids.contains(&c)
                                {
                                    child_ids.push(c);
                                }
                            }
                            for child_cid in child_ids {
                                by_child
                                    .entry(child_cid)
                                    .or_default()
                                    .push(std::sync::Arc::clone(ctrl));
                            }
                        }
                        by_child
                    });
                if let Some(parents) = rg_map.get(&eid)
                    && !parents.is_empty()
                {
                    let any_parent_active = parents.iter().any(|ctrl| {
                        let ctrl_cid = i32::try_from(ctrl.EntityId).unwrap_or(0);
                        let ctrl_multi = quest_actions::is_multi_map_entity(assets, ctrl.EntityId);
                        let ctrl_hidden = ctrl_cid > 0
                            && quest_comp
                                .info
                                .is_entity_hidden_in_map(lp_map_id, ctrl_cid, ctrl_multi);
                        if ctrl_hidden {
                            return false;
                        }
                        if !ctrl.InSleep {
                            return true;
                        }
                        let ctrl_shown = ctrl_cid > 0
                            && quest_comp
                                .info
                                .is_entity_shown_in_map(lp_map_id, ctrl_cid, ctrl_multi);
                        let ctrl_inited = progress_comp.is_some_and(|p| {
                            p.info
                                .get_key_int(&format!("refresh:init:{}", ctrl.EntityId))
                                != 0
                        });
                        ctrl_shown && ctrl_inited
                    });
                    if !any_parent_active
                        && quest_comp
                            .info
                            .unmark_entity_shown_in_map(lp_map_id, eid, multi_map)
                        && !removed.contains(&eid)
                    {
                        removed.push(eid);
                    }
                }
                continue;
            };
            let destroyed_in_past = rec.max_done_destroy_seq.is_some_and(|dseq| {
                !rec.any_active_awake && rec.max_reached_awake_seq.is_none_or(|aseq| aseq <= dseq)
            });
            let unreached_future =
                rec.has_any_awake && !rec.any_active_awake && rec.max_reached_awake_seq.is_none();
            let already_triggered_qte = quest_actions::is_qte_entity(assets, &lcfg)
                && progress_comp.is_some_and(|pc| {
                    let s_key = format!("ent_self_ev:{eid}:LevelQteSuccess");
                    let f_key = format!("ent_self_ev:{eid}:LevelQteFailure");
                    let t_key = format!("trig:cnt:{eid}");
                    pc.info.has_claim(&s_key)
                        || pc.info.has_claim(&f_key)
                        || pc.info.get_key_int(&s_key) != 0
                        || pc.info.get_key_int(&f_key) != 0
                        || pc.info.get_key_int(&t_key) > 0
                });
            if (destroyed_in_past || unreached_future || already_triggered_qte)
                && quest_comp
                    .info
                    .unmark_entity_shown_in_map(lp_map_id, eid, multi_map)
                && !removed.contains(&eid)
            {
                removed.push(eid);
            }
        }
    }

    let mut non_entered_candidates: Vec<(i32, i32, bool)> = Vec::new();
    for rec in &quest_comp.info.world.scoped_shown_entities {
        let map_ok = scene_instance_filter.is_none_or(|inst| {
            rec.map_id == inst || assets.resolve_map_config_id(inst) == rec.map_id
        });
        if map_ok && rec.entity_id > 0 {
            let triple = (rec.map_id, rec.entity_id, true);
            if !non_entered_candidates.contains(&triple) {
                non_entered_candidates.push(triple);
            }
        }
    }
    let default_shown_map = scene_instance_filter.unwrap_or(8);
    for &eid in &quest_comp.info.world.shown_entities {
        if eid > 0 {
            let triple = (default_shown_map, eid, false);
            if !non_entered_candidates.contains(&triple) {
                non_entered_candidates.push(triple);
            }
        }
    }
    let entered_set: HashSet<i32> = quest_comp
        .info
        .progress
        .entered_level_plays
        .iter()
        .copied()
        .collect();
    for (map_id, eid, from_scoped) in non_entered_candidates {
        if checked_quest_maps.insert(map_id) {
            quest_engine::collect_active_quest_targets_in_map(
                assets,
                quest_comp,
                map_id,
                &mut active_targets,
            );
            let resolved = assets.resolve_map_config_id(map_id);
            if checked_quest_maps.insert(resolved) {
                quest_engine::collect_active_quest_targets_in_map(
                    assets,
                    quest_comp,
                    resolved,
                    &mut active_targets,
                );
            }
        }
        if active_targets.contains(&eid) {
            continue;
        }
        let Some(lcfg) = assets.find_level_entity(map_id, i64::from(eid)) else {
            continue;
        };
        if !lcfg.InSleep {
            continue;
        }
        let mut owners = assets.find_entity_owners(map_id, i64::from(eid));
        if owners.is_empty() {
            let resolved = assets.resolve_map_config_id(map_id);
            if resolved != map_id {
                owners = assets.find_entity_owners(resolved, i64::from(eid));
            }
        }
        let mut lp_owners = Vec::new();
        let mut quest_owners = Vec::new();
        for owner in owners {
            match owner {
                sonoro_gamesv_data::assets_db::EntityOwnerRef::LevelPlay(lpid) => {
                    lp_owners.push(lpid);
                }
                sonoro_gamesv_data::assets_db::EntityOwnerRef::Quest(qid) => {
                    quest_owners.push(qid);
                }
                sonoro_gamesv_data::assets_db::EntityOwnerRef::Entity { .. } => {}
            }
        }
        if lp_owners.is_empty() {
            continue;
        }
        if lp_owners.iter().any(|lpid| entered_set.contains(lpid)) {
            continue;
        }
        let is_trigger_or_qte = quest_actions::is_trigger_or_qte_entity(assets, &lcfg);
        if lp_owners
            .iter()
            .any(|lpid| quest_comp.info.completed_level_plays.contains(lpid))
            && !is_trigger_or_qte
        {
            continue;
        }
        if quest_owners
            .iter()
            .any(|&qid| quest_comp.info.has_active_quest(qid) || quest_comp.info.has_finished_quest(qid))
        {
            continue;
        }
        let multi_map = from_scoped && quest_actions::is_multi_map_entity(assets, i64::from(eid));
        if quest_comp
            .info
            .unmark_entity_shown_in_map(map_id, eid, multi_map)
            && !removed.contains(&eid)
        {
            removed.push(eid);
        }
    }
    removed
}

fn plan_single_lp_login_restore(
    assets: &Assets,
    scene: Option<&mut Scene>,
    quest_comp: &mut PlayerQuestComponent,
    mut progress_comp: Option<&mut PlayerProgressComponent>,
    lp_id: i32,
    queue_pos_rollback: bool,
    cold_login: bool,
) -> Option<(Vec<i32>, Vec<i32>)> {
    if lp_id <= 0 || quest_comp.info.completed_level_plays.contains(&lp_id) {
        return None;
    }
    let Ok(nodes) = assets.level_play_nodes.get_owner_nodes(lp_id) else {
        return None;
    };
    if nodes.is_empty() {
        return None;
    }
    let mut active_nodes = Vec::new();
    let mut finished_nodes = Vec::new();
    for node in nodes.iter() {
        if is_lp_node_active(progress_comp.as_deref(), lp_id, node.id) {
            active_nodes.push(node.id);
        }
        if is_level_play_node_marked(progress_comp.as_deref(), lp_id, node.id) {
            finished_nodes.push(node.id);
        }
    }
    let paused_nodes = scene
        .as_deref()
        .map(|s| s.paused_action_node_ids_for_bt(BtType::BtTypeLevelPlay, lp_id))
        .unwrap_or_default();
    // Cold login (pre-JoinScene) rolls back every SaveConfig; the post-load / silent-reconnect
    // fallback honours `DisableRollbackWhileReconnect`.
    let discard = if cold_login {
        crate::helpers::save_block::plan_login_discard_with_extra(
            &nodes,
            &active_nodes,
            &finished_nodes,
            &paused_nodes,
        )
    } else {
        crate::helpers::save_block::plan_reconnect_discard_with_extra(
            &nodes,
            &active_nodes,
            &finished_nodes,
            &paused_nodes,
        )
    };
    if discard.is_empty() {
        return None;
    }
    if let Some(sc) = scene {
        sc.lp_timers.cancel_quest(lp_id);
        sc.lp_fail_timers.cancel_quest(lp_id);
        sc.clear_save_nodes_for_bt(BtType::BtTypeLevelPlay, lp_id);
        for &nid in &paused_nodes {
            if discard.reenter.contains(&nid) {
                sc.remove_action_node_next_idx(BtType::BtTypeLevelPlay, lp_id, nid);
            }
        }
        for &nid in discard.reenter.iter().chain(discard.unfinish.iter()) {
            sc.release_occupations_for_node(lp_id, nid);
        }
    }
    let mut reset_nodes =
        Vec::with_capacity(discard.reenter.len() + discard.unfinish.len() + discard.blocks.len());
    for &nid in discard
        .reenter
        .iter()
        .chain(discard.unfinish.iter())
        .chain(discard.blocks.iter())
    {
        if !reset_nodes.contains(&nid) {
            reset_nodes.push(nid);
        }
    }
    if let Some(pc) = progress_comp.as_deref_mut()
        && !reset_nodes.is_empty()
    {
        let lp_bt_key = format!("lp_bt:{lp_id}");
        let reset_nid_set: HashSet<i32> = reset_nodes.iter().copied().collect();
        let act_pfx = format!("lp_act:{lp_id}:");
        let node_pfx = format!("lp_node:{lp_id}:");
        let save_pfx = format!("lp_save_entered:{lp_id}:");
        for kv in &mut pc.info.dynamic.ints {
            if let Some(nid_s) = kv.key.strip_prefix(&act_pfx)
                && let Ok(nid) = nid_s.parse::<i32>()
                && reset_nid_set.contains(&nid)
                && kv.val != 0
            {
                kv.val = 0;
            } else if let Some(nid_s) = kv.key.strip_prefix(&node_pfx)
                && let Ok(nid) = nid_s.parse::<i32>()
                && reset_nid_set.contains(&nid)
                && kv.val != 0
            {
                kv.val = 0;
            }
        }
        pc.info.retain_claims(|c| {
            if let Some(nid_s) = c.strip_prefix(&node_pfx)
                && let Ok(nid) = nid_s.parse::<i32>()
                && reset_nid_set.contains(&nid)
            {
                return false;
            }
            if let Some(nid_s) = c.strip_prefix(&save_pfx)
                && let Ok(nid) = nid_s.parse::<i32>()
                && reset_nid_set.contains(&nid)
            {
                return false;
            }
            true
        });
        if pc.info.get_key_int(&lp_bt_key) == 0 {
            pc.info.set_key_int(&lp_bt_key, 1);
        }
    }
    let expected_inst_id = assets.tables.level_play_data.get_data_by_id(&lp_id).map_or(8, |lp| {
        if lp.Data.InstanceId > 0 {
            lp.Data.InstanceId
        } else if lp.Data.LevelId > 0 {
            lp.Data.LevelId
        } else {
            8
        }
    });
    let full_block_rollback = !discard.blocks.is_empty();
    let preserved_awake_ids = if full_block_rollback {
        collect_lp_preserved_awake_ids(&nodes, &reset_nodes, progress_comp.as_deref(), lp_id)
    } else {
        HashSet::new()
    };
    let reset_refs: Vec<&NodeEntry> = nodes
        .iter()
        .filter(|n| reset_nodes.contains(&n.id))
        .collect();
    clear_lp_prejoin_rollback_state(
        assets,
        quest_comp,
        progress_comp,
        lp_id,
        expected_inst_id,
        &reset_nodes,
        &reset_refs,
        full_block_rollback,
        &preserved_awake_ids,
    );
    if queue_pos_rollback {
        for &block_id in &discard.blocks {
            if let Some(rb) = crate::helpers::save_block::pos_rollback_of(&nodes, block_id) {
                quest_comp.login_restore.push_pos_rollback_candidate(rb);
            } else if expected_inst_id != 8
                && let Some((pos, rot)) =
                    crate::helpers::save_block::enter_action_set_player_pos(&nodes, block_id)
            {
                quest_comp
                    .login_restore
                    .push_pos_rollback_fallback(expected_inst_id, pos, rot);
            }
        }
    }
    tracing::info!(
        target: "level_play",
        "login restore: lp {lp_id} resumes at save block(s) {:?}; re-entering {} node(s), forgetting {} finished",
        discard.blocks,
        discard.reenter.len(),
        discard.unfinish.len()
    );
    Some((discard.blocks, reset_nodes))
}

pub fn plan_lp_login_restore<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<()> {
    plan_lp_login_restore_with_superseded(ctx, &HashSet::new())
}

pub fn plan_lp_login_restore_with_superseded<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    superseded_lps: &HashSet<i32>,
) -> io::Result<()> {
    let entered = ctx.quest_comp.info.progress.entered_level_plays.clone();
    let mut restored_any = false;
    let mut superseded_cleaned = false;
    for lp_id in entered {
        let superseded = superseded_lps.contains(&lp_id);
        let scene_ref = ctx.scene.as_deref_mut();
        let prog_ref = ctx.progress_comp.as_deref_mut();
        if let Some((blocks, reset_nodes)) = plan_single_lp_login_restore(
            ctx.assets,
            scene_ref,
            ctx.quest_comp,
            prog_ref,
            lp_id,
            !superseded,
            true,
        ) {
            restored_any = true;
            if superseded {
                ctx.quest_comp
                    .info
                    .progress
                    .entered_level_plays
                    .retain(|&id| id != lp_id);
                superseded_cleaned = true;
                continue;
            }
            if let Some(existing) = ctx
                .quest_comp
                .login_restore
                .reenter_level_play_blocks
                .iter_mut()
                .find(|(id, _, _)| *id == lp_id)
            {
                for b in blocks {
                    if !existing.1.contains(&b) {
                        existing.1.push(b);
                    }
                }
                for r in reset_nodes {
                    if !existing.2.contains(&r) {
                        existing.2.push(r);
                    }
                }
            } else {
                ctx.quest_comp
                    .login_restore
                    .reenter_level_play_blocks
                    .push((lp_id, blocks, reset_nodes));
            }
        } else if superseded {
            ctx.quest_comp
                .info
                .progress
                .entered_level_plays
                .retain(|&id| id != lp_id);
            superseded_cleaned = true;
        }
    }
    if superseded_cleaned {
        ctx.save_quest_dirty()?;
    }
    if restored_any && ctx.progress_comp.is_some() {
        ctx.save_progress_dirty()?;
    }
    Ok(())
}

pub fn sync_on_login<S: PushSink + ?Sized>(ctx: &mut LevelPlayContext<'_, S>) -> io::Result<()> {
    ctx.scene.lp_post_load_sync_pending = false;
    sync_on_login_inner(ctx, true)
}

pub fn push_login_level_plays_before_load<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
) -> io::Result<()> {
    ctx.scene.lp_post_load_sync_pending = true;
    sync_on_login_inner(ctx, false)
}

fn sync_on_login_inner<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    execute_live: bool,
) -> io::Result<()> {
    refresh_due_level_plays(ctx)?;
    let target_inst_id = ctx.scene.instance_id;
    leave_off_map_level_plays(
        ctx.assets,
        ctx.fs,
        ctx.sink,
        Some(&mut *ctx.scene),
        ctx.quest_comp,
        ctx.dirty_saves.as_deref_mut(),
        target_inst_id,
    )?;
    let mut dirty_entered = false;
    let leaked_removed = sanitize_leaked_lp_shown_entities(
        ctx.assets,
        ctx.quest_comp,
        ctx.progress_comp.as_deref(),
        Some(target_inst_id),
    );
    if !leaked_removed.is_empty() {
        dirty_entered = true;
        let mut qctx = ctx.as_quest_ctx();
        let _ = quest_actions::remove_entities_by_config_ids(&mut qctx, &leaked_removed, false);
    }
    ensure_active_timers_scheduled(ctx)?;
    let pos = current_player_pos(ctx);
    let entered_snap = ctx.quest_comp.info.progress.entered_level_plays.clone();
    let prologue_done = ctx
        .quest_comp
        .info
        .has_finished_quest(crate::helpers::quest_engine::PROLOGUE_QUEST_ID);
    let pre_4_0 = crate::helpers::client_compat::is_player_pre_4_0(ctx.basic_comp.player_id);
    for lp_id in entered_snap {
        if pre_4_0 && crate::helpers::client_compat::is_v4_only_level_play(lp_id) {
            if remove_int_value(&mut ctx.quest_comp.info.progress.entered_level_plays, lp_id) {
                dirty_entered = true;
            }
            continue;
        }
        if ctx.quest_comp.info.completed_level_plays.contains(&lp_id) {
            continue;
        }
        let Some(lp) = ctx.assets.tables.level_play_data.get_data_by_id(&lp_id) else {
            continue;
        };
        if !matches_scene_instance(ctx.assets, &lp, ctx.scene.instance_id) {
            ctx.scene.lp_fail_timers.cancel_quest(lp_id);
            let removed = clear_lp_scene_runtime_state(ctx.scene, lp_id);
            push_removed_dynamic_interacts(ctx.sink, removed);
            ctx.sink
                .push(LeaveLevelPlayNotify::MSG_ID, &LeaveLevelPlayNotify { Id: lp_id });
            if remove_int_value(&mut ctx.quest_comp.info.progress.entered_level_plays, lp_id) {
                dirty_entered = true;
            }
            continue;
        }
        if target_inst_id == 8
            && lp.Data.Type != "Challenge"
            && lp.Data.Type != "Dungeon"
            && lp.Data.Type != "Quest"
            && let Some(player_pos) = pos
            && let Some(anchor) = resolve_level_play_anchor_pos(ctx, &lp)
        {
            let enter_r = if lp.Data.EnterRadius > 0 {
                lp.Data.EnterRadius as f32
            } else {
                3000.0
            };
            let leave_r = if lp.Data.LeaveRadius > 0 {
                lp.Data.LeaveRadius as f32
            } else {
                enter_r + 1500.0
            };
            if !is_pos_within_lp_bounds(anchor, player_pos, leave_r, lp.Data.LevelPlayZaxis.as_ref()) {
                ctx.scene.lp_fail_timers.cancel_quest(lp_id);
                restore_lp_added_player_buffs(ctx, lp_id);
                let removed = clear_lp_scene_runtime_state(ctx.scene, lp_id);
                push_removed_dynamic_interacts(ctx.sink, removed);
                if remove_int_value(&mut ctx.quest_comp.info.progress.entered_level_plays, lp_id) {
                    dirty_entered = true;
                }
                continue;
            }
        }
        if !prologue_done
            && matches!(
                lp.Data.Type.as_str(),
                "RebornBoss"
                    | "Challenge"
                    | "LordGym"
                    | "SilentArea"
                    | "BlackSwordChallenge"
                    | "HighSpeedMovement"
            )
        {
            if remove_int_value(&mut ctx.quest_comp.info.progress.entered_level_plays, lp_id) {
                dirty_entered = true;
            }
            continue;
        }
        let already_synced = ctx.scene.sent_lp_bt_trees.contains(&lp_id);
        if let Some(pc) = ctx.progress_comp.as_deref_mut() {
            let state_key = format!("lp_state:{lp_id}");
            if pc.info.get_key_int(&state_key) == 0 {
                pc.info.set_key_int(&state_key, 2);
                let _ = ctx.save_progress_dirty();
            }
        }
        if !already_synced {
            ctx.sink.push(
                LevelPlayStateNotify::MSG_ID,
                &LevelPlayStateNotify {
                    State: 2,
                    CompleteNumber: 0,
                    Id: lp_id,
                },
            );
            ctx.sink.push(
                EnterLevelPlayNotify::MSG_ID,
                &EnterLevelPlayNotify {
                    CanGetReward: can_get_level_play_reward(ctx, lp_id),
                    State: 2,
                    Id: lp_id,
                },
            );
        }
        if let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id)
            && !nodes.is_empty()
        {
            if !execute_live {
                if !already_synced {
                    let _ = push_level_play_behavior_tree_info(ctx, lp_id, &nodes);
                    ctx.scene.sent_lp_bt_trees.insert(lp_id);
                }
                continue;
            }
            let mut rollback_entry = ctx
                .quest_comp
                .login_restore
                .reenter_level_play_blocks
                .iter()
                .position(|(id, _, _)| *id == lp_id)
                .map(|idx| {
                    let (_, blocks, reset_nodes) = ctx
                        .quest_comp
                        .login_restore
                        .reenter_level_play_blocks
                        .swap_remove(idx);
                    (blocks, reset_nodes)
                });
            if rollback_entry.is_none()
                && !already_synced
                && let Some((blocks, reset_nodes)) = plan_single_lp_login_restore(
                    ctx.assets,
                    Some(&mut *ctx.scene),
                    ctx.quest_comp,
                    ctx.progress_comp.as_deref_mut(),
                    lp_id,
                    true,
                    false,
                )
            {
                dirty_entered = true;
                rollback_entry = Some((blocks, reset_nodes));
            }
            if !already_synced {
                let _ = push_level_play_behavior_tree_info(ctx, lp_id, &nodes);
            }
            if let Some((blocks, reset_node_ids)) = rollback_entry {
                dirty_entered = true;
                let reset_refs: Vec<&NodeEntry> = nodes
                    .iter()
                    .filter(|n| reset_node_ids.contains(&n.id))
                    .collect();
                if !reset_refs.is_empty() {
                    let full_block_rollback = !blocks.is_empty();
                    let mut preserved_awake_ids = HashSet::new();
                    if full_block_rollback {
                        for node in nodes.iter() {
                            if reset_node_ids.contains(&node.id) {
                                continue;
                            }
                            let keep = is_lp_node_active(
                                ctx.progress_comp.as_deref(),
                                lp_id,
                                node.id,
                            ) || is_level_play_node_marked(
                                ctx.progress_comp.as_deref(),
                                lp_id,
                                node.id,
                            );
                            if keep {
                                let mut awake = Vec::new();
                                sonoro_gamesv_data::lazy_flow_store::collect_awake_entity_ids(
                                    &node.data,
                                    &mut awake,
                                );
                                for cid in awake {
                                    if cid > 0 {
                                        preserved_awake_ids.insert(cid);
                                    }
                                }
                            }
                        }
                    }
                    let _ = reset_lp_entities_on_cleanup(
                        ctx,
                        lp_id,
                        &reset_refs,
                        full_block_rollback,
                        &preserved_awake_ids,
                    );
                }
                for block_id in blocks {
                    if let Some(block_node) = nodes.iter().find(|n| n.id == block_id)
                        && let Some(save_obj) = block_node.data.get("SaveConfig").and_then(Value::as_object)
                    {
                        let save_key = lp_key("lp_save_entered", lp_id, block_id);
                        let newly_entered = ctx
                            .progress_comp
                            .as_deref_mut()
                            .is_none_or(|pc| pc.info.mark_claim(&save_key));
                        ctx.scene
                            .mark_save_node_entered_for_bt(BtType::BtTypeLevelPlay, lp_id, block_id);
                        if newly_entered && ctx.progress_comp.is_some() {
                            let _ = ctx.save_progress_dirty();
                        }
                        if let Some(Value::Array(init_acts)) = save_obj.get("InitConditionActions")
                            && !init_acts.is_empty()
                        {
                            let mut qctx = ctx.as_quest_ctx();
                            let mut cbs = quest_engine::action_callbacks();
                            cbs.bt_type = BtType::BtTypeLevelPlay;
                            for (cond_idx, entry) in init_acts.iter().enumerate() {
                                let Some(obj) = entry.as_object() else {
                                    continue;
                                };
                                if obj.get("Name").is_some() {
                                    let _ = quest_actions::execute_action(
                                        &mut qctx,
                                        &mut cbs,
                                        lp_id,
                                        block_id,
                                        entry,
                                    );
                                    continue;
                                }
                                let cond_ok = {
                                    let eval_ctx = qctx.make_eval_context_for_bt(
                                        BtType::BtTypeLevelPlay,
                                        lp_id,
                                    );
                                    obj.get("Condition").is_none_or(|c| {
                                        c.is_null() || condition::eval_inline_condition_block(&eval_ctx, c)
                                    })
                                };
                                if cond_ok
                                    && let Some(Value::Array(acts)) =
                                        obj.get("Action").or_else(|| obj.get("Actions"))
                                {
                                    let cond_i32 = i32::try_from(cond_idx).ok();
                                    cbs.bt_level_event = Some(crate::scene::PendingBtLevelEventMeta {
                                        ctx_type: GameCtxType::CompositionConditionEnterAction,
                                        full_actions: acts.clone(),
                                        start_offset: 0,
                                        condition_index: cond_i32,
                                    });
                                    let _ = quest_engine::triggers::push_bt_level_events_first_slice_with_cond(
                                        &mut qctx,
                                        BtType::BtTypeLevelPlay,
                                        lp_id,
                                        block_id,
                                        GameCtxType::CompositionConditionEnterAction,
                                        cond_i32,
                                        acts,
                                    );
                                    let _ = quest_actions::execute_action_list(
                                        &mut qctx,
                                        &mut cbs,
                                        lp_id,
                                        block_id,
                                        acts,
                                    );
                                    cbs.bt_level_event = None;
                                }
                            }
                        }
                        if let Some(acts) = save_obj.get("EnterActions").and_then(Value::as_array)
                            && !acts.is_empty()
                        {
                            let mut qctx = ctx.as_quest_ctx();
                            let mut cbs = quest_engine::action_callbacks();
                            cbs.bt_type = BtType::BtTypeLevelPlay;
                            cbs.bt_level_event = Some(crate::scene::PendingBtLevelEventMeta {
                                ctx_type: GameCtxType::CompositionEnterAction,
                                full_actions: acts.clone(),
                                start_offset: 0,
                                condition_index: None,
                            });
                            let _ = quest_engine::triggers::push_bt_level_events_first_slice(
                                &mut qctx,
                                BtType::BtTypeLevelPlay,
                                lp_id,
                                block_id,
                                GameCtxType::CompositionEnterAction,
                                acts,
                            );
                            let _ = quest_actions::execute_action_list(
                                &mut qctx,
                                &mut cbs,
                                lp_id,
                                block_id,
                                acts,
                            );
                        }
                    }
                }
            }
            for node in nodes.iter() {
                if is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, node.id) {
                    let _ = quest_engine::push_do_interact_options_for_bt_node(
                        ctx.scene,
                        ctx.sink,
                        BtType::BtTypeLevelPlay,
                        lp_id,
                        node,
                        None,
                    );
                    replay_active_lp_node_battle_tags(ctx, node)?;
                }
            }
            step_level_play_tree(ctx, lp_id, &nodes, true, pos)?;
        } else if !already_synced {
            ctx.scene.sent_lp_bt_trees.insert(lp_id);
        }
    }
    if dirty_entered {
        ctx.save_quest_dirty()?;
    }
    if execute_live {
        sync_dungeon_level_plays(ctx)?;
        sync_passive_quest_level_plays_at_pos(ctx, pos)?;
        sync_active_quest_checked_level_plays_at_pos(ctx, pos)?;
        ctx.scene.login_prepositioned_pos = None;
    }
    Ok(())
}

fn replay_active_lp_node_battle_tags<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    node: &NodeEntry,
) -> io::Result<()> {
    if let Some(ea) = node.data.get("EnterActions").and_then(Value::as_array) {
        let mut qctx = ctx.as_quest_ctx();
        let _ = quest_actions::replay_battle_tag_actions_idempotent(&mut qctx, ea)?;
    }
    if node.node_type == "Action"
        && let Some(acts) = node.data.get("Actions").and_then(Value::as_array)
    {
        let mut qctx = ctx.as_quest_ctx();
        let _ = quest_actions::replay_battle_tag_actions_idempotent(&mut qctx, acts)?;
    }
    Ok(())
}

pub fn sync_active_lp_battle_tag_actions<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
) -> io::Result<()> {
    let entered_snap = ctx.quest_comp.info.progress.entered_level_plays.clone();
    for lp_id in entered_snap {
        if ctx.quest_comp.info.completed_level_plays.contains(&lp_id) {
            continue;
        }
        let Some(lp) = ctx.assets.tables.level_play_data.get_data_by_id(&lp_id) else {
            continue;
        };
        if !matches_scene_instance(ctx.assets, &lp, ctx.scene.instance_id) {
            continue;
        }
        if let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id) {
            for node in nodes.iter() {
                if is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, node.id) {
                    replay_active_lp_node_battle_tags(ctx, node)?;
                }
            }
        }
    }
    Ok(())
}

pub fn on_player_move<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    x: f32,
    y: f32,
    z: f32,
) -> io::Result<()> {
    refresh_due_level_plays(ctx)?;
    let player_pos = [x, y, z];
    let mut dirty_entered = false;

    let mut remaining_entered = Vec::new();
    let entered_snap = ctx.quest_comp.info.progress.entered_level_plays.clone();
    let pre_4_0 = crate::helpers::client_compat::is_player_pre_4_0(ctx.basic_comp.player_id);
    for lp_id in entered_snap {
        if pre_4_0 && crate::helpers::client_compat::is_v4_only_level_play(lp_id) {
            if remove_int_value(&mut ctx.quest_comp.info.progress.entered_level_plays, lp_id) {
                dirty_entered = true;
            }
            continue;
        }
        if ctx.quest_comp.info.completed_level_plays.contains(&lp_id) {
            dirty_entered = true;
            continue;
        }
        let Some(lp) = ctx.assets.tables.level_play_data.get_data_by_id(&lp_id) else {
            remaining_entered.push(lp_id);
            continue;
        };
        if !matches_scene_instance(ctx.assets, &lp, ctx.scene.instance_id) {
            remaining_entered.push(lp_id);
            continue;
        }
        let enter_r = if lp.Data.EnterRadius > 0 {
            lp.Data.EnterRadius as f32
        } else {
            3000.0
        };
        let leave_r = if lp.Data.LeaveRadius > 0 {
            lp.Data.LeaveRadius as f32
        } else {
            enter_r + 1500.0
        };
        if lp.Data.Type != "Challenge"
            && lp.Data.Type != "Dungeon"
            && lp.Data.Type != "Quest"
            && let Some(anchor) = resolve_level_play_anchor_pos(ctx, &lp)
        {
            if !is_pos_within_lp_bounds(anchor, player_pos, leave_r, lp.Data.LevelPlayZaxis.as_ref()) {
                restore_lp_added_player_buffs(ctx, lp_id);
                run_lp_close_actions(ctx, lp_id);
                let removed = clear_lp_scene_runtime_state(ctx.scene, lp_id);
                push_removed_dynamic_interacts(ctx.sink, removed);
                quest_actions::clear_operation_restriction_on_scene(ctx.scene, ctx.sink);
                ctx.sink
                    .push(LeaveLevelPlayNotify::MSG_ID, &LeaveLevelPlayNotify { Id: lp_id });
                dirty_entered = true;
                continue;
            }
        }
        remaining_entered.push(lp_id);
    }
    if remaining_entered.len() != ctx.quest_comp.info.progress.entered_level_plays.len() {
        ctx.quest_comp.info.progress.entered_level_plays = remaining_entered;
        dirty_entered = true;
    }

    // Collect nearby LevelPlay anchors (spawned scene entities) + enabled + quest-referenced LevelPlays.
    let mut candidate_lps = Vec::new();
    for s in &ctx.scene.entities {
        if s.config.config_id <= 0 {
            continue;
        }
        for &lp_idx in ctx
            .assets
            .indexes
            .level_play_indices_for_entity(s.config.config_id)
        {
            let lp_id = ctx.assets.tables.level_play_data.items[lp_idx as usize].LevelPlayId;
            if lp_id > 0 {
                let _ = append_unique_int(&mut candidate_lps, lp_id);
            }
        }
    }
    if let Some(pc) = ctx.progress_comp.as_deref() {
        for entry in &pc.info.dynamic.ints {
            let Some(rest) = entry.key.strip_prefix("lp_state:") else {
                continue;
            };
            if entry.val != 2 {
                continue;
            }
            if let Ok(lp_id) = rest.parse::<i32>()
                && lp_id > 0
            {
                let _ = append_unique_int(&mut candidate_lps, lp_id);
            }
        }
    }
    collect_active_quest_checked_level_play_ids(ctx.assets, ctx.quest_comp, &mut candidate_lps);

    let assets = ctx.assets;
    let pre_4_0 = crate::helpers::client_compat::is_player_pre_4_0(ctx.basic_comp.player_id);
    for &lp_id in &candidate_lps {
        if lp_id <= 0
            || ctx.quest_comp.info.completed_level_plays.contains(&lp_id)
            || ctx
                .quest_comp
                .info
                .progress
                .entered_level_plays
                .contains(&lp_id)
        {
            continue;
        }
        if pre_4_0 && crate::helpers::client_compat::is_v4_only_level_play(lp_id) {
            continue;
        }
        let Some(lp) = assets.tables.level_play_data.get_data_by_id(&lp_id) else {
            continue;
        };
        if !matches_scene_instance(assets, &lp, ctx.scene.instance_id) {
            continue;
        }
        if lp.Data.EnterRadius > 0
            && let Some(anchor) = resolve_level_play_anchor_pos(ctx, &lp)
        {
            let enter_r = lp.Data.EnterRadius as f32;
            if !is_pos_within_lp_bounds(anchor, player_pos, enter_r, lp.Data.LevelPlayZaxis.as_ref()) {
                continue;
            }
        }
        if !can_enter_level_play(ctx, &lp, Some(player_pos)) {
            continue;
        }
        enter_and_start_level_play(ctx, &lp, Some(player_pos), &mut dirty_entered)?;
    }

    // Clear leave-suppression once player walks outside LeaveRadius.
    let suppress_snap: Vec<i32> = ctx.scene.suppressed_auto_enter_lps.iter().copied().collect();
    for lp_id in suppress_snap {
        if let Some(lp) = assets.tables.level_play_data.get_data_by_id(&lp_id)
            && let Some(anchor) = resolve_level_play_anchor_pos(ctx, &lp)
        {
            let enter_r = if lp.Data.EnterRadius > 0 {
                lp.Data.EnterRadius as f32
            } else {
                3000.0
            };
            let leave_r = if lp.Data.LeaveRadius > 0 {
                lp.Data.LeaveRadius as f32
            } else {
                enter_r + 1500.0
            };
            if !is_pos_within_lp_bounds(anchor, player_pos, leave_r, lp.Data.LevelPlayZaxis.as_ref()) {
                ctx.scene.suppressed_auto_enter_lps.remove(&lp_id);
            }
        }
    }

    // Also evaluate non-spawnable map LevelPlay anchors (`LevelPlayEntityId`) within 3D EnterRadius.
    let candidate_set: HashSet<i32> = candidate_lps.iter().copied().collect();
    let completed_set: HashSet<i32> = ctx
        .quest_comp
        .info
        .completed_level_plays
        .iter()
        .copied()
        .collect();
    let entered_set: HashSet<i32> = ctx
        .quest_comp
        .info
        .progress
        .entered_level_plays
        .iter()
        .copied()
        .collect();
    let resolved_map = assets.resolve_map_config_id(ctx.scene.instance_id);
    if assets.indexes.has_non_spawnable_map_index && !is_recall_instance(assets, ctx.scene.instance_id) {
        if let Some(specs) = assets.indexes.non_spawnable_enter_by_map.get(&resolved_map) {
            for spec in specs {
                if !spec.contains_pos(player_pos) {
                    continue;
                }
                let lp_id = spec.lp_id;
                if completed_set.contains(&lp_id)
                    || entered_set.contains(&lp_id)
                    || candidate_set.contains(&lp_id)
                    || ctx.scene.suppressed_auto_enter_lps.contains(&lp_id)
                    || (pre_4_0 && crate::helpers::client_compat::is_v4_only_level_play(lp_id))
                    || (spec.instance_id != 0 && spec.instance_id != ctx.scene.instance_id)
                {
                    continue;
                }
                let lp = &assets.tables.level_play_data.items[spec.lp_idx as usize];
                if can_enter_level_play(ctx, lp, Some(player_pos)) {
                    enter_and_start_level_play(ctx, lp, Some(player_pos), &mut dirty_entered)?;
                }
            }
        }
        for &lp_idx in &assets.indexes.non_spawnable_enter_fallback_lps {
            let lp = &assets.tables.level_play_data.items[lp_idx as usize];
            let lp_id = lp.LevelPlayId;
            if lp_id <= 0
                || completed_set.contains(&lp_id)
                || entered_set.contains(&lp_id)
                || candidate_set.contains(&lp_id)
                || ctx.scene.suppressed_auto_enter_lps.contains(&lp_id)
                || !matches_scene_instance(assets, lp, ctx.scene.instance_id)
            {
                continue;
            }
            let _ = try_enter_non_spawnable_lp_at_pos(
                ctx,
                lp,
                player_pos,
                pre_4_0,
                &mut dirty_entered,
            )?;
        }
    } else {
        for &lp_idx in &assets.indexes.non_spawnable_enter_lps {
            let lp = &assets.tables.level_play_data.items[lp_idx as usize];
            let lp_id = lp.LevelPlayId;
            if lp_id <= 0
                || completed_set.contains(&lp_id)
                || entered_set.contains(&lp_id)
                || candidate_set.contains(&lp_id)
                || ctx.scene.suppressed_auto_enter_lps.contains(&lp_id)
                || !matches_scene_instance(assets, lp, ctx.scene.instance_id)
            {
                continue;
            }
            let _ = try_enter_non_spawnable_lp_at_pos(
                ctx,
                lp,
                player_pos,
                pre_4_0,
                &mut dirty_entered,
            )?;
        }
    }

    let active_lp_snap = ctx.quest_comp.info.progress.entered_level_plays.clone();
    for lp_id in active_lp_snap {
        if ctx.quest_comp.info.completed_level_plays.contains(&lp_id) {
            continue;
        }
        let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id) else {
            continue;
        };
        let mut reach_done = false;
        let mut dirty_pc = false;
        for node in nodes.iter() {
            if !is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, node.id) {
                continue;
            }
            if node.node_type != "ChildQuest" {
                continue;
            }
            let Some(cond) = quest_engine::get_child_condition_pub(&node.data) else {
                continue;
            };
            if json_str(cond.get("Type")) == Some("ReachArea")
                && is_player_within_reach_area(ctx, lp_id, &node.data, cond, player_pos)
            {
                complete_lp_child_quest(ctx, lp_id, node, true, &mut dirty_pc, None)?;
                reach_done = true;
            }
        }
        if dirty_pc && ctx.progress_comp.is_some() {
            ctx.save_progress_dirty()?;
        }
        if reach_done {
            step_level_play_tree(ctx, lp_id, &nodes, true, Some(player_pos))?;
        } else {
            for node in nodes.iter() {
                if node.node_type != "QuestFailed" {
                    continue;
                }
                if !is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, node.id)
                    && !is_lp_subtree_active(
                        ctx.progress_comp.as_deref(),
                        lp_id,
                        &nodes,
                        node.parent_id,
                    )
                {
                    continue;
                }
                let fail_reason = {
                    let mut lp_fail_timers = std::mem::take(&mut ctx.scene.lp_fail_timers);
                    let res = {
                        let mut qctx = ctx.as_quest_ctx();
                        quest_engine::eval_quest_failed_condition_for_bt_pub(
                            &mut qctx,
                            BtType::BtTypeLevelPlay,
                            lp_id,
                            node,
                            Some(player_pos),
                            &mut lp_fail_timers,
                        )
                    };
                    ctx.scene.lp_fail_timers = lp_fail_timers;
                    res?
                };
                if let Some(reason) = fail_reason {
                    if let Some(fa) = node.data.get("FinishActions") {
                        run_level_play_actions(ctx, lp_id, node.id, Some(fa), None);
                    }
                    on_bt_rollback(ctx, lp_id, node.id, reason)?;
                    break;
                }
            }
        }
    }

    if dirty_entered {
        ctx.save_quest_dirty()?;
    }
    Ok(())
}

fn clear_lp_bt_booted<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    dirty_pc: &mut bool,
) {
    let Some(pc) = ctx.progress_comp.as_deref_mut() else {
        return;
    };
    if pc.info.remove_claim(&format!("lp_bt:{lp_id}")) {
        *dirty_pc = true;
    }
}

fn clear_lp_awake_node<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    level_play_id: i32,
    node_id_filter: Option<i32>,
    pc_dirty: &mut bool,
) {
    let key = format!("lp_awake_node:{level_play_id}");
    if let Some(pc) = ctx.progress_comp.as_deref_mut() {
        let cur = pc.info.get_key_int(&key);
        if cur != 0 && node_id_filter.is_none_or(|nid| cur == i64::from(nid)) {
            pc.info.set_key_int(&key, 0);
            *pc_dirty = true;
        }
    }
}

fn is_lp_descendant_or_self(nodes: &[NodeEntry], node_id: i32, ancestor_id: i32) -> bool {
    if ancestor_id <= 0 {
        return true;
    }
    let mut cur = node_id;
    let mut depth = 0usize;
    while cur > 0 && depth < 64 {
        if cur == ancestor_id {
            return true;
        }
        let Some(node) = find_lp_node_by_id(nodes, cur) else {
            break;
        };
        cur = node.parent_id;
        depth += 1;
    }
    false
}

fn collect_entity_state_ids_in_map(map: &serde_json::Map<String, Value>, out: &mut Vec<i32>) {
    if matches!(
        json_str(map.get("Type")),
        Some("CheckEntityState" | "CompareEntityState")
    ) && let Some(eid) = json_int(map.get("EntityId"))
        && eid > 0
        && !out.contains(&eid)
    {
        out.push(eid);
    }
    if let Some(sub) = map.get("Condition") {
        collect_entity_state_ids_in_value(sub, out);
    }
    if let Some(Value::Array(arr)) = map.get("Conditions") {
        for item in arr {
            if let Some(eid) = json_int(item.get("EntityId"))
                && eid > 0
                && !out.contains(&eid)
            {
                out.push(eid);
            }
            collect_entity_state_ids_in_value(item, out);
        }
    }
}

fn collect_entity_state_ids_in_value(val: &Value, out: &mut Vec<i32>) {
    match val {
        Value::Object(map) => collect_entity_state_ids_in_map(map, out),
        Value::Array(arr) => {
            for item in arr {
                collect_entity_state_ids_in_value(item, out);
            }
        }
        _ => {}
    }
}

fn collect_check_entity_state_ids(node: &NodeEntry, out: &mut Vec<i32>) {
    if let Some(cond) = quest_engine::get_child_condition_pub(&node.data) {
        collect_entity_state_ids_in_map(cond, out);
    }
    if let Some(fcond) = node.data.get("FailedCondition") {
        collect_entity_state_ids_in_value(fcond, out);
    }
}

fn unmark_despawn_and_clear_sleep_runtime<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    sleep_ids: &[i32],
) {
    if sleep_ids.is_empty() {
        return;
    }
    let map_id = ctx.scene.instance_id;
    let mut unmarked_any = false;
    for &cid in sleep_ids {
        let multi_map = quest_actions::is_multi_map_entity(ctx.assets, i64::from(cid));
        if ctx
            .quest_comp
            .info
            .unmark_entity_shown_in_map(map_id, cid, multi_map)
        {
            unmarked_any = true;
        }
    }
    if unmarked_any {
        let _ = ctx.save_quest_dirty();
    }

    let sleep_net_ids: Vec<i64> = ctx
        .scene
        .entities
        .iter()
        .filter(|ent| {
            let cid = ent.config.config_id;
            cid > 0 && sleep_ids.contains(&cid)
        })
        .map(|ent| ent.net_id)
        .collect();
    if !sleep_net_ids.is_empty() {
        let removing_occupied = sleep_net_ids.iter().any(|&nid| {
            ctx.scene
                .entity(nid)
                .and_then(|s| s.vehicle.as_ref())
                .is_some_and(|v| v.occupied)
        });
        if removing_occupied && let Some(pc) = ctx.progress_comp.as_deref_mut() {
            crate::helpers::role::dismount_active_vehicle_with_dirty(
                ctx.sink,
                Some(ctx.scene),
                pc,
                ctx.assets,
                ctx.fs,
                ctx.basic_comp.player_id,
                ctx.dirty_saves.as_deref_mut(),
            );
        }
        for &nid in &sleep_net_ids {
            ctx.scene.player_range_states.remove(&nid);
            remove_entity_from_scene_and_notify(ctx, nid);
        }
    }

    cleanup_sleep_visibility_and_qte_state(ctx, sleep_ids, &sleep_net_ids);
}

fn cleanup_sleep_visibility_and_qte_state<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    sleep_ids: &[i32],
    sleep_net_ids: &[i64],
) {
    if sleep_ids.is_empty() && sleep_net_ids.is_empty() {
        return;
    }
    let map_id = ctx.scene.instance_id;
    let mut cleared_cooldown = false;
    let mut visibility_changed = false;
    let mut qte_ids: Vec<i64> = Vec::new();
    let mut qte_events: Vec<String> = vec!["LevelQteSuccess".to_owned(), "LevelQteFailure".to_owned()];

    for &cid in sleep_ids {
        if cid <= 0 {
            continue;
        }
        ctx.scene.instance.clear_respawn_cooldown(cid);
        cleared_cooldown = true;
        quest_actions::collect_entity_qte_ids_and_events(
            ctx.assets,
            map_id,
            cid,
            &mut qte_ids,
            &mut qte_events,
        );
        let multi_map = quest_actions::is_multi_map_entity(ctx.assets, i64::from(cid));
        let before_hidden = (
            ctx.quest_comp.info.world.hidden_entities.len(),
            ctx.quest_comp.info.world.scoped_hidden_entities.len(),
        );
        ctx.quest_comp.info.unhide_entity_in_map(map_id, cid, multi_map);
        if multi_map {
            ctx.quest_comp.info.unhide_entity_in_map(map_id, cid, false);
        }
        let after_hidden = (
            ctx.quest_comp.info.world.hidden_entities.len(),
            ctx.quest_comp.info.world.scoped_hidden_entities.len(),
        );
        if after_hidden != before_hidden {
            visibility_changed = true;
        }
        if ctx
            .quest_comp
            .info
            .unmark_entity_shown_in_map(map_id, cid, multi_map)
        {
            visibility_changed = true;
        }
    }
    if visibility_changed {
        let _ = ctx.save_quest_dirty();
    }
    if cleared_cooldown {
        let _ = ctx.save_scene_instance_dirty();
    }

    let has_any_qte = !qte_ids.is_empty();
    let other_qte_spawned = has_any_qte
        && ctx.scene.entities.iter().any(|ent| {
            let cid = ent.config.config_id;
            cid > 0
                && !sleep_ids.contains(&cid)
                && ctx
                    .assets
                    .find_level_entity(map_id, i64::from(cid))
                    .is_some_and(|cfg| quest_actions::is_qte_entity(ctx.assets, &cfg))
        });

    if let Some(pc) = ctx.progress_comp.as_deref_mut() {
        fn parse_qte_event_entity_id(key: &str) -> Option<(i64, &str)> {
            let rest = key
                .strip_prefix("ent_self_ev:")
                .or_else(|| key.strip_prefix("ent_evt:"))?;
            let (id_str, ev_name) = rest.split_once(':')?;
            let id = id_str.parse::<i64>().ok()?;
            Some((id, ev_name))
        }
        let matches_qte_or_trig = |key: &str| {
            if let Some((id, ev_name)) = parse_qte_event_entity_id(key)
                && qte_events.iter().any(|e| e == ev_name)
            {
                if sleep_ids.iter().any(|&cid| i64::from(cid) == id)
                    || sleep_net_ids.contains(&id)
                {
                    return true;
                }
                let live_other_qte = ctx.scene.entity(id).is_some_and(|ent| {
                    let cid = ent.config.config_id;
                    cid > 0
                        && ctx
                            .assets
                            .find_level_entity(map_id, i64::from(cid))
                            .is_some_and(|cfg| quest_actions::is_qte_entity(ctx.assets, &cfg))
                });
                if has_any_qte
                    && ev_name.starts_with("LevelQte")
                    && !live_other_qte
                    && ctx
                        .assets
                        .find_level_entity(map_id, id)
                        .is_none_or(|cfg| !quest_actions::is_qte_entity(ctx.assets, &cfg))
                {
                    return true;
                }
            }
            if sleep_ids.iter().any(|&cid| key == format!("trig:cnt:{cid}")) {
                return true;
            }
            qte_ids
                .iter()
                .any(|&qid| key == format!("qte:result:{qid}"))
        };
        let changed_i = pc.info.retain_key_ints(|e| !matches_qte_or_trig(&e.key));
        let changed_c = pc.info.retain_claims(|c| !matches_qte_or_trig(c));
        let mut qte_open_cleared = false;
        if has_any_qte && !other_qte_spawned && pc.info.get_key_int("qte:open") != 0 {
            pc.info.set_key_int("qte:open", 0);
            qte_open_cleared = true;
        }
        if qte_open_cleared || changed_i || changed_c {
            let _ = ctx.save_progress_dirty();
        }
    }
}

fn reset_lp_sleep_entities_on_fresh_enter<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp: &LevelPlayData,
    nodes: &[&NodeEntry],
) -> io::Result<()> {
    let mut cfg_ids = Vec::new();
    for r in lp.Data.Children.iter().chain(lp.Data.Reference.iter()) {
        if let Some(cid) = parse_lp_ref_id(r)
            && cid > 0
            && !cfg_ids.contains(&cid)
        {
            cfg_ids.push(cid);
        }
    }
    for node in nodes {
        let mut awake = Vec::new();
        sonoro_gamesv_data::lazy_flow_store::collect_awake_entity_ids(&node.data, &mut awake);
        for cid in awake {
            if cid > 0 && !cfg_ids.contains(&cid) {
                cfg_ids.push(cid);
            }
        }
    }
    let map_id = ctx.scene.instance_id;
    let mut active_quest_targets = HashSet::new();
    quest_engine::collect_active_quest_targets_in_map(
        ctx.assets,
        ctx.quest_comp,
        map_id,
        &mut active_quest_targets,
    );
    let resolved = ctx.assets.resolve_map_config_id(map_id);
    if resolved != map_id {
        quest_engine::collect_active_quest_targets_in_map(
            ctx.assets,
            ctx.quest_comp,
            resolved,
            &mut active_quest_targets,
        );
    }
    let sleep_ids: Vec<i32> = cfg_ids
        .into_iter()
        .filter(|&cid| {
            !active_quest_targets.contains(&cid)
                && ctx
                    .assets
                    .find_level_entity(map_id, i64::from(cid))
                    .is_some_and(|cfg| cfg.InSleep)
        })
        .collect();
    if sleep_ids.is_empty() {
        return Ok(());
    }
    clear_lp_persisted_entity_states_and_motion(ctx, &sleep_ids);
    unmark_despawn_and_clear_sleep_runtime(ctx, &sleep_ids);
    Ok(())
}

fn clear_entity_combat_and_destructible_progress(
    assets: &Assets,
    info: &mut sonoro_gamesv_fs::progress_info::ProgressInfo,
    map_id: i32,
    cfg_id: i64,
) -> (bool, bool) {
    if cfg_id <= 0 {
        return (false, false);
    }
    let map_cfg_id = assets.resolve_map_config_id(map_id);
    let multi_map = quest_actions::is_multi_map_entity(assets, cfg_id);
    let allow_unscoped = map_cfg_id <= 0 || !multi_map;

    let gear_key = format!("gear_hit:{cfg_id}");
    let dead_key = format!("entity_dead:{cfg_id}");
    let bc_active = format!("be_ctrl:active:{cfg_id}");
    let bc_show = format!("be_ctrl:show:{cfg_id}");
    let bc_hover = format!("be_ctrl:hover:{cfg_id}");
    let bc_throw = format!("be_ctrl:throw:{cfg_id}");
    let item_bb_prefix = format!("item_bb:{cfg_id}:");
    let dur_raw = format!("durability:m{map_id}:{cfg_id}");
    let dur_resolved = format!("durability:m{map_cfg_id}:{cfg_id}");
    let dur_unscoped = format!("durability:{cfg_id}");

    let bc_destroy = format!("be_ctrl:destroy:{cfg_id}");
    let exp_empty = format!("explore:durability_empty:{cfg_id}");
    let empty_raw = format!("durability_empty:m{map_id}:{cfg_id}");
    let empty_resolved = format!("durability_empty:m{map_cfg_id}:{cfg_id}");
    let empty_unscoped = format!("durability_empty:{cfg_id}");

    let had_destruction = info.get_key_int(&gear_key) != 0
        || info.get_key_int(&dead_key) != 0
        || info.has_claim(&bc_destroy)
        || info.has_claim(&exp_empty)
        || (map_id > 0 && info.has_claim(&empty_raw))
        || (map_cfg_id > 0 && info.has_claim(&empty_resolved))
        || (allow_unscoped && info.has_claim(&empty_unscoped));

    let changed_ints = info.retain_key_ints(|e| {
        let k = e.key.as_str();
        !(k == gear_key
            || k == dead_key
            || k == bc_active
            || k == bc_show
            || k == bc_hover
            || k == bc_throw
            || k.starts_with(&item_bb_prefix)
            || (map_id > 0 && k == dur_raw)
            || (map_cfg_id > 0 && k == dur_resolved)
            || (allow_unscoped && k == dur_unscoped))
    });
    let changed_claims = info.retain_claims(|raw| {
        let k = raw.as_str();
        !(k == bc_destroy
            || k == exp_empty
            || (map_id > 0 && k == empty_raw)
            || (map_cfg_id > 0 && k == empty_resolved)
            || (allow_unscoped && k == empty_unscoped))
    });
    (changed_ints || changed_claims, had_destruction)
}

fn clear_lp_persisted_entity_states_and_motion<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    entity_ids: &[i32],
) {
    if entity_ids.is_empty() {
        return;
    }
    let map_id = ctx.scene.instance_id;
    let mut cleared_state = false;
    let mut cleared_motion = false;
    for &eid in entity_ids {
        let eid64 = i64::from(eid);
        let multi_map = quest_actions::is_multi_map_entity(ctx.assets, eid64);
        if ctx
            .quest_comp
            .info
            .clear_entity_state_in_map(map_id, eid64, multi_map)
        {
            cleared_state = true;
        }
        if let Some(pc) = ctx.progress_comp.as_deref_mut() {
            if crate::helpers::entity_motion::clear_entity_motion_and_hook_progress(
                &mut pc.info,
                Some(ctx.assets),
                map_id,
                eid64,
            ) {
                cleared_motion = true;
            }
            let (changed_combat, had_destruction) =
                clear_entity_combat_and_destructible_progress(ctx.assets, &mut pc.info, map_id, eid64);
            if changed_combat {
                cleared_motion = true;
            }
            if had_destruction && eid > 0 {
                let before_hidden = ctx.quest_comp.info.world.hidden_entities.len()
                    + ctx.quest_comp.info.world.scoped_hidden_entities.len();
                ctx.quest_comp.info.unhide_entity_in_map(map_id, eid, multi_map);
                if multi_map {
                    ctx.quest_comp.info.unhide_entity_in_map(map_id, eid, false);
                }
                if ctx.quest_comp.info.world.hidden_entities.len()
                    + ctx.quest_comp.info.world.scoped_hidden_entities.len()
                    != before_hidden
                {
                    cleared_state = true;
                }
            }
        }
    }
    if cleared_state {
        let _ = ctx.save_quest_dirty();
    }
    if cleared_motion && ctx.progress_comp.is_some() {
        let _ = ctx.save_progress_dirty();
    }
}

fn collect_lp_preserved_awake_ids(
    nodes: &[NodeEntry],
    reset_node_ids: &[i32],
    progress_comp: Option<&PlayerProgressComponent>,
    lp_id: i32,
) -> HashSet<i32> {
    let mut preserved = HashSet::new();
    for node in nodes {
        if reset_node_ids.contains(&node.id) {
            continue;
        }
        let keep = is_lp_node_active(progress_comp, lp_id, node.id)
            || is_level_play_node_marked(progress_comp, lp_id, node.id);
        if keep {
            let mut awake = Vec::new();
            sonoro_gamesv_data::lazy_flow_store::collect_awake_entity_ids(&node.data, &mut awake);
            for cid in awake {
                if cid > 0 {
                    preserved.insert(cid);
                }
            }
        }
    }
    preserved
}

fn collect_lp_despawn_and_state_ids(
    assets: &Assets,
    lp_id: i32,
    nodes_to_reset: &[&NodeEntry],
    despawn_all_sleep_children: bool,
    preserved_awake_ids: &HashSet<i32>,
) -> (Vec<i32>, Vec<i32>) {
    let mut state_entity_ids = Vec::new();
    let mut despawn_cfg_ids = Vec::new();
    for node in nodes_to_reset {
        collect_check_entity_state_ids(node, &mut state_entity_ids);
        let mut awake = Vec::new();
        sonoro_gamesv_data::lazy_flow_store::collect_awake_entity_ids(&node.data, &mut awake);
        for cid in awake {
            if cid > 0
                && !preserved_awake_ids.contains(&cid)
                && !despawn_cfg_ids.contains(&cid)
            {
                despawn_cfg_ids.push(cid);
            }
        }
    }
    if despawn_all_sleep_children
        && let Some(lp) = assets.tables.level_play_data.get_data_by_id(&lp_id)
    {
        for child_key in lp.Data.Children.iter().chain(lp.Data.Reference.iter()) {
            let Some(cid) = parse_lp_ref_id(child_key) else {
                continue;
            };
            if cid > 0
                && !preserved_awake_ids.contains(&cid)
                && !despawn_cfg_ids.contains(&cid)
            {
                despawn_cfg_ids.push(cid);
            }
        }
    }
    (state_entity_ids, despawn_cfg_ids)
}

#[allow(clippy::too_many_arguments)]
fn batch_clear_lp_entity_progress(
    assets: &Assets,
    quest_comp: &mut PlayerQuestComponent,
    progress_info: &mut sonoro_gamesv_fs::progress_info::ProgressInfo,
    map_id: i32,
    clear_ids: &[i32],
) {
    if clear_ids.is_empty() {
        return;
    }
    let map_cfg_id = assets.resolve_map_config_id(map_id);
    let mut id_meta: std::collections::HashMap<i64, (bool, bool, bool)> =
        std::collections::HashMap::with_capacity(clear_ids.len());
    for &eid in clear_ids {
        if eid <= 0 {
            continue;
        }
        let eid64 = i64::from(eid);
        let multi_map = quest_actions::is_multi_map_entity(assets, eid64);
        quest_comp.info.clear_entity_state_in_map(map_id, eid64, multi_map);
        let allow_unscoped = map_cfg_id <= 0 || !multi_map;
        let is_hook = {
            use sonoro_gamesv_data::tables::entity_components::extra::ExtraKind;
            assets.find_level_entity(map_id, eid64).is_some_and(|lcfg| {
                lcfg.ComponentsData.has_extra(ExtraKind::HookLockPoint)
                    || assets
                        .find_template_config(&lcfg.BlueprintType)
                        .is_some_and(|tpl| tpl.ComponentsData.has_extra(ExtraKind::HookLockPoint))
            })
        };
        id_meta.insert(eid64, (multi_map, allow_unscoped, is_hook));
    }
    if id_meta.is_empty() {
        return;
    }

    let matches_motion_target = |rest: &str| -> bool {
        if let Some(after_m) = rest.strip_prefix('m')
            && let Some(colon) = after_m.find(':')
            && let Ok(scoped_map) = after_m[..colon].parse::<i32>()
        {
            if map_id > 0 && scoped_map != map_id {
                return false;
            }
            let tail = &after_m[colon + 1..];
            let end = tail.find(':').unwrap_or(tail.len());
            return tail[..end]
                .parse::<i64>()
                .ok()
                .is_some_and(|cid| id_meta.contains_key(&cid));
        }
        let end = rest.find(':').unwrap_or(rest.len());
        rest[..end]
            .parse::<i64>()
            .ok()
            .and_then(|cid| id_meta.get(&cid))
            .is_some_and(|&(_, allow_unscoped, _)| allow_unscoped)
    };

    let mut destroyed_eids: Vec<i32> = Vec::new();
    progress_info.retain_key_ints(|e| {
        let k = e.key.as_str();
        if let Some(tail) = k
            .strip_prefix("gear_hit:")
            .or_else(|| k.strip_prefix("entity_dead:"))
        {
            if let Ok(cid) = tail.parse::<i64>()
                && id_meta.contains_key(&cid)
            {
                if e.val != 0
                    && let Ok(c32) = i32::try_from(cid)
                    && !destroyed_eids.contains(&c32)
                {
                    destroyed_eids.push(c32);
                }
                return false;
            }
            return true;
        }
        if let Some(tail) = k
            .strip_prefix("be_ctrl:active:")
            .or_else(|| k.strip_prefix("be_ctrl:show:"))
            .or_else(|| k.strip_prefix("be_ctrl:hover:"))
            .or_else(|| k.strip_prefix("be_ctrl:throw:"))
            .or_else(|| k.strip_prefix("item_bb:").map(|s| s.split(':').next().unwrap_or(s)))
        {
            return !(tail.parse::<i64>().ok().is_some_and(|cid| id_meta.contains_key(&cid)));
        }
        if let Some(tail) = k.strip_prefix("durability:")
            && let Some((scoped_map, cid)) = parse_lp_scoped_map_and_id(tail)
            && let Some(&(_, allow_unscoped, _)) = id_meta.get(&cid)
        {
            let map_match = match scoped_map {
                Some(m) => (map_id > 0 && m == map_id) || (map_cfg_id > 0 && m == map_cfg_id),
                None => allow_unscoped,
            };
            if map_match {
                return false;
            }
        }
        for pfx in [
            "world_pos:",
            "quest_spline:",
            "quest_spline_active:",
            "scene_item_spline_active:",
            "scene_item_spline_cfg:",
            "scene_item_spline_status:",
            "scene_item_spline_opt:",
            "vehicle:spline_active:",
            "vehicle:spline:",
            "scene_item_move_target_active:",
            "scene_item_move_target:",
            "patrol:dir:",
        ] {
            if let Some(rest) = k.strip_prefix(pfx)
                && matches_motion_target(rest)
            {
                return false;
            }
        }
        if let Some(rest) = k
            .strip_prefix("hook_point:active:")
            .or_else(|| k.strip_prefix("hook_point:disabled:"))
            && let Ok(cid) = rest.parse::<i64>()
            && let Some(&(_, allow_unscoped, is_hook)) = id_meta.get(&cid)
            && (allow_unscoped || is_hook)
        {
            return false;
        }
        true
    });

    progress_info.retain_claims(|raw| {
        let k = raw.as_str();
        if let Some(tail) = k
            .strip_prefix("be_ctrl:destroy:")
            .or_else(|| k.strip_prefix("explore:durability_empty:"))
            && let Ok(cid) = tail.parse::<i64>()
            && id_meta.contains_key(&cid)
        {
            if let Ok(c32) = i32::try_from(cid)
                && !destroyed_eids.contains(&c32)
            {
                destroyed_eids.push(c32);
            }
            return false;
        }
        if let Some(tail) = k.strip_prefix("durability_empty:")
            && let Some((scoped_map, cid)) = parse_lp_scoped_map_and_id(tail)
            && let Some(&(_, allow_unscoped, _)) = id_meta.get(&cid)
        {
            let map_match = match scoped_map {
                Some(m) => (map_id > 0 && m == map_id) || (map_cfg_id > 0 && m == map_cfg_id),
                None => allow_unscoped,
            };
            if map_match {
                if let Ok(c32) = i32::try_from(cid)
                    && !destroyed_eids.contains(&c32)
                {
                    destroyed_eids.push(c32);
                }
                return false;
            }
        }
        for pfx in [
            "world_pos:",
            "quest_spline:",
            "quest_spline_active:",
            "scene_item_spline_active:",
            "scene_item_spline_cfg:",
            "scene_item_spline_status:",
            "scene_item_spline_opt:",
            "vehicle:spline_active:",
            "vehicle:spline:",
            "scene_item_move_target_active:",
            "scene_item_move_target:",
            "patrol:dir:",
        ] {
            if let Some(rest) = k.strip_prefix(pfx)
                && matches_motion_target(rest)
            {
                return false;
            }
        }
        if let Some(rest) = k
            .strip_prefix("hook_point:active:")
            .or_else(|| k.strip_prefix("hook_point:disabled:"))
            && let Ok(cid) = rest.parse::<i64>()
            && let Some(&(_, allow_unscoped, is_hook)) = id_meta.get(&cid)
            && (allow_unscoped || is_hook)
        {
            return false;
        }
        true
    });

    for eid in destroyed_eids {
        if let Some(&(multi_map, _, _)) = id_meta.get(&i64::from(eid)) {
            quest_comp.info.unhide_entity_in_map(map_id, eid, multi_map);
            if multi_map {
                quest_comp.info.unhide_entity_in_map(map_id, eid, false);
            }
        }
    }
}

fn parse_lp_scoped_map_and_id(tail: &str) -> Option<(Option<i32>, i64)> {
    if let Some(rest) = tail.strip_prefix('m')
        && let Some(colon) = rest.find(':')
    {
        let map_v = rest[..colon].parse::<i32>().ok()?;
        let cid = rest[colon + 1..].parse::<i64>().ok()?;
        return Some((Some(map_v), cid));
    }
    Some((None, tail.parse::<i64>().ok()?))
}

fn clear_lp_prejoin_rollback_state(
    assets: &Assets,
    quest_comp: &mut PlayerQuestComponent,
    mut progress_comp: Option<&mut PlayerProgressComponent>,
    lp_id: i32,
    map_id: i32,
    reset_node_ids: &[i32],
    nodes_to_reset: &[&NodeEntry],
    despawn_all_sleep_children: bool,
    preserved_awake_ids: &HashSet<i32>,
) {
    let (state_entity_ids, despawn_cfg_ids) = collect_lp_despawn_and_state_ids(
        assets,
        lp_id,
        nodes_to_reset,
        despawn_all_sleep_children,
        preserved_awake_ids,
    );
    let sleep_reset_ids: Vec<i32> = despawn_cfg_ids
        .iter()
        .copied()
        .filter(|&cid| {
            assets
                .is_entity_in_sleep(map_id, i64::from(cid))
                .unwrap_or(false)
        })
        .collect();

    let mut qte_ids: Vec<i64> = Vec::new();
    let mut qte_events: Vec<String> = vec!["LevelQteSuccess".to_owned(), "LevelQteFailure".to_owned()];
    for &cid in &sleep_reset_ids {
        if cid <= 0 {
            continue;
        }
        quest_actions::collect_entity_qte_ids_and_events(
            assets,
            map_id,
            cid,
            &mut qte_ids,
            &mut qte_events,
        );
        let multi_map = quest_actions::is_multi_map_entity(assets, i64::from(cid));
        quest_comp.info.unhide_entity_in_map(map_id, cid, multi_map);
        if multi_map {
            quest_comp.info.unhide_entity_in_map(map_id, cid, false);
        }
        quest_comp
            .info
            .unmark_entity_shown_in_map(map_id, cid, multi_map);
    }

    let mut clear_ids = state_entity_ids;
    for &cid in &sleep_reset_ids {
        if !clear_ids.contains(&cid) {
            clear_ids.push(cid);
        }
    }
    if let Some(pc) = progress_comp.as_deref_mut() {
        batch_clear_lp_entity_progress(assets, quest_comp, &mut pc.info, map_id, &clear_ids);
    } else {
        for &eid in &clear_ids {
            let eid64 = i64::from(eid);
            let multi_map = quest_actions::is_multi_map_entity(assets, eid64);
            quest_comp
                .info
                .clear_entity_state_in_map(map_id, eid64, multi_map);
        }
    }

    if let Some(pc) = progress_comp.as_deref_mut() {
        let awake_key = format!("lp_awake_node:{lp_id}");
        let awake_nid = pc.info.get_key_int(&awake_key) as i32;
        if awake_nid != 0 && (despawn_all_sleep_children || reset_node_ids.contains(&awake_nid)) {
            pc.info.set_key_int(&awake_key, 0);
        }
        let has_any_qte = !qte_ids.is_empty();
        let reset_nid_set: HashSet<i32> = reset_node_ids.iter().copied().collect();
        let sleep_reset_set: HashSet<i64> = sleep_reset_ids.iter().copied().map(i64::from).collect();
        let qte_set: HashSet<i64> = qte_ids.iter().copied().collect();
        let despawn_set: HashSet<i32> = despawn_cfg_ids.iter().copied().collect();
        let psp_pfx = format!("quest_psp:{lp_id}:");
        let sub_pfx = format!("quest_sub:{lp_id}:");
        let interact_pfx = format!("interact_done:{lp_id}:");
        let lp_interact_pfx = format!("lp_interact:{lp_id}:");
        let matches_prejoin_transient = |key: &str| {
            if let Some(nid_s) = key.strip_prefix(&psp_pfx).or_else(|| key.strip_prefix(&sub_pfx))
                && let Ok(nid) = nid_s.parse::<i32>()
                && reset_nid_set.contains(&nid)
            {
                return true;
            }
            if let Some(rest) = key.strip_prefix(&interact_pfx)
                && let Some((nid_s, _)) = rest.split_once(':')
                && let Ok(nid) = nid_s.parse::<i32>()
                && reset_nid_set.contains(&nid)
            {
                return true;
            }
            if let Some(rest) = key
                .strip_prefix("ent_self_ev:")
                .or_else(|| key.strip_prefix("ent_evt:"))
                && let Some((id_str, ev_name)) = rest.split_once(':')
                && let Ok(id) = id_str.parse::<i64>()
                && qte_events.iter().any(|e| e == ev_name)
            {
                if sleep_reset_set.contains(&id) {
                    return true;
                }
                if has_any_qte
                    && ev_name.starts_with("LevelQte")
                    && assets
                        .find_level_entity(map_id, id)
                        .is_none_or(|cfg| !quest_actions::is_qte_entity(assets, &cfg))
                {
                    return true;
                }
            }
            if let Some(cid_s) = key.strip_prefix("trig:cnt:")
                && let Ok(cid) = cid_s.parse::<i64>()
                && sleep_reset_set.contains(&cid)
            {
                return true;
            }
            if let Some(qid_s) = key.strip_prefix("qte:result:")
                && let Ok(qid) = qid_s.parse::<i64>()
                && qte_set.contains(&qid)
            {
                return true;
            }
            let is_lp_motion = key.starts_with("world_pos:")
                || key.starts_with("quest_spline")
                || key.starts_with("scene_item_spline")
                || key.starts_with("vehicle:spline_active:")
                || key.starts_with("scene_item_move_target_active:")
                || key.starts_with(&lp_interact_pfx);
            is_lp_motion
                && key
                    .split(':')
                    .skip(1)
                    .any(|seg| seg.parse::<i32>().ok().is_some_and(|cid| despawn_set.contains(&cid)))
        };
        pc.info.retain_key_ints(|e| !matches_prejoin_transient(&e.key));
        pc.info.retain_claims(|c| !matches_prejoin_transient(c));
        if despawn_all_sleep_children {
            let _ = clear_lp_progress_runtime_keys(&mut pc.info, lp_id);
        }
        if has_any_qte && pc.info.get_key_int("qte:open") != 0 {
            pc.info.set_key_int("qte:open", 0);
        }
    }
}

fn reset_lp_entities_on_cleanup<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    nodes_to_reset: &[&NodeEntry],
    despawn_all_sleep_children: bool,
    preserved_awake_ids: &HashSet<i32>,
) -> io::Result<()> {
    let mut cbs = quest_engine::action_callbacks::<S>();
    let (state_entity_ids, despawn_cfg_ids) = collect_lp_despawn_and_state_ids(
        ctx.assets,
        lp_id,
        nodes_to_reset,
        despawn_all_sleep_children,
        preserved_awake_ids,
    );

    let sleep_reset_ids: Vec<i32> = despawn_cfg_ids
        .iter()
        .copied()
        .filter(|&cid| {
            ctx.assets
                .is_entity_in_sleep(ctx.scene.instance_id, i64::from(cid))
                .unwrap_or(false)
        })
        .collect();

    {
        let map_id = ctx.scene.instance_id;
        let mut qctx = ctx.as_quest_ctx();
        for &eid in &state_entity_ids {
            if sleep_reset_ids.contains(&eid) {
                continue;
            }
            let eid64 = i64::from(eid);
            let multi_map = quest_actions::is_multi_map_entity(qctx.assets, eid64);
            let had_non_default = qctx
                .quest_comp
                .info
                .get_entity_state_in_map(map_id, eid64, multi_map)
                .is_some_and(|st| st != "关卡.Common.状态.常态" && st != "关卡.Common.状态.完成");
            let cleared = qctx
                .quest_comp
                .info
                .clear_entity_state_in_map(map_id, eid64, multi_map);
            if had_non_default || cleared {
                let _ = quest_actions::apply_entity_state_change_transient(
                    &mut qctx,
                    &mut cbs,
                    eid,
                    "关卡.Common.状态.常态",
                );
                let _ = qctx.save_quest_dirty();
            }
        }
    }
    let mut clear_ids = state_entity_ids;
    for &cid in &sleep_reset_ids {
        if !clear_ids.contains(&cid) {
            clear_ids.push(cid);
        }
    }
    clear_lp_persisted_entity_states_and_motion(ctx, &clear_ids);
    if despawn_cfg_ids.is_empty() {
        cleanup_sleep_visibility_and_qte_state(ctx, &sleep_reset_ids, &[]);
        return Ok(());
    }

    let sleep_net_ids: Vec<i64> = ctx
        .scene
        .entities
        .iter()
        .filter(|ent| {
            let cid = ent.config.config_id;
            cid > 0
                && despawn_cfg_ids.contains(&cid)
                && ctx
                    .assets
                    .find_level_entity(ctx.scene.instance_id, i64::from(cid))
                    .is_some_and(|cfg| cfg.InSleep)
        })
        .map(|ent| ent.net_id)
        .collect();
    let removing_occupied = sleep_net_ids.iter().any(|&nid| {
        ctx.scene
            .entity(nid)
            .and_then(|s| s.vehicle.as_ref())
            .is_some_and(|v| v.occupied)
    });
    if removing_occupied && let Some(pc) = ctx.progress_comp.as_deref_mut() {
        crate::helpers::role::dismount_active_vehicle_with_dirty(
            ctx.sink,
            Some(ctx.scene),
            pc,
            ctx.assets,
            ctx.fs,
            ctx.basic_comp.player_id,
            ctx.dirty_saves.as_deref_mut(),
        );
    }
    for &nid in &sleep_net_ids {
        remove_entity_from_scene_and_notify(ctx, nid);
    }
    cleanup_sleep_visibility_and_qte_state(ctx, &sleep_reset_ids, &sleep_net_ids);
    if let Some(pc) = ctx.progress_comp.as_deref_mut() {
        let matches_reset_motion = |key: &str| {
            let is_lp_motion = key.starts_with("world_pos:")
                || key.starts_with("quest_spline")
                || key.starts_with("scene_item_spline")
                || key.starts_with("vehicle:spline_active:")
                || key.starts_with("scene_item_move_target_active:")
                || key.starts_with(&format!("lp_interact:{lp_id}:"));
            is_lp_motion
                && despawn_cfg_ids.iter().any(|&cid| {
                    let s = cid.to_string();
                    key.ends_with(&format!(":{s}")) || key.contains(&format!(":{s}:"))
                })
        };
        let changed_i = pc.info.retain_key_ints(|e| !matches_reset_motion(&e.key));
        let changed_c = pc.info.retain_claims(|c| !matches_reset_motion(c));
        if changed_i || changed_c {
            let _ = ctx.save_progress_dirty();
        }
    }
    Ok(())
}

fn clear_lp_black_screen_if_open<S: PushSink + ?Sized>(
    scene: &mut Scene,
    sink: &mut S,
    is_rollback: bool,
) {
    let keep_fade = scene.client_black_screen_keep_after_tree_end
        || (is_rollback && scene.client_black_screen_keep_after_tree_rollback);
    if scene.client_black_screen_open
        && !keep_fade
        && !scene.has_any_active_blocking_flow()
        && !scene.is_scene_loading_or_transitioning()
        && !scene.has_any_paused_action_node()
    {
        scene.clear_client_black_screen_flags();
        scene.record_fade_out_pushed();
        sink.push(
            sonoro_proto::pb::FlowServerSkipNotify::MSG_ID,
            &sonoro_proto::pb::FlowServerSkipNotify {
                FadeOutScreen: true,
                ..Default::default()
            },
        );
    }
}

fn disable_level_play_with_reason<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    level_play_id: i32,
    is_rollback: bool,
) -> io::Result<()> {
    let lp_state_key = format!("lp_state:{level_play_id}");
    let mut pc_dirty = false;
    if let Some(pc) = ctx.progress_comp.as_deref_mut()
        && pc.info.get_key_int(&lp_state_key) != 0
    {
        pc.info.set_key_int(&lp_state_key, 0);
        pc_dirty = true;
    }
    ctx.scene
        .clear_server_rollback_enter_state(BtType::BtTypeLevelPlay, level_play_id);
    ctx.scene
        .clear_deferred_actions_for_bt(BtType::BtTypeLevelPlay, level_play_id);
    clear_lp_bt_booted(ctx, level_play_id, &mut pc_dirty);
    clear_lp_awake_node(ctx, level_play_id, None, &mut pc_dirty);
    if let Some(pc) = ctx.progress_comp.as_deref_mut()
        && clear_lp_progress_runtime_keys(&mut pc.info, level_play_id)
    {
        pc_dirty = true;
    }
    cancel_and_notify_all_lp_timers(ctx, level_play_id, true);
    restore_lp_added_player_buffs(ctx, level_play_id);
    run_lp_close_actions(ctx, level_play_id);
    let removed_dyn = clear_lp_scene_runtime_state(ctx.scene, level_play_id);
    push_removed_dynamic_interacts(ctx.sink, removed_dyn);
    quest_actions::clear_operation_restriction_on_scene(ctx.scene, ctx.sink);
    clear_lp_black_screen_if_open(ctx.scene, ctx.sink, is_rollback);

    let nodes = ctx
        .assets
        .level_play_nodes
        .get_owner_nodes(level_play_id)
        .unwrap_or_default();
    let node_refs: Vec<&NodeEntry> = nodes.iter().collect();
    for &node in &node_refs {
        if is_lp_node_active(ctx.progress_comp.as_deref(), level_play_id, node.id) {
            let mut qctx = ctx.as_quest_ctx();
            quest_engine::remove_do_interact_options_for_bt_node(
                &mut qctx,
                BtType::BtTypeLevelPlay,
                level_play_id,
                node.id,
            );
        }
        clear_lp_node_finished(ctx, level_play_id, node.id, &mut pc_dirty);
    }
    let _ = reset_lp_entities_on_cleanup(
        ctx,
        level_play_id,
        &node_refs,
        true,
        &HashSet::new(),
    );

    let mut dirty = false;
    if remove_int_value(
        &mut ctx.quest_comp.info.progress.entered_level_plays,
        level_play_id,
    ) {
        dirty = true;
        ctx.scene.sent_lp_bt_trees.remove(&level_play_id);
        ctx.sink.push(
            LevelPlayStateNotify::MSG_ID,
            &LevelPlayStateNotify {
                State: 0,
                CompleteNumber: 0,
                Id: level_play_id,
            },
        );
        ctx.sink.push(
            LeaveLevelPlayNotify::MSG_ID,
            &LeaveLevelPlayNotify { Id: level_play_id },
        );
    }
    if pc_dirty {
        ctx.save_progress_dirty()?;
    }
    if dirty {
        ctx.save_quest_dirty()?;
    }
    Ok(())
}

pub fn on_level_play_enabled<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    level_play_id: i32,
    enabled: bool,
) -> io::Result<()> {
    if level_play_id <= 0 {
        return Ok(());
    }
    if !enabled {
        return disable_level_play_with_reason(ctx, level_play_id, false);
    }
    let lp_state_key = format!("lp_state:{level_play_id}");

    let mut pc_dirty = false;
    if let Some(pc) = ctx.progress_comp.as_deref_mut()
        && pc.info.get_key_int(&lp_state_key) != 2
    {
        pc.info.set_key_int(&lp_state_key, 2);
        pc_dirty = true;
    }
    let mut dirty = false;
    if let Some(lp) = ctx
        .assets
        .tables
        .level_play_data
        .get_data_by_id(&level_play_id)
        .map(|c| c.into_owned())
        && matches_scene_instance(ctx.assets, &lp, ctx.scene.instance_id)
        && !ctx
            .quest_comp
            .info
            .completed_level_plays
            .contains(&level_play_id)
    {
        enter_and_start_level_play(ctx, &lp, current_player_pos(ctx), &mut dirty)?;
    }
    if pc_dirty && ctx.progress_comp.is_some() {
        ctx.save_progress_dirty()?;
    }
    if dirty {
        ctx.save_quest_dirty()?;
    }
    Ok(())
}

pub fn on_dynamic_interact<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    node_id: i32,
    entity_id: i64,
) -> io::Result<bool> {
    if lp_id <= 0 || ctx.quest_comp.info.completed_level_plays.contains(&lp_id) {
        return Ok(false);
    }
    let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id) else {
        return Ok(false);
    };
    let Some(node) = find_lp_node_by_id(&nodes, node_id).cloned() else {
        return Ok(false);
    };
    let cfg_id = ctx
        .scene
        .entity(entity_id)
        .map(|s| s.config.config_id)
        .unwrap_or_else(|| i32::try_from(entity_id).unwrap_or(0));
    let mut dirty_pc = false;

    if let Some(cond) = quest_engine::get_child_condition_pub(&node.data) {
        // HandInItems dynamic options only open ItemDeliverView; completion waits for HandInItemRequest.
        if json_str(cond.get("Type")) == Some("HandInItems") {
            return Ok(true);
        }
        let mut all_done = true;
        if cfg_id > 0
            && let Some(pc) = ctx.progress_comp.as_deref_mut()
            && pc
                .info
                .mark_claim(&format!("lp_interact:{lp_id}:{node_id}:{cfg_id}"))
        {
            dirty_pc = true;
        }
        if let Some(Value::Array(opts)) = cond.get("AddOptions")
            && opts.len() > 1
        {
            if let Some(pc) = ctx.progress_comp.as_deref() {
                let mut any_checked = false;
                for o in opts {
                    if let Value::Object(obj) = o
                        && let Some(eid) = json_int(obj.get("EntityId")).filter(|&e| e > 0)
                    {
                        any_checked = true;
                        if !pc
                            .info
                            .has_claim(&format!("lp_interact:{lp_id}:{node_id}:{eid}"))
                        {
                            all_done = false;
                            break;
                        }
                    }
                }
                if !any_checked && cfg_id == 0 {
                    all_done = false;
                }
            } else {
                all_done = false;
            }
        }
        if !all_done {
            if dirty_pc && ctx.progress_comp.is_some() {
                ctx.save_progress_dirty()?;
            }
            return Ok(true);
        }
    }

    complete_lp_child_quest(ctx, lp_id, &node, true, &mut dirty_pc, None)?;
    if dirty_pc && ctx.progress_comp.is_some() {
        ctx.save_progress_dirty()?;
    }
    step_level_play_tree(ctx, lp_id, &nodes, true, None)?;
    Ok(true)
}

pub fn on_var_changed<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    owner_id: i32,
    var_name: &str,
) -> io::Result<()> {
    let entered = ctx.quest_comp.info.progress.entered_level_plays.clone();
    for lp_id in entered {
        if ctx.quest_comp.info.completed_level_plays.contains(&lp_id) {
            continue;
        }
        if owner_id > 0 && owner_id != lp_id {
            continue;
        }
        let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id) else {
            continue;
        };
        let mut dirty_pc = false;
        let mut changed = false;
        for node in nodes.iter() {
            if !is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, node.id) {
                continue;
            }
            let Some(cond) = quest_engine::get_child_condition_pub(&node.data) else {
                continue;
            };
            if json_str(cond.get("Type")) != Some("ListenToEvent") {
                continue;
            }
            let Some(Value::Object(et)) = cond.get("EventType") else {
                continue;
            };
            if json_str(et.get("Type")) != Some("VarValueChange") {
                continue;
            }
            let want_name = json_str(et.get("VarName"))
                .or_else(|| json_str(et.get("Name")))
                .or_else(|| {
                    et.get("Var")
                        .and_then(Value::as_object)
                        .and_then(crate::helpers::quest_types::resolve_var_name)
                })
                .unwrap_or("");
            if !var_name.is_empty() && !want_name.is_empty() && want_name != var_name {
                continue;
            }
            complete_lp_child_quest(ctx, lp_id, node, true, &mut dirty_pc, None)?;
            changed = true;
        }
        if dirty_pc && ctx.progress_comp.is_some() {
            ctx.save_progress_dirty()?;
        }
        if changed {
            step_level_play_tree(ctx, lp_id, &nodes, true, None)?;
        }
    }
    evaluate_entered_level_play_trees(ctx, owner_id)
}

fn condition_has_any_entity_id(obj: &serde_json::Map<String, Value>) -> bool {
    if obj.contains_key("EntityId") || obj.contains_key("TargetEntityId") {
        return true;
    }
    if let Some(ev) = obj.get("EventType").and_then(Value::as_object)
        && condition_has_any_entity_id(ev)
    {
        return true;
    }
    for arr_key in ["Conditions", "Option"] {
        if let Some(arr) = obj.get(arr_key).and_then(Value::as_array)
            && arr
                .iter()
                .filter_map(Value::as_object)
                .any(condition_has_any_entity_id)
        {
            return true;
        }
    }
    false
}

fn condition_matches_tag_entity(obj: &serde_json::Map<String, Value>, target_eid: i32) -> bool {
    if let Some(eid) = json_int(obj.get("EntityId"))
        && (eid == 0 || eid == target_eid)
    {
        return true;
    }
    if let Some(teid) = json_int(obj.get("TargetEntityId"))
        && (teid == 0 || teid == target_eid)
    {
        return true;
    }
    if let Some(ev) = obj.get("EventType").and_then(Value::as_object)
        && condition_matches_tag_entity(ev, target_eid)
    {
        return true;
    }
    for arr_key in ["Conditions", "Option"] {
        if let Some(arr) = obj.get(arr_key).and_then(Value::as_array)
            && arr
                .iter()
                .filter_map(Value::as_object)
                .any(|c| condition_matches_tag_entity(c, target_eid))
        {
            return true;
        }
    }
    false
}

fn condition_mentions_entity(obj: &serde_json::Map<String, Value>, target_eid: i32) -> bool {
    if json_int(obj.get("EntityId")) == Some(target_eid)
        || json_int(obj.get("TargetEntityId")) == Some(target_eid)
    {
        return true;
    }
    if let Some(ev) = obj.get("EventType").and_then(Value::as_object)
        && condition_mentions_entity(ev, target_eid)
    {
        return true;
    }
    obj.get("Conditions")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter()
                .filter_map(Value::as_object)
                .any(|c| condition_mentions_entity(c, target_eid))
        })
}

pub fn on_entity_state_changed<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    entity_config_id: i32,
    state_name: &str,
) -> io::Result<()> {
    if entity_config_id > 0
        && ctx
            .quest_comp
            .info
            .has_finished_quest(crate::helpers::quest_engine::PROLOGUE_QUEST_ID)
    {
        let player_pos = current_player_pos(ctx);
        let mut candidates = Vec::new();
        for &idx in ctx
            .assets
            .indexes
            .level_play_indices_for_entity(entity_config_id)
            .iter()
            .chain(
                ctx.assets
                    .indexes
                    .level_play_indices_for_ref_entity(entity_config_id)
                    .iter(),
            )
        {
            let lp_id = ctx.assets.tables.level_play_data.items[idx as usize].LevelPlayId;
            if lp_id > 0 {
                let _ = append_unique_int(&mut candidates, lp_id);
            }
        }
        let mut dirty_entered = false;
        for lp_id in candidates {
            if ctx.quest_comp.info.completed_level_plays.contains(&lp_id)
                || ctx
                    .quest_comp
                    .info
                    .progress
                    .entered_level_plays
                    .contains(&lp_id)
            {
                continue;
            }
            let Some(lp) = ctx
                .assets
                .tables
                .level_play_data
                .get_data_by_id(&lp_id)
                .map(|c| c.into_owned())
            else {
                continue;
            };
            if lp.Data.Type == "Quest"
                || lp.Data.Key.starts_with("玩法样例")
                || !matches_scene_instance(ctx.assets, &lp, ctx.scene.instance_id)
            {
                continue;
            }
            let active_type = lp
                .Data
                .LevelPlayActive
                .as_ref()
                .map_or(0, |act| act.ActiveType);
            match active_type {
                // Action LPs activate explicitly when their LevelPlayEntityId transitions to 激活.
                1 if lp.Data.LevelPlayEntityId != entity_config_id
                    || state_name != "关卡.Common.状态.激活" =>
                {
                    continue;
                }
                4 => continue,
                2 if is_parkour_challenge_lp(lp_id)
                    && !condition::is_parkour_unlocked(&ctx.make_eval_context()) =>
                {
                    continue;
                }
                3 => {
                    let active_cond = lp
                        .Data
                        .LevelPlayActive
                        .as_ref()
                        .and_then(|act| act.ActiveCondition.as_ref());
                    if !eval_level_play_condition_block(ctx, lp_id, active_cond, player_pos) {
                        continue;
                    }
                }
                _ => {}
            }
            if !eval_level_play_open_condition(ctx, &lp, player_pos) {
                continue;
            }
            let mentions_entity = lp.Data.LevelPlayEntityId == entity_config_id
                || ctx
                    .assets
                    .level_play_nodes
                    .get_owner_nodes(lp_id)
                    .is_ok_and(|nodes| {
                        nodes.iter().any(|n| {
                            quest_engine::get_child_condition_pub(&n.data)
                                .is_some_and(|c| condition_mentions_entity(c, entity_config_id))
                        })
                    });
            if mentions_entity {
                ctx.scene.suppressed_auto_enter_lps.remove(&lp_id);
                ctx.scene.lp_rollback_history.remove(&lp_id);
                enter_and_start_level_play(ctx, &lp, player_pos, &mut dirty_entered)?;
            }
        }
        if dirty_entered {
            ctx.save_quest_dirty()?;
        }
    }

    let entered = ctx.quest_comp.info.progress.entered_level_plays.clone();
    let mut any_lp_changed = false;
    let is_tag_only = state_name.is_empty();
    let mut recheck_lp_ids = Vec::new();
    for lp_id in entered {
        if ctx.quest_comp.info.completed_level_plays.contains(&lp_id) {
            continue;
        }
        if let Some(lp) = ctx.assets.tables.level_play_data.get_data_by_id(&lp_id)
            && !matches_scene_instance(ctx.assets, &lp, ctx.scene.instance_id)
        {
            continue;
        }
        let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id) else {
            continue;
        };
        let mut dirty_pc = false;
        let mut changed = false;
        let mut needs_tree_eval = false;
        for node in nodes.iter() {
            if !is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, node.id) {
                continue;
            }
            if !is_tag_only
                && matches!(
                    node.node_type.as_str(),
                    "Condition" | "ConditionSelector" | "WaitCondition"
                )
            {
                needs_tree_eval = true;
            }
            let Some(cond) = quest_engine::get_child_condition_pub(&node.data) else {
                continue;
            };
            let ctype = json_str(cond.get("Type")).unwrap_or("");
            if ctype == "ListenToEvent"
                && let Some(Value::Object(et)) = cond.get("EventType")
                && json_str(et.get("Type")) == Some("EntityStateChange")
            {
                let eid = json_int(et.get("EntityId")).unwrap_or(0);
                let want_state = json_str(et.get("State")).unwrap_or("");
                if (eid == 0 || eid == entity_config_id)
                    && (want_state.is_empty() || want_state == state_name)
                {
                    complete_lp_child_quest(ctx, lp_id, node, true, &mut dirty_pc, None)?;
                    changed = true;
                }
            } else if matches!(
                ctype,
                "CheckEntityState"
                    | "CompareEntityState"
                    | "DetectCombatState2"
                    | "WaitBattleCondition"
                    | "CheckTargetBattleAttribute"
                    | "WaitCondition"
            ) {
                let relevant = if is_tag_only {
                    entity_config_id > 0
                        && (condition_matches_tag_entity(cond, entity_config_id)
                            || !condition_has_any_entity_id(cond))
                } else {
                    true
                };
                if relevant {
                    needs_tree_eval = true;
                }
            }
        }
        if dirty_pc && ctx.progress_comp.is_some() {
            ctx.save_progress_dirty()?;
        }
        if changed {
            any_lp_changed = true;
            step_level_play_tree(ctx, lp_id, &nodes, true, None)?;
        } else if needs_tree_eval {
            recheck_lp_ids.push(lp_id);
        }
    }
    if !is_tag_only || any_lp_changed {
        return evaluate_entered_level_play_trees(ctx, 0);
    }
    for lp_id in recheck_lp_ids {
        if !ctx.quest_comp.info.completed_level_plays.contains(&lp_id)
            && let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id)
        {
            step_level_play_tree(ctx, lp_id, &nodes, true, None)?;
        }
    }
    Ok(())
}

pub fn on_condition_state_changed<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
) -> io::Result<()> {
    evaluate_entered_level_play_trees(ctx, 0)
}

pub fn step_entered_tree_by_id<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
) -> io::Result<()> {
    if lp_id <= 0 || ctx.quest_comp.info.completed_level_plays.contains(&lp_id) {
        return Ok(());
    }
    if ctx.scene.lp_post_load_sync_pending
        || ctx
            .quest_comp
            .login_restore
            .reenter_level_play_blocks
            .iter()
            .any(|(id, _, _)| *id == lp_id)
    {
        return Ok(());
    }
    if !ctx.quest_comp.info.progress.entered_level_plays.contains(&lp_id) {
        return Ok(());
    }
    if let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id) {
        step_level_play_tree(ctx, lp_id, &nodes, true, None)?;
    }
    Ok(())
}

pub fn on_bt_timer_end<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
) -> io::Result<bool> {
    on_bt_timer_end_with_type(ctx, lp_id, "")
}

/// TimerEndRequest `{TimerType}`: a client timer ran out; only finishes matching timer nodes
/// so e.g. a `CountDownTimer` doesn't complete an unrelated `CountDownChallenge` node.
pub fn on_bt_timer_end_with_type<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    timer_type: &str,
) -> io::Result<bool> {
    if lp_id <= 0 || ctx.quest_comp.info.completed_level_plays.contains(&lp_id) {
        return Ok(false);
    }
    if !ctx
        .quest_comp
        .info
        .progress
        .entered_level_plays
        .contains(&lp_id)
        && let Some(lp) = ctx.assets.tables.level_play_data.get_data_by_id(&lp_id)
        && !matches_scene_instance(ctx.assets, &lp, ctx.scene.instance_id)
    {
        return Ok(false);
    }
    let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id) else {
        return Ok(false);
    };
    let mut dirty_pc = false;
    let mut progressed = false;
    for node in nodes.iter() {
        if node.node_type != "ChildQuest" {
            continue;
        }
        if !is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, node.id) {
            continue;
        }
        let Some(cond) = quest_engine::get_child_condition_pub(&node.data) else {
            continue;
        };
        let ctype = json_str(cond.get("Type")).unwrap_or("");
        if ctype == "Timer" || ctype == "WaitTime" {
            if !timer_type.is_empty() {
                match cond.get("TimerType").and_then(Value::as_str) {
                    Some(node_timer) if node_timer != timer_type => continue,
                    None if ctype == "WaitTime" && timer_type != "WaitTime" => continue,
                    _ => {}
                }
            }
            complete_lp_child_quest(ctx, lp_id, node, true, &mut dirty_pc, None)?;
            progressed = true;
            break;
        }
    }
    if dirty_pc && ctx.progress_comp.is_some() {
        ctx.save_progress_dirty()?;
    }
    if progressed {
        step_level_play_tree(ctx, lp_id, &nodes, true, None)?;
        return Ok(true);
    }
    let mut matched_fail_node_id: Option<i32> = None;
    for node in nodes.iter() {
        if node.node_type != "QuestFailed" {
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
        let key_id = quest_engine::tree::encode_fail_timer_key(
            node.id,
            quest_engine::tree::FailTimerKind::Main,
        );
        let has_fail_timer = ctx.scene.lp_fail_timers.contains(lp_id, key_id)
            || ctx.scene.lp_fail_timers.contains(lp_id, node.id);
        let node_active = is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, node.id);
        if !has_fail_timer && !node_active {
            continue;
        }
        let expected_timer_type = quest_engine::tree::fail_timer_type_for_kind(
            &node.data,
            quest_engine::tree::FailTimerKind::Main,
        );
        if !timer_type.is_empty() && expected_timer_type != timer_type {
            continue;
        }
        matched_fail_node_id = Some(node.id);
        break;
    }
    if let Some(fail_node_id) = matched_fail_node_id {
        let key_id = quest_engine::tree::encode_fail_timer_key(
            fail_node_id,
            quest_engine::tree::FailTimerKind::Main,
        );
        ctx.scene.lp_fail_timers.cancel(lp_id, key_id);
        ctx.scene.lp_fail_timers.cancel(lp_id, fail_node_id);
        if let Some(fnode) = find_lp_node_by_id(&nodes, fail_node_id)
            && let Some(fa) = fnode.data.get("FinishActions")
        {
            let push_fail_events = ctx.scene.sent_lp_bt_trees.contains(&lp_id);
            if push_fail_events
                && let Some(acts) = fa.as_array()
                && !acts.is_empty()
            {
                let mut qctx = ctx.as_quest_ctx();
                let _ = quest_engine::triggers::push_bt_level_events_first_slice(
                    &mut qctx,
                    BtType::BtTypeLevelPlay,
                    lp_id,
                    fail_node_id,
                    GameCtxType::FailedNodeAction,
                    acts,
                );
            }
            run_level_play_actions_with_level_event_ctx(
                ctx,
                lp_id,
                fail_node_id,
                Some(fa),
                None,
                push_fail_events.then_some(GameCtxType::FailedNodeAction),
            );
        }
        on_bt_rollback(ctx, lp_id, fail_node_id, FailReason::TimeoutFail)?;
        return Ok(true);
    }
    Ok(false)
}

pub fn on_level_sequence_mark_reached<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    entity_config_id: i32,
    mark: &str,
) -> io::Result<()> {
    let entered_snap = ctx.quest_comp.info.progress.entered_level_plays.clone();
    for lp_id in entered_snap {
        if ctx.quest_comp.info.completed_level_plays.contains(&lp_id) {
            continue;
        }
        let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id) else {
            continue;
        };
        let mut dirty_pc = false;
        let mut changed = false;
        for node in nodes.iter() {
            if !is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, node.id) {
                continue;
            }
            let Some(cond) = quest_engine::get_child_condition_pub(&node.data) else {
                continue;
            };
            if json_str(cond.get("Type")) != Some("WaitUntilLevelSequenceReachMark") {
                continue;
            }
            let eid = json_int(cond.get("EntityId")).unwrap_or(0);
            let want_mark = json_str(cond.get("Mark")).unwrap_or("");
            if (eid == 0 || eid == entity_config_id)
                && (want_mark.is_empty() || want_mark == mark)
            {
                complete_lp_child_quest(ctx, lp_id, node, true, &mut dirty_pc, None)?;
                changed = true;
            }
        }
        if dirty_pc && ctx.progress_comp.is_some() {
            ctx.save_progress_dirty()?;
        }
        if changed {
            step_level_play_tree(ctx, lp_id, &nodes, true, None)?;
        }
    }
    Ok(())
}

pub fn on_give_up_level_play<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    node_id: i32,
) -> io::Result<()> {
    if lp_id <= 0 || ctx.quest_comp.info.completed_level_plays.contains(&lp_id) {
        return Ok(());
    }
    if let Some(pc) = ctx.progress_comp.as_deref_mut() {
        crate::helpers::role::dismount_active_vehicle_with_dirty(
            ctx.sink,
            Some(ctx.scene),
            pc,
            ctx.assets,
            ctx.fs,
            ctx.basic_comp.player_id,
            ctx.dirty_saves.as_deref_mut(),
        );
    }
    restore_lp_added_player_buffs(ctx, lp_id);
    let nodes = ctx
        .assets
        .level_play_nodes
        .get_owner_nodes(lp_id)
        .unwrap_or_default();
    let fail_node = if node_id > 0 {
        find_lp_node_by_id(&nodes, node_id)
    } else {
        nodes.iter().find(|n| {
            n.node_type == "QuestFailed"
                && is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, n.id)
                && n.data
                    .get("FailedCondition")
                    .and_then(|fc| fc.get("CanGiveUp"))
                    .and_then(Value::as_bool)
                    == Some(true)
        })
    };
    if let Some(fnode) = fail_node
        && let Some(Value::Array(items)) = fnode.data.get("FinishActions")
        && !items.is_empty()
    {
        let mut cbs = quest_engine::action_callbacks::<S>();
        cbs.bt_type = BtType::BtTypeLevelPlay;
        cbs.defer_flow_transition = true;
        let mut qctx = ctx.as_quest_ctx();
        let _ = quest_actions::execute_action_list(&mut qctx, &mut cbs, lp_id, fnode.id, items);
        step_level_play_tree(ctx, lp_id, &nodes, true, current_player_pos(ctx))?;
        if ctx.quest_comp.info.completed_level_plays.contains(&lp_id) {
            return Ok(());
        }
    }
    on_bt_rollback_with_select(
        ctx,
        lp_id,
        fail_node.map_or(node_id, |n| n.id),
        FailReason::GiveUpFail,
        2,
    )
}

pub fn on_bt_rollback<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    fail_node_id: i32,
    reason: FailReason,
) -> io::Result<()> {
    on_bt_rollback_with_select(ctx, lp_id, fail_node_id, reason, 2)
}

pub fn on_bt_rollback_with_select<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    fail_node_id: i32,
    reason: FailReason,
    select: i32,
) -> io::Result<()> {
    let Some(_rb_guard) = LpRollbackGuard::try_enter(lp_id) else {
        return Ok(());
    };
    if lp_id <= 0 || ctx.quest_comp.info.completed_level_plays.contains(&lp_id) {
        return Ok(());
    }
    let now_ms = now_millis();
    let (prev_lp, prev_fn, prev_ms) = ctx.scene.last_lp_rollback;
    let last_rapid = prev_lp == lp_id
        && prev_fn == fail_node_id
        && now_ms.saturating_sub(prev_ms) < 2_000;
    let (hist_rapid, next_win_start, next_count) =
        match ctx.scene.lp_rollback_history.get(&lp_id).copied() {
            Some((h_fn, h_last_ms, h_win_start, h_count))
                if now_ms.saturating_sub(h_win_start) <= 15_000 =>
            {
                let same_node_rapid =
                    h_fn == fail_node_id && now_ms.saturating_sub(h_last_ms) < 2_500;
                let too_many_in_window = h_count >= 3;
                (
                    same_node_rapid || too_many_in_window,
                    h_win_start,
                    h_count.saturating_add(1),
                )
            }
            _ => (false, now_ms, 1),
        };
    if last_rapid || hist_rapid {
        ctx.scene.suppressed_auto_enter_lps.insert(lp_id);
        ctx.scene.lp_rollback_history.remove(&lp_id);
        disable_level_play_with_reason(ctx, lp_id, true)?;
        revive_wiped_party_after_lp_rollback(ctx, reason, None);
        return Ok(());
    }

    if reason != FailReason::GiveUpFail {
        ctx.scene.last_server_rollback_lp_id = lp_id;
        ctx.scene.rollback_enter_lp_ckpt_id = 0;
        ctx.scene.last_server_rollback_ms = now_ms;
    } else {
        ctx.scene
            .clear_server_rollback_enter_state(BtType::BtTypeLevelPlay, lp_id);
    }
    restore_lp_added_player_buffs(ctx, lp_id);
    cancel_and_notify_all_lp_timers(ctx, lp_id, true);
    if let Some(pc) = ctx.progress_comp.as_deref_mut() {
        let _ = clear_lp_progress_runtime_keys(&mut pc.info, lp_id);
    }
    let removed_dyn = clear_lp_scene_runtime_state(ctx.scene, lp_id);
    push_removed_dynamic_interacts(ctx.sink, removed_dyn);
    ctx.scene.release_occupations_for_tree_bt(
        BtType::BtTypeLevelPlay,
        lp_id,
        crate::helpers::quest_types::bt_tree_inc_id(BtType::BtTypeLevelPlay, lp_id),
    );
    ctx.scene.clear_save_nodes_for_bt(BtType::BtTypeLevelPlay, lp_id);
    ctx.scene.clear_action_node_progress_for_bt(BtType::BtTypeLevelPlay, lp_id);
    ctx.scene.clear_deferred_actions_for_bt(BtType::BtTypeLevelPlay, lp_id);
    ctx.scene.clear_lp_killed_entities(lp_id);
    ctx.scene
        .clear_repeater_state_for_bt(BtType::BtTypeLevelPlay, lp_id);
    ctx.scene
        .clear_fix_actions_for_bt(BtType::BtTypeLevelPlay, lp_id);
    ctx.scene
        .clear_stuck_checks_for_bt(BtType::BtTypeLevelPlay, lp_id);
    clear_lp_black_screen_if_open(ctx.scene, ctx.sink, true);

    let nodes = ctx
        .assets
        .level_play_nodes
        .get_owner_nodes(lp_id)
        .unwrap_or_default();
    let seq_of = |nid: i32| -> Option<usize> { nodes.iter().position(|n| n.id == nid) };
    let fail_seq = if fail_node_id > 0 {
        seq_of(fail_node_id)
    } else {
        None
    };
    let allow_temp_ckpt = crate::helpers::save_block::should_allow_temp_checkpoint(
        (fail_node_id > 0)
            .then(|| find_lp_node_by_id(&nodes, fail_node_id))
            .flatten(),
    );
    let mut latest_ckpt_id = if fail_node_id > 0 {
        crate::helpers::save_block::find_enclosing_checkpoint(
            &nodes,
            fail_node_id,
            allow_temp_ckpt,
        )
        .unwrap_or(0)
    } else {
        0
    };
    let mut latest_ckpt_seq: Option<usize> =
        (latest_ckpt_id > 0).then(|| seq_of(latest_ckpt_id)).flatten();
    if latest_ckpt_id == 0 {
        for (nseq, node) in nodes.iter().enumerate() {
            if !is_level_play_node_marked(ctx.progress_comp.as_deref(), lp_id, node.id)
                && !is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, node.id)
                && !ctx.progress_comp.as_deref().is_some_and(|pc| {
                    pc.info.has_claim(&lp_key("lp_save_entered", lp_id, node.id))
                })
                && !is_lp_subtree_active(ctx.progress_comp.as_deref(), lp_id, &nodes, node.id)
            {
                continue;
            }
            if node.data.get("SaveConfig").is_some_and(|v| !v.is_null())
                && (allow_temp_ckpt || !crate::helpers::save_block::is_temp_save_block(&nodes, node.id))
                && fail_seq.is_none_or(|fs| nseq <= fs)
                && latest_ckpt_seq.is_none_or(|bs| nseq > bs)
            {
                latest_ckpt_id = node.id;
                latest_ckpt_seq = Some(nseq);
            }
        }
    }
    if reason != FailReason::GiveUpFail && ctx.scene.last_server_rollback_lp_id == lp_id {
        ctx.scene.rollback_enter_lp_ckpt_id = latest_ckpt_id;
    }
    if (latest_ckpt_id == 0 || reason == FailReason::GiveUpFail) && reason != FailReason::DefaultFail {
        if reason == FailReason::GiveUpFail {
            let is_quest_lp = ctx
                .assets
                .tables
                .level_play_data
                .get_data_by_id(&lp_id)
                .is_some_and(|lp| lp.Data.Type == "Quest");
            if !is_quest_lp {
                ctx.scene.suppressed_auto_enter_lps.insert(lp_id);
            }
            if let Some(pc) = ctx.progress_comp.as_deref_mut() {
                crate::helpers::role::dismount_active_vehicle_with_dirty(
                    ctx.sink,
                    Some(ctx.scene),
                    pc,
                    ctx.assets,
                    ctx.fs,
                    ctx.basic_comp.player_id,
                    ctx.dirty_saves.as_deref_mut(),
                );
            }
            for node in nodes.iter() {
                if (!is_level_play_node_marked(ctx.progress_comp.as_deref(), lp_id, node.id)
                    && !is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, node.id)
                    && !ctx.progress_comp.as_deref().is_some_and(|pc| {
                        pc.info.has_claim(&lp_key("lp_save_entered", lp_id, node.id))
                    })
                    && !is_lp_subtree_active(ctx.progress_comp.as_deref(), lp_id, &nodes, node.id))
                    || node.data.get("SaveConfig").is_none_or(Value::is_null)
                {
                    continue;
                }
                if let Some(acts) = node
                    .data
                    .get("SaveConfig")
                    .and_then(|sc| sc.get("EnterActions"))
                    .and_then(Value::as_array)
                {
                    let mut qctx = ctx.as_quest_ctx();
                    let mut cbs = quest_engine::action_callbacks();
                    cbs.bt_type = BtType::BtTypeLevelPlay;
                    cbs.bt_level_event = Some(crate::scene::PendingBtLevelEventMeta {
                        ctx_type: GameCtxType::CompositionEnterAction,
                        full_actions: acts.clone(),
                        start_offset: 0,
                        condition_index: None,
                    });
                    let _ = quest_engine::triggers::push_bt_level_events_first_slice(
                        &mut qctx,
                        BtType::BtTypeLevelPlay,
                        lp_id,
                        node.id,
                        GameCtxType::CompositionEnterAction,
                        acts,
                    );
                    let _ = quest_actions::execute_action_list(
                        &mut qctx,
                        &mut cbs,
                        lp_id,
                        node.id,
                        acts,
                    );
                }
            }
            let mut dirty_pc = false;
            clear_lp_awake_node(ctx, lp_id, None, &mut dirty_pc);
            let mut reset_nodes = Vec::new();
            for node in nodes.iter() {
                set_lp_node_active(ctx, lp_id, node.id, false, &mut dirty_pc);
                clear_lp_node_finished(ctx, lp_id, node.id, &mut dirty_pc);
                reset_nodes.push(node);
            }
            let _ = reset_lp_entities_on_cleanup(
                ctx,
                lp_id,
                &reset_nodes,
                false,
                &HashSet::new(),
            );
            if dirty_pc && ctx.progress_comp.is_some() {
                ctx.save_progress_dirty()?;
            }
        }
        if reason != FailReason::GiveUpFail {
            ctx.scene
                .lp_rollback_history
                .insert(lp_id, (fail_node_id, now_ms, next_win_start, next_count));
        }
        disable_level_play_with_reason(ctx, lp_id, true)?;
        revive_wiped_party_after_lp_rollback(ctx, reason, None);
        return Ok(());
    }

    let (teleported, force_closed_node_id, revive_target) =
        apply_rollback_teleport_if_any(ctx, &nodes, fail_node_id, latest_ckpt_id)?;
    let post_pos = current_player_pos(ctx);
    let still_immediately_failed = if !teleported
        && fail_node_id > 0
        && matches!(
            reason,
            FailReason::DefaultFail
                | FailReason::OutRangeFail
                | FailReason::TransferFail
                | FailReason::LeaveInstFail
        )
        && let Some(fail_node) = find_lp_node_by_id(&nodes, fail_node_id)
    {
        ctx.scene.mark_save_node_entered_for_bt(
            BtType::BtTypeLevelPlay,
            lp_id,
            fail_node_id + 1_000_000_000,
        );
        ctx.scene.mark_save_node_entered_for_bt(
            BtType::BtTypeLevelPlay,
            lp_id,
            fail_node_id + 1_500_000_000,
        );
        let mut dummy_timers = crate::schedulers::quest_timer_queue::QuestTimerQueue::default();
        let eval_res = {
            let mut qctx = ctx.as_quest_ctx();
            quest_engine::eval_quest_failed_condition_for_bt_pub(
                &mut qctx,
                BtType::BtTypeLevelPlay,
                lp_id,
                fail_node,
                post_pos,
                &mut dummy_timers,
            )?
        };
        ctx.scene
            .clear_save_nodes_for_bt(BtType::BtTypeLevelPlay, lp_id);
        eval_res.is_some()
            || (reason == FailReason::OutRangeFail && dummy_timers.contains(lp_id, fail_node_id))
    } else {
        false
    };
    if still_immediately_failed {
        ctx.scene.suppressed_auto_enter_lps.insert(lp_id);
        disable_level_play_with_reason(ctx, lp_id, true)?;
        revive_wiped_party_after_lp_rollback(ctx, reason, revive_target);
        return Ok(());
    }

    let mut dirty_pc = false;
    let mut reset_nodes = Vec::new();
    let mut preserved_awake_ids = HashSet::new();
    for (nseq, node) in nodes.iter().enumerate() {
        let was_active = is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, node.id);
        let in_reset_subtree = match (latest_ckpt_id, latest_ckpt_seq) {
            (cid, Some(cseq)) if cid > 0 => {
                is_lp_descendant_or_self(&nodes, node.id, cid) || nseq >= cseq
            }
            _ => true,
        };
        if was_active {
            let mut qctx = ctx.as_quest_ctx();
            quest_engine::remove_do_interact_options_for_bt_node(
                &mut qctx,
                BtType::BtTypeLevelPlay,
                lp_id,
                node.id,
            );
            set_lp_node_active(ctx, lp_id, node.id, false, &mut dirty_pc);
        }
        if in_reset_subtree {
            clear_lp_node_finished(ctx, lp_id, node.id, &mut dirty_pc);
            clear_lp_awake_node(ctx, lp_id, Some(node.id), &mut dirty_pc);
            reset_nodes.push(node);
        } else if let Some(arr) = node.data.get("EnterActions").and_then(Value::as_array) {
            for act in arr {
                if json_str(act.get("Name")) == Some("AwakeEntity")
                    && let Some(ids) = act
                        .get("Params")
                        .and_then(|p| p.get("EntityIds"))
                        .and_then(Value::as_array)
                {
                    for v in ids {
                        if let Some(cid) = json_int(Some(v))
                            && cid > 0
                        {
                            preserved_awake_ids.insert(cid);
                        }
                    }
                }
            }
        }
    }
    let _ = reset_lp_entities_on_cleanup(
        ctx,
        lp_id,
        &reset_nodes,
        false,
        &preserved_awake_ids,
    );
    if dirty_pc && ctx.progress_comp.is_some() {
        ctx.save_progress_dirty()?;
    }

    if ensure_lp_bt_tree_synced(ctx, lp_id, &nodes) {
        let is_rollback_pos = select == 1 || teleported;
        let is_silent_auto_loop = !is_rollback_pos
            && reason == FailReason::DefaultFail
            && fail_node_id > 0
            && find_lp_node_by_id(&nodes, fail_node_id).is_some_and(|n| {
                json_bool(n.data.get("AutoFailed")).unwrap_or(false)
                    && n.data.get("FailedCondition").is_none_or(Value::is_null)
            });
        let tree_inc_id =
            crate::helpers::quest_types::bt_tree_inc_id(BtType::BtTypeLevelPlay, lp_id);
        if !is_silent_auto_loop {
            ctx.sink.push(
                BtRollbackStartNotify::MSG_ID,
                &BtRollbackStartNotify {
                    TreeOwnerId: lp_id,
                    TreeIncId: tree_inc_id,
                    IsRollbackSubLevel: false,
                    IsRollbackPos: is_rollback_pos,
                },
            );
        }
        ctx.sink.push(
            BtRollbackNotify::MSG_ID,
            &BtRollbackNotify {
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
                FailReason: Some(reason),
                TreeIncId: tree_inc_id,
                TreeOwnerId: lp_id,
                FailNodeId: fail_node_id,
            },
        );
        revive_wiped_party_after_lp_rollback(ctx, reason, revive_target);
        let rollback_tree_info = build_level_play_tree_info(ctx, lp_id, &nodes);
        ctx.sink.push(
            BtRollbackInfoNotify::MSG_ID,
            &BtRollbackInfoNotify {
                TreeInfo: Some(rollback_tree_info),
                TreeOwnerId: lp_id,
                TreeIncId: tree_inc_id,
            },
        );
    }

    ctx.scene.last_lp_rollback = (lp_id, fail_node_id, now_ms);
    ctx.scene
        .lp_rollback_history
        .insert(lp_id, (fail_node_id, now_ms, next_win_start, next_count));
    if !nodes.is_empty() {
        step_level_play_tree(ctx, lp_id, &nodes, true, current_player_pos(ctx))?;
    }
    Ok(())
}

type RevivePoseTarget = ([f32; 3], Option<[f32; 3]>, Option<[f32; 3]>);

fn revive_wiped_party_after_lp_rollback<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    reason: FailReason,
    revive_target: Option<RevivePoseTarget>,
) {
    if (reason == FailReason::CharacterDieFail
        || crate::helpers::role::is_cur_formation_wiped(ctx.scene))
        && let Some(role_comp) = ctx.role_comp.as_deref_mut()
    {
        let _ = crate::helpers::role::push_revive_notify_and_heal_with_dirty(
            ctx.sink,
            ctx.scene,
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
}

fn apply_rollback_teleport_if_any<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    nodes: &[NodeEntry],
    fail_node_id: i32,
    ckpt_id: i32,
) -> io::Result<(bool, i32, Option<RevivePoseTarget>)> {
    let failed_tp = (fail_node_id > 0)
        .then(|| find_lp_node_by_id(nodes, fail_node_id))
        .flatten()
        .and_then(|n| n.data.get("FailedCondition"))
        .and_then(|fc| fc.get("FailedTeleport"))
        .and_then(Value::as_object);
    let mut target_pos: Option<[f32; 3]> = None;
    let mut target_rot: Option<[f32; 3]> = None;
    let mut flip_grav = false;
    let mut target_grav: Option<[f32; 3]> = None;
    let mut force_closed_node_id = 0i32;

    if let Some(ft) = failed_tp {
        flip_grav = ft.get("GravityFlip").and_then(Value::as_bool).unwrap_or(false);
        if let Some(peid) = json_int(ft.get("PositionEntityId")).filter(|&id| id > 0)
            && let Some(cfg) = ctx.assets.find_level_entity(ctx.scene.instance_id, i64::from(peid))
            && let Some(pos) = entity_world_pos(&cfg)
        {
            let rot = entity_world_rot(&cfg);
            target_pos = Some(pos);
            target_rot = Some(rot);
            target_grav = crate::helpers::gravity::resolve_rollback_gravity_with_assets(
                ctx.assets,
                ctx.scene.instance_id,
                &cfg,
                rot,
                flip_grav,
            );
        } else if let Some(pos_obj) = ft.get("Position").and_then(Value::as_object)
            && let (Some(x), Some(y), Some(z)) = (
                json_float(pos_obj.get("X")),
                json_float(pos_obj.get("Y")),
                json_float(pos_obj.get("Z")),
            )
            && (x != 0.0 || y != 0.0 || z != 0.0)
        {
            let yaw = json_float(pos_obj.get("A")).unwrap_or(0.0);
            target_pos = Some([x, y, z]);
            target_rot = Some([0.0, 0.0, yaw]);
        }
    }

    if target_pos.is_none()
        && ckpt_id > 0
        && let Some(rb) = crate::helpers::save_block::pos_rollback_of(nodes, ckpt_id)
        && let Some(cfg) = ctx
            .assets
            .find_level_entity(ctx.scene.instance_id, i64::from(rb.position_entity_id))
        && let Some(pos) = entity_world_pos(&cfg)
    {
        let rot = entity_world_rot(&cfg);
        target_pos = Some(pos);
        target_rot = Some(rot);
        target_grav = crate::helpers::gravity::resolve_rollback_gravity_with_assets(
            ctx.assets,
            ctx.scene.instance_id,
            &cfg,
            rot,
            rb.gravity_flip,
        );
    }

    if target_pos.is_none() {
        let lookup_nid = if fail_node_id > 0 { fail_node_id } else { ckpt_id };
        if let Some((fc_nid, pos, rot_opt)) =
            crate::helpers::save_block::resolve_force_closed_return_pose(
                nodes,
                lookup_nid,
                ctx.assets,
                ctx.scene.instance_id,
                current_player_pos(ctx),
            )
        {
            force_closed_node_id = fc_nid;
            target_pos = Some(pos);
            target_rot = rot_opt;
        }
    }

    let Some(pos) = target_pos else {
        return Ok((false, force_closed_node_id, None));
    };
    let mut qctx = ctx.as_quest_ctx();
    let grav = target_grav.or(if flip_grav { Some([0.0, 0.0, -1.0]) } else { None });
    quest_actions::apply_quest_rollback_teleport(&mut qctx, pos, target_rot, grav)?;
    Ok((true, force_closed_node_id, Some((pos, target_rot, grav))))
}

pub fn on_flow_end<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    node_id: i32,
) -> io::Result<()> {
    let owner_eid = ctx.scene.active_flow_owner_entity_id;
    on_flow_end_with_meta(ctx, lp_id, node_id, owner_eid, "", 0, 0)
}

#[allow(clippy::too_many_arguments)]
pub fn on_flow_end_with_meta<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    node_id: i32,
    owner_entity_id: i64,
    flow_list_name: &str,
    flow_id: i32,
    state_id: i32,
) -> io::Result<()> {
    if lp_id <= 0 || ctx.quest_comp.info.completed_level_plays.contains(&lp_id) {
        return Ok(());
    }
    let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id) else {
        return Ok(());
    };
    let Some(node) = find_lp_node_by_id(&nodes, node_id).cloned() else {
        return Ok(());
    };
    let mut dirty_pc = false;
    if node.node_type == "ChildQuest" {
        if !is_level_play_node_marked(ctx.progress_comp.as_deref(), lp_id, node_id) {
            let owner_eid = if owner_entity_id != 0 {
                owner_entity_id
            } else {
                ctx.scene.active_flow_owner_entity_id
            };
            let cond_opt = quest_engine::get_child_condition_pub(&node.data);
            let cond_type = cond_opt.and_then(|c| json_str(c.get("Type")));
            if cond_type == Some("DoInteract") {
                let _ = on_dynamic_interact(ctx, lp_id, node_id, owner_eid)?;
                return Ok(());
            }
            if cond_type == Some("PlayFlow") {
                let matches_flow = if flow_id <= 0 {
                    true
                } else if let Some(flow_obj) = cond_opt
                    .and_then(|c| c.get("Flow"))
                    .and_then(Value::as_object)
                {
                    let cfg_name = json_str(flow_obj.get("FlowListName")).unwrap_or("");
                    let cfg_fid = json_int(flow_obj.get("FlowId")).unwrap_or(0);
                    let cfg_sid = json_int(flow_obj.get("StateId")).unwrap_or(0);
                    (flow_list_name.is_empty() || cfg_name.is_empty() || cfg_name == flow_list_name)
                        && (cfg_fid <= 0 || cfg_fid == flow_id)
                        && (state_id <= 0 || cfg_sid <= 0 || cfg_sid == state_id)
                } else {
                    false
                };
                if matches_flow {
                    complete_lp_child_quest(ctx, lp_id, &node, true, &mut dirty_pc, None)?;
                }
            }
        }
    } else if node.node_type == "Action" || node.node_type == "ActionWithResult" {
        let mut single_buf = [Value::Null];
        let act_items = quest_engine::triggers::extract_node_action_items(&node.data, &mut single_buf);
        let total_actions = act_items.len();
        let next_idx = ctx
            .scene
            .get_action_node_next_idx(BtType::BtTypeLevelPlay, lp_id, node_id)
            .unwrap_or(total_actions);
        if ctx.scene.has_pending_or_deferred_flow_for_bt_node(
            BtType::BtTypeLevelPlay,
            lp_id,
            node_id,
        ) {
            return Ok(());
        }
        if next_idx >= total_actions {
            ctx.scene
                .remove_action_node_next_idx(BtType::BtTypeLevelPlay, lp_id, node_id);
            if node.node_type == "ActionWithResult"
                && lp_action_node_signaled_failure(ctx, lp_id, &node, act_items)
            {
                ctx.scene.release_occupations_for_node_bt(
                    BtType::BtTypeLevelPlay,
                    lp_id,
                    node_id,
                );
                set_lp_node_active(ctx, lp_id, node_id, false, &mut dirty_pc);
            } else {
                finish_lp_non_child_node(ctx, lp_id, &node, true, &mut dirty_pc, None);
            }
        }
    } else if node.node_type == "QuestSucceed" {
        if has_pending_wait_for_lp_node(ctx, lp_id, node_id) {
            return Ok(());
        }
        if lp_succeed_should_finish_tree(ctx.progress_comp.as_deref(), lp_id, &nodes, node_id) {
            complete_level_play_inner(ctx, lp_id, false)?;
            return Ok(());
        }
    } else {
        return Ok(());
    }
    if dirty_pc && ctx.progress_comp.is_some() {
        ctx.save_progress_dirty()?;
    }
    step_level_play_tree(ctx, lp_id, &nodes, true, None)?;
    Ok(())
}

fn evaluate_entered_level_play_trees<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    preferred_lp_id: i32,
) -> io::Result<()> {
    if ctx.scene.lp_post_load_sync_pending {
        return Ok(());
    }
    let pending_restore_lps: Vec<i32> = ctx
        .quest_comp
        .login_restore
        .reenter_level_play_blocks
        .iter()
        .map(|(id, _, _)| *id)
        .collect();
    if preferred_lp_id > 0
        && !pending_restore_lps.contains(&preferred_lp_id)
        && ctx.quest_comp.info.progress.entered_level_plays.contains(&preferred_lp_id,)
        && !ctx.quest_comp.info.completed_level_plays.contains(&preferred_lp_id,)
        && let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(preferred_lp_id)
    {
        step_level_play_tree(ctx, preferred_lp_id, &nodes, true, None)?;
    }

    let inst_id = ctx.scene.instance_id;
    let map_id = ctx.assets.resolve_map_config_id(inst_id);
    let entered_snap = ctx.quest_comp.info.progress.entered_level_plays.clone();
    for lp_id in entered_snap {
        if lp_id == preferred_lp_id
            || pending_restore_lps.contains(&lp_id)
            || ctx.quest_comp.info.completed_level_plays.contains(&lp_id)
        {
            continue;
        }
        if let Some(lp) = ctx.assets.tables.level_play_data.get_data_by_id(&lp_id) {
            if lp.Data.Type == "Dungeon" {
                if !dungeon_level_play_matches_instance(ctx.assets, &lp, inst_id, map_id) {
                    continue;
                }
            } else if (lp.Data.InstanceId > 0 && lp.Data.InstanceId != inst_id)
                || (lp.Data.LevelId > 0 && lp.Data.LevelId != map_id)
            {
                continue;
            }
        }
        if let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id) {
            step_level_play_tree(ctx, lp_id, &nodes, true, None)?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LevelPlayEventKind {
    FinishFlipper,
    FinishKurotato,
    FinishRoleTower,
    FinishRollBlock,
    FinishSurvivorsRouge,
    FinishTetris,
    FinishTrapDefense,
    CrossSceneSyncKill,
    FinishKuroSimpleCombatKill,
    CompareActorVar,
    NewHandInItems,
    ParallaxAlign,
    PlaybackShowTimeline,
    TakePicturesWithTimeScale,
    WalkingPattern,
}

impl LevelPlayEventKind {
    pub fn condition_type(self) -> &'static str {
        match self {
            Self::FinishFlipper => "FinishFlipper",
            Self::FinishKurotato => "FinishKurotato",
            Self::FinishRoleTower => "FinishRoleTower",
            Self::FinishRollBlock => "FinishRollBlock",
            Self::FinishSurvivorsRouge => "FinishSurvivorsRouge",
            Self::FinishTetris => "FinishTetris",
            Self::FinishTrapDefense => "FinishTrapDefense",
            Self::CrossSceneSyncKill => "CrossSceneSyncKillMonster",
            Self::FinishKuroSimpleCombatKill => "FinishKuroSimpleCombatKillMonster",
            Self::CompareActorVar => "CompareActorVar",
            Self::NewHandInItems => "NewHandInItems",
            Self::ParallaxAlign => "ParallaxAlign",
            Self::PlaybackShowTimeline => "PlaybackShowTimeline",
            Self::TakePicturesWithTimeScale => "TakePicturesWithTimeScale",
            Self::WalkingPattern => "WalkingPattern",
        }
    }

    #[allow(dead_code)]
    pub fn progress_prefix(self) -> &'static str {
        match self {
            Self::FinishFlipper => "lp_flipper",
            Self::FinishKurotato => "lp_kurotato",
            Self::FinishRoleTower => "lp_roletower",
            Self::FinishRollBlock => "lp_rollblock",
            Self::FinishSurvivorsRouge => "lp_survivors",
            Self::FinishTetris => "lp_tetris",
            Self::FinishTrapDefense => "lp_trapdef",
            Self::CrossSceneSyncKill => "lp_xkill",
            Self::FinishKuroSimpleCombatKill => "lp_ksc_kill",
            Self::CompareActorVar => "lp_actor_var",
            Self::NewHandInItems => "lp_handin",
            Self::ParallaxAlign => "lp_parallax",
            Self::PlaybackShowTimeline => "lp_timeline",
            Self::TakePicturesWithTimeScale => "lp_photo_ts",
            Self::WalkingPattern => "lp_walkpat",
        }
    }
}

pub fn allows_level_play_client_submit(ctype: &str) -> bool {
    matches!(
        ctype,
        "CompareActorVar"
            | "CheckConditionGroup"
            | "CheckClientConditionGroup"
            | "CompareEntityState"
            | "CheckInRange"
            | "CheckInRangeProperly"
            | "CheckVehicleCondition"
            | "DetectCombatState"
            | "DetectCombatState2"
            | "CheckTargetBattleAttribute"
            | "MonsterCreator"
            | "Kill"
            | "WaitBattleCondition"
            | "WaitUntilLevelSequenceReachMark"
            | "CheckLevelPlay"
            | "InformationViewCheck"
            | "Guide"
            | "LeaveDungeon"
            | "FinishFlipper"
            | "FinishKurotato"
            | "FinishRoleTower"
            | "FinishRollBlock"
            | "FinishSurvivorsRouge"
            | "FinishTetris"
            | "FinishTrapDefense"
            | "NewHandInItems"
            | "ParallaxAlign"
            | "PlaybackShowTimeline"
            | "ScheduleTime"
            | "TakePicturesWithTimeScale"
            | "TakePhoto"
            | "TakePhoto2"
            | "WalkingPattern"
            | "ReachArea"
            | "CheckUiGame"
            | "CheckEntityState"
            | "CompareVar"
            | "UseSkill"
            | "UseItem"
            | "Deliver"
            | "Communicate"
            | "Parkour"
            | "RhythmGame"
            | "SlidingBlocks"
            | "CrossSceneSyncKillMonster"
            | "FinishKuroSimpleCombatKillMonster"
            | "ShowUi"
            | "AwakeAndLoadEntity"
            | "GetItem"
            | "CheckPlayerInput"
            | "ReadPhoneMessage"
            | "FinishBvbChallenge"
            | "FinishArcadeGameplay"
            | "ProgramSpecialProcess"
    )
}

fn json_int_val(v_opt: Option<&Value>) -> i64 {
    match v_opt {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f as i64))
            .unwrap_or(0),
        Some(Value::String(s)) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

fn has_pending_sibling_child_quests(
    progress_comp: Option<&PlayerProgressComponent>,
    lp_id: i32,
    nodes: &[NodeEntry],
    completed_node_id: i32,
) -> bool {
    let mut completed_parent = 0;
    for n in nodes {
        if n.id == completed_node_id {
            completed_parent = n.parent_id;
            break;
        }
    }
    let parent_node = if completed_parent > 0 {
        nodes.iter().find(|n| n.id == completed_parent)
    } else {
        None
    };
    let parent_type = parent_node.map(|n| n.node_type.as_str());

    if parent_type == Some("ParallelSelect") {
        let required = parent_node
            .and_then(|n| crate::helpers::quest_types::json_int(n.data.get("Count")))
            .unwrap_or(1)
            .max(1) as usize;
        let completed_count = nodes
            .iter()
            .filter(|n| {
                n.parent_id == completed_parent
                    && n.node_type == "ChildQuest"
                    && (n.id == completed_node_id
                        || is_level_play_node_marked(progress_comp, lp_id, n.id))
            })
            .count();
        if completed_count >= required {
            return false;
        }
        return nodes.iter().any(|n| {
            n.parent_id == completed_parent
                && n.node_type == "ChildQuest"
                && n.id != completed_node_id
                && !is_level_play_node_marked(progress_comp, lp_id, n.id)
        });
    }

    nodes.iter().any(|n| {
        n.node_type == "ChildQuest"
            && n.id != completed_node_id
            && !is_level_play_node_marked(progress_comp, lp_id, n.id)
    })
}

fn finish_level_play_node_and_maybe_complete<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    node_id: i32,
    cond_type: &str,
) -> io::Result<bool> {
    let nodes = ctx
        .assets
        .level_play_nodes
        .get_owner_nodes(lp_id)
        .unwrap_or_default();

    let mut target_node = None;
    if node_id > 0 {
        target_node = find_lp_node_by_id(&nodes, node_id).cloned();
    }
    if target_node.is_none() && !cond_type.is_empty() {
        for n in nodes.iter() {
            if n.node_type != "ChildQuest" {
                continue;
            }
            if is_level_play_node_marked(ctx.progress_comp.as_deref(), lp_id, n.id) {
                continue;
            }
            if let Some(cond) = quest_engine::get_child_condition_pub(&n.data)
                && json_str(cond.get("Type")) == Some(cond_type)
            {
                target_node = Some(n.clone());
                break;
            }
        }
    }

    let Some(mnode) = target_node else {
        return Ok(false);
    };
    if is_lp_bt_booted(ctx.progress_comp.as_deref(), lp_id)
        || nodes
            .iter()
            .any(|n| is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, n.id))
    {
        let mut dirty_pc = false;
        complete_lp_child_quest(ctx, lp_id, &mnode, true, &mut dirty_pc, None)?;
        if dirty_pc && ctx.progress_comp.is_some() {
            ctx.save_progress_dirty()?;
        }
        let player_pos = current_player_pos(ctx);
        step_level_play_tree(ctx, lp_id, &nodes, true, player_pos)?;
        return Ok(true);
    }

    let mut dirty_pc = false;
    mark_lp_node_finished(ctx, lp_id, mnode.id, &mut dirty_pc);
    if dirty_pc && ctx.progress_comp.is_some() {
        ctx.save_progress_dirty()?;
    }

    if let Some(fa) = mnode.data.get("FinishActions") {
        run_level_play_actions(ctx, lp_id, mnode.id, Some(fa), None);
    }

    if !has_pending_sibling_child_quests(ctx.progress_comp.as_deref(), lp_id, &nodes, mnode.id) {
        complete_level_play(ctx, lp_id)?;
    } else {
        ctx.sink.push(
            LevelPlayStateNotify::MSG_ID,
            &LevelPlayStateNotify {
                State: 2,
                CompleteNumber: 0,
                Id: lp_id,
            },
        );
    }
    Ok(true)
}

fn find_active_level_play_id<S: PushSink + ?Sized>(
    ctx: &LevelPlayContext<'_, S>,
    owner_id: i32,
    tree_inc_id: i64,
) -> Option<i32> {
    let (is_lp_inc, inc_owner) = crate::helpers::quest_types::decode_tree_inc_id(tree_inc_id);
    let candidate = if is_lp_inc && inc_owner > 0 {
        inc_owner
    } else if owner_id > 0 {
        if tree_inc_id > 0 && ctx.quest_comp.info.has_active_quest(owner_id) {
            return None;
        }
        owner_id
    } else if inc_owner > 0 {
        if ctx.quest_comp.info.has_active_quest(inc_owner) {
            return None;
        }
        inc_owner
    } else {
        return None;
    };
    if ctx.quest_comp.info.completed_level_plays.contains(&candidate) {
        return None;
    }
    let lp = ctx
        .assets
        .tables
        .level_play_data
        .get_data_by_id(&candidate)?;
    if !matches_scene_instance(ctx.assets, &lp, ctx.scene.instance_id) {
        return None;
    }
    Some(candidate)
}

fn resolve_active_hand_in_level_play_node_with_reqs<S: PushSink + ?Sized>(
    ctx: &LevelPlayContext<'_, S>,
    owner_id: i32,
    tree_inc_id: i64,
    node_id: i32,
) -> Option<(i32, bool, Vec<(Vec<i32>, i32)>)> {
    let lp_id = find_active_level_play_id(ctx, owner_id, tree_inc_id)?;
    let nodes = ctx.assets.level_play_nodes.get_owner_nodes(lp_id).ok()?;
    let node = find_lp_node_by_id(&nodes, node_id)?;
    if node.node_type != "ChildQuest"
        || is_level_play_node_marked(ctx.progress_comp.as_deref(), lp_id, node_id)
    {
        return None;
    }
    if is_lp_bt_booted(ctx.progress_comp.as_deref(), lp_id)
        && !is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, node_id)
    {
        return None;
    }
    let cond = quest_engine::get_child_condition_pub(&node.data)?;
    if json_str(cond.get("Type")) != Some("HandInItems") {
        return None;
    }
    Some((
        lp_id,
        quest_engine::events::hand_in_items_needs_items(cond),
        quest_engine::events::hand_in_items_requirements(cond),
    ))
}

fn resolve_active_hand_in_level_play_node<S: PushSink + ?Sized>(
    ctx: &LevelPlayContext<'_, S>,
    owner_id: i32,
    tree_inc_id: i64,
    node_id: i32,
) -> Option<(i32, bool)> {
    resolve_active_hand_in_level_play_node_with_reqs(ctx, owner_id, tree_inc_id, node_id)
        .map(|(lp_id, needs_items, _)| (lp_id, needs_items))
}

pub fn active_hand_in_items_level_play_requirements<S: PushSink + ?Sized>(
    ctx: &LevelPlayContext<'_, S>,
    owner_id: i32,
    tree_inc_id: i64,
    node_id: i32,
) -> Option<(bool, Vec<(Vec<i32>, i32)>)> {
    resolve_active_hand_in_level_play_node_with_reqs(ctx, owner_id, tree_inc_id, node_id)
        .map(|(_, needs_items, reqs)| (needs_items, reqs))
}

/// Checks whether `(owner_id, tree_inc_id, node_id)` identifies an active LevelPlay `HandInItems`
/// `ChildQuest` node, returning `Some(needs_items)`.
pub fn has_active_hand_in_items_level_play_node<S: PushSink + ?Sized>(
    ctx: &LevelPlayContext<'_, S>,
    owner_id: i32,
    tree_inc_id: i64,
    node_id: i32,
) -> Option<bool> {
    resolve_active_hand_in_level_play_node(ctx, owner_id, tree_inc_id, node_id)
        .map(|(_, needs_items)| needs_items)
}

/// Completes an active LevelPlay `HandInItems` `ChildQuest` node after `HandInItemRequest` item
/// delivery succeeds.
pub fn on_hand_in_items_level_play_node<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    owner_id: i32,
    tree_inc_id: i64,
    node_id: i32,
) -> io::Result<bool> {
    let Some((lp_id, _)) =
        resolve_active_hand_in_level_play_node(ctx, owner_id, tree_inc_id, node_id)
    else {
        return Ok(false);
    };
    finish_level_play_node_and_maybe_complete(ctx, lp_id, node_id, "HandInItems")
}

pub fn on_submit_level_play_node<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    owner_id: i32,
    tree_inc_id: i64,
    node_id: i32,
) -> io::Result<bool> {
    submit_level_play_node_inner(ctx, owner_id, tree_inc_id, node_id, false)
}

/// Completes a LevelPlay `ChildQuest` node for a trusted server `FinishCondition`
/// action, bypassing client-submit-only condition filters (such as `DoInteract` / `Kill`).
pub fn on_server_finish_level_play_condition<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    lp_id: i32,
    node_id: i32,
) -> io::Result<bool> {
    let inc_id = crate::helpers::quest_types::bt_tree_inc_id(BtType::BtTypeLevelPlay, lp_id);
    submit_level_play_node_inner(ctx, lp_id, inc_id, node_id, true)
}

fn lookup_lp_actor_var<S: PushSink + ?Sized>(
    ctx: &LevelPlayContext<'_, S>,
    lp_id: i32,
    vname: &str,
) -> Option<i64> {
    let lp_self_key = format!("LpSelf:{lp_id}:{vname}");
    let actor_key = format!("actor_var:{lp_id}:{vname}");
    let self_key = format!("Self:{lp_id}:{vname}");

    if let Some(pc) = ctx.progress_comp.as_deref() {
        for key in [&actor_key, &lp_self_key] {
            if let Some(kv) = pc.info.dynamic.ints.iter().find(|e| e.key == *key) {
                return Some(kv.val);
            }
        }
    }
    for key in [&lp_self_key, &actor_key, &self_key] {
        if ctx.quest_comp.info.has_var(key) {
            let v = if ctx.quest_comp.info.get_var_bool(key) {
                1
            } else {
                i64::from(ctx.quest_comp.info.get_var_int(key))
            };
            return Some(v);
        }
    }
    None
}

fn eval_lp_actor_var_entry<S: PushSink + ?Sized>(
    ctx: &LevelPlayContext<'_, S>,
    lp_id: i32,
    vname: &str,
    cmp_op: &str,
    expected_val: Option<&Value>,
    require_present: bool,
) -> bool {
    let cur_opt = lookup_lp_actor_var(ctx, lp_id, vname);
    if require_present && cur_opt.is_none() {
        return false;
    }
    let cur = cur_opt.unwrap_or(0);
    let expected = match expected_val {
        Some(Value::Bool(b)) => i64::from(*b),
        Some(Value::Number(n)) => n
            .as_i64()
            .unwrap_or_else(|| n.as_f64().map_or(0, |f| f.round() as i64)),
        Some(Value::String(s)) => s.parse::<i64>().unwrap_or(0),
        _ => 0,
    };
    match cmp_op {
        "Gt" | "Great" | ">" => cur > expected,
        "Ge" | "GtEq" | "GreatEq" | ">=" => cur >= expected,
        "Lt" | "Less" | "<" => cur < expected,
        "Le" | "LtEq" | "LessEq" | "<=" => cur <= expected,
        "Ne" | "NotEq" | "!=" => cur != expected,
        _ => cur == expected,
    }
}

fn eval_lp_compare_actor_var<S: PushSink + ?Sized>(
    ctx: &LevelPlayContext<'_, S>,
    lp_id: i32,
    cond: &Map<String, Value>,
    require_present: bool,
) -> bool {
    if let Some(Value::Array(items)) = cond.get("Conditions")
        && !items.is_empty()
    {
        let mut results = Vec::with_capacity(items.len());
        for item in items {
            let Some(obj) = item.as_object() else {
                results.push(false);
                continue;
            };
            let Some(vname) = json_str(obj.get("Var1")).or_else(|| json_str(obj.get("VarName")))
            else {
                results.push(false);
                continue;
            };
            let cmp_op = json_str(obj.get("Compare")).unwrap_or("Eq");
            let expected_val = obj
                .get("Var2")
                .and_then(Value::as_object)
                .and_then(|v2| v2.get("Value"))
                .or_else(|| obj.get("Value"));
            results.push(eval_lp_actor_var_entry(
                ctx,
                lp_id,
                vname,
                cmp_op,
                expected_val,
                require_present,
            ));
        }
        let need = json_int(cond.get("Count")).unwrap_or(0);
        return if need > 0 {
            results.iter().filter(|&&r| r).count() >= need as usize
        } else {
            results.into_iter().all(|r| r)
        };
    }
    if let Some(vname) = json_str(cond.get("VarName")).or_else(|| json_str(cond.get("Var1"))) {
        let cmp_op = json_str(cond.get("Compare")).unwrap_or("Eq");
        let expected_val = cond.get("Value").or_else(|| {
            cond.get("Var2")
                .and_then(Value::as_object)
                .and_then(|v2| v2.get("Value"))
        });
        return eval_lp_actor_var_entry(ctx, lp_id, vname, cmp_op, expected_val, require_present);
    }
    !require_present
}

fn submit_level_play_node_inner<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    owner_id: i32,
    tree_inc_id: i64,
    node_id: i32,
    bypass_client_guard: bool,
) -> io::Result<bool> {
    let Some(lp_id) = find_active_level_play_id(ctx, owner_id, tree_inc_id) else {
        return Ok(false);
    };
    let nodes = ctx
        .assets
        .level_play_nodes
        .get_owner_nodes(lp_id)
        .unwrap_or_default();
    let Some(node) = find_lp_node_by_id(&nodes, node_id) else {
        return Ok(false);
    };
    if node.node_type != "ChildQuest" {
        return Ok(false);
    }
    if !bypass_client_guard {
        if !ctx.quest_comp.info.progress.entered_level_plays.contains(&lp_id) {
            return Ok(false);
        }
        if !is_lp_bt_booted(ctx.progress_comp.as_deref(), lp_id)
            || is_level_play_node_marked(ctx.progress_comp.as_deref(), lp_id, node_id)
            || !is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, node_id)
        {
            return Ok(false);
        }
    }
    let Some(cond) = quest_engine::get_child_condition_pub(&node.data) else {
        return Ok(false);
    };
    let ctype = json_str(cond.get("Type")).unwrap_or("");
    if !bypass_client_guard && !allows_level_play_client_submit(ctype) {
        return Ok(false);
    }
    if ctype == "CompareActorVar"
        && !eval_lp_compare_actor_var(ctx, lp_id, cond, !bypass_client_guard)
    {
        return Ok(false);
    }
    if !bypass_client_guard {
        if matches!(
            ctype,
            "CompareVar"
                | "ScheduleTime"
                | "CheckConditionGroup"
                | "CheckClientConditionGroup"
                | "CheckLevelPlay"
                | "GetItem"
        ) && !quest_engine::triggers::eval_child_condition_auto_bt(
            &ctx.as_quest_ctx(),
            BtType::BtTypeLevelPlay,
            lp_id,
            node,
        ) {
            return Ok(false);
        }
        if ctype == "NewHandInItems" && quest_engine::events::hand_in_items_needs_items(cond) {
            return Ok(false);
        }
        if ctype == "ReachArea"
            && let Some(ppos) = current_player_pos(ctx)
        {
            let mut qctx = ctx.as_quest_ctx();
            if !quest_engine::matches_reach_area_pub(&mut qctx, lp_id, &node.data, cond, ppos) {
                return Ok(false);
            }
        }
        if matches!(ctype, "Kill" | "MonsterCreator")
            && let Some(lp) = ctx.assets.tables.level_play_data.get_data_by_id(&lp_id)
        {
            let targets = resolve_lp_kill_targets(ctx.assets, ctx.scene.instance_id, &lp, cond);
            if !targets.is_empty()
                && targets
                    .iter()
                    .any(|&tid| is_target_still_alive_in_scene(ctx.scene, tid, 0))
            {
                return Ok(false);
            }
        }
    }
    if ctype == "ProgramSpecialProcess"
        && let Some(pc) = ctx.progress_comp.as_deref_mut()
    {
        let psp_key = format!("quest_psp:{lp_id}:{node_id}");
        if pc.info.mark_claim(&psp_key) {
            ctx.save_progress_dirty()?;
        }
    }

    finish_level_play_node_and_maybe_complete(ctx, lp_id, node_id, ctype)
}

pub fn on_submit_photo_level_play_node<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    owner_id: i32,
    tree_inc_id: i64,
    node_id: i32,
) -> io::Result<bool> {
    if let Some(pc) = ctx.progress_comp.as_deref_mut() {
        let _ = pc.info.add_key_int("explore:photo_cnt", 1);
    }
    if (owner_id > 0 || tree_inc_id > 0)
        && node_id > 0
        && on_submit_level_play_node(ctx, owner_id, tree_inc_id, node_id)?
    {
        return Ok(true);
    }
    on_condition_event(ctx, LevelPlayEventKind::TakePicturesWithTimeScale, 0, 0)?;
    Ok(true)
}

/// Advances any entered `LevelPlay` `ChildQuest` nodes waiting on `UseItem`.
pub fn on_use_item<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    item_id: i32,
    count: i32,
) -> io::Result<bool> {
    if item_id <= 0 {
        return Ok(false);
    }
    let delta = i64::from(count.max(1));
    let inst_id = ctx.scene.instance_id;
    let entered = ctx.quest_comp.info.progress.entered_level_plays.clone();
    let mut dirty_pc = false;
    let mut step_lps = Vec::new();
    for lp_id in entered {
        if ctx.quest_comp.info.completed_level_plays.contains(&lp_id) {
            continue;
        }
        if let Some(lp) = ctx.assets.tables.level_play_data.get_data_by_id(&lp_id)
            && !matches_scene_instance(ctx.assets, &lp, inst_id)
        {
            continue;
        }
        let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id) else {
            continue;
        };
        let mut matched_nodes = Vec::new();
        for node in nodes.iter() {
            if node.node_type != "ChildQuest"
                || !is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, node.id)
                || is_level_play_node_marked(ctx.progress_comp.as_deref(), lp_id, node.id)
            {
                continue;
            }
            let Some(cond) = quest_engine::get_child_condition_pub(&node.data) else {
                continue;
            };
            if json_str(cond.get("Type")) != Some("UseItem") {
                continue;
            }
            let target_iid = json_int_val(cond.get("ItemId")) as i32;
            if target_iid > 0 && target_iid != item_id {
                continue;
            }
            let req = json_int_val(cond.get("Count")).max(1);
            let new_cnt = if let Some(pc) = ctx.progress_comp.as_deref_mut() {
                dirty_pc = true;
                pc.info
                    .add_key_int(&format!("lp_use_item:{lp_id}:{}:{item_id}", node.id), delta)
            } else {
                req
            };
            if new_cnt >= req {
                matched_nodes.push(node.clone());
            }
        }
        if !matched_nodes.is_empty() {
            for node in &matched_nodes {
                complete_lp_child_quest(ctx, lp_id, node, true, &mut dirty_pc, None)?;
            }
            step_lps.push(lp_id);
        }
    }
    if dirty_pc && ctx.progress_comp.is_some() {
        ctx.save_progress_dirty()?;
    }
    let progressed = !step_lps.is_empty();
    for lp_id in step_lps {
        if let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id) {
            step_level_play_tree(ctx, lp_id, &nodes, true, None)?;
        }
    }
    Ok(progressed)
}

/// Completes active `LeaveDungeon` `ChildQuest` nodes across entered `LevelPlay` trees.
pub fn on_leave_dungeon<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
) -> io::Result<bool> {
    let entered = ctx.quest_comp.info.progress.entered_level_plays.clone();
    let mut dirty_pc = false;
    let mut step_lps = Vec::new();
    for lp_id in entered {
        if ctx.quest_comp.info.completed_level_plays.contains(&lp_id) {
            continue;
        }
        let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id) else {
            continue;
        };
        let mut matched_nodes = Vec::new();
        for node in nodes.iter() {
            if node.node_type != "ChildQuest"
                || !is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, node.id)
                || is_level_play_node_marked(ctx.progress_comp.as_deref(), lp_id, node.id)
            {
                continue;
            }
            if quest_engine::get_child_condition_pub(&node.data)
                .and_then(|c| json_str(c.get("Type")))
                == Some("LeaveDungeon")
            {
                matched_nodes.push(node.clone());
            }
        }
        if !matched_nodes.is_empty() {
            for node in &matched_nodes {
                complete_lp_child_quest(ctx, lp_id, node, true, &mut dirty_pc, None)?;
            }
            step_lps.push(lp_id);
        }
    }
    if dirty_pc && ctx.progress_comp.is_some() {
        ctx.save_progress_dirty()?;
    }
    let progressed = !step_lps.is_empty();
    for lp_id in step_lps {
        if let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id) {
            step_level_play_tree(ctx, lp_id, &nodes, true, None)?;
        }
    }
    Ok(progressed)
}

fn condition_matches_target_entity(
    kind: LevelPlayEventKind,
    cond: &Map<String, Value>,
    entity_cfg_id: i32,
    extra_id: i32,
) -> bool {
    let entity_cfg_i64 = i64::from(entity_cfg_id);
    match kind {
        LevelPlayEventKind::NewHandInItems => {
            let Some(Value::Object(hi)) = cond.get("HandIn") else {
                return entity_cfg_id == 0;
            };
            let eid = json_int_val(hi.get("EntityId"));
            let iid = json_int_val(hi.get("ItemId")) as i32;
            if entity_cfg_id > 0 && eid > 0 && eid != entity_cfg_i64 {
                return false;
            }
            if extra_id > 0 && iid > 0 && iid != extra_id {
                return false;
            }
            true
        }
        LevelPlayEventKind::WalkingPattern => {
            if entity_cfg_id <= 0 {
                return true;
            }
            let spline_id = json_int_val(cond.get("SplineEntityId"));
            let end_id = json_int_val(cond.get("EndEntityId"));
            spline_id == entity_cfg_i64
                || end_id == entity_cfg_i64
                || (spline_id == 0 && end_id == 0)
        }
        LevelPlayEventKind::FinishRollBlock => {
            if entity_cfg_id <= 0 {
                return true;
            }
            let center_id = json_int_val(cond.get("CenterEntityId"));
            let interact_id = json_int_val(cond.get("InteractEntityId"));
            let grp_id = json_int_val(cond.get("RollBlockGroupId")) as i32;
            center_id == entity_cfg_i64
                || interact_id == entity_cfg_i64
                || (extra_id > 0 && grp_id == extra_id)
        }
        LevelPlayEventKind::FinishTetris => {
            if entity_cfg_id <= 0 {
                return true;
            }
            let origin_id = json_int_val(cond.get("OriginPosEntityId"));
            origin_id == 0 || origin_id == entity_cfg_i64
        }
        _ => true,
    }
}

pub fn on_condition_event<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    kind: LevelPlayEventKind,
    target_id: i32,
    value: i32,
) -> io::Result<()> {
    let cond_type = kind.condition_type();
    if kind == LevelPlayEventKind::CompareActorVar {
        let entered = ctx.quest_comp.info.progress.entered_level_plays.clone();
        for &id in &entered {
            ctx.quest_comp
                .info
                .set_var_int(&format!("LpSelf:{id}:{target_id}"), value);
            ctx.quest_comp
                .info
                .set_var_int(&format!("actor_var:{id}:{target_id}"), value);
        }
        if let Some(pc) = ctx.progress_comp.as_deref_mut() {
            for &id in &entered {
                pc.info
                    .set_key_int(&format!("actor_var:{id}:{target_id}"), i64::from(value));
                pc.info
                    .set_key_int(&format!("LpSelf:{id}:{target_id}"), i64::from(value));
            }
            ctx.save_progress_dirty()?;
        }
        let mut finish_targets = Vec::new();
        for lp_id in &entered {
            if ctx.quest_comp.info.completed_level_plays.contains(lp_id) {
                continue;
            }
            let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(*lp_id) else {
                continue;
            };
            let booted = is_lp_bt_booted(ctx.progress_comp.as_deref(), *lp_id);
            for node in nodes.iter() {
                if node.node_type != "ChildQuest"
                    || is_level_play_node_marked(ctx.progress_comp.as_deref(), *lp_id, node.id)
                {
                    continue;
                }
                if booted && !is_lp_node_active(ctx.progress_comp.as_deref(), *lp_id, node.id) {
                    continue;
                }
                let Some(cond) = quest_engine::get_child_condition_pub(&node.data) else {
                    continue;
                };
                if json_str(cond.get("Type")) == Some("CompareActorVar")
                    && eval_lp_compare_actor_var(ctx, *lp_id, cond, true)
                {
                    finish_targets.push((*lp_id, node.id));
                }
            }
        }
        for (lp_id, node_id) in finish_targets {
            let _ = finish_level_play_node_and_maybe_complete(
                ctx,
                lp_id,
                node_id,
                "CompareActorVar",
            )?;
        }
        return evaluate_entered_level_play_trees(ctx, 0);
    }

    if let Some(stat_key) = match kind {
        LevelPlayEventKind::ParallaxAlign => Some("parallax:done"),
        LevelPlayEventKind::PlaybackShowTimeline => Some("timeline:done"),
        LevelPlayEventKind::FinishFlipper => Some("flipper:fin"),
        LevelPlayEventKind::FinishRollBlock => Some("rb_blk:fin"),
        LevelPlayEventKind::WalkingPattern => Some("walk_pat:done"),
        _ => None,
    } && let Some(pc) = ctx.progress_comp.as_deref_mut()
    {
        let _ = pc.info.add_key_int(stat_key, 1);
        let _ = ctx.save_progress_dirty();
    }

    let mut candidate_ids = Vec::new();
    for &lp_id in &ctx.quest_comp.info.progress.entered_level_plays {
        let _ = append_unique_int(&mut candidate_ids, lp_id);
    }
    if target_id > 0 {
        for &lp_idx in ctx.assets.indexes.level_play_indices_for_ref_entity(target_id) {
            if let Some(lp) = ctx.assets.tables.level_play_data.items.get(lp_idx as usize) {
                let _ = append_unique_int(&mut candidate_ids, lp.LevelPlayId);
            }
        }
        for &lp_idx in ctx.assets.indexes.level_play_indices_for_entity(target_id) {
            if let Some(lp) = ctx.assets.tables.level_play_data.items.get(lp_idx as usize) {
                let _ = append_unique_int(&mut candidate_ids, lp.LevelPlayId);
            }
        }
    }

    let player_pos = current_player_pos(ctx);
    for lp_id in candidate_ids {
        let Some(lp) = ctx.assets.tables.level_play_data.get_data_by_id(&lp_id) else {
            continue;
        };
        if !matches_scene_instance(ctx.assets, &lp, ctx.scene.instance_id) {
            continue;
        }
        if ctx.quest_comp.info.completed_level_plays.contains(&lp_id) {
            continue;
        }
        let is_entered = ctx
            .quest_comp
            .info
            .progress
            .entered_level_plays
            .contains(&lp_id);
        if !is_entered && (target_id <= 0 || !can_enter_level_play(ctx, &lp, player_pos)) {
            continue;
        }
        let booted = is_lp_bt_booted(ctx.progress_comp.as_deref(), lp_id);
        let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id) else {
            continue;
        };
        let mut matched_node_id = 0;
        let mut matched_tetris_vars: Vec<serde_json::Map<String, Value>> = Vec::new();
        for n in nodes.iter() {
            if n.node_type != "ChildQuest" {
                continue;
            }
            if is_level_play_node_marked(ctx.progress_comp.as_deref(), lp_id, n.id) {
                continue;
            }
            if booted && !is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, n.id) {
                continue;
            }
            let Some(cond) = quest_engine::get_child_condition_pub(&n.data) else {
                continue;
            };
            let Some(actual_ctype) = json_str(cond.get("Type")) else {
                continue;
            };
            let matches_type = actual_ctype == cond_type
                || (kind == LevelPlayEventKind::TakePicturesWithTimeScale
                    && (actual_ctype == "TakePhoto" || actual_ctype == "TakePhoto2"));
            if !matches_type {
                continue;
            }
            if !condition_matches_target_entity(kind, cond, target_id, value) {
                continue;
            }
            if kind == LevelPlayEventKind::FinishTetris {
                for key in ["IsInitializedVar", "IsSuccessVar"] {
                    if let Some(var_obj) = cond.get(key).and_then(Value::as_object) {
                        matched_tetris_vars.push(var_obj.clone());
                    }
                }
            }
            matched_node_id = n.id;
            break;
        }
        if matched_node_id > 0 {
            if !matched_tetris_vars.is_empty() {
                let mut dirty_vars = false;
                for var_obj in &matched_tetris_vars {
                    if let Some(vname) = json_str(var_obj.get("Name")).filter(|s| !s.is_empty()) {
                        let scoped = crate::helpers::quest_types::scoped_var_key_with_bt(
                            Some(ctx.scene),
                            BtType::BtTypeLevelPlay,
                            lp_id,
                            var_obj,
                            vname,
                        )
                        .unwrap_or_else(|| format!("LpSelf:{lp_id}:{vname}"));
                        if !ctx.quest_comp.info.get_var_bool(&scoped) {
                            ctx.quest_comp.info.set_var_bool(&scoped, true);
                            dirty_vars = true;
                        }
                        if ctx.scene.sent_lp_bt_trees.contains(&lp_id) {
                            ctx.sink.push(
                                BtVarUpdateNotify::MSG_ID,
                                &BtVarUpdateNotify {
                                    TreeOwnerId: lp_id,
                                    TreeIncId: crate::helpers::quest_types::bt_tree_inc_id(
                                        BtType::BtTypeLevelPlay,
                                        lp_id,
                                    ),
                                    VarName: vname.as_bytes().to_vec(),
                                    VarDefine: Some(VarDefinePb {
                                        VarType: 0,
                                        Value: Some(VarDefinePbValueOneof::Boolean(true)),
                                    }),
                                },
                            );
                        }
                    }
                }
                if dirty_vars {
                    ctx.save_quest_dirty()?;
                }
            }
            let _ =
                finish_level_play_node_and_maybe_complete(ctx, lp_id, matched_node_id, cond_type)?;
        }
    }
    Ok(())
}

pub fn on_entity_killed_with_conditions<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    killed_net_id: i64,
    cfg_id_opt: Option<i32>,
) -> io::Result<()> {
    let resolved_cfg_id = cfg_id_opt.unwrap_or_else(|| {
        ctx.scene
            .entity(killed_net_id)
            .map_or(0, |s| s.config.config_id)
    });

    on_entity_killed(ctx, killed_net_id, cfg_id_opt)?;

    if resolved_cfg_id <= 0 {
        return Ok(());
    }

    let mut candidate_ids = Vec::new();
    for &lp_id in &ctx.quest_comp.info.progress.entered_level_plays {
        let _ = append_unique_int(&mut candidate_ids, lp_id);
    }
    for &lp_idx in ctx
        .assets
        .indexes
        .level_play_indices_for_ref_entity(resolved_cfg_id)
    {
        if let Some(lp) = ctx.assets.tables.level_play_data.items.get(lp_idx as usize) {
            let _ = append_unique_int(&mut candidate_ids, lp.LevelPlayId);
        }
    }

    let mut finish_targets: Vec<(i32, i32, &'static str)> = Vec::new();
    let mut failed_recheck_lps: Vec<i32> = Vec::new();

    for lp_id in candidate_ids {
        let Some(lp) = ctx.assets.tables.level_play_data.get_data_by_id(&lp_id) else {
            continue;
        };
        if !matches_scene_instance(ctx.assets, &lp, ctx.scene.instance_id) {
            continue;
        }
        if ctx.quest_comp.info.completed_level_plays.contains(&lp_id) {
            continue;
        }
        let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id) else {
            continue;
        };
        let is_entered = ctx
            .quest_comp
            .info
            .progress
            .entered_level_plays
            .contains(&lp_id);
        if !is_entered && !can_enter_level_play(ctx, &lp, None) {
            continue;
        }
        let booted = is_lp_bt_booted(ctx.progress_comp.as_deref(), lp_id);
        let has_active_node = nodes
            .iter()
            .any(|n| is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, n.id));
        for node in nodes.iter() {
            if node.node_type == "QuestFailed"
                && (is_entered || is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, node.id))
                && !is_level_play_node_marked(ctx.progress_comp.as_deref(), lp_id, node.id)
                && let Some(Value::Object(edc)) = node
                    .data
                    .get("FailedCondition")
                    .and_then(|fc| fc.get("EntityDeathCondition"))
                && let Some(Value::Array(eids)) = edc.get("EntityIds")
                && eids.iter().any(|v| json_int(Some(v)) == Some(resolved_cfg_id))
            {
                ctx.scene.record_lp_killed_entity(lp_id, resolved_cfg_id);
                let _ = append_unique_int(&mut failed_recheck_lps, lp_id);
                continue;
            }
            if node.node_type != "ChildQuest" {
                continue;
            }
            if is_level_play_node_marked(ctx.progress_comp.as_deref(), lp_id, node.id) {
                continue;
            }
            if (booted || has_active_node || is_entered)
                && !is_lp_node_active(ctx.progress_comp.as_deref(), lp_id, node.id)
            {
                continue;
            }
            let Some(cond) = quest_engine::get_child_condition_pub(&node.data) else {
                continue;
            };
            let Some(ctype) = json_str(cond.get("Type")) else {
                continue;
            };
            let cond_kind: &'static str = if ctype == "CrossSceneSyncKillMonster" {
                "CrossSceneSyncKillMonster"
            } else if ctype == "FinishKuroSimpleCombatKillMonster" {
                "FinishKuroSimpleCombatKillMonster"
            } else {
                continue;
            };
            let mut has_filter = false;
            let mut matches_filter = false;
            if let Some(eid) = json_int(cond.get("EntityId"))
                && eid > 0
            {
                has_filter = true;
                if eid == resolved_cfg_id {
                    matches_filter = true;
                }
            }
            for field in [
                "EntityIds",
                "ExistTargets",
                "TargetsToAwake",
                "MonsterCreatorEntityIds",
            ] {
                if let Some(Value::Array(arr)) = cond.get(field)
                    && !arr.is_empty()
                {
                    has_filter = true;
                    if json_array_contains_int(cond.get(field), resolved_cfg_id) {
                        matches_filter = true;
                    }
                }
            }
            if has_filter && !matches_filter {
                continue;
            }

            finish_targets.push((lp_id, node.id, cond_kind));
        }
    }

    for (lp_id, node_id, cond_kind) in finish_targets {
        let _ = finish_level_play_node_and_maybe_complete(ctx, lp_id, node_id, cond_kind)?;
    }
    for lp_id in failed_recheck_lps {
        if !ctx.quest_comp.info.completed_level_plays.contains(&lp_id)
            && ctx.quest_comp.info.progress.entered_level_plays.contains(&lp_id)
            && let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id)
        {
            let _ = step_level_play_tree(ctx, lp_id, &nodes, true, None)?;
        }
    }
    Ok(())
}

pub fn on_entity_hit<S: PushSink + ?Sized>(
    ctx: &mut LevelPlayContext<'_, S>,
    target_cfg_id: i32,
    hp_ratio: f32,
) -> io::Result<()> {
    if target_cfg_id <= 0 {
        return Ok(());
    }
    let entered = ctx.quest_comp.info.progress.entered_level_plays.clone();
    let mut completed_nodes: Vec<(i32, NodeEntry)> = Vec::new();
    let mut step_lps: Vec<i32> = Vec::new();
    for lp_id in entered {
        if ctx.quest_comp.info.completed_level_plays.contains(&lp_id) {
            continue;
        }
        let Some(lp) = ctx.assets.tables.level_play_data.get_data_by_id(&lp_id) else {
            continue;
        };
        if !matches_scene_instance(ctx.assets, &lp, ctx.scene.instance_id) {
            continue;
        }
        let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id) else {
            continue;
        };
        let qctx = ctx.as_quest_ctx();
        for node in nodes.iter() {
            if node.node_type != "ChildQuest"
                || !is_lp_node_active(qctx.progress_comp.as_deref(), lp_id, node.id)
                || is_level_play_node_marked(qctx.progress_comp.as_deref(), lp_id, node.id)
            {
                continue;
            }
            let Some(cond) = quest_engine::get_child_condition_pub(&node.data) else {
                continue;
            };
            let Some(ctype @ ("CheckTargetBattleAttribute" | "WaitBattleCondition")) =
                json_str(cond.get("Type"))
            else {
                continue;
            };
            if quest_engine::triggers::is_battle_attr_or_wait_satisfied(
                &qctx,
                cond,
                ctype,
                target_cfg_id,
                hp_ratio,
            ) {
                completed_nodes.push((lp_id, node.clone()));
            }
        }
    }
    let mut dirty_pc = false;
    for (lp_id, node) in completed_nodes {
        complete_lp_child_quest(ctx, lp_id, &node, true, &mut dirty_pc, None)?;
        let _ = append_unique_int(&mut step_lps, lp_id);
    }
    if dirty_pc && ctx.progress_comp.is_some() {
        ctx.save_progress_dirty()?;
    }
    for lp_id in step_lps {
        if !ctx.quest_comp.info.completed_level_plays.contains(&lp_id)
            && ctx.quest_comp.info.progress.entered_level_plays.contains(&lp_id)
            && let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lp_id)
        {
            let _ = step_level_play_tree(ctx, lp_id, &nodes, true, None)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sonoro_gamesv_data::tables::instance_dungeon::InstanceDungeon;
    use sonoro_gamesv_data::tables::level_play_data::{DataEntry, LevelPlayData};

    fn make_test_instance_dungeon(id: i32, map_config_id: i32) -> InstanceDungeon {
        InstanceDungeon {
            Id: id,
            MapConfigId: map_config_id,
            ..Default::default()
        }
    }

    #[test]
    fn matches_scene_instance_respects_instance_id_override_and_rejects_cross_map_level_id() {
        let mut assets = Assets::default();
        assets.tables.instance_dungeon = sonoro_gamesv_data::data_tables::Table::from_items(
            vec![
                make_test_instance_dungeon(8, 8),
                make_test_instance_dungeon(906, 906),
            ],
            |d| d.Id,
        );

        let overworld_lp = LevelPlayData {
            LevelPlayId: 1001,
            Data: DataEntry {
                Id: 1001,
                LevelId: 8,
                Type: "Quest".to_string(),
                ..Default::default()
            },
        };
        assert!(matches_scene_instance(&assets, &overworld_lp, 8));
        assert!(!matches_scene_instance(&assets, &overworld_lp, 906));

        let lahai_roi_lp = LevelPlayData {
            LevelPlayId: 2002,
            Data: DataEntry {
                Id: 2002,
                LevelId: 8,
                Type: "Quest".to_string(),
                InstanceId: 906,
                ..Default::default()
            },
        };
        assert!(matches_scene_instance(&assets, &lahai_roi_lp, 906));
        assert!(!matches_scene_instance(&assets, &lahai_roi_lp, 8));

        let sample_map100_lp = LevelPlayData {
            LevelPlayId: 122_000_234,
            Data: DataEntry {
                Id: 122_000_234,
                LevelId: 100,
                Type: "Challenge".to_string(),
                InstanceId: 8,
                ..Default::default()
            },
        };
        assert!(!matches_scene_instance(&assets, &sample_map100_lp, 8));
        assert!(!matches_scene_instance(&assets, &sample_map100_lp, 906));
    }

    #[test]
    fn all_15_level_play_node_data_condition_types_map_cleanly_and_allow_valid_submit_or_event_triggers() {
        let all_15 = [
            ("FinishFlipper", LevelPlayEventKind::FinishFlipper),
            ("FinishKurotato", LevelPlayEventKind::FinishKurotato),
            ("FinishRoleTower", LevelPlayEventKind::FinishRoleTower),
            ("FinishRollBlock", LevelPlayEventKind::FinishRollBlock),
            ("FinishSurvivorsRouge", LevelPlayEventKind::FinishSurvivorsRouge),
            ("FinishTetris", LevelPlayEventKind::FinishTetris),
            ("FinishTrapDefense", LevelPlayEventKind::FinishTrapDefense),
            ("CrossSceneSyncKillMonster", LevelPlayEventKind::CrossSceneSyncKill),
            ("FinishKuroSimpleCombatKillMonster", LevelPlayEventKind::FinishKuroSimpleCombatKill),
            ("CompareActorVar", LevelPlayEventKind::CompareActorVar),
            ("NewHandInItems", LevelPlayEventKind::NewHandInItems),
            ("ParallaxAlign", LevelPlayEventKind::ParallaxAlign),
            ("PlaybackShowTimeline", LevelPlayEventKind::PlaybackShowTimeline),
            ("TakePicturesWithTimeScale", LevelPlayEventKind::TakePicturesWithTimeScale),
            ("WalkingPattern", LevelPlayEventKind::WalkingPattern),
        ];
        assert_eq!(all_15.len(), 15);
        for (ctype, kind) in all_15 {
            assert_eq!(kind.condition_type(), ctype);
            assert!(allows_level_play_client_submit(ctype));
            assert!(!kind.progress_prefix().is_empty());
        }
        assert!(!allows_level_play_client_submit("DoInteract"));
        assert!(!allows_level_play_client_submit("PlayFlow"));
        assert!(!allows_level_play_client_submit("HandInItems"));
        assert!(allows_level_play_client_submit("ScheduleTime"));
        assert!(allows_level_play_client_submit("CheckClientConditionGroup"));
        assert!(allows_level_play_client_submit("FinishArcadeGameplay"));
    }

    #[test]
    fn level_play_quest_failed_inside_sequence_ignores_passive_failed_conditions() {
        use crate::component::player::{
            PlayerBasicComponent, PlayerEchoComponent, PlayerInventoryComponent,
            PlayerMapComponent, PlayerProgressComponent, PlayerQuestComponent,
            PlayerWeaponComponent,
        };
        use crate::sink::VecPushSink;
        use sonoro_gamesv_data::Assets;
        use sonoro_gamesv_data::lazy_node_store::NodeEntry;
        use std::time::{SystemTime, UNIX_EPOCH};

        let dir = std::env::temp_dir().join(format!(
            "wuwa_lp_fail_seq_test_{}_{}",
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

        let passive_fcs = [
            serde_json::json!({ "CanGiveUp": true }),
            serde_json::json!({
                "CompareVar": [{
                    "Var": { "Source": "Global", "Keyword": "unused_fail_var" },
                    "Value": { "Source": "Constant", "Value": 1 },
                    "Compare": "Eq"
                }]
            }),
            serde_json::json!({ "EntityDeathCondition": { "EntityIds": [999_001] } }),
            serde_json::json!({ "IsLeaveDungeonFailure": true }),
        ];

        for (idx, fc) in passive_fcs.into_iter().enumerate() {
            let lp_id = 990_000_000 + idx as i32;
            let mut sink = VecPushSink::default();
            let mut events = EventQueue::default();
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
            quest.info.progress.entered_level_plays.push(lp_id);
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
            scene.scene_loading_finished = true;

            let nodes = vec![
                NodeEntry {
                    id: 1,
                    parent_id: 0,
                    node_type: "Sequence".to_string(),
                    count: 0,
                    reward_id: 0,
                    data: serde_json::json!({"Type": "Sequence", "Id": 1, "ParentNodeId": 0}),
                },
                NodeEntry {
                    id: 2,
                    parent_id: 1,
                    node_type: "ChildQuest".to_string(),
                    count: 0,
                    reward_id: 0,
                    data: serde_json::json!({
                        "Type": "ChildQuest",
                        "Id": 2,
                        "ParentNodeId": 1,
                        "Condition": {
                            "Type": "ReachArea",
                            "Pos": { "X": 500_000.0, "Y": 500_000.0, "Z": 0.0 },
                            "Range": 100
                        }
                    }),
                },
                NodeEntry {
                    id: 3,
                    parent_id: 1,
                    node_type: "QuestFailed".to_string(),
                    count: 0,
                    reward_id: 0,
                    data: serde_json::json!({
                        "Type": "QuestFailed",
                        "Id": 3,
                        "ParentNodeId": 1,
                        "FailedCondition": fc
                    }),
                },
            ];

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
            let mut lctx = LevelPlayContext::from_quest_ctx(&mut qctx).unwrap();
            let mut newly_activated = Vec::new();
            let mut newly_actions = Vec::new();
            let mut dirty_pc = false;
            let mut steps = 0usize;
            let res = step_level_play_node(
                &mut lctx,
                lp_id,
                &nodes,
                &nodes[0],
                false,
                true,
                None,
                &mut newly_activated,
                &mut newly_actions,
                &mut None,
                &mut dirty_pc,
                &mut steps,
            )
            .unwrap();
            assert_eq!(res, LpStepResult::Running, "passive FailedCondition idx={idx}");
            assert!(!lctx.quest_comp.info.completed_level_plays.contains(&lp_id));
            assert_ne!(lctx.scene.last_lp_rollback.0, lp_id);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn level_play_fix_processor_runs_once_and_respects_node_reset() {
        use crate::component::player::{
            PlayerBasicComponent, PlayerEchoComponent, PlayerInventoryComponent,
            PlayerMapComponent, PlayerProgressComponent, PlayerQuestComponent,
            PlayerWeaponComponent,
        };
        use crate::sink::VecPushSink;
        use sonoro_gamesv_data::Assets;
        use sonoro_gamesv_data::lazy_node_store::NodeEntry;
        use sonoro_proto::enums::BtType;
        use std::time::{SystemTime, UNIX_EPOCH};

        let dir = std::env::temp_dir().join(format!(
            "wuwa_lp_fix_test_{}_{}",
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
        let mut events = EventQueue::default();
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
        scene.join_scene_pushed = true;
        scene.scene_loading_finished = true;

        let lp_id = 143_850_005;
        let cq_node = NodeEntry {
            id: 36,
            parent_id: 2,
            node_type: "ChildQuest".to_string(),
            count: 0,
            reward_id: 0,
            data: serde_json::json!({
                "Type": "ChildQuest",
                "Id": 36,
                "ParentNodeId": 2,
                "Condition": {
                    "Type": "CheckConditionGroup",
                    "Condition": {
                        "Type": 0,
                        "Conditions": [{
                            "Type": "CheckEntitesExist",
                            "EntityIds": [888_001],
                            "IsExist": true
                        }]
                    }
                },
                "FixProcessor": {
                    "FixActions": [{
                        "Timing": "OnProgress",
                        "Condition": {
                            "Type": 0,
                            "Conditions": [{
                                "Type": "CheckEntitesExist",
                                "EntityIds": [888_001],
                                "IsExist": false
                            }]
                        },
                        "ThenActions": [
                            {
                                "Name": "SetVar",
                                "Params": {
                                    "VarLeft": {
                                        "Type": "Int",
                                        "Source": "Global",
                                        "Keyword": "lp_fix_test_var"
                                    },
                                    "VarRight": {
                                        "Source": "Constant",
                                        "Value": 1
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
        let mut lctx = LevelPlayContext::from_quest_ctx(&mut qctx).unwrap();

        let first = run_lp_fix_processor(&mut lctx, lp_id, &cq_node, &["OnProgress", "Default"], true)
            .unwrap();
        assert!(first.ran_any && first.finish_condition);
        assert_eq!(lctx.quest_comp.info.get_var_int("lp_fix_test_var"), 1);

        let second =
            run_lp_fix_processor(&mut lctx, lp_id, &cq_node, &["OnProgress", "Default"], true)
                .unwrap();
        assert!(!second.ran_any && !second.finish_condition);

        lctx.scene
            .clear_fix_actions_for_node(BtType::BtTypeLevelPlay, lp_id, cq_node.id);
        let after_reset =
            run_lp_fix_processor(&mut lctx, lp_id, &cq_node, &["OnProgress", "Default"], true)
                .unwrap();
        assert!(after_reset.ran_any && after_reset.finish_condition);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn condition_matches_tag_entity_checks_nested_entity_ids_without_false_positives() {
        let nested: serde_json::Map<String, Value> = serde_json::from_value(serde_json::json!({
            "Type": "CheckEntityState",
            "Conditions": [{"EntityId": 223800510, "State": "关卡.Common.状态.激活"}]
        }))
        .unwrap();
        assert!(condition_has_any_entity_id(&nested));
        assert!(condition_matches_tag_entity(&nested, 223800510));
        assert!(!condition_matches_tag_entity(&nested, 10000101));

        let bare: serde_json::Map<String, Value> = serde_json::from_value(serde_json::json!({
            "Type": "WaitBattleCondition"
        }))
        .unwrap();
        assert!(!condition_has_any_entity_id(&bare));
        assert!(!condition_matches_tag_entity(&bare, 10000101));
    }

    #[test]
    fn parallel_and_parallel_select_wait_for_required_children() {
        let lp_id = 991_000_001;
        let nodes = vec![
            NodeEntry {
                id: 1,
                parent_id: 0,
                node_type: "Parallel".to_string(),
                count: 0,
                reward_id: 0,
                data: serde_json::json!({}),
            },
            NodeEntry {
                id: 2,
                parent_id: 1,
                node_type: "ChildQuest".to_string(),
                count: 0,
                reward_id: 0,
                data: serde_json::json!({}),
            },
            NodeEntry {
                id: 3,
                parent_id: 1,
                node_type: "ChildQuest".to_string(),
                count: 0,
                reward_id: 0,
                data: serde_json::json!({}),
            },
            NodeEntry {
                id: 10,
                parent_id: 0,
                node_type: "ParallelSelect".to_string(),
                count: 0,
                reward_id: 0,
                data: serde_json::json!({ "Count": 2 }),
            },
            NodeEntry {
                id: 11,
                parent_id: 10,
                node_type: "ChildQuest".to_string(),
                count: 0,
                reward_id: 0,
                data: serde_json::json!({}),
            },
            NodeEntry {
                id: 12,
                parent_id: 10,
                node_type: "ChildQuest".to_string(),
                count: 0,
                reward_id: 0,
                data: serde_json::json!({}),
            },
            NodeEntry {
                id: 13,
                parent_id: 10,
                node_type: "ChildQuest".to_string(),
                count: 0,
                reward_id: 0,
                data: serde_json::json!({}),
            },
        ];

        assert!(has_pending_sibling_child_quests(None, lp_id, &nodes, 2));
        assert!(has_pending_sibling_child_quests(None, lp_id, &nodes, 11));

        let mut pc = crate::component::player::PlayerProgressComponent::default();
        pc.info.set_key_int(&format!("lp_node:{lp_id}:11"), 1);
        assert!(!has_pending_sibling_child_quests(
            Some(&pc),
            lp_id,
            &nodes,
            12
        ));
    }
}
