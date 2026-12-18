use std::collections::BTreeMap;
use std::io;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};
use sonoro_gamesv_data::Assets;
use sonoro_gamesv_data::asset_indexes;

use crate::helpers::client_compat;
use sonoro_gamesv_data::tables::entity_components::range::ShapeConfig;
use sonoro_gamesv_data::tables::level_entity_config::LevelEntityConfig;
use sonoro_gamesv_fs::cosmetic_info::CosmeticInfo;
use sonoro_gamesv_fs::file_util;
use sonoro_gamesv_fs::inventory_info::InventoryInfo;
use sonoro_gamesv_fs::last_scene_info::LastSceneInfo;
use sonoro_gamesv_fs::quest_info::{QuestInfo, append_unique_int, append_unique_str, remove_int_value, remove_str_value};
use sonoro_proto::enums::{
    AfterTeleportScreenColor, BtType, ChangeReason, ERemoveEntityType, EnableFunctionType,
    ExitVehicleType, GameCtxType, GravityFlipType, IllustratedType, KeepMovementState,
    LiftMoveType, MoveStatus, Mp4BackgroundColor, SuspendType, TeleportReason, TimerSetType,
    TransitionType,
};
use sonoro_proto::pb::{
    ActionResetPosPrePerformanceNotify, AddGuestNotify, AudioStatePb, AudioStateUpdateNotify,
    BehaviorTreeCtxPb, BtSuspendNotify, BtVarUpdateNotify, CommonTagData, ElevatorMoveNotify,
    EnableFBParam, EnableFunctionInfo, EnableNearbyTrackingNotify, EnableSystemFuncInfo,
    EntityAddBubbleNotify, EntityAddDynamicInteractNotify, EntityCommonTagNotify, EntityCtxPb,
    EntityPosResetNotify, EntityRemoveBubbleNotify, EntityRemoveDynamicInteractNotify,
    EntityRemoveInfo, EntityRemoveNotify, EntityStateReadyNotify, EntityVarUpdateNotify,
    FadeBackgroundFadeInEffectBlackPb, FadeBackgroundFadeInEffectBlackPbFadeInOneof,
    FadeBackgroundFadeInEffectBlackPbFadeOutOneof, FadeBackgroundFadeInEffectPb,
    FadeBackgroundFadeInEffectPbFadeInEffectPbOneof, FadeBackgroundFadeInEffectScreenPb,
    FadeBackgroundFadeOutEffectBlackPb, FadeBackgroundFadeOutEffectBlackPbFadeInOneof,
    FadeBackgroundFadeOutEffectBlackPbFadeOutOneof, FadeBackgroundFadeOutEffectPb,
    FadeBackgroundFadeOutEffectPbFadeOutEffectPbOneof, FadeBackgroundFadeOutEffectSceenPb,
    FloorParams, FlowActionCtxPb, FlowShowEntityNotify, FuncOpenUpdateNotify, Function,
    GameCtxPb, GameCtxPbCtxInfoOneof, GameplayCueNotify, GravityFlipUpdateTypeNotify,
    GuideCondDoneNotify, HonamiStoryCustomLoadingPb, ICustomScreenBackgroundImagePb,
    ICustomScreenLoadingCyberpunkPb, ICustomScreenLoadingPb, ICustomScreenLoadingPbLoadingTypeOneof,
    ICustomScreenSpinePb, ICustomScreenTextSettingPb, ICustomScreenTextSettingPbEdTextContentOneof,
    ICustomScreenTextSettingPbShowTextInfoOneof, ICustomScreenTextSettingPbTextContentOneof,
    ICustomScreenTypeBasePb, ICustomScreenTypeBasePbScreenPbOneof, ICustomShowUiPb,
    ICustomShowUiPbCustomScreenTextSettingPbOneof, ICustomShowUiPbHideCircleOneof,
    IllustratedEntry, IllustratedUnlockNotify, InstanceTimer, InstanceTimerNotify,
    InstResultNotify, InstSettleNotify, LeaveSceneNotify, LevelPlayStateNotify,
    LiftMoveTypeCustomSpeedPb, LiftMoveTypeDefaultPb, LiftMoveTypePb, LiftMoveTypeTeleportPb,
    MailInfosNotify, MapMarkShowIdInfoUpdateNotify, ModifyEntityCampNotify, MovePackageNotify,
    MoveSplineConfig, MoveSplineConfigCircleOneof, MoveSplineConfigCycleOneof,
    MoveSplineConfigEndPointOneof, MoveSplineConfigLookDirOneof, MoveSplineConfigStartPointOneof,
    MoveSplineStatusNotify, Mp4BackgroundColorPb, NormalItem, NormalItemUpdateNotify,
    OccupationPbInfo, OperationRestrictionNotify, PlayerVarNotify, RemoveGuestNotify,
    RoleTrialCloseNotify, RoleTrialOpenNotify, RoverRogueRoomInfoNotify, SceneAreaState,
    SceneAreaStateNotify, SceneChangeDataLayerNotify, SceneItemMoveTargetInfo,
    SceneItemMoveTargetNotify, SceneItemSplineRuntimeData, SceneItemStateChangeConditionAction,
    SceneSubLevelsChangedNotify, SceneTimeInfo, SeamlessTeleportFinishConfigPb,
    ShortMessageInfo, ShortMessageUpdateNotify, StateChangeActionCtxPb, SummonEntityNotify,
    SyncSceneTimeNotify, TeleportNotify, TeleportUpdateNotify, TemporaryTeleportAllInfoNotify,
    TimeLockInfoNotify, TimerInfoPb, TransitionFlowPb, TransitionInSeamlessPb,
    TransitionInSeamlessPbConfigOneof, TransitionInSeamlessPbDOLLARiyOneof,
    TransitionInSeamlessPbEffectDaPathOneof, TransitionInSeamlessPbWeatherDaPathOneof,
    TransitionMp4Pb, TransitionMp4PbScreenColorOneof, TransitionOptionPb,
    TransitionOptionPbOptionOneof, TransitionPlayFlowActionParamPb, TransitionPlayFlowPb,
    TransitionWithCharacterDisplayPb, TransitionWithCustomLoadingPb,
    TransitionWithSpecialCustomLoadingPb, TransitionWithSpecialCustomLoadingPbLoadingTypeOneof,
    TransitionWithSpineLoadingPb, TransitionWithSpineLoadingPbAkEventOneof,
    TransitionWithSpineLoadingPbBackgroundFadeInEffectPbOneof,
    TransitionWithSpineLoadingPbBackgroundFadeOutEffectPbOneof,
    TransitionWithSpineLoadingPbCustomShowUiPbOneof, TransitionWithSpineLoadingPbTimeOneof,
    TreasureBoxSlotAllInfoNotify, TrialRoleItem, UpdateEnableFunctionNotify,
    UpdateEnableSystemNotify, UpdateTimerInfoNotify, VarDefinePb, VarDefinePbValueOneof, Vector,
    VehicleUpdateEntityNotify, VehicleUpdateNotify, WeatherNotify,
};
use sonoro_proto::wire::PbEnum;

use crate::component::comp_util;
use crate::component::entity::small::{EntityState, EntityType, LiftComponent, MoveSplineComponent};
use crate::component::entity::tag::TagComponent;
use crate::component::player::{PlayerCosmeticComponent, PlayerProgressComponent};
use crate::events::{BuffAdditionEntry, Event};
use crate::fsm::types::wake_reason;
use crate::handlers::tags as tags_handler;
use crate::helpers::condition::{
    is_pos_inside_range_shape, push_func_open_notify,
};
use crate::helpers::quest_types::{
    ActionCallbacks, DeferredBtVar, QuestContext, json_bool, json_float, json_i64, json_int,
    json_str, parse_int_list, parse_str_list, resolve_var_int_for_bt, resolve_var_name,
    scoped_var_key_with_bt,
};
use crate::helpers::reward::{self, RewardItem};
use crate::helpers::{gameplay_tags, gravity, map as map_helper, morale, prologue_quest, spline_state, trial_roles};
use crate::scene::{DynamicInteractKind, Scene, StateTagUpdate, now_millis};
use crate::sink::PushSink;

pub fn is_server_only_entity_action(name: &str) -> bool {
    matches!(
        name,
        "ChangeSelfEntityState"
            | "ChangeEntityState"
            | "AddBuffToPlayer"
            | "MoveWithSpline"
            | "NewMoveWithSpline"
            | "StopNewMoveWithSpline"
            | "DestroySelf"
            | "LockEntity"
            | "ModifySceneItemAttributeTag"
    )
}

/// Splits an action list into contiguous `(start_idx, end_idx)` ranges safe for client `ActionNotify`
/// execution, stripping server-only actions (and trailing/isolated `Wait` entries) that error in
/// `EntityContext` or race server notifications.
pub fn collect_client_action_ranges(actions: &[Value]) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut run_start: Option<usize> = None;
    let mut last_non_wait: Option<usize> = None;
    for (idx, val) in actions.iter().enumerate() {
        let name = val.get("Name").and_then(Value::as_str).unwrap_or("");
        if is_server_only_entity_action(name) {
            if let (Some(s), Some(e)) = (run_start, last_non_wait) {
                ranges.push((s, e));
            }
            run_start = None;
            last_non_wait = None;
            continue;
        }
        if name == "Wait" {
            continue;
        }
        if run_start.is_none() {
            run_start = Some(idx);
        }
        last_non_wait = Some(idx);
    }
    if let (Some(s), Some(e)) = (run_start, last_non_wait) {
        ranges.push((s, e));
    }
    ranges
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn is_deferred_weather_action(act: &Value) -> bool {
    let Some(obj) = act.as_object() else {
        return false;
    };
    matches!(
        json_str(obj.get("Name")),
        Some("SetWeather" | "SetWeatherLockState" | "SetTime" | "SetTimeLockState")
    )
}

fn is_deferred_wait_var_action(act: &Value) -> bool {
    act.as_object()
        .and_then(|obj| json_str(obj.get("Name")))
        .is_some_and(|n| {
            matches!(
                n,
                "SetVar"
                    | "CalculateVar"
                    | "LockEntity"
                    | "UnlockEntity"
                    | "ModifySceneItemAttributeTag"
            )
        })
}

pub fn is_action_disabled(act: &Value) -> bool {
    act.as_object()
        .and_then(|o| o.get("Disabled"))
        .and_then(Value::as_bool)
        == Some(true)
}

fn fade_effect_sum_ms(val: Option<&Value>, outer_key: &str, inner_key: &str) -> i64 {
    let Some(obj) = val
        .and_then(|v| v.get(outer_key))
        .and_then(|v| v.get(inner_key).or(Some(v)))
        .and_then(Value::as_object)
    else {
        return 0;
    };
    let in_s = json_float(obj.get("FadeInTime")).unwrap_or(0.0);
    let out_s = json_float(obj.get("FadeOutTime")).unwrap_or(0.0);
    let total = if in_s.is_finite() && in_s > 0.0 {
        f64::from(in_s)
    } else {
        0.0
    } + if out_s.is_finite() && out_s > 0.0 {
        f64::from(out_s)
    } else {
        0.0
    };
    (total * 1000.0).round() as i64
}

fn fade_duration_ms(params: Option<&serde_json::Map<String, Value>>) -> i64 {
    let secs = params
        .and_then(|p| {
            json_float(p.get("Duration")).or_else(|| {
                p.get("Ease")
                    .and_then(Value::as_object)
                    .and_then(|e| json_float(e.get("Duration")))
            })
        })
        .unwrap_or(0.0);
    if secs.is_finite() && secs > 0.0 {
        return (f64::from(secs) * 1000.0).round() as i64;
    }
    if let Some(bg) = params.and_then(|p| p.get("FadeBackground")) {
        let bg_ms = fade_effect_sum_ms(Some(bg), "FadeInEffect", "FadeInEffect")
            + fade_effect_sum_ms(Some(bg), "FadeOutEffect", "FadeOutEffect");
        if bg_ms > 0 {
            return bg_ms;
        }
    }
    0
}

fn screen_fade_delay_ms(act: &Value, allow_zero_fade_in: bool) -> i64 {
    if is_action_disabled(act) {
        return 0;
    }
    let Some(obj) = act.as_object() else {
        return 0;
    };
    let Some(name @ ("FadeInScreen" | "FadeOutScreen")) = json_str(obj.get("Name")) else {
        return 0;
    };
    let params = obj.get("Params").and_then(Value::as_object);
    if params
        .and_then(|p| json_bool(p.get("KeepFadeAfterTreeEnd")))
        .unwrap_or(false)
    {
        return 0;
    }
    let dur_ms = fade_duration_ms(params);
    if params
        .and_then(|p| json_bool(p.get("OnlyLowMemoryDeviceExecute")))
        .unwrap_or(false)
        && dur_ms <= 0
    {
        return 0;
    }
    if name == "FadeInScreen" && dur_ms <= 0 && !allow_zero_fade_in {
        return 0;
    }
    // Client opens BlackScreenFadeView/CameraFade asynchronously (`OpenLoading` + `GuaranteeActionInfo`
    // takes ~250-450ms on top of Ease.Duration); wait past completion so a follow-up node's
    // FadeOutScreen never beats RemoveLoadingPerform registration.
    let margin_ms = if name == "FadeInScreen" { 500 } else { 250 };
    (dur_ms + margin_ms).clamp(margin_ms, 300_000)
}

fn is_fade_in_deferred_action(act: &Value) -> bool {
    if is_action_disabled(act) {
        return false;
    }
    if crate::helpers::quest_engine::triggers::is_sync_play_flow_action(act)
        || is_deferred_weather_action(act)
        || crate::helpers::quest_types::wait_action_delay_ms(act) > 0
    {
        return true;
    }
    act.as_object()
        .and_then(|obj| json_str(obj.get("Name")))
        .is_some_and(|n| {
            matches!(
                n,
                "PlayFlow"
                    | "DestroyEntity"
                    | "AwakeEntity"
                    | "ChangeEntityState"
                    | "AddTrialCharacter"
                    | "RemoveTrialCharacter"
                    | "SetPlayerPos"
                    | "ServerSetPlayerPos"
                    | "TeleportDungeon"
                    | "TeleportDungeonPos"
                    | "FinishDungeon"
                    | "ExitDungeon"
                    | "FadeOutScreen"
                    | "SwitchSubLevels"
                    | "SwitchDataLayers"
                    | "AdjustPlayerCamera"
                    | "RestorePlayerCameraAdjustment"
                    | "SetPlayerOperationRestriction"
                    | "AddBuffToPlayer"
                    | "RemoveBuffFromPlayer"
                    | "SetVar"
                    | "CalculateVar"
            )
        })
}

fn should_defer_after_fade_in(actions: &[Value], fade_idx: usize) -> bool {
    let tail: Vec<&Value> = actions[fade_idx + 1..]
        .iter()
        .filter(|a| !is_action_disabled(a))
        .collect();
    tail.is_empty() || tail.into_iter().any(is_fade_in_deferred_action)
}

#[derive(Clone, Copy)]
enum WeatherDeferTarget {
    Flow(Option<i64>),
    Wait(i64),
}

thread_local! {
    static DEFERRED_ENTITY_STATE_CBS: std::cell::RefCell<Option<Vec<(i32, String)>>> =
        const { std::cell::RefCell::new(None) };
}

struct EntityStateCbDeferGuard(bool);

impl Drop for EntityStateCbDeferGuard {
    fn drop(&mut self) {
        if self.0 {
            DEFERRED_ENTITY_STATE_CBS.with(|cell| {
                *cell.borrow_mut() = None;
            });
        }
    }
}

fn flush_deferred_entity_state_callbacks<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &ActionCallbacks<'_, S>,
) -> io::Result<()> {
    let pending = DEFERRED_ENTITY_STATE_CBS.with(|cell| {
        cell.borrow_mut()
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    });
    if let Some(cb) = callbacks.on_entity_state_changed {
        for (eid, state_str) in pending {
            cb(ctx, eid, &state_str)?;
        }
    }
    Ok(())
}

fn has_scene_actor_ref_component(assets: &Assets, map_id: i32, cfg_id: i32) -> bool {
    use sonoro_gamesv_data::tables::entity_components::extra::ExtraKind;
    let Some(cfg) = assets.find_level_entity(map_id, i64::from(cfg_id)) else {
        return false;
    };
    cfg.ComponentsData.has_extra(ExtraKind::SceneActorRefComponent)
        || assets
            .find_template_config(&cfg.BlueprintType)
            .is_some_and(|tpl| {
                tpl.ComponentsData
                    .has_extra(ExtraKind::SceneActorRefComponent)
            })
}

fn collect_state_change_cfg_ids(
    scene_opt: Option<&Scene>,
    self_cfg_id: i32,
    act: &Value,
    out: &mut Vec<i32>,
) {
    let Some(obj) = act.as_object() else {
        return;
    };
    let Some(name) = json_str(obj.get("Name")) else {
        return;
    };
    let Some(params) = obj.get("Params").and_then(Value::as_object) else {
        return;
    };
    let resolve_self = || {
        (self_cfg_id > 0).then_some(self_cfg_id).or_else(|| {
            scene_opt.and_then(|s| {
                let owner_nid = s.active_flow_owner_entity_id;
                (owner_nid != 0)
                    .then(|| s.entity(owner_nid).map(|e| e.config.config_id))
                    .flatten()
                    .filter(|&id| id > 0)
            })
        })
    };
    match name {
        "ChangeEntityState" => {
            if let Some(eid) = json_int(params.get("EntityId")).filter(|&id| id > 0)
                && !out.contains(&eid)
            {
                out.push(eid);
            }
            for eid in parse_int_list(params.get("EntityIds")) {
                if eid > 0 && !out.contains(&eid) {
                    out.push(eid);
                }
            }
        }
        "ChangeSelfEntityState" => {
            if let Some(eid) = resolve_self()
                && !out.contains(&eid)
            {
                out.push(eid);
            }
        }
        "ToggleAirWall" => {
            if let Some(eid) = json_int(params.get("EntityId"))
                .filter(|&id| id > 0)
                .or_else(resolve_self)
                && !out.contains(&eid)
            {
                out.push(eid);
            }
        }
        _ => {}
    }
}

fn bt_meta_has_unrestored_adjust_camera(
    meta: Option<&crate::scene::PendingBtLevelEventMeta>,
) -> bool {
    let Some(m) = meta else {
        return false;
    };
    let has_adjust = m
        .full_actions
        .iter()
        .any(|act| json_str(act.get("Name")) == Some("AdjustPlayerCamera"));
    let has_restore = m
        .full_actions
        .iter()
        .any(|act| json_str(act.get("Name")) == Some("RestorePlayerCameraAdjustment"));
    has_adjust && !has_restore
}

fn collect_destroy_target_cfg_ids(
    scene_opt: Option<&Scene>,
    self_cfg_id: i32,
    act: &Value,
) -> Option<Vec<i32>> {
    let obj = act.as_object()?;
    let name = json_str(obj.get("Name"))?;
    match name {
        "DestroyEntity" => {
            let params = obj.get("Params").and_then(Value::as_object)?;
            let mut ids = Vec::new();
            if let Some(eid) = json_int(params.get("EntityId")).filter(|&id| id > 0) {
                ids.push(eid);
            }
            for eid in parse_int_list(params.get("EntityIds")) {
                if eid > 0 && !ids.contains(&eid) {
                    ids.push(eid);
                }
            }
            Some(ids)
        }
        "DestroySelf" => {
            let cid = (self_cfg_id > 0).then_some(self_cfg_id).or_else(|| {
                scene_opt.and_then(|s| {
                    let owner_nid = s.active_flow_owner_entity_id;
                    (owner_nid != 0)
                        .then(|| s.find_config_id_by_net_id(owner_nid))
                        .flatten()
                        .filter(|&id| id > 0)
                })
            })?;
            Some(vec![cid])
        }
        _ => None,
    }
}

pub fn execute_action_list<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &mut ActionCallbacks<'_, S>,
    quest_id: i32,
    node_id: i32,
    actions: &[Value],
) -> io::Result<()> {
    let installed_state_defer =
        if actions.len() > 1 && callbacks.on_entity_state_changed.is_some() {
            DEFERRED_ENTITY_STATE_CBS.with(|cell| {
                let mut guard = cell.borrow_mut();
                if guard.is_none() {
                    *guard = Some(Vec::new());
                    true
                } else {
                    false
                }
            })
        } else {
            false
        };
    let _state_cb_guard = EntityStateCbDeferGuard(installed_state_defer);
    let mut state_changed_cfg_ids: Vec<i32> = Vec::new();
    let mut weather_defer: Option<WeatherDeferTarget> = None;
    let mut cumulative_wait_ms = 0i64;
    let mut has_queued_wait_action = false;
    let mut has_explicit_wait = false;
    let mut has_fade_in_wait = false;
    let mut deferred_finish_dungeon_inst: Option<i32> = None;

    for (idx, act) in actions.iter().enumerate() {
        if is_action_disabled(act) {
            continue;
        }
        let can_defer = !callbacks.defer_flow_transition && ctx.scene.is_some();
        if can_defer && let Some(WeatherDeferTarget::Flow(flow_inc)) = weather_defer {
            if let Some(scene) = ctx.scene.as_deref_mut() {
                scene.enqueue_post_flow_actions_with_meta(
                    flow_inc,
                    callbacks.bt_type,
                    quest_id,
                    node_id,
                    callbacks.self_entity_config_id,
                    actions[idx..].to_vec(),
                    callbacks.bt_level_event.as_ref().map(|m| m.shifted(idx)),
                );
            }
            has_queued_wait_action = true;
            break;
        }

        let is_sync_flow =
            can_defer && crate::helpers::quest_engine::triggers::is_sync_play_flow_action(act);
        let explicit_wait_ms = if can_defer && !is_sync_flow {
            crate::helpers::quest_types::wait_action_delay_ms(act)
        } else {
            0
        };
        let wait_ban_input = json_str(act.get("Name")) == Some("Wait")
            && act
                .get("Params")
                .and_then(|p| json_bool(p.get("BanInput")))
                == Some(true);
        if explicit_wait_ms > 0
            && wait_ban_input
            && ctx
                .scene
                .as_deref()
                .is_some_and(|s| !s.operation_restriction_active)
        {
            let due_ms = now_millis().saturating_add(cumulative_wait_ms.saturating_add(explicit_wait_ms));
            if let Some(scene) = ctx.scene.as_deref_mut() {
                scene.operation_restriction_active = true;
                scene.operation_restriction_owner_quest = quest_id;
                scene.arm_ban_input_lift(callbacks.bt_type, quest_id, due_ms);
            }
            ctx.sink.push(
                OperationRestrictionNotify::MSG_ID,
                &OperationRestrictionNotify {
                    IsNull: false,
                    Params: br#"{"Type":"DisableAll"}"#.to_vec(),
                },
            );
        }
        let sublevel_defer_ms = if can_defer && !is_sync_flow && explicit_wait_ms <= 0 {
            crate::helpers::quest_types::switch_sub_levels_teleport_defer_ms(actions, idx)
        } else {
            0
        };
        if can_defer
            && !is_sync_flow
            && explicit_wait_ms <= 0
            && sublevel_defer_ms <= 0
            && let Some(map_id) = ctx.scene.as_deref().map(|s| s.instance_id)
            && let Some((non_qte_ids, qte_ids)) =
                split_awake_entity_qte_ids(ctx.assets, map_id, act)
        {
            let now_ms = now_millis();
            let teleport_in_flight = ctx
                .scene
                .as_deref()
                .is_some_and(|s| s.is_client_teleport_in_flight(now_ms));
            let matching_flow_inc_id = if teleport_in_flight {
                None
            } else {
                ctx.scene.as_deref().and_then(|s| {
                    s.async_flows.iter().rev().find_map(|af| {
                        (af.bt_type == callbacks.bt_type
                            && af.quest_id == quest_id
                            && af.node_id == node_id
                            && !af.qte_defer_timed_out
                            && flow_has_dialogue_or_cutscene(
                                ctx.assets,
                                &af.flow_list_name,
                                af.flow_id,
                                af.state_id,
                            ))
                        .then_some(af.inc_id)
                    })
                })
            };
            if teleport_in_flight || matching_flow_inc_id.is_some() {
                if !non_qte_ids.is_empty() {
                    let non_qte_act = serde_json::json!({
                        "Name": "AwakeEntity",
                        "Params": { "EntityIds": non_qte_ids }
                    });
                    execute_action(ctx, callbacks, quest_id, node_id, &non_qte_act)?;
                }
                let qte_only_act = serde_json::json!({
                    "Name": "AwakeEntity",
                    "Params": { "EntityIds": qte_ids }
                });
                if let Some(scene) = ctx.scene.as_deref_mut() {
                    if teleport_in_flight {
                        let until_ms = scene
                            .client_teleport_in_flight_until_ms
                            .unwrap_or_else(|| now_ms.saturating_add(25_000));
                        scene.enqueue_post_teleport_actions_with_meta(
                            until_ms,
                            callbacks.bt_type,
                            quest_id,
                            node_id,
                            callbacks.self_entity_config_id,
                            vec![qte_only_act],
                            None,
                        );
                    } else if let Some(af_inc_id) = matching_flow_inc_id {
                        scene.enqueue_post_flow_or_timeout_actions_with_meta(
                            af_inc_id,
                            now_ms.saturating_add(8_000),
                            callbacks.bt_type,
                            quest_id,
                            node_id,
                            callbacks.self_entity_config_id,
                            vec![qte_only_act],
                            None,
                        );
                    }
                }
                has_queued_wait_action = true;
                continue;
            }
        }
        if (explicit_wait_ms > 0 || sublevel_defer_ms > 0) && idx + 1 < actions.len() {
            if sublevel_defer_ms > 0 {
                execute_action(ctx, callbacks, quest_id, node_id, act)?;
            }
            let total_delay_ms =
                cumulative_wait_ms.saturating_add(explicit_wait_ms.max(sublevel_defer_ms));
            let due_ms = now_millis().saturating_add(total_delay_ms);
            if let Some(scene) = ctx.scene.as_deref_mut() {
                scene.enqueue_wait_actions_with_meta(
                    due_ms,
                    callbacks.bt_type,
                    quest_id,
                    node_id,
                    callbacks.self_entity_config_id,
                    actions[idx + 1..].to_vec(),
                    callbacks
                        .bt_level_event
                        .as_ref()
                        .map(|m| m.shifted(idx + 1)),
                );
            }
            has_queued_wait_action = true;
            break;
        }
        let step_delay_ms = if explicit_wait_ms > 0 {
            explicit_wait_ms
        } else if can_defer && !is_sync_flow {
            screen_fade_delay_ms(act, callbacks.bt_type != BtType::BtTypeLevelPlay)
        } else {
            0
        };

        if can_defer && let Some(WeatherDeferTarget::Wait(due_ms)) = weather_defer {
            if step_delay_ms > 0 {
                if explicit_wait_ms > 0 {
                    has_explicit_wait = true;
                }
                if json_str(act.get("Name")) == Some("FadeInScreen")
                    && should_defer_after_fade_in(actions, idx)
                {
                    has_fade_in_wait = true;
                }
                cumulative_wait_ms += step_delay_ms;
                weather_defer = Some(WeatherDeferTarget::Wait(now_millis() + cumulative_wait_ms));
                if !has_queued_wait_action {
                    execute_action(ctx, callbacks, quest_id, node_id, act)?;
                }
                continue;
            }
            if is_sync_flow || has_fade_in_wait {
                if let Some(scene) = ctx.scene.as_deref_mut() {
                    scene.enqueue_wait_actions_with_meta(
                        due_ms,
                        callbacks.bt_type,
                        quest_id,
                        node_id,
                        callbacks.self_entity_config_id,
                        actions[idx..].to_vec(),
                        callbacks.bt_level_event.as_ref().map(|m| m.shifted(idx)),
                    );
                }
                has_queued_wait_action = true;
                break;
            }
            if is_deferred_weather_action(act)
                || (has_explicit_wait && is_deferred_wait_var_action(act))
            {
                if let Some(scene) = ctx.scene.as_deref_mut() {
                    has_queued_wait_action = true;
                    scene.enqueue_wait_actions(
                        due_ms,
                        callbacks.bt_type,
                        quest_id,
                        node_id,
                        callbacks.self_entity_config_id,
                        vec![act.clone()],
                    );
                }
                continue;
            }
        }
        if can_defer
            && !callbacks.force_destroy_entities
            && !state_changed_cfg_ids.is_empty()
            && let Some(destroy_ids) =
                collect_destroy_target_cfg_ids(ctx.scene.as_deref(), callbacks.self_entity_config_id, act)
        {
            let map_id = ctx.scene.as_deref().map_or(0, |s| s.instance_id);
            let mut deferred_ids = Vec::new();
            let mut immediate_ids = Vec::new();
            for eid in destroy_ids {
                let is_spawned = ctx
                    .scene
                    .as_deref()
                    .is_some_and(|s| s.find_entity_net_id_by_config_id(eid).is_some());
                if state_changed_cfg_ids.contains(&eid)
                    && is_spawned
                    && has_scene_actor_ref_component(ctx.assets, map_id, eid)
                {
                    deferred_ids.push(eid);
                } else {
                    immediate_ids.push(eid);
                }
            }
            if !deferred_ids.is_empty() {
                let force_cam =
                    bt_meta_has_unrestored_adjust_camera(callbacks.bt_level_event.as_ref());
                if !immediate_ids.is_empty() {
                    destroy_config_ids_with_opts(
                        ctx,
                        &immediate_ids,
                        callbacks.force_destroy_entities,
                        force_cam,
                    )?;
                }
                crate::helpers::quest_engine::triggers::fire_trigger_exit_actions_on_destroy(
                    ctx,
                    &deferred_ids,
                    force_cam,
                )?;
                clear_active_air_passages(ctx, Some(&deferred_ids))?;
                reset_trigger_counts_for_config_ids(ctx, &deferred_ids)?;
                for &eid in &deferred_ids {
                    let multi_map = is_multi_map_entity(ctx.assets, i64::from(eid));
                    ctx.quest_comp
                        .info
                        .set_entity_hidden_in_map(map_id, eid, multi_map);
                }
                let due_ms = now_millis().saturating_add(200);
                let defer_act = serde_json::json!({
                    "Name": "DestroyEntity",
                    "Params": { "EntityIds": deferred_ids },
                });
                if let Some(scene) = ctx.scene.as_deref_mut() {
                    scene.enqueue_wait_actions(
                        due_ms,
                        callbacks.bt_type,
                        quest_id,
                        node_id,
                        callbacks.self_entity_config_id,
                        vec![defer_act],
                    );
                }
                continue;
            }
        }
        let teleport_follows = json_str(act.get("Name")) == Some("SwitchDataLayers")
            && actions[idx + 1..].iter().any(|next_act| {
                matches!(
                    json_str(next_act.get("Name")),
                    Some("TeleportDungeon" | "ExitDungeon" | "LeaveDungeon")
                )
            });
        let finish_before_exit = json_str(act.get("Name")) == Some("FinishDungeon")
            && !callbacks.defer_flow_transition
            && actions[idx + 1..].iter().any(|next_act| {
                matches!(
                    json_str(next_act.get("Name")),
                    Some("TeleportDungeon" | "TeleportDungeonPos" | "ExitDungeon" | "LeaveDungeon")
                )
            });
        if teleport_follows
            && let Some(params) = act.get("Params").and_then(Value::as_object)
        {
            let load_layers = parse_int_list(params.get("LoadDataLayers"));
            let unload_layers = parse_int_list(params.get("UnloadDataLayers"));
            apply_data_layer_change_with_notify(ctx, &load_layers, &unload_layers, false)?;
        } else if finish_before_exit {
            let empty_map = Map::new();
            let params = act.get("Params").and_then(Value::as_object).unwrap_or(&empty_map);
            // Run TeleportDungeon/ExitDungeon first so `pending_transition_instance_id` is armed
            // before `on_dungeon_event` advances quests into post-dungeon PlayFlow nodes.
            if let Some(inst_id) = apply_finish_dungeon_with_event(ctx, params, false)? {
                deferred_finish_dungeon_inst = Some(inst_id);
            }
        } else if matches!(
            json_str(act.get("Name")),
            Some("SetPlayerPos" | "ServerSetPlayerPos")
        ) && actions[idx + 1..]
            .iter()
            .any(|next_act| !is_action_disabled(next_act) && json_str(next_act.get("Name")) == Some("FadeOutScreen"))
        {
            if let Some(obj) = act.as_object() {
                let empty_map = Map::new();
                let params = obj.get("Params").and_then(Value::as_object).unwrap_or(&empty_map);
                let action_id = json_int(obj.get("ActionId")).unwrap_or(0);
                teleport_player_from_action_with_fade_hint(
                    ctx,
                    params,
                    action_id,
                    callbacks.is_flow_action,
                    callbacks.flow_action_ctx.as_ref(),
                    true,
                );
            }
        } else {
            execute_action(ctx, callbacks, quest_id, node_id, act)?;
            collect_state_change_cfg_ids(
                ctx.scene.as_deref(),
                callbacks.self_entity_config_id,
                act,
                &mut state_changed_cfg_ids,
            );
        }

        if is_sync_flow && let Some(scene) = ctx.scene.as_deref() {
            if scene.is_flow_active_for_node(callbacks.bt_type, quest_id, node_id) {
                weather_defer = Some(WeatherDeferTarget::Flow(Some(scene.active_flow_inc_id)));
            } else if scene.has_pending_flow_for_bt_node(callbacks.bt_type, quest_id, node_id) {
                weather_defer = Some(WeatherDeferTarget::Flow(None));
            }
        } else if step_delay_ms > 0 {
            if explicit_wait_ms > 0 {
                has_explicit_wait = true;
            }
            if json_str(act.get("Name")) == Some("FadeInScreen")
                && should_defer_after_fade_in(actions, idx)
            {
                has_fade_in_wait = true;
            }
            cumulative_wait_ms += step_delay_ms;
            weather_defer = Some(WeatherDeferTarget::Wait(now_millis() + cumulative_wait_ms));
        }
    }
    if let Some(inst_id) = deferred_finish_dungeon_inst {
        crate::helpers::quest_engine::events::on_dungeon_event(ctx, inst_id, true)?;
    }
    if !callbacks.defer_flow_transition
        && has_fade_in_wait
        && !has_queued_wait_action
        && callbacks.bt_type == BtType::BtTypeLevelPlay
        && quest_id > 0
        && node_id > 0
        && let Some(WeatherDeferTarget::Wait(due_ms)) = weather_defer
        && let Some(scene) = ctx.scene.as_deref_mut()
    {
        scene.enqueue_bt_node_wait(due_ms, callbacks.bt_type, quest_id, node_id);
    }
    if installed_state_defer {
        flush_deferred_entity_state_callbacks(ctx, callbacks)?;
    }
    Ok(())
}

pub fn execute_action<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &mut ActionCallbacks<'_, S>,
    quest_id: i32,
    node_id: i32,
    act: &Value,
) -> io::Result<()> {
    if is_action_disabled(act) {
        return Ok(());
    }
    let Some(act_obj) = act.as_object() else {
        return Ok(());
    };
    let Some(name) = json_str(act_obj.get("Name")) else {
        return Ok(());
    };
    let empty_map = Map::new();
    let params = act_obj
        .get("Params")
        .and_then(|v| v.as_object())
        .unwrap_or(&empty_map);

    match name {
        "AwakeEntity" => apply_awake_entity(ctx, params)?,
        "DestroyEntity" => apply_destroy_entity(
            ctx,
            params,
            callbacks.force_destroy_entities,
            bt_meta_has_unrestored_adjust_camera(callbacks.bt_level_event.as_ref()),
        )?,
        "DestroySelf" => {
            if callbacks.self_entity_config_id > 0 {
                destroy_config_ids(ctx, &[callbacks.self_entity_config_id])?;
            } else {
                apply_destroy_self(ctx, callbacks.self_entity_config_id)?;
            }
        }
        "ChangeEntityState" => apply_change_entity_state(ctx, callbacks, params)?,
        "ChangeSelfEntityState" => apply_change_self_entity_state(ctx, callbacks, params)?,
        "SetEntityVisible" => apply_set_entity_visible(ctx, params)?,
        "HideSpecificEntities" => apply_entity_visibility_list(ctx, params.get("EntityIds"), false)?,
        "ShowSpecificEntities" => apply_entity_visibility_list(ctx, params.get("EntityIds"), true)?,
        "HideGroup" => apply_hide_group(ctx, params)?,
        "ShowHidedGroup" => apply_show_hided_group(ctx, params)?,
        "HideTargetRange" => apply_hide_target_range(ctx, params)?,
        "ShowTargetRange" => apply_show_target_range(ctx, params)?,
        "HideByRangeInFlow" => apply_hide_by_range_in_flow(ctx, params)?,
        "ShowAllHidedGroupInFlow" => restore_all_hidden_groups(ctx)?,
        "LockEntity" => apply_lock_entities(ctx, params.get("EntityIds"), true)?,
        "UnlockEntity" => apply_lock_entities(ctx, params.get("EntityIds"), false)?,
        "ToggleAirWall" => apply_toggle_air_wall(ctx, callbacks, params)?,
        "SwitchDataLayers" => {
            let load_layers = parse_int_list(params.get("LoadDataLayers"));
            let unload_layers = parse_int_list(params.get("UnloadDataLayers"));
            apply_data_layer_change(ctx, &load_layers, &unload_layers)?;
        }
        "SwitchSubLevels" => {
            let switch_ty = json_str(params.get("Type")).unwrap_or("Directly");
            if switch_ty != "Preload" {
                let loads = parse_str_list(params.get("LoadLevels"));
                let unloads = parse_str_list(params.get("UnloadLevels"));
                let hides = parse_str_list(params.get("HideLevels"));
                let tp_eid = json_int(params.get("TeleportEntityId")).unwrap_or(0);
                apply_sub_level_change(ctx, &loads, &unloads, &hides, tp_eid)?;
            }
        }
        "AddTrialCharacter" => apply_add_trial_character(ctx, params)?,
        "RemoveTrialCharacter" => apply_remove_trial_character(ctx, params)?,
        "AddBuffToPlayer" | "AddBuffToTriggeredEntity" => {
            let lp_restore_id = (callbacks.bt_type == sonoro_proto::enums::BtType::BtTypeLevelPlay
                && quest_id > 0)
                .then_some(quest_id);
            apply_quest_buff_action(ctx, params, true, false, lp_restore_id);
        }
        "RemoveBuffFromPlayer"
        | "RemoveBuffFromTriggeredEntity"
        | "RemoveBuffToTriggeredEntity" => {
            apply_quest_buff_action(ctx, params, true, true, None);
        }
        "AddBuffToEntity" => apply_quest_buff_action(ctx, params, false, false, None),
        "RemoveBuffFromEntity" => apply_quest_buff_action(ctx, params, false, true, None),
        "PlayFlow" => {
            if callbacks.start_flow.is_some() {
                let act_async = json_bool(act_obj.get("Async"));
                crate::helpers::quest_engine::triggers::start_flow_with_mode_bt(
                    ctx,
                    quest_id,
                    node_id,
                    callbacks.bt_type,
                    params,
                    true,
                    act_async,
                )?;
            }
        }
        "ChangeState" => {
            if let Some(sid) = json_int(params.get("StateId"))
                && let Some(scene) = ctx.scene.as_deref_mut()
            {
                if callbacks.defer_flow_transition {
                    scene.flow_next_state_id = sid;
                } else if callbacks.start_flow_state.is_some() {
                    if !scene.active_flow_list_name.is_empty() {
                        let bt_type = scene.active_flow_bt_type;
                        let qid = scene.active_flow_quest_id;
                        let nid = scene.active_flow_node_id;
                        let fln = scene.active_flow_list_name.clone();
                        let fid = scene.active_flow_id;
                        scene.clear_active_flow();
                        crate::helpers::quest_engine::triggers::start_flow_params_bt(
                            ctx, qid, nid, bt_type, &fln, fid, sid, false, false,
                        )?;
                    } else if let Some((fln, fid, _)) = callbacks.flow_action_ctx.as_ref()
                        && !fln.is_empty()
                        && *fid > 0
                    {
                        let fln = fln.clone();
                        let fid = *fid;
                        crate::helpers::quest_engine::triggers::start_flow_params_bt(
                            ctx,
                            quest_id,
                            node_id,
                            callbacks.bt_type,
                            &fln,
                            fid,
                            sid,
                            false,
                            true,
                        )?;
                    }
                }
            }
        }
        "FinishState" => {
            if let Some(cb) = callbacks.on_finish_flow_state {
                cb(ctx)?;
            }
        }
        "AccpetCurrentQuest" => {
            if let Some(cb) = callbacks.on_accept_focus_wait {
                cb(ctx)?;
            }
        }
        "TraceCurrentQuest" => {
            if let Some(cb) = callbacks.on_trace_current_quest {
                cb(ctx, quest_id)?;
            }
        }
        "SetPlayerOperationRestriction" => {
            let is_enable_all = json_str(params.get("Type")) == Some("EnableAll");
            let owner_quest = if !is_enable_all && callbacks.bt_type == BtType::BtTypeQuest {
                quest_id
            } else {
                0
            };
            if let Some(scene) = ctx.scene.as_deref_mut() {
                scene.operation_restriction_active = !is_enable_all;
                scene.operation_restriction_owner_quest = owner_quest;
            }
            let encoded_params = if is_enable_all {
                Vec::new()
            } else {
                serde_json::to_vec(&Value::Object(params.clone())).unwrap_or_default()
            };
            let env = &mut ctx.quest_comp.info.env;
            env.op_restriction_active = !is_enable_all;
            env.op_restriction_owner_quest = owner_quest;
            env.op_restriction_params_json = if is_enable_all {
                String::new()
            } else {
                String::from_utf8_lossy(&encoded_params).into_owned()
            };
            ctx.save_quest_dirty()?;
            ctx.sink.push(
                OperationRestrictionNotify::MSG_ID,
                &OperationRestrictionNotify {
                    IsNull: is_enable_all,
                    Params: encoded_params,
                },
            );
        }
        "DestroyQuest" => {
            if let Some(target_qid) = json_int(params.get("QuestId"))
                && let Some(cb) = callbacks.on_destroy_quest
            {
                cb(ctx, target_qid)?;
            }
        }
        "GetItem" | "FixGetItem" => grant_action_items(ctx, callbacks, params)?,
        "DestroyQuestItem" => destroy_quest_items(ctx, params)?,
        "UnlockTeleportTrigger" => {
            if let Some(tp_id) = json_int(params.get("TeleportId")) {
                unlock_teleporter(ctx, tp_id)?;
            }
        }
        "OpenSystemFunction" => {
            if let Some(func_id) = json_int(params.get("FunctionId"))
                && ctx.quest_comp.info.unlock_system(func_id)
            {
                push_func_open(ctx);
                ctx.save_quest_dirty()?;
            }
        }
        "EnableSystem" => apply_enable_system_action(ctx, params),
        "EnableFunction" => apply_enable_function_action(ctx, params)?,
        "UnlockSystemItem" => apply_unlock_system_item(ctx, params),
        "EnableLevelPlay" => apply_enable_level_play(ctx, callbacks, quest_id, node_id, params)?,
        "SetWeather" => {
            if let Some(weather_id) = json_int(params.get("WeatherId")) {
                apply_weather_change(ctx, callbacks, weather_id)?;
            }
        }
        "SetWeatherLockState" => {
            let lock_str = json_str(params.get("LockState")).unwrap_or("");
            ctx.quest_comp.info.env.weather_locked = lock_str == "Lock";
            ctx.save_quest_dirty()?;
        }
        "SetAreaState" => {
            let Some(area_id) = json_int(params.get("AreaId")) else {
                return Ok(());
            };
            let state_val = json_int(params.get("State"))
                .unwrap_or_else(|| i32::from(json_bool(params.get("State")).unwrap_or(false)));
            apply_area_state_change(ctx, area_id, state_val != 0)?;
        }
        "SetTime" => {
            let hour = json_int(params.get("Hour")).unwrap_or(8);
            let min = json_int(params.get("Min")).unwrap_or(0);
            let show_ui = json_bool(params.get("ShowUi")).unwrap_or(false);
            apply_set_time(ctx, callbacks, hour, min, show_ui)?;
        }
        "SetTimeLockState" => {
            let lock_str = json_str(params.get("LockState")).unwrap_or("Unlock");
            let locked = lock_str == "Lock";
            apply_time_lock_state(
                ctx,
                locked,
                json_int(params.get("Hour")),
                json_int(params.get("Min")),
            )?;
        }
        "SetAreaTimeState" => apply_area_time_state(ctx, params)?,
        "ToggleMapMarkState" => {
            if let Some(mark_id) = json_int(params.get("MarkId")) {
                let action_type = json_str(params.get("Type")).unwrap_or("Show");
                let focus_on_first = json_bool(params.get("IsFocusOnFirstShow")).unwrap_or(false);
                toggle_map_mark_with_focus(ctx, mark_id, action_type, focus_on_first);
            }
        }
        "PhoneSystemInteract" => apply_phone_system_interact(ctx, callbacks, params)?,
        "SendNpcMail" => {
            if let Some(mail_id) = json_int(params.get("MailId")) {
                apply_send_npc_mail(ctx, callbacks, mail_id)?;
            }
        }
        "CompleteGuide" => {
            if let Some(guide_id) = json_int(params.get("GuideId"))
                && guide_id > 0
                && let Some(cb) = callbacks.complete_guide
            {
                cb(ctx, guide_id)?;
            }
        }
        "SetPlayerPos" | "ServerSetPlayerPos" => {
            let action_id = json_int(act_obj.get("ActionId")).unwrap_or(0);
            teleport_player_from_action(
                ctx,
                params,
                action_id,
                callbacks.is_flow_action,
                callbacks.flow_action_ctx.as_ref(),
            );
        }
        "SetVar" => apply_set_var(ctx, callbacks, quest_id, params)?,
        "CalculateVar" => apply_calculate_var(ctx, callbacks, quest_id, params)?,
        "TeleportDungeon" => {
            if let Some(did) = json_int(params.get("DungeonId")) {
                let loc_eid = json_i64(params.get("LocationEntityId"));
                let transition_option = parse_transition_option_pb(params.get("TransitionOption"));
                let opts = DungeonTeleportOpts {
                    transition_option,
                    use_location_gravity: json_bool(params.get("UseLocationEntityGravity"))
                        .unwrap_or(false),
                    continue_save: json_bool(params.get("ContinueSave")),
                    is_ban_map_sound: json_bool(params.get("IsBanMapSound")).unwrap_or(false),
                    is_need_secondary_confirmation: json_bool(
                        params.get("IsNeedSecondaryConfirmation"),
                    )
                    .unwrap_or(false),
                    is_regroup: json_bool(params.get("IsRegroup")).unwrap_or(false),
                };
                resolve_teleport_dungeon_action_with_opts(ctx, did, loc_eid, opts)?;
            }
        }
        "TeleportDungeonPos" => {
            let Some(did) = json_int(params.get("DungeonId")) else {
                return Ok(());
            };
            let pos = parse_vector_pos(params.get("TeleportPos"));
            let transition_option = parse_transition_option_pb(params.get("TransitionOption"));
            transition_to_scene_with_transition(ctx, did, pos, None, transition_option)?;
        }
        "ExitDungeon" => leave_current_dungeon(ctx, 0)?,
        "SetAudioState" => apply_set_audio_state(ctx, callbacks.bt_type, quest_id, params),
        "AddPlayBubble" => {
            let guid = json_str(act_obj.get("ActionGuid")).unwrap_or("");
            apply_add_play_bubble(ctx, params, guid);
        }
        "ClearPlayBubble" => apply_clear_play_bubble(ctx, params),
        "AddFlowInteractOption" => {
            apply_add_flow_interact_option(ctx, callbacks.bt_type, quest_id, node_id, params);
        }
        "RemoveFlowInteractOption" => apply_remove_flow_interact_option(ctx, params),
        "SetEntityPos" => apply_set_entity_pos(ctx, params)?,
        "ResetEntityPos" => apply_reset_entity_pos(ctx, params)?,
        "ChangeEntityCamp" => apply_change_entity_camp(ctx, params)?,
        "AddGuestCharacter" => apply_guest_character(ctx, params, true),
        "RemoveGuestCharacter" => apply_guest_character(ctx, params, false),
        "UpdateTrialCharacter" => apply_update_trial_character(ctx, params)?,
        "RestoreTrialCharacter" => remove_trial_roles(ctx, &[])?,
        "FinishCondition" => {
            if callbacks.bt_type == BtType::BtTypeLevelPlay {
                if quest_id > 0
                    && node_id > 0
                    && let Some(mut lp_ctx) = crate::helpers::level_play::LevelPlayContext::from_quest_ctx(ctx)
                {
                    let _ = crate::helpers::level_play::on_server_finish_level_play_condition(
                        &mut lp_ctx,
                        quest_id,
                        node_id,
                    )?;
                }
            } else if let Some(cb) = callbacks.on_finish_condition {
                cb(ctx, quest_id, node_id)?;
            }
        }
        "RunActions" => {
            if let Some(Value::Array(list)) = params.get("ActionList") {
                execute_action_list(ctx, callbacks, quest_id, node_id, list)?;
            }
        }
        "RandomVar" => apply_random_var(ctx, callbacks, quest_id, params)?,
        "EnableTemporaryTeleport" => {
            if let Some(eid) = json_int(params.get("RangeEntity"))
                && let Some(pc) = ctx.progress_comp.as_deref_mut()
            {
                let en = json_bool(params.get("Enable")).unwrap_or(true);
                pc.info
                    .set_key_int(&format!("temp_tp_area:{eid}"), i64::from(en));
                ctx.save_progress_dirty()?;
            }
        }
        "AcceptFishingEntrust" => {
            if let Some(eid) = json_int(params.get("EntrustId")) {
                record_progress_int(ctx, "fish:cur_entrust", i64::from(eid), true)?;
            }
        }
        "DestroyFishingBoat" => record_progress_int(ctx, "fish:boat_active", 0, false)?,
        "SheriffUnlockClue" => {
            if let Some(cid) = json_int(params.get("ClueId")) {
                record_progress_claim(ctx, &format!("sheriff_clue:{cid}"))?;
            }
        }
        "SetWuYinQuState" => {
            let wname = json_str(params.get("WuYinQuName")).unwrap_or("");
            let st = json_int(params.get("State")).unwrap_or(1);
            if !wname.is_empty() {
                record_progress_int(ctx, &format!("wuyinqu:{wname}"), i64::from(st), false)?;
            }
        }
        "BvbSkipChallenge" => {
            if let Some(cid) = json_int(params.get("ChallengeId")) {
                append_unique_int(&mut ctx.quest_comp.info.progress.completed_bvb, cid);
                ctx.save_quest_dirty()?;
            }
        }
        "InfrActivityUpgradeInfrastructure" => {
            if let Some(pc) = ctx.progress_comp.as_deref_mut() {
                let lv = i64::from(json_int(params.get("Level")).unwrap_or(1));
                let cur = pc.info.get_key_int("infr:lv");
                pc.info.set_key_int("infr:lv", cur.max(lv));
                ctx.save_progress_dirty()?;
            }
        }
        "HonamiStorySetFormation" => {
            if let Some(pc) = ctx.progress_comp.as_deref_mut() {
                let aid = i64::from(json_int(params.get("ActivityId")).unwrap_or(0));
                pc.info.set_key_int("honami:act_id", aid);
                ctx.save_progress_dirty()?;
            }
        }
        "SetupMoraleSystem" => {
            let mpid = json_int(params.get("MoralePlayId")).unwrap_or(1);
            let is_on = json_bool(params.get("IsOn")).unwrap_or(true);
            morale::sync_from_inventory(
                Some(ctx.sink),
                ctx.fs,
                ctx.dirty_saves.as_deref_mut(),
                ctx.assets,
                ctx.basic_comp,
                ctx.inventory_comp,
                ctx.progress_comp.as_deref_mut(),
                Some(mpid),
                Some(is_on),
                true,
            )?;
        }
        "AddTrialFollowShooter" => {
            let sid = i64::from(json_int(params.get("Id")).unwrap_or(0));
            record_progress_int(ctx, "trial:follow_shooter", sid, false)?;
        }
        "RemoveTrialFollowShooter" => record_progress_int(ctx, "trial:follow_shooter", 0, false)?,
        "FollowShooterLeisureInteract" => {
            let sid = i64::from(json_int(params.get("Id")).unwrap_or(0));
            let is_reset = params
                .get("InteractType")
                .and_then(Value::as_object)
                .and_then(|it| json_str(it.get("Type")))
                .is_some_and(|t| t == "ResetToPlayer");
            record_progress_int(
                ctx,
                &format!("follow_shooter:leisure:{sid}"),
                i64::from(!is_reset),
                false,
            )?;
            if is_reset {
                record_progress_int(ctx, "follow_shooter:active_target", 0, false)?;
            }
        }
        "ChangeTeamPosition" => {
            if let Some(pid) = json_int(params.get("PositionId")) {
                record_progress_int(ctx, "team:pos_id", i64::from(pid), false)?;
            }
        }
        "ResetEntity" => apply_reset_entity_action(ctx, params),
        "ChangeOtherState" => apply_change_other_state(ctx, callbacks, quest_id, node_id, params)?,
        "SetRegionConfig" => {
            if let Some(rid) = json_int(params.get("RegionMpcId")) {
                record_progress_int(ctx, &format!("region_cfg:{rid}"), 1, false)?;
                record_progress_int(ctx, "region:mpc_id", i64::from(rid), false)?;
            }
        }
        "GuideTrigger" => apply_guide_trigger(ctx, callbacks, params)?,
        "FinishDungeon" => apply_finish_dungeon(ctx, params)?,
        "SettlementDungeon" => apply_settlement_dungeon(ctx)?,
        "RogueActivatePortal" => record_progress_int(ctx, "rogue:portal_active", 1, false)?,
        "RogueGotoNextFloor" => super::quest_mode_actions::apply_rogue_goto_next_floor(ctx)?,
        "DangoAbyssActivatePortal" => record_progress_int(ctx, "abyss:portal_active", 1, false)?,
        "DangoAbyssGotoNextFloor" => {
            super::quest_mode_actions::apply_dango_abyss_goto_next_floor(ctx)?;
        }
        "DangoAbyssCreateRewardTreasureBox" => {
            super::quest_mode_actions::apply_dango_abyss_create_reward_box(ctx)?;
        }
        "ChangeTimer" | "ToggleTimerPauseState" => {
            apply_timer_action(ctx, callbacks, quest_id, name, params)?
        }
        "RecordDungeonEvent" => {
            if let Some(ev_cfg) = params.get("EventConfig").and_then(Value::as_object) {
                let ev_type = json_str(ev_cfg.get("Type")).unwrap_or("Unknown");
                let ts_type = json_str(ev_cfg.get("TimeStampType")).unwrap_or("");
                let key = if !ts_type.is_empty() {
                    format!("inst:event:{ts_type}")
                } else {
                    format!("inst:event:{ev_type}")
                };
                record_progress_claim(ctx, &key)?;
                if !ts_type.is_empty() {
                    record_progress_int(
                        ctx,
                        &format!("inst:event_ts:{ts_type}"),
                        now_unix_secs(),
                        false,
                    )?;
                }
            } else if let Some(eid) = json_int(params.get("EventConfig")) {
                record_progress_claim(ctx, &format!("inst:event:{eid}"))?;
            }
        }
        "BossPilingRandomBuff" => {
            let pool_id = i64::from(json_int(params.get("BuffPoolId")).unwrap_or(0));
            record_progress_int(ctx, "bp:last_buff_pool", pool_id, false)?;
        }
        "RoverRogueRoomFinish" => {
            let layer = record_progress_add(ctx, "rover_rogue:layer", 1)?;
            record_progress_add(ctx, "rover_rogue:room_finish", 1)?;
            ctx.sink.push(
                RoverRogueRoomInfoNotify::MSG_ID,
                &RoverRogueRoomInfoNotify {
                    CurLayer: layer as i32,
                    RoomTypeId: 1,
                    MaxLayer: 5,
                    ..Default::default()
                },
            );
        }
        "RoverRogueCreateRoomReward" => {
            let rw_ty = i64::from(json_int(params.get("RewardType")).unwrap_or(1));
            record_progress_int(ctx, "rover_rogue:room_rw_type", rw_ty, false)?;
        }
        "RoleTowerGotoNextFloor" => {
            let floor = record_progress_add(ctx, "role_tower:stage", 1)?;
            record_progress_add(ctx, "role_tower:floor", 1)?;
            record_progress_int(ctx, "role_tower:stage", floor, false)?;
        }
        "SheriffUnlockProgress" => {
            if let Some(pid) = json_int(params.get("ProgressId")) {
                record_progress_claim(ctx, &format!("sheriff_prog:{pid}"))?;
                record_progress_int(ctx, "sheriff:progress_id", i64::from(pid), false)?;
            }
        }
        "SheriffChangeCriminalState" => {
            let cid = json_int(params.get("CriminalId")).unwrap_or(0);
            let st = json_int(params.get("CriminalState")).unwrap_or(0);
            if cid > 0 {
                record_progress_int(ctx, &format!("sheriff_crim_st:{cid}"), i64::from(st), false)?;
            }
        }
        "SheriffChangeCriminalIdentity" => {
            let cid = json_int(params.get("CriminalId")).unwrap_or(0);
            let iid = json_int(params.get("IdentityId")).unwrap_or(0);
            if cid > 0 {
                record_progress_int(ctx, &format!("sheriff_crim_id:{cid}"), i64::from(iid), false)?;
            }
        }
        "SheriffUnlockEnding" => {
            if let Some(eid) = json_int(params.get("EndingId")) {
                record_progress_claim(ctx, &format!("sheriff_end:{eid}"))?;
            }
        }
        "ExecRiskHarvestEffect" => {
            if let Some(eid) = json_int(params.get("Id")) {
                record_progress_claim(ctx, &format!("rh:effect:{eid}"))?;
            }
        }
        "HonamiStoryGetItem" => {
            if let Some(arr) = params.get("ItemId").and_then(Value::as_array) {
                for iid in arr.iter().filter_map(|v| json_int(Some(v))).filter(|&i| i > 0) {
                    record_progress_add(ctx, "honami:pickup", 1)?;
                    record_progress_add(ctx, &format!("honami:item:{iid}"), 1)?;
                }
            } else {
                let iid = json_int(params.get("ItemId")).unwrap_or(0);
                record_progress_add(ctx, "honami:pickup", 1)?;
                if iid > 0 {
                    record_progress_add(ctx, &format!("honami:item:{iid}"), 1)?;
                }
            }
        }
        "HonamiStoryInteractPickUp" => {
            super::quest_mode_actions::apply_honami_story_interact_pickup(ctx)?;
        }
        "HonamiStoryReceiveCorruptedChestReward" => {
            record_progress_add(ctx, "honami:corrupted_chest_cnt", 1)?;
            if let Some(sc) = ctx.scene.as_deref()
                && sc.active_flow_owner_entity_id != 0
                && let Some(cid) = sc.find_config_id_by_net_id(sc.active_flow_owner_entity_id)
                && cid > 0
            {
                ctx.quest_comp.info.mark_chest_opened(cid);
            }
        }
        "DrinksRollRoleRequirement" => {
            let rid = json_int(params.get("RoleId")).unwrap_or(0);
            let req_id = json_int(params.get("RequirementId")).unwrap_or(1);
            if rid > 0 {
                record_progress_int(ctx, &format!("drinks:req:{rid}"), i64::from(req_id), false)?;
            }
        }
        "ChangeFightTeam" => {
            super::quest_mode_actions::switch_team_to_second_roles(ctx)?;
        }
        "ExecResurrection" => apply_exec_resurrection(ctx, params)?,
        "ChangePhantomFormation" => {
            let fid = json_int(params.get("FormationId")).unwrap_or(0);
            record_progress_int(ctx, "phantom:formation_id", i64::from(fid), false)?;
            apply_change_phantom_formation(ctx, fid, params);
        }
        "RestorePhantomFormation" => {
            record_progress_int(ctx, "phantom:formation_id", 0, false)?;
            apply_restore_phantom_formation(ctx);
        }
        "Preload" => apply_preload_action(ctx, params),
        "RemovePreloadResource" => apply_remove_preload_action(ctx, params),
        "SetReviveRegion" => {
            if let Some(rid) = json_int(params.get("ReviveId")) {
                let is_remove = json_str(params.get("SetReviveType")) == Some("Remove");
                record_progress_int(ctx, &format!("revive_region:{rid}"), i64::from(!is_remove), false)?;
                if !is_remove {
                    record_progress_int(ctx, "region:revive_id", i64::from(rid), false)?;
                } else if ctx
                    .progress_comp
                    .as_deref()
                    .is_some_and(|pc| pc.info.get_key_int("region:revive_id") == i64::from(rid))
                {
                    record_progress_int(ctx, "region:revive_id", 0, false)?;
                }
            }
        }
        "SetBattleState" => apply_set_battle_state_action(ctx, callbacks, quest_id, node_id, params)?,
        "ExecBattleAction" => apply_exec_battle_action(ctx, callbacks, quest_id, node_id, params)?,
        "ExecAlertSystemAction" => {
            crate::helpers::alert::apply_exec_alert_system_action(ctx, callbacks, Some(params))?
        }
        "ModifySceneItemAttributeTag" => apply_modify_scene_tag_action(ctx, callbacks, params)?,
        "SetElementalBoxToTarget" | "ChangeElementalBoxState" => {
            apply_elemental_box_action(ctx, name, params)?;
        }
        "ToggleEntityElementalAbility" => apply_toggle_elemental_ability(ctx, params)?,
        "Collect"
        | "CollectSunSpirit"
        | "GetRewardByInteract"
        | "ClaimLevelPlayReward"
        | "ClaimDynamicEntityReward" => {
            apply_interact_collect_or_reward(ctx, callbacks, name, params)?;
        }
        "SetInteractionLockState" => {
            let locked = json_bool(params.get("IsLock"))
                .or_else(|| json_bool(params.get("IsLocked")))
                .unwrap_or(true);
            if let Some(eid) =
                resolve_action_entity_cfg_id(ctx.scene.as_deref(), callbacks.self_entity_config_id, params)
            {
                let _ = set_entity_locked(ctx, eid, locked);
                record_progress_int(ctx, &format!("interact_lock:{eid}"), i64::from(locked), false)?;
            }
        }
        "ActivateResetPoint" | "TeleportToLatestResetPoint" => {
            apply_reset_point_action(
                ctx,
                callbacks.self_entity_config_id,
                name == "ActivateResetPoint",
            )?;
        }
        "ResetLevelPlay" => apply_reset_level_play_action(ctx, params)?,
        "MowingTowerGotoNextFloor" => {
            super::quest_mode_actions::apply_mow_tower_goto_next_floor(ctx)?;
        }
        "SlashAndTowerGotoNextFloor" => {
            super::quest_mode_actions::apply_slash_and_tower_goto_next_floor(ctx)?;
        }
        "BossPilingEnterNextInst" => {
            super::quest_mode_actions::apply_boss_piling_enter_next_inst(ctx)?;
        }
        "DangoAbyssReceiveReward" => {
            super::quest_mode_actions::apply_dango_abyss_receive_reward(ctx)?;
        }
        "RogueSelectRoom" => {
            super::quest_mode_actions::apply_rogue_select_room(ctx, params)?;
        }
        "RogueReceiveReward" => {
            super::quest_mode_actions::apply_rogue_receive_reward(ctx)?;
        }
        "RollBlockGetReward" => {
            crate::helpers::roll_block::try_grant_action_reward(ctx, params);
            record_progress_add(ctx, "rb_blk:rw", 1)?;
        }
        "HonamiStoryActivateSafeEvacuation" => {
            super::quest_mode_actions::apply_honami_story_activate_safe_evacuation(ctx)?;
        }
        "RoverRogueActivate" => {
            super::quest_mode_actions::apply_rover_rogue_activate(ctx, params)?;
        }
        "RecoverDurability" => {
            if let Some(eid) =
                resolve_action_entity_cfg_id(ctx.scene.as_deref(), callbacks.self_entity_config_id, params)
            {
                let inst_id = ctx.scene.as_deref().map_or(8, |s| s.instance_id);
                let map_id = ctx.assets.resolve_map_config_id(inst_id);
                let eid64 = i64::from(eid);
                let multi_map = is_multi_map_entity(ctx.assets, eid64);
                let full_dur = ctx
                    .assets
                    .find_level_entity(inst_id, eid64)
                    .and_then(|lcfg| {
                        let mut comps = lcfg.ComponentsData.clone();
                        if let Some(tpl) = ctx.assets.find_template_config(&lcfg.BlueprintType) {
                            tpl.ComponentsData.merge_into(&mut comps);
                        }
                        comps
                            .DestructibleItem
                            .map(|di| crate::helpers::destructible::initial_durability(di.Durability, 0))
                    })
                    .unwrap_or(100);
                if let Some(pc) = ctx.progress_comp.as_deref_mut() {
                    crate::helpers::entity_motion::set_scoped_progress_int(
                        &mut pc.info,
                        Some(ctx.assets),
                        map_id,
                        "durability",
                        eid64,
                        "",
                        i64::from(full_dur),
                    );
                    if map_id > 0 {
                        let _ = pc
                            .info
                            .remove_claim(&format!("durability_empty:m{map_id}:{eid64}"));
                    }
                    if map_id <= 0 || !multi_map {
                        let _ = pc.info.remove_claim(&format!("durability_empty:{eid64}"));
                    }
                    let _ = pc
                        .info
                        .remove_claim(&format!("explore:durability_empty:{eid64}"));
                    ctx.save_progress_dirty()?;
                }
                let net_id_opt = ctx.scene.as_deref_mut().and_then(|scene| {
                    let nid = scene.find_entity_net_id_by_config_id(eid)?;
                    if let Some(st) = scene.entity_mut(nid) {
                        st.world_item.durability = full_dur;
                    }
                    Some(nid)
                });
                if let Some(nid) = net_id_opt {
                    ctx.sink.push(
                        sonoro_proto::pb::ThrowDamageNotify::MSG_ID,
                        &sonoro_proto::pb::ThrowDamageNotify {
                            EntityId: nid,
                            Durability: full_dur,
                        },
                    );
                }
            }
        }
        "ScanEnrichmentArea" => {
            let eid = json_int(params.get("EnrichmentAreaEntityId"))
                .or_else(|| {
                    resolve_action_entity_cfg_id(
                        ctx.scene.as_deref(),
                        callbacks.self_entity_config_id,
                        params,
                    )
                })
                .unwrap_or(0);
            if eid > 0 {
                record_progress_int(ctx, &format!("enrichment:scan:{eid}"), 1, true)?;
            }
        }
        "SendAiEvent" => {
            if let Some(ev_ty) = json_str(params.get("EventType"))
                && let Some(eid) = resolve_action_entity_cfg_id(
                    ctx.scene.as_deref(),
                    callbacks.self_entity_config_id,
                    params,
                )
                && let Some(pc) = ctx.progress_comp.as_deref_mut()
            {
                pc.info.set_key_str(&format!("ai_state:{eid}"), ev_ty);
                ctx.save_progress_dirty()?;
            }
        }
        "SendClientEvent" => {
            if let Some(ev_name) = json_str(params.get("EventName")) {
                record_progress_int(ctx, &format!("client_ev:{ev_name}"), 1, true)?;
            }
        }
        "TriggerDeadeyeMode" => record_progress_int(ctx, "deadeye:active", 1, false)?,
        "VehicleSetSpeedImmediately" => record_progress_int(ctx, "vehicle:speed", 25, false)?,
        "SummonEntity" => apply_summon_entity_action(ctx, params)?,
        "DestroySummonedEntities" | "DestroyDynamicEntities" => {
            apply_destroy_summoned_action(ctx, name, params)?;
        }
        "SetEntityClientVisibleSave" | "SetEntityClientVisible" => {
            let vis = json_bool(params.get("Visible")).unwrap_or(true);
            apply_entity_visibility_list(ctx, params.get("EntityIds"), vis)?;
        }
        "SetForceLock" => {
            if let Some(eid) = json_int(params.get("EntityId")) {
                let locked = json_bool(params.get("IsLocked")).unwrap_or(true);
                let _ = set_entity_locked(ctx, eid, locked);
            }
        }
        "ChangeEntityPrefabPerformance" => {
            if let Some(eid) = json_int(params.get("EntityId"))
                && let Some(perf_tag) = json_str(params.get("PerformanceTag"))
            {
                apply_entity_state_change(ctx, callbacks, eid, perf_tag)?;
            }
        }
        "SetJigsawFoundation" => {
            if let Some(cfg) = params.get("Config").and_then(|v| v.as_object())
                && let Some(eid) = json_int(cfg.get("EntityId"))
                && eid > 0
            {
                let ty = json_str(cfg.get("Type")).unwrap_or("");
                if ty == "SetPieceState"
                    && let Some(pieces) = cfg.get("PieceState").and_then(|v| v.as_array())
                {
                    let mut changed = Vec::new();
                    for p in pieces {
                        let Some(po) = p.as_object() else {
                            continue;
                        };
                        let Some(idx) = po.get("Index").and_then(|v| v.as_object()) else {
                            continue;
                        };
                        let row = json_int(idx.get("RowIndex")).unwrap_or(0);
                        let col = json_int(idx.get("ColumnIndex")).unwrap_or(0);
                        let init_state = json_str(po.get("InitState")).unwrap_or("");
                        let is_correct = json_bool(po.get("IsCorrect")).unwrap_or(false);
                        let active = json_bool(po.get("Active")).unwrap_or(true);
                        let flags = match init_state {
                            "Correct" => 1i64,
                            "Disable" => 0i64,
                            "Incorrect" => 2i64,
                            _ if is_correct => 1i64,
                            _ if !active => 0i64,
                            _ => 2i64,
                        };
                        changed.push(sonoro_proto::pb::BoardGridDynamicConfig {
                            RowIndex: row,
                            ColumnIndex: col,
                            Flags: flags,
                        });
                    }
                    if !changed.is_empty() {
                        let board_id = ctx
                            .scene
                            .as_deref()
                            .and_then(|s| s.find_entity_net_id_by_config_id(eid))
                            .unwrap_or_else(|| i64::from(eid));
                        if let Some(scene) = ctx.scene.as_deref_mut()
                            && let Some(nid) = scene.find_entity_net_id_by_config_id(eid)
                            && let Some(st) = scene.entity_mut(nid)
                        {
                            for c in &changed {
                                if let Some(prev) = st
                                    .world_item
                                    .board_dynamic_configs
                                    .iter_mut()
                                    .find(|e| e.RowIndex == c.RowIndex && e.ColumnIndex == c.ColumnIndex)
                                {
                                    prev.Flags = c.Flags;
                                } else {
                                    st.world_item.board_dynamic_configs.push(c.clone());
                                }
                            }
                        }
                        ctx.sink.push(
                            sonoro_proto::pb::BoardGridDynamicConfigChangeNotify::MSG_ID,
                            &sonoro_proto::pb::BoardGridDynamicConfigChangeNotify {
                                ChangedConfigs: changed,
                                BoardEntityId: board_id,
                            },
                        );
                    }
                }
            }
        }
        "SetJigsawItem" => {
            if let Some(cfg) = params.get("Config").and_then(|v| v.as_object()) {
                let item_id = json_int(cfg.get("ItemEntityId")).unwrap_or(0);
                let found_id = json_int(cfg.get("FoundationEntityId")).unwrap_or(0);
                if item_id > 0 && found_id > 0
                    && let Some(dest) = cfg.get("Destination").and_then(|v| v.as_object())
                {
                    let row = json_int(dest.get("RowIndex")).unwrap_or(0);
                    let col = json_int(dest.get("ColumnIndex")).unwrap_or(0);
                    if let Some(pc) = ctx.progress_comp.as_deref_mut() {
                        pc.info
                            .set_key_str(&format!("jigsaw:place:{found_id}:{item_id}"), &format!("{row}:{col}"));
                        ctx.save_progress_dirty()?;
                    }
                    let board_net = ctx
                        .scene
                        .as_deref()
                        .and_then(|s| s.find_entity_net_id_by_config_id(found_id))
                        .unwrap_or_else(|| i64::from(found_id));
                    let item_net = ctx
                        .scene
                        .as_deref()
                        .and_then(|s| s.find_entity_net_id_by_config_id(item_id))
                        .unwrap_or_else(|| i64::from(item_id));
                    ctx.sink.push(
                        sonoro_proto::pb::MovePlacementNotify::MSG_ID,
                        &sonoro_proto::pb::MovePlacementNotify {
                            TargetBoardEntityId: board_net,
                            PlacementEntityId: item_net,
                            PosRot: None,
                            PosOnBoard: Some(sonoro_proto::pb::BoardGridPositionInfo {
                                Row: row,
                                Column: col,
                                RotAngle: 0,
                            }),
                        },
                    );
                }
            }
        }
        "StopSceneItemMove" => apply_stop_scene_item_move(ctx, params)?,
        "StopMotorCruise" => record_progress_int(ctx, "motor:cruise", 0, false)?,
        "SetTeleControl" => {
            if let Some(cfg) = params.get("Config").and_then(|v| v.as_object()) {
                let ty = json_str(cfg.get("Type")).unwrap_or("");
                if ty == "SetResetPosition" {
                    if let Some(eid) = json_int(cfg.get("EntityId"))
                        && let Some(pos_eid) = json_int(cfg.get("PositionEntityId"))
                    {
                        record_progress_int(
                            ctx,
                            &format!("tele_reset:{eid}"),
                            i64::from(pos_eid),
                            false,
                        )?;
                    }
                } else if let Some(eid) = json_int(cfg.get("EntityId")) {
                    record_progress_int(ctx, &format!("tele_control:{eid}"), 1, false)?;
                }
            }
        }
        "ResetPlayerPosWithPresentation" => apply_reset_player_pos_presentation(ctx, params)?,
        "GiantToggleModel" => {
            let en = json_bool(params.get("IsEnabled")).unwrap_or(true);
            record_progress_int(ctx, "giant:model_enabled", i64::from(en), false)?;
        }
        "PerformSunSpiritGearRoundTrip" => {
            if let Some(gid) = json_int(params.get("SunSpiritGearId")) {
                record_progress_claim(ctx, &format!("sun_spirit_gear:{gid}"))?;
            }
        }
        "TriggerSystemRandomPlot" => {
            if let Some(pid) = json_int(params.get("Id")) {
                record_progress_claim(ctx, &format!("random_plot:{pid}"))?;
                let inst_id = ctx.scene.as_deref().map_or(0, |s| s.instance_id);
                let plot_groups = ctx
                    .assets
                    .instance_random_plot(pid)
                    .or_else(|| ctx.assets.instance_random_plot_for_inst(inst_id))
                    .map(|cfg| (cfg.Id, cfg.ActiveTriggerGroupIdList.clone()));
                if let Some((cfg_id, gids)) = plot_groups {
                    for gid in gids {
                        record_progress_claim(ctx, &format!("random_plot:{cfg_id}:group:{gid}"))?;
                    }
                }
            }
        }
        "CreatePrefab" | "DestroyPrefab" => {
            apply_prefab_action(ctx, name, params)?;
        }
        "ClientUnlockAchievementSystemItem" => {
            super::quest_mode_actions::apply_client_unlock_achievement(ctx, params)?;
        }
        "ClientModifyTargetTag" => {
            let is_add = json_bool(params.get("IsAddTag")).unwrap_or(true);
            let target_obj = params.get("Target").and_then(Value::as_object);
            let is_player = target_obj
                .and_then(|t| json_str(t.get("Type")))
                .is_some_and(|ty| ty == "Player");
            let explicit_cfg_id = target_obj
                .and_then(|t| json_int(t.get("EntityId")))
                .filter(|&eid| eid > 0);
            let tag_names = parse_str_list(params.get("PerformanceTag"));
            if let Some(scene) = ctx.scene.as_deref_mut() {
                let target_nid = if let Some(cfg_id) = explicit_cfg_id {
                    scene.find_entity_net_id_by_config_id(cfg_id).unwrap_or(0)
                } else if is_player {
                    scene.current_role_entity_id()
                } else {
                    scene.active_flow_owner_entity_id
                };
                if target_nid > 0
                    && let Some(storage) = scene.entity_mut(target_nid)
                {
                    let delta = if is_add { 1 } else { -1 };
                    let tag_comp = storage.tag.get_or_insert_with(Default::default);
                    for tname in &tag_names {
                        if let Some(tid) =
                            gameplay_tags::id_from_name(&ctx.assets.tables.gameplay_tag_remap, tname)
                        {
                            tag_comp.add_tag(tid, delta);
                        }
                    }
                    scene.mark_fsm_dirty(target_nid, wake_reason::TAG);
                }
            }
        }
        "SlideRailStart" => {
            record_progress_int(ctx, "slide_rail:active", 1, false)?;
        }
        "OpenQte" => {
            let level_qte_eid = params
                .get("Config")
                .and_then(|c| c.get("LevelQteEntity"))
                .and_then(|e| e.get("EntityId"))
                .and_then(|v| json_int(Some(v)))
                .filter(|&id| id > 0);
            if let Some(eid) = level_qte_eid {
                ensure_quest_entity_spawned(ctx, eid);
            }
            let qid = json_int(params.get("QteId"))
                .or(level_qte_eid)
                .unwrap_or(1);
            record_progress_int(ctx, "qte:open", i64::from(qid), false)?;
        }
        "FadeInScreen" => {
            if !callbacks.defer_flow_transition
                && let Some(scene) = ctx.scene.as_deref_mut()
            {
                let _type_override = json_int(params.get("TypeOverride"));
                let now_ms = now_millis();
                let dur_ms = fade_duration_ms(Some(params));
                let keep_end = json_bool(params.get("KeepFadeAfterTreeEnd")).unwrap_or(false);
                let keep_rollback =
                    json_bool(params.get("KeepFadeAfterTreeRollBack")).unwrap_or(false);
                scene.mark_client_black_screen_with_policy(
                    now_ms,
                    now_ms + dur_ms,
                    !keep_end,
                    keep_end,
                    keep_rollback,
                );
            }
        }
        "FadeOutScreen" => {
            if !callbacks.defer_flow_transition {
                let client_handled = callbacks.is_flow_action
                    || callbacks.bt_level_event.is_some()
                    || callbacks.client_level_events_pushed;
                let blocked_by_flow_or_loading = ctx.scene.as_deref().is_some_and(|s| {
                    s.has_any_active_blocking_flow() || s.is_scene_loading_or_transitioning()
                });
                let was_open = ctx
                    .scene
                    .as_deref()
                    .is_some_and(|s| s.client_black_screen_open);
                if !blocked_by_flow_or_loading
                    && let Some(scene) = ctx.scene.as_deref_mut()
                {
                    scene.clear_client_black_screen_flags();
                    scene.record_fade_out_pushed();
                }
                if !client_handled && was_open && !blocked_by_flow_or_loading {
                    ctx.sink.push(
                        sonoro_proto::pb::FlowServerSkipNotify::MSG_ID,
                        &sonoro_proto::pb::FlowServerSkipNotify {
                            FadeOutScreen: true,
                            ..Default::default()
                        },
                    );
                }
            }
        }
        "VehicleWaterfallClimbing" => apply_vehicle_waterfall_climbing(ctx, params)?,
        _ if is_tracked_or_client_action(name) => return Ok(()),
        "ClearEntityVisibleTag" => clear_entity_visible_tags(ctx, params.get("EntityIds"))?,
        "MoveSceneItem"
        | "MoveWithSpline"
        | "NewMoveWithSpline"
        | "ChangeLiftTarget"
        | "NpcMoveToPoint"
        | "PlayerMoveToPoint"
        | "CharacterMoveToPoint" => apply_server_move_action(ctx, callbacks, name, params)?,
        "VehicleEnter"
        | "VehicleExitPlayer"
        | "VehicleExitNpc"
        | "VehicleTeleport"
        | "TeleportToAndEnterVehicle"
        | "VehicleMoveWithPathLine"
        | "StopNewMoveWithSpline" => apply_vehicle_action(ctx, name, params, callbacks.self_entity_config_id)?,
        "EnableHostility" | "EnableAI" | "OverrideAiBehaviorTree" => {
            apply_ai_control_action(ctx, name, params)?;
        }
        "ManualOccupations" | "ForceOccupations" => {
            apply_occupation_action(
                ctx,
                callbacks.bt_type,
                quest_id,
                node_id,
                name == "ForceOccupations",
                params,
            )?;
        }
        "SetNpcGroupPerform" => apply_set_npc_group_perform(ctx, params)?,
        "RemoveNpcGroupPerform" => {
            if let Some(key) = json_str(params.get("Key")) {
                record_progress_int(ctx, &format!("npc:group_perform:{key}"), 0, false)?;
            }
            record_progress_int(ctx, "npc:supported_walking", 0, false)?;
        }
        "PlayBubble" => {
            let guid = json_str(act_obj.get("ActionGuid")).unwrap_or("");
            apply_add_play_bubble(ctx, params, guid);
        }
        "ChangeNpcPerformState" => {
            let eid = json_int(params.get("EntityId")).unwrap_or(0);
            let st = json_str(params.get("State")).unwrap_or("Default");
            if eid > 0 {
                record_progress_claim(ctx, &format!("npc_perform:{eid}:{st}"))?;
            }
        }
        "ToggleDragActorPlay" => {
            let enabled = params
                .get("Config")
                .and_then(Value::as_object)
                .and_then(|c| json_str(c.get("Type")))
                .is_none_or(|t| t != "Disable");
            record_progress_int(ctx, "drag_actor:in_play", i64::from(enabled), false)?;
        }
        "EnableSplineMoveModel" => {
            if let Some(cfg) = params.get("Config").and_then(Value::as_object) {
                let sid = json_int(cfg.get("SplineEntityId")).unwrap_or(0);
                let on = json_str(cfg.get("Type")).is_none_or(|t| t != "Close");
                record_progress_int(ctx, &format!("spline_move:{sid}"), i64::from(on), false)?;
            }
        }
        "EnableNearbyTracking" => apply_enable_nearby_tracking(ctx, quest_id, params),
        "FocusOnMapMark" => {
            if let Some(mt) = params.get("MapMarkType").and_then(Value::as_object) {
                let qid = json_int(mt.get("QuestId")).unwrap_or(0);
                if qid > 0 {
                    record_progress_int(ctx, "map:focus_quest", i64::from(qid), false)?;
                }
            }
        }
        "LeisureInteract" | "NpcLeisureInteract" => {
            let eid = json_int(params.get("SceneEntity"))
                .or_else(|| json_int(params.get("EntityId")))
                .or_else(|| {
                    params
                        .get("Option")
                        .and_then(Value::as_object)
                        .and_then(|o| json_int(o.get("EntityId")))
                })
                .unwrap_or(0);
            if eid > 0 {
                record_progress_int(ctx, &format!("leisure:entity:{eid}"), 1, false)?;
                if let Some(scene) = ctx.scene.as_deref_mut() {
                    wake_entity_fsm(scene, eid, wake_reason::EVENT);
                }
            }
        }
        "RestoreAiBehaviorTree" => {
            let mut eids = parse_int_list(params.get("EntityIds"));
            if let Some(bkey) = json_str(params.get("Key"))
                && !bkey.is_empty()
                && let Some(pc) = ctx.progress_comp.as_deref_mut()
            {
                let suffix = format!(":{bkey}");
                let mut matched_cfgs = Vec::new();
                for entry in &pc.info.dynamic.ints {
                    if entry.val != 0
                        && let Some(rest) = entry.key.strip_prefix("ai_bt:")
                        && let Some(cfg_str) = rest.strip_suffix(&suffix)
                        && let Ok(cid) = cfg_str.parse::<i32>()
                        && cid > 0
                    {
                        matched_cfgs.push(cid);
                    }
                }
                for cid in matched_cfgs {
                    pc.info.set_key_int(&format!("ai_bt:{cid}:{bkey}"), 0);
                    if !eids.contains(&cid) {
                        eids.push(cid);
                    }
                }
            }
            for cfg_id in eids {
                if cfg_id <= 0 {
                    continue;
                }
                record_progress_int(ctx, &format!("ai_bt_cur:{cfg_id}"), 0, false)?;
                if let Some(scene) = ctx.scene.as_deref_mut() {
                    wake_entity_fsm(scene, cfg_id, wake_reason::INITIAL | wake_reason::BLACKBOARD);
                }
            }
        }
        "StartRoadNetworkNavigation" => {
            let tid = params
                .get("Target")
                .and_then(Value::as_object)
                .and_then(|t| json_int(t.get("TargetId")))
                .unwrap_or(0);
            record_progress_int(ctx, &format!("road_nav:{tid}"), 1, false)?;
        }
        "GiantTriggerResponse" => {
            record_progress_claim(ctx, "giant_trigger:active")?;
        }
        "OpenSystemBoard" | "OpenSystemBoardWithReturn" | "OpenSimpleGameplay" => {
            if let Some(st) = params.get("SystemType").and_then(Value::as_object) {
                if let Some(bid) = json_int(st.get("Id")) {
                    record_progress_int(ctx, &format!("system_board:{bid}"), 1, false)?;
                }
                if let Some(rv) = st.get("ReturnVar").and_then(Value::as_object)
                    && let Some(vname) = resolve_var_name(rv)
                {
                    let store_key = if json_str(rv.get("Source")).unwrap_or("Self") == "Global" {
                        vname.to_string()
                    } else {
                        scoped_var_key_with_bt(
                            ctx.scene.as_deref(),
                            callbacks.bt_type,
                            quest_id,
                            rv,
                            vname,
                        )
                        .unwrap_or_else(|| vname.to_string())
                    };
                    ctx.quest_comp.info.set_var_int(&store_key, 1);
                    ctx.save_quest_dirty()?;
                }
            } else if let Some(bid) = json_int(params.get("BoardId")) {
                record_progress_int(ctx, &format!("system_board:{bid}"), 1, false)?;
            } else {
                let st = params
                    .get("GameplayConfig")
                    .and_then(Value::as_object)
                    .and_then(|g| json_str(g.get("Type")))
                    .or_else(|| json_str(params.get("SystemType")))
                    .unwrap_or("default");
                record_progress_claim(ctx, &format!("simple_gameplay:{st}"))?;
            }
        }
        "PlayDynamicSettlement" => {
            let dtype = params
                .get("DynamicSettlementConfig")
                .and_then(Value::as_object)
                .and_then(|d| json_str(d.get("Type")))
                .unwrap_or("Battle");
            record_progress_claim(ctx, &format!("dynamic_settlement:{dtype}"))?;
        }
        "DriveMotorInSpecConfig" => {
            record_progress_int(ctx, "motor:spec_cfg", 1, false)?;
        }
        "ExecClientBattleAction" => {
            if let Some(opt) = params.get("ClientBattleOption").and_then(Value::as_object) {
                if let Some(msid) = json_int(opt.get("MotorSkillId"))
                    && msid > 0
                {
                    record_progress_claim(ctx, &format!("skill:used:{msid}"))?;
                }
                let atype = json_str(opt.get("Type")).unwrap_or("default");
                record_progress_claim(ctx, &format!("client_battle_action:{atype}"))?;
            }
        }
        "SlideRailEnd" => {
            record_progress_int(ctx, "slide_rail:active", 0, false)?;
        }
        "TakePlotPhoto" => {
            record_progress_claim(ctx, "photo:view_opened")?;
        }
        "WaitBattleCondition" => {
            let eid = params
                .get("StateOption")
                .and_then(Value::as_object)
                .and_then(|o| json_int(o.get("EntityId")))
                .unwrap_or(0);
            if eid > 0 {
                record_progress_int(ctx, &format!("battle_cond:{eid}"), 1, false)?;
            }
        }
        "WaitUntilLevelSequenceReachMark" => {
            let eid = json_int(params.get("EntityId")).unwrap_or(0);
            let mark = json_str(params.get("Mark")).unwrap_or("default");
            record_progress_claim(ctx, &format!("lvl_seq_mark:{eid}:{mark}"))?;
        }
        "PromptQuestChapterUI" => {
            let ch_state = json_int(params.get("ChapterState")).unwrap_or(1);
            record_progress_int(ctx, "quest:chapter_ui", i64::from(ch_state), false)?;
        }
        "SetHeadIconVisible"
        | "ShowCenterText"
        | "FlowDefineNpcGroupPerform"
        | "BeginFlowTemplate"
        | "CloseFlowTemplate"
        | "SetFlowTemplate" => {}
        _ => {
            tracing::debug!("unhandled quest action: {name}");
        }
    }
    Ok(())
}

fn apply_unlock_system_item<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) {
    let Some(opt_val) = params.get("SystemOption").and_then(|v| v.as_object()) else {
        return;
    };
    let sys_type = json_str(opt_val.get("Type")).unwrap_or("");
    let uopt_obj = opt_val.get("UnlockOption").and_then(|v| v.as_object());
    let item_id = uopt_obj
        .and_then(|u| json_int(u.get("Id")))
        .or_else(|| json_int(opt_val.get("Id")));
    let Some(id) = item_id else {
        return;
    };
    if id <= 0 {
        return;
    }
    match sys_type {
        "AtlasSystem" => {
            let utype = uopt_obj
                .and_then(|u| json_str(u.get("Type")))
                .unwrap_or("");
            let ill_type = match utype {
                "PlotPhoto" => Some(IllustratedType::Photograph),
                "Noun" => Some(IllustratedType::Noun),
                _ => None,
            };
            if let Some(it) = ill_type {
                let player_id = ctx.basic_comp.player_id;
                let cos_path = format!("player/{player_id}/{}", CosmeticInfo::DATA_PATH);
                let mut cosmetic_info = file_util::load_zon::<CosmeticInfo>(ctx.fs, &cos_path)
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let ill_code = it.to_i32();
                let is_new = cosmetic_info.find_illustrated(ill_code, id).is_none();
                let now_sec = u32::try_from(now_unix_secs().max(1)).unwrap_or(1);
                let rec = cosmetic_info.unlock_illustrated(ill_code, id, now_sec);
                let _ = PlayerCosmeticComponent::save(ctx.fs, player_id, &cosmetic_info);
                ctx.sink.push(
                    IllustratedUnlockNotify::MSG_ID,
                    &IllustratedUnlockNotify {
                        IsNew: is_new,
                        Type: Some(it),
                        Entry: Some(IllustratedEntry {
                            Id: rec.id,
                            CreateTime: rec.create_time,
                            Num: rec.num,
                            IsRead: rec.is_read,
                            ..Default::default()
                        }),
                    },
                );
            }
        }
        "AchievementSystem" => {
            let player_id = ctx.basic_comp.player_id;
            if let Some(pc) = ctx.progress_comp.as_deref_mut() {
                let ts = u32::try_from(now_unix_secs().max(1)).unwrap_or(1);
                if crate::helpers::achievement::unlock_achievement_and_notify(
                    ctx.assets,
                    &mut pc.info,
                    ctx.sink,
                    player_id,
                    id,
                    ts,
                ) {
                    let _ = ctx.save_progress_dirty();
                }
            }
        }
        "MemoirsSystem" => {
            if let Some(pc) = ctx.progress_comp.as_deref_mut()
                && pc.info.mark_claim(&format!("photo_mem:{id}"))
            {
                let _ = ctx.save_progress_dirty();
            }
        }
        "DangoCollect" => {
            if let Some(pc) = ctx.progress_comp.as_deref_mut() {
                pc.info.mark_claim(&format!("abyss:lrole_unlock:{id}"));
                let lv_key = format!("abyss:lrole:{id}");
                if pc.info.get_key_int(&lv_key) < 1 {
                    pc.info.set_key_int(&lv_key, 1);
                }
                let _ = ctx.save_progress_dirty();
            }
        }
        _ => {
            if ctx.quest_comp.info.unlock_system(id) {
                let _ = ctx.save_quest_dirty();
            }
            push_func_open(ctx);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn execute_flow_state_action_by_id<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &mut ActionCallbacks<'_, S>,
    flow_name: &str,
    flow_id: i32,
    state_id: i32,
    quest_id: i32,
    node_id: i32,
    action_id: i32,
) -> io::Result<()> {
    let Some(state_val) = ctx
        .assets
        .flow_states
        .get_flow_state(flow_name, flow_id, state_id)?
    else {
        return Ok(());
    };
    let Some(action_val) =
        sonoro_gamesv_data::lazy_flow_store::find_action_by_id(&state_val, action_id)
    else {
        return Ok(());
    };
    execute_action(ctx, callbacks, quest_id, node_id, action_val)
}

pub fn push_func_open<S: PushSink + ?Sized>(ctx: &mut QuestContext<'_, S>) {
    push_func_open_notify(
        ctx.sink,
        ctx.assets,
        ctx.basic_comp,
        ctx.echo_comp,
        ctx.inventory_comp,
        ctx.map_comp,
        ctx.quest_comp,
        ctx.role_comp.as_deref(),
        ctx.progress_comp.as_deref(),
        ctx.scene.as_deref(),
    );
    if let (Some(notify_fn), Some(prog)) = (ctx.activity_notify, ctx.progress_comp.as_deref()) {
        let player_id = ctx.basic_comp.player_id;
        notify_fn(
            ctx.sink,
            ctx.assets,
            prog,
            ctx.basic_comp,
            ctx.echo_comp,
            ctx.inventory_comp,
            ctx.map_comp,
            ctx.quest_comp,
            ctx.role_comp.as_deref(),
            player_id,
        );
    }
    if !is_client_time_locked(ctx)
        && let Some(prog) = ctx.progress_comp.as_deref_mut()
        && prog.info.get_key_int("tod:unlocked_pushed") == 0
    {
        prog.info.set_key_int("tod:unlocked_pushed", 1);
        let _ = ctx.save_progress_dirty();
        ctx.sink.push(
            TimeLockInfoNotify::MSG_ID,
            &TimeLockInfoNotify {
                IsLock: false,
                Hour: -1,
                Minute: -1,
            },
        );
    }
}

pub fn unlock_teleporter<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    tp_id: i32,
) -> io::Result<()> {
    if ctx.map_comp.info.unlock_teleporter(tp_id) {
        if let Some(tp) = ctx.assets.tables.teleporter.get_data_by_id(&tp_id) {
            if tp.Type == 1 && tp.FogId > 0 {
                let _ = map_helper::unlock_fog_and_siblings(
                    ctx.sink,
                    ctx.assets,
                    ctx.map_comp,
                    tp.FogId,
                );
            }
            if let Ok(cfg_id32) = i32::try_from(tp.TeleportEntityConfigId)
                && cfg_id32 > 0
            {
                ctx.quest_comp
                    .info
                    .set_entity_state(tp.TeleportEntityConfigId, "关卡.Common.状态.激活");
                ctx.save_quest_dirty()?;
                if let Some(scene) = ctx.scene.as_deref_mut()
                    && let Some(nid) = scene.find_entity_net_id_by_config_id(cfg_id32)
                    && let Some(upd) = scene.update_entity_state_tag(
                        &ctx.assets.tables.gameplay_tag_remap,
                        nid,
                        "关卡.Common.状态.激活",
                    )
                {
                    emit_entity_state_tags(ctx, nid, upd);
                }
            }
        }
        ctx.save_map_dirty()?;
        ctx.sink.push(
            TeleportUpdateNotify::MSG_ID,
            &TeleportUpdateNotify { Ids: vec![tp_id] },
        );
    }
    Ok(())
}

pub fn apply_data_layer_change<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    load_layers: &[i32],
    unload_layers: &[i32],
) -> io::Result<()> {
    apply_data_layer_change_with_notify(ctx, load_layers, unload_layers, true)
}

pub fn data_layer_belongs_to_scene(assets: &Assets, instance_id: i32, dl: i32) -> bool {
    if dl <= 0 {
        return false;
    }
    let Some(layer_cfg) = assets.tables.data_layer_config.get_data_by_id(&dl) else {
        // Preserve synthetic DataLayer IDs used by unit/audit tests outside the config table.
        return true;
    };
    if layer_cfg.DataLayer.is_empty() {
        return false;
    }
    let map_id = assets.resolve_map_config_id(instance_id);
    layer_cfg.LevelId == 0 || layer_cfg.LevelId == instance_id || layer_cfg.LevelId == map_id
}

pub fn apply_data_layer_change_with_notify<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    load_layers: &[i32],
    unload_layers: &[i32],
    push_notify: bool,
) -> io::Result<()> {
    if load_layers.is_empty() && unload_layers.is_empty() {
        return Ok(());
    }

    let mut notify = SceneChangeDataLayerNotify::default();
    let mut state_changed = false;
    let pre_4_0 = client_compat::is_player_pre_4_0(ctx.basic_comp.player_id);
    let current_scene_id = ctx.scene.as_deref().map(|s| s.instance_id);
    for &dl in load_layers {
        if dl <= 0 {
            continue;
        }
        let already_loaded = ctx.quest_comp.info.world.loaded_datalayers.contains(&dl)
            && !ctx.quest_comp.info.world.unloaded_datalayers.contains(&dl);
        if !already_loaded {
            append_unique_int(&mut ctx.quest_comp.info.world.loaded_datalayers, dl);
            remove_int_value(&mut ctx.quest_comp.info.world.unloaded_datalayers, dl);
            let same_scene = current_scene_id
                .is_none_or(|sid| data_layer_belongs_to_scene(ctx.assets, sid, dl));
            if same_scene && (!pre_4_0 || !client_compat::is_v4_only_data_layer(dl)) {
                notify.LoadDataLayers.push(dl);
            }
            state_changed = true;
        }
    }
    for &dl in unload_layers {
        if dl <= 0 {
            continue;
        }
        let already_unloaded = ctx.quest_comp.info.world.unloaded_datalayers.contains(&dl)
            && !ctx.quest_comp.info.world.loaded_datalayers.contains(&dl);
        if !already_unloaded {
            remove_int_value(&mut ctx.quest_comp.info.world.loaded_datalayers, dl);
            append_unique_int(&mut ctx.quest_comp.info.world.unloaded_datalayers, dl);
            let same_scene = current_scene_id
                .is_none_or(|sid| data_layer_belongs_to_scene(ctx.assets, sid, dl));
            if same_scene && (!pre_4_0 || !client_compat::is_v4_only_data_layer(dl)) {
                notify.UnloadDataLayers.push(dl);
            }
            state_changed = true;
        }
    }
    if push_notify
        && (!notify.LoadDataLayers.is_empty() || !notify.UnloadDataLayers.is_empty())
        && !ctx
            .scene
            .as_deref()
            .is_some_and(Scene::is_scene_loading_or_transitioning)
    {
        ctx.sink.push(SceneChangeDataLayerNotify::MSG_ID, &notify);
    }
    if state_changed {
        ctx.save_quest_dirty()?;
    }

    if let Some(scene) = ctx.scene.as_deref_mut() {
        let mut remove_ids = Vec::new();
        for storage in &scene.entities {
            if matches!(
                storage.config.entity_type,
                EntityType::Player | EntityType::PlayerEntity
            ) || storage.config.config_id <= 0
            {
                continue;
            }
            let Some(entity_cfg) = ctx
                .assets
                .find_level_entity(scene.instance_id, i64::from(storage.config.config_id))
            else {
                continue;
            };
            if !entity_data_layers_active(
                ctx.assets,
                &ctx.quest_comp.info,
                scene.instance_id,
                &entity_cfg,
            ) {
                remove_ids.push(storage.net_id);
            }
        }
        if !remove_ids.is_empty() {
            let mut remove_infos = Vec::with_capacity(remove_ids.len());
            for net_id in remove_ids {
                let eff_type = effective_remove_entity_type(
                    ctx.assets,
                    scene,
                    net_id,
                    ERemoveEntityType::RemoveTypeNormal,
                );
                remove_infos.push(EntityRemoveInfo {
                    EntityId: net_id,
                    Type: Some(eff_type),
                });
                let _ = scene.remove(ctx.fs, net_id);
            }
            scene.push_entity_remove(ctx.sink, remove_infos, true);
        }
        if !scene.instance.players.is_empty() {
            ctx.events.enqueue(Event::SpatialSpawnsCheck {
                player_id: scene.player_id,
            });
        }
    }
    Ok(())
}

pub fn entity_data_layers_active(
    assets: &Assets,
    quest_info: &QuestInfo,
    instance_id: i32,
    entity_cfg: &LevelEntityConfig,
) -> bool {
    let Some(base) = &entity_cfg.ComponentsData.BaseInfoComponent else {
        return true;
    };
    let Some(layers) = &base.DataLayers else {
        return true;
    };
    if layers.is_empty() {
        return true;
    }

    let map_id = assets.resolve_map_config_id(instance_id);
    for &layer_id in layers {
        if layer_id <= 0 || quest_info.world.unloaded_datalayers.contains(&layer_id) {
            return false;
        }
        let Some(layer_cfg) = assets.tables.data_layer_config.get_data_by_id(&layer_id) else {
            return false;
        };
        if layer_cfg.DataLayer.is_empty() {
            return false;
        }
        if layer_cfg.LevelId != 0
            && layer_cfg.LevelId != instance_id
            && layer_cfg.LevelId != map_id
        {
            return false;
        }
        if !layer_cfg.InitLoad && !quest_info.world.loaded_datalayers.contains(&layer_id) {
            return false;
        }
    }
    true
}

/// Returns `true` when `entity_cfg`'s `BaseInfoComponent.PackId` belongs to `instance_id`
/// (or its base map / a non-instance pack), blocking dungeon-only entities from bleeding
/// onto open-world maps or unrelated instances.
pub fn entity_pack_active(
    assets: &Assets,
    instance_id: i32,
    entity_cfg: &LevelEntityConfig,
) -> bool {
    let Some(pack_id) = entity_cfg
        .ComponentsData
        .BaseInfoComponent
        .as_ref()
        .and_then(|bi| bi.PackId)
    else {
        return true;
    };
    if pack_id <= 0 || pack_id == instance_id {
        return true;
    }
    let map_id = assets.resolve_map_config_id(instance_id);
    if pack_id == map_id {
        return true;
    }
    assets
        .tables
        .instance_dungeon
        .get_data_by_id(&pack_id)
        .is_none()
}

pub fn sync_persisted_vehicle_npc_links<S: PushSink + ?Sized>(
    scene: &mut Scene,
    progress_comp: &PlayerProgressComponent,
    sink: &mut S,
    only_config_id: Option<i32>,
) {
    for entry in &progress_comp.info.dynamic.ints {
        let Some(rest) = entry.key.strip_prefix("vehicle:npc:") else {
            continue;
        };
        let Ok(npc_config_id) = rest.parse::<i32>() else {
            continue;
        };
        let Ok(vehicle_config_id) = i32::try_from(entry.val) else {
            continue;
        };
        if npc_config_id <= 0 || vehicle_config_id <= 0 {
            continue;
        }
        if let Some(filter) = only_config_id
            && filter != npc_config_id
            && filter != vehicle_config_id
        {
            continue;
        }
        let Some(npc_net_id) = scene.find_entity_net_id_by_config_id(npc_config_id) else {
            continue;
        };
        let Some(vehicle_net_id) = scene.find_entity_net_id_by_config_id(vehicle_config_id) else {
            continue;
        };
        let seat = i32::try_from(
            progress_comp
                .info
                .get_key_int(&format!("vehicle:npc_seat:{npc_config_id}")),
        )
        .unwrap_or(0);
        if scene
            .entity(vehicle_net_id)
            .and_then(|v_storage| v_storage.vehicle.as_ref())
            .is_none()
        {
            continue;
        }
        if let Some(n_storage) = scene.entity_mut(npc_net_id) {
            n_storage.npc_drive_vehicle = Some(
                crate::component::entity::small::NpcDriveVehicleComponent {
                    vehicle_entity_id: vehicle_net_id,
                    seat,
                },
            );
        }
        sink.push(
            VehicleUpdateEntityNotify::MSG_ID,
            &VehicleUpdateEntityNotify {
                EntityId: npc_net_id,
                VehicleCreatureId: vehicle_net_id,
                Seat: seat,
                IsEntering: true,
                ..Default::default()
            },
        );
    }
}

pub fn update_player_scene_state<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    location: [f32; 3],
    rotation_opt: Option<[f32; 3]>,
) -> io::Result<()> {
    let Some(scene) = ctx.scene.as_deref_mut() else {
        return Ok(());
    };
    if !location.iter().all(|v| v.is_finite()) {
        return Ok(());
    }
    if let Some(rot) = rotation_opt
        && !rot.iter().all(|v| v.is_finite())
    {
        return Ok(());
    }
    let mut rotation = [0.0f32; 3];
    let mut prev_location = None;
    let mut found_player = false;
    let scene_player_id = scene.player_id;
    for player in &mut scene.instance.players {
        if player.id != scene_player_id {
            continue;
        }
        found_player = true;
        prev_location = Some(player.location);
        rotation = player.rotation;
        player.location = location;
        if let Some(new_rot) = rotation_opt {
            rotation = new_rot;
            player.rotation = new_rot;
        }
        break;
    }
    if !found_player {
        return Ok(());
    }
    if let Some(prev_loc) = prev_location {
        scene.record_teleport_origin(prev_loc, location, crate::scene::now_millis());
    }
    scene.last_spatial_check_loc = location;

    let direct_ids: Vec<i64> = scene
        .entities
        .iter()
        .filter(|s| s.direct_control)
        .map(|s| s.net_id)
        .collect();
    for nid in direct_ids {
        let _ = scene.set_entity_position(nid, location, Some(rotation[2]));
        if let Some(storage) = scene.entity_mut(nid)
            && let Some(pos) = storage.position.as_mut()
        {
            pos.rotation = rotation;
        }
        if let Some(ds) = ctx.dirty_saves.as_deref_mut() {
            ds.mark_entity_dirty(nid);
        } else {
            scene.save_entity_by_net_id(ctx.fs, nid)?;
        }
    }
    ctx.save_scene_instance_dirty()?;
    ctx.events.enqueue(Event::SpatialSpawnsCheck {
        player_id: scene_player_id,
    });
    crate::helpers::quest_engine::triggers::evaluate_preload_range_triggers(ctx, location)?;
    Ok(())
}

fn instance_sublevel_prefixes(
    inst: &sonoro_gamesv_data::tables::instance_dungeon::InstanceDungeon,
) -> Vec<String> {
    let mut prefixes = Vec::new();
    for path in &inst.SubLevels {
        let prefix = if let Some(idx) = path.find("/Art/").or_else(|| path.find("/Audio/")) {
            &path[..=idx]
        } else if let Some(idx) = path.rfind('/') {
            &path[..=idx]
        } else {
            continue;
        };
        if !prefixes.iter().any(|p| p == prefix) {
            prefixes.push(prefix.to_string());
        }
    }
    prefixes
}

fn clear_instance_sublevels(
    loaded_sublevels: &mut Vec<String>,
    hidden_sublevels: &mut Vec<String>,
    inst: &sonoro_gamesv_data::tables::instance_dungeon::InstanceDungeon,
) -> bool {
    if inst.InstType == 1 || inst.SubLevels.is_empty() {
        return false;
    }
    let prefixes = instance_sublevel_prefixes(inst);
    let matches_inst = |s: &String| -> bool {
        inst.SubLevels.iter().any(|b| b == s)
            || prefixes.iter().any(|p| s.starts_with(p.as_str()))
    };
    let prev_loaded = loaded_sublevels.len();
    let prev_hidden = hidden_sublevels.len();
    loaded_sublevels.retain(|s| !matches_inst(s));
    hidden_sublevels.retain(|s| !matches_inst(s));
    loaded_sublevels.len() != prev_loaded || hidden_sublevels.len() != prev_hidden
}

pub fn filter_sublevels_for_instance(
    inst: Option<&sonoro_gamesv_data::tables::instance_dungeon::InstanceDungeon>,
    levels: &[String],
    extra: &[String],
) -> Vec<Vec<u8>> {
    let Some(inst) = inst else {
        return levels.iter().map(|s| s.as_bytes().to_vec()).collect();
    };
    if inst.InstType == 1 || inst.SubLevels.is_empty() {
        return levels.iter().map(|s| s.as_bytes().to_vec()).collect();
    }
    let prefixes = instance_sublevel_prefixes(inst);
    levels
        .iter()
        .filter(|s| {
            inst.SubLevels.iter().any(|b| b == *s)
                || prefixes.iter().any(|p| s.starts_with(p.as_str()))
                || extra.iter().any(|e| e == *s)
        })
        .map(|s| s.as_bytes().to_vec())
        .collect()
}

fn is_persistent_gi_sublevel(path: &str) -> bool {
    let leaf = path.rsplit('/').next().unwrap_or(path);
    let lower = leaf.to_ascii_lowercase();
    lower.ends_with("_gi") || lower == "globalgi"
}

pub fn ensure_persistent_instance_sublevels(
    inst: &sonoro_gamesv_data::tables::instance_dungeon::InstanceDungeon,
    loaded_sublevels: &mut Vec<String>,
    unload_levels: &[String],
) -> bool {
    if inst.InstType == 1 || inst.SubLevels.is_empty() {
        return false;
    }
    let mut changed = false;
    for base_lvl in &inst.SubLevels {
        if is_persistent_gi_sublevel(base_lvl)
            && !unload_levels.iter().any(|u| u == base_lvl)
            && !loaded_sublevels.iter().any(|s| s == base_lvl)
        {
            loaded_sublevels.push(base_lvl.clone());
            changed = true;
        }
    }
    changed
}

pub fn apply_sub_level_change<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    load_levels: &[String],
    unload_levels: &[String],
    hide_levels: &[String],
    teleport_entity_id: i32,
) -> io::Result<()> {
    if load_levels.is_empty()
        && unload_levels.is_empty()
        && hide_levels.is_empty()
        && teleport_entity_id == 0
    {
        return Ok(());
    }

    let inst_cfg = ctx
        .scene
        .as_deref()
        .and_then(|s| ctx.assets.tables.instance_dungeon.get_data_by_id(&s.instance_id));
    if let Some(inst_cfg) = inst_cfg.as_deref()
        && !inst_cfg.SubLevels.is_empty()
    {
        let already_seeded = ctx
            .quest_comp
            .info
            .world
            .loaded_sublevels
            .iter()
            .any(|s| inst_cfg.SubLevels.contains(s) || unload_levels.contains(s));
        if !already_seeded {
            for base_lvl in &inst_cfg.SubLevels {
                append_unique_str(&mut ctx.quest_comp.info.world.loaded_sublevels, base_lvl);
            }
        }
        ensure_persistent_instance_sublevels(
            inst_cfg,
            &mut ctx.quest_comp.info.world.loaded_sublevels,
            unload_levels,
        );
    }

    let mut notify = SceneSubLevelsChangedNotify {
        TeleportEntityId: teleport_entity_id,
        ..Default::default()
    };
    for lvl in load_levels {
        append_unique_str(&mut ctx.quest_comp.info.world.loaded_sublevels, lvl);
        remove_str_value(&mut ctx.quest_comp.info.world.hidden_sublevels, lvl);
    }
    for lvl in unload_levels {
        remove_str_value(&mut ctx.quest_comp.info.world.loaded_sublevels, lvl);
        remove_str_value(&mut ctx.quest_comp.info.world.hidden_sublevels, lvl);
        notify.NewUnloaded.push(lvl.as_bytes().to_vec());
    }
    for lvl in hide_levels {
        append_unique_str(&mut ctx.quest_comp.info.world.hidden_sublevels, lvl);
    }
    notify.NewLoaded = filter_sublevels_for_instance(
        inst_cfg.as_deref(),
        &ctx.quest_comp.info.world.loaded_sublevels,
        load_levels,
    );
    notify.HideSubLevels = filter_sublevels_for_instance(
        inst_cfg.as_deref(),
        &ctx.quest_comp.info.world.hidden_sublevels,
        hide_levels,
    );

    if teleport_entity_id > 0
        && let Some(inst_id) = ctx.scene.as_deref().map(|s| s.instance_id)
        && let Some(cfg) = ctx
            .assets
            .find_level_entity(inst_id, i64::from(teleport_entity_id))
        && let Some(pos) = asset_indexes::entity_world_pos(&cfg)
    {
        let rot = asset_indexes::entity_world_rot(&cfg);
        update_player_scene_state(ctx, pos, Some(rot))?;
    }
    ctx.sink.push(SceneSubLevelsChangedNotify::MSG_ID, &notify);
    ctx.save_quest_dirty()
}

pub fn apply_weather_change<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &ActionCallbacks<'_, S>,
    weather_id: i32,
) -> io::Result<()> {
    ctx.quest_comp.info.env.weather_id = weather_id;
    ctx.sink.push(
        WeatherNotify::MSG_ID,
        &WeatherNotify {
            WeatherId: weather_id,
            IsClient: false,
        },
    );
    if let Some(cb) = callbacks.on_weather_changed {
        cb(ctx, weather_id)?;
    }
    ctx.save_quest_dirty()
}

pub fn apply_area_state_change<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    area_id: i32,
    state: bool,
) -> io::Result<()> {
    if area_id <= 0 {
        return Ok(());
    }
    ctx.quest_comp.info.set_area_state(area_id, state);
    ctx.sink.push(
        SceneAreaStateNotify::MSG_ID,
        &SceneAreaStateNotify {
            AreaState: Some(SceneAreaState {
                AreaId: area_id,
                State: state,
            }),
        },
    );
    ctx.save_quest_dirty()
}

pub fn apply_set_time<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &ActionCallbacks<'_, S>,
    hour: i32,
    minute: i32,
    show_ui: bool,
) -> io::Result<()> {
    let norm_hour = hour.rem_euclid(24);
    let norm_min = minute.rem_euclid(60);
    let already_same = ctx.quest_comp.info.env.time_locked
        && ctx.quest_comp.info.env.time_lock_hour == norm_hour
        && ctx.quest_comp.info.env.time_lock_minute == norm_min;
    if already_same && !show_ui {
        return Ok(());
    }

    ctx.quest_comp.info.env.time_lock_hour = norm_hour;
    ctx.quest_comp.info.env.time_lock_minute = norm_min;

    let now_ms = now_millis();
    if let Some(scene) = ctx.scene.as_deref_mut() {
        scene.instance.map_time.hour = norm_hour;
        scene.instance.map_time.minute = norm_min;
        scene.instance.map_time.owner_clock_time_span = now_ms;
        let _ = ctx.save_scene_instance_dirty();
    }
    ctx.sink.push(
        SyncSceneTimeNotify::MSG_ID,
        &SyncSceneTimeNotify {
            TimeInfo: Some(SceneTimeInfo {
                Hour: norm_hour,
                Minute: norm_min,
                OwnerTimeClockTimeSpan: now_ms,
            }),
            ShowUi: show_ui,
        },
    );
    if let Some(cb) = callbacks.on_time_changed {
        cb(ctx, norm_hour, norm_min)?;
    }
    ctx.save_quest_dirty()
}

pub fn is_client_time_locked<S: PushSink + ?Sized>(ctx: &QuestContext<'_, S>) -> bool {
    ctx.quest_comp.info.env.time_locked
        || !crate::helpers::condition::is_function_open(&ctx.make_eval_context(), 10018)
}

pub fn apply_time_lock_state<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    locked: bool,
    hour_opt: Option<i32>,
    min_opt: Option<i32>,
) -> io::Result<()> {
    ctx.quest_comp.info.env.time_locked = locked;
    if let Some(h) = hour_opt {
        ctx.quest_comp.info.env.time_lock_hour = h.rem_euclid(24);
    }
    if let Some(m) = min_opt {
        ctx.quest_comp.info.env.time_lock_minute = m.rem_euclid(60);
    }
    if let Some(scene) = ctx.scene.as_deref_mut() {
        scene.instance.map_time.hour = ctx.quest_comp.info.env.time_lock_hour;
        scene.instance.map_time.minute = ctx.quest_comp.info.env.time_lock_minute;
        scene.instance.map_time.owner_clock_time_span = now_millis();
        ctx.save_scene_instance_dirty()?;
    }
    let effective_lock = is_client_time_locked(ctx);
    ctx.sink.push(
        TimeLockInfoNotify::MSG_ID,
        &TimeLockInfoNotify {
            IsLock: effective_lock,
            Hour: i64::from(ctx.quest_comp.info.env.time_lock_hour),
            Minute: i64::from(ctx.quest_comp.info.env.time_lock_minute),
        },
    );
    ctx.save_quest_dirty()
}

pub fn apply_trial_roles<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    role_ids: &[i32],
    enable_map_and_tp: bool,
) -> io::Result<()> {
    apply_trial_roles_with_options(ctx, role_ids, enable_map_and_tp, false, false, &[])
}

pub fn apply_instance_trial_roles<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    inst_id: i32,
) -> io::Result<()> {
    if inst_id <= 0 || inst_id == 8 || !ctx.quest_comp.info.env.trial_roles.is_empty() {
        return Ok(());
    }

    let inst_cfg = ctx.assets.tables.instance_dungeon.get_data_by_id(&inst_id);
    let trial_cfg_id = inst_cfg
        .as_deref()
        .filter(|d| d.TrialRoleFormation > 0)
        .map_or(inst_id, |d| d.TrialRoleFormation);

    if let Some(trial_cfg) = ctx
        .assets
        .tables
        .instance_trial_role_config
        .get_data_by_id(&trial_cfg_id)
    {
        let is_male = ctx.basic_comp.info.attributes.sex == 1;
        let form = if is_male {
            &trial_cfg.MaleFormation
        } else {
            &trial_cfg.FemaleFormation
        };
        if !form.is_empty() {
            return apply_trial_roles_with_options(
                ctx,
                form,
                true,
                trial_cfg.OnlyTrial,
                trial_cfg.AutoChange,
                &[inst_id],
            );
        }
    }

    if let Some(rt) = ctx
        .assets
        .tables
        .role_trial_info
        .items
        .iter()
        .find(|r| r.InstanceId == inst_id && r.TrialRoleId > 0)
    {
        return apply_trial_roles_with_options(ctx, &[rt.TrialRoleId], true, true, true, &[inst_id]);
    }

    if let Some(inst_cfg) = inst_cfg {
        let ids: Vec<i32> = inst_cfg
            .TrialRoleInfo
            .iter()
            .copied()
            .filter(|&id| id > 0)
            .collect();
        if !ids.is_empty() {
            return apply_trial_roles_with_options(ctx, &ids, true, true, true, &[inst_id]);
        }
    }
    Ok(())
}

fn cleanup_dungeon_trial_roles_on_exit<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    cur_inst_id: i32,
    target_inst: &sonoro_gamesv_data::tables::instance_dungeon::InstanceDungeon,
) -> io::Result<()> {
    if cur_inst_id <= 0
        || cur_inst_id == target_inst.Id
        || ctx.quest_comp.info.env.trial_roles.is_empty()
    {
        return Ok(());
    }
    let Some(cur_inst) = ctx
        .assets
        .tables
        .instance_dungeon
        .get_data_by_id(&cur_inst_id)
    else {
        return Ok(());
    };
    if cur_inst.InstType == 1 {
        return Ok(());
    }

    let trial_cfg_id = if cur_inst.TrialRoleFormation > 0 {
        cur_inst.TrialRoleFormation
    } else {
        cur_inst_id
    };
    let trial_cfg = ctx
        .assets
        .tables
        .instance_trial_role_config
        .get_data_by_id(&trial_cfg_id);
    if trial_cfg.as_deref().is_some_and(|c| c.OnlyTrial) {
        return remove_trial_roles(ctx, &[]);
    }

    let mut cur_dungeon_trial_candidates = Vec::new();
    if let Some(cfg) = trial_cfg {
        cur_dungeon_trial_candidates.extend(cfg.MaleFormation.iter().copied());
        cur_dungeon_trial_candidates.extend(cfg.FemaleFormation.iter().copied());
        cur_dungeon_trial_candidates.extend(cfg.MaleDelayFormation.iter().copied());
        cur_dungeon_trial_candidates.extend(cfg.FemaleDelayFormation.iter().copied());
    }
    for &id in &cur_inst.TrialRoleInfo {
        if id > 0 {
            cur_dungeon_trial_candidates.push(id);
        }
    }
    for rt in &ctx.assets.tables.role_trial_info.items {
        if rt.InstanceId == cur_inst_id && rt.TrialRoleId > 0 {
            cur_dungeon_trial_candidates.push(rt.TrialRoleId);
        }
    }
    if cur_dungeon_trial_candidates.is_empty() {
        return Ok(());
    }
    let all_from_dungeon = ctx.quest_comp.info.env.trial_roles.iter().all(|&tid| {
        let group_id = ctx
            .assets
            .tables
            .trial_role_info
            .get_data_by_id(&tid)
            .map(|t| t.GroupId);
        cur_dungeon_trial_candidates.contains(&tid)
            || group_id.is_some_and(|gid| cur_dungeon_trial_candidates.contains(&gid))
    });
    if all_from_dungeon {
        remove_trial_roles(ctx, &[])?;
    }
    Ok(())
}

fn apply_trial_roles_with_options<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    raw_role_ids: &[i32],
    enable_map_and_tp: bool,
    create_temp_team: bool,
    auto_change: bool,
    dungeon_ids: &[i32],
) -> io::Result<()> {
    let world_level = ctx.basic_comp.info.attributes.cur_world_level.max(1);
    let gender = ctx.basic_comp.info.attributes.sex;

    let mut resolved_ids = Vec::new();
    for &raw_id in raw_role_ids {
        if raw_id <= 0 {
            continue;
        }
        let resolved_id = if ctx.quest_comp.info.env.trial_roles.contains(&raw_id)
            && ctx
                .assets
                .tables
                .trial_role_info
                .get_data_by_id(&raw_id)
                .is_some()
        {
            raw_id
        } else {
            ctx.assets
                .tables
                .resolve_trial_role_id(raw_id, world_level, gender)
                .unwrap_or(raw_id)
        };
        if !resolved_ids.contains(&resolved_id) {
            resolved_ids.push(resolved_id);
        }
    }
    if resolved_ids.is_empty() {
        return Ok(());
    }

    let mut env_dirty = false;
    if ctx.quest_comp.info.env.trial_enable_map_and_tp != enable_map_and_tp {
        ctx.quest_comp.info.env.trial_enable_map_and_tp = enable_map_and_tp;
        env_dirty = true;
    }
    let mut newly_materialized = Vec::new();
    for &tid in &resolved_ids {
        if append_unique_int(&mut ctx.quest_comp.info.env.trial_roles, tid) {
            env_dirty = true;
        }
        if let Some(role_comp) = ctx.role_comp.as_deref_mut()
            && trial_roles::materialize_trial_role(
                ctx.assets,
                role_comp,
                ctx.weapon_comp,
                ctx.echo_comp,
                tid,
            )
        {
            newly_materialized.push(tid);
        }
    }

    if let Some(scene) = ctx.scene.as_deref_mut() {
        scene.set_trial_roles(&ctx.quest_comp.info.env.trial_roles);
    }

    let active_trial_roles = ctx.quest_comp.info.env.trial_roles.clone();
    let notify = RoleTrialOpenNotify {
        ShowTips: !newly_materialized.is_empty(),
        EnableMapAndTeleport: enable_map_and_tp,
        RoleIds: active_trial_roles.clone(),
        TrialRoleItems: active_trial_roles
            .iter()
            .map(|&tid| TrialRoleItem {
                RoleId: tid,
                Show: true,
            })
            .collect(),
        CanEnterDungeonList: dungeon_ids.iter().copied().filter(|&d| d > 0).collect(),
    };
    if !notify.RoleIds.is_empty() {
        ctx.sink.push(RoleTrialOpenNotify::MSG_ID, &notify);
    }

    if let (Some(scene), Some(role_comp)) = (ctx.scene.as_deref_mut(), ctx.role_comp.as_deref_mut())
    {
        let had_saved = !ctx.quest_comp.info.env.pre_trial_roles.is_empty();
        trial_roles::save_pre_trial_formation(ctx.quest_comp, scene);
        if !had_saved && !ctx.quest_comp.info.env.pre_trial_roles.is_empty() {
            env_dirty = true;
        }
        trial_roles::apply_trial_roles_to_scene_formation(
            scene,
            ctx.fs,
            ctx.assets,
            ctx.sink,
            ctx.events,
            role_comp,
            ctx.weapon_comp,
            ctx.echo_comp,
            &resolved_ids,
            create_temp_team,
            auto_change,
        )
        .map_err(io::Error::other)?;
    }

    if env_dirty {
        ctx.save_quest_dirty()?;
    }
    Ok(())
}

pub fn remove_trial_roles<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    role_ids: &[i32],
) -> io::Result<()> {
    remove_trial_roles_with_rule_cleanup(ctx, role_ids, true)
}

fn remove_trial_roles_with_rule_cleanup<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    role_ids: &[i32],
    clear_ranges: bool,
) -> io::Result<()> {
    if clear_ranges {
        if role_ids.is_empty() {
            ctx.quest_comp.info.env.trial_ranges.clear();
        } else {
            ctx.quest_comp
                .info
                .env
                .trial_ranges
                .retain(|r| !r.role_ids.iter().any(|id| role_ids.contains(id)));
        }
    }
    let mut removed_ids = Vec::new();

    if role_ids.is_empty() {
        for &rid in &ctx.quest_comp.info.env.trial_roles {
            if !removed_ids.contains(&rid) {
                removed_ids.push(rid);
            }
        }
        ctx.quest_comp.info.env.trial_roles.clear();
        ctx.quest_comp.info.env.trial_enable_map_and_tp = true;
    } else {
        let world_level = ctx.basic_comp.info.attributes.cur_world_level.max(1);
        let gender = ctx.basic_comp.info.attributes.sex;
        for &raw_id in role_ids {
            if raw_id <= 0 {
                continue;
            }
            if remove_int_value(&mut ctx.quest_comp.info.env.trial_roles, raw_id)
                && !removed_ids.contains(&raw_id)
            {
                removed_ids.push(raw_id);
            }
            if let Some(resolved_id) = ctx
                .assets
                .tables
                .resolve_trial_role_id(raw_id, world_level, gender)
                && remove_int_value(&mut ctx.quest_comp.info.env.trial_roles, resolved_id)
                && !removed_ids.contains(&resolved_id)
            {
                removed_ids.push(resolved_id);
            }
            for entry in &ctx.assets.tables.trial_role_info.items {
                if entry.GroupId != raw_id {
                    continue;
                }
                if remove_int_value(&mut ctx.quest_comp.info.env.trial_roles, entry.Id)
                    && !removed_ids.contains(&entry.Id)
                {
                    removed_ids.push(entry.Id);
                }
            }
        }
        if ctx.quest_comp.info.env.trial_roles.is_empty() {
            ctx.quest_comp.info.env.trial_enable_map_and_tp = true;
        }
    }

    let remaining_roles = ctx.quest_comp.info.env.trial_roles.clone();
    let notify = RoleTrialCloseNotify {
        EnableMapAndTeleport: if remaining_roles.is_empty() {
            true
        } else {
            ctx.quest_comp.info.env.trial_enable_map_and_tp
        },
        RoleIds: remaining_roles,
        ..Default::default()
    };

    if let Some(scene) = ctx.scene.as_deref_mut() {
        scene.set_trial_roles(&ctx.quest_comp.info.env.trial_roles);
    }
    if !removed_ids.is_empty() {
        ctx.sink.push(RoleTrialCloseNotify::MSG_ID, &notify);
    }

    if !removed_ids.is_empty() {
        if let (Some(scene), Some(role_comp)) =
            (ctx.scene.as_deref_mut(), ctx.role_comp.as_deref_mut())
        {
            trial_roles::restore_formation_after_trial_removal(
                scene,
                ctx.fs,
                ctx.assets,
                ctx.sink,
                ctx.events,
                ctx.basic_comp,
                role_comp,
                ctx.weapon_comp,
                ctx.echo_comp,
                ctx.quest_comp,
                &removed_ids,
                &ctx.quest_comp.info.env.trial_roles.clone(),
            )
            .map_err(io::Error::other)?;
        } else if ctx.quest_comp.info.env.trial_roles.is_empty() {
            trial_roles::clear_pre_trial_formation(ctx.quest_comp);
        }

        if let Some(role_comp) = ctx.role_comp.as_deref_mut() {
            trial_roles::cleanup_removed_trial_roles(
                role_comp,
                ctx.weapon_comp,
                ctx.echo_comp,
                &removed_ids,
            );
        }
        ctx.save_quest_dirty()?;
    }
    Ok(())
}

pub fn toggle_map_mark<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    mark_id: i32,
    action_type: &str,
) {
    toggle_map_mark_with_focus(ctx, mark_id, action_type, false);
}

pub fn toggle_map_mark_with_focus<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    mark_id: i32,
    action_type: &str,
    focus_on_first_show: bool,
) {
    if mark_id <= 0 {
        return;
    }
    let show_flag: u32 = match action_type {
        "Show" | "Enable" => 1,
        "Disable" => 2,
        _ => 0,
    };
    let show = show_flag != 0;
    let newly_shown = if show_flag == 1 {
        let added = append_unique_int(&mut ctx.quest_comp.info.world.unlocked_map_marks, mark_id);
        remove_int_value(&mut ctx.quest_comp.info.world.hidden_map_marks, mark_id);
        if let Some(pc) = ctx.progress_comp.as_deref_mut() {
            pc.info.set_key_int(&format!("map_mark:disabled:{mark_id}"), 0);
        }
        added
    } else if show_flag == 2 {
        remove_int_value(&mut ctx.quest_comp.info.world.unlocked_map_marks, mark_id);
        remove_int_value(&mut ctx.quest_comp.info.world.hidden_map_marks, mark_id);
        if let Some(pc) = ctx.progress_comp.as_deref_mut() {
            pc.info.set_key_int(&format!("map_mark:disabled:{mark_id}"), 1);
            let _ = ctx.save_progress_dirty();
        }
        false
    } else {
        append_unique_int(&mut ctx.quest_comp.info.world.hidden_map_marks, mark_id);
        remove_int_value(&mut ctx.quest_comp.info.world.unlocked_map_marks, mark_id);
        if let Some(pc) = ctx.progress_comp.as_deref_mut() {
            pc.info.set_key_int(&format!("map_mark:disabled:{mark_id}"), 0);
        }
        false
    };
    let _ = ctx.save_quest_dirty();
    ctx.sink.push(
        MapMarkShowIdInfoUpdateNotify::MSG_ID,
        &MapMarkShowIdInfoUpdateNotify {
            ShowFlag: show_flag,
            IsShow: show,
            MarkId: mark_id,
            NeedFocus: focus_on_first_show && newly_shown,
        },
    );
}

fn lifted_entity_marker_pose(
    assets: &sonoro_gamesv_data::Assets,
    map_id: i32,
    cfg: &sonoro_gamesv_data::tables::level_entity_config::LevelEntityConfig,
) -> Option<([f32; 3], [f32; 3], gravity::GravityResult)> {
    let base_pos = asset_indexes::entity_world_pos(cfg)?;
    let rot = asset_indexes::entity_world_rot(cfg);
    let gres = gravity::resolve_entity_gravity_with_assets(assets, map_id, cfg, rot);
    let lifted = gravity::offset_along_up(
        base_pos,
        rot,
        gres.configured.then_some(gres.dir),
        gravity::PLAYER_CAPSULE_HALF_HEIGHT,
    );
    Some((lifted, rot, gres))
}

fn parse_fade_in_effect_pb(val: Option<&Value>) -> Option<FadeBackgroundFadeInEffectPb> {
    let inner = val
        .and_then(|v| v.get("FadeInEffect").or(Some(v)))
        .and_then(Value::as_object)?;
    let oneof = match json_str(inner.get("Type"))? {
        "Black" => {
            let fade_color = match json_str(inner.get("FadeColor")) {
                Some("White") => 0,
                _ => 1,
            };
            FadeBackgroundFadeInEffectPbFadeInEffectPbOneof::FadeBackgroundFadeInEffectBlackPb(
                FadeBackgroundFadeInEffectBlackPb {
                    FadeIn: json_float(inner.get("FadeInTime"))
                        .map(FadeBackgroundFadeInEffectBlackPbFadeInOneof::FadeInTime),
                    FadeOut: json_float(inner.get("FadeOutTime"))
                        .map(FadeBackgroundFadeInEffectBlackPbFadeOutOneof::FadeOutTime),
                    FadeColor: fade_color,
                },
            )
        }
        "ScreenEffect" => {
            let path = json_str(inner.get("ScreenEffect")).unwrap_or("");
            FadeBackgroundFadeInEffectPbFadeInEffectPbOneof::FadeBackgroundFadeInEffectScreenPb(
                FadeBackgroundFadeInEffectScreenPb {
                    ScreenEffect: path.as_bytes().to_vec(),
                },
            )
        }
        _ => return None,
    };
    Some(FadeBackgroundFadeInEffectPb {
        FadeInEffectPb: Some(oneof),
    })
}

fn parse_fade_out_effect_pb(val: Option<&Value>) -> Option<FadeBackgroundFadeOutEffectPb> {
    let inner = val
        .and_then(|v| v.get("FadeOutEffect").or(Some(v)))
        .and_then(Value::as_object)?;
    let oneof = match json_str(inner.get("Type"))? {
        "Black" => {
            let fade_color = match json_str(inner.get("FadeColor")) {
                Some("White") => 0,
                _ => 1,
            };
            FadeBackgroundFadeOutEffectPbFadeOutEffectPbOneof::FadeBackgroundFadeOutEffectBlackPb(
                FadeBackgroundFadeOutEffectBlackPb {
                    FadeIn: json_float(inner.get("FadeInTime"))
                        .map(FadeBackgroundFadeOutEffectBlackPbFadeInOneof::FadeInTime),
                    FadeOut: json_float(inner.get("FadeOutTime"))
                        .map(FadeBackgroundFadeOutEffectBlackPbFadeOutOneof::FadeOutTime),
                    FadeColor: fade_color,
                },
            )
        }
        "ScreenEffect" => {
            let path = json_str(inner.get("ScreenEffect")).unwrap_or("");
            FadeBackgroundFadeOutEffectPbFadeOutEffectPbOneof::FadeBackgroundFadeOutEffectSceenPb(
                FadeBackgroundFadeOutEffectSceenPb {
                    ScreenEffect: path.as_bytes().to_vec(),
                },
            )
        }
        _ => return None,
    };
    Some(FadeBackgroundFadeOutEffectPb {
        FadeOutEffectPb: Some(oneof),
    })
}

/// Converts a quest/flow `TransitionOption` JSON object into `TransitionOptionPb`.
pub fn parse_transition_option_pb(val: Option<&Value>) -> Option<TransitionOptionPb> {
    let obj = val.and_then(Value::as_object)?;
    let ttype = json_str(obj.get("Type"))?;
    match ttype {
        "PlayEffect" => Some(TransitionOptionPb {
            TransitionType: Some(TransitionType::PlayEffect),
            Option: Some(TransitionOptionPbOptionOneof::TransitionMp4(
                TransitionMp4Pb {
                    ResourePath: json_str(obj.get("EffectDaPath"))
                        .unwrap_or("")
                        .as_bytes()
                        .to_vec(),
                    ..Default::default()
                },
            )),
        }),
        "PlayMp4" => {
            let bg_color = obj
                .get("BackgroundColor")
                .and_then(Value::as_object)
                .map(|bg| Mp4BackgroundColorPb {
                    FadeIn: json_str(bg.get("FadeIn")).map(|s| {
                        if s == "White" {
                            Mp4BackgroundColor::Mp4BackgroundColorWhite
                        } else {
                            Mp4BackgroundColor::Mp4BackgroundColorBlack
                        }
                    }),
                    FadeOut: json_str(bg.get("FadeOut")).map(|s| {
                        if s == "White" {
                            Mp4BackgroundColor::Mp4BackgroundColorWhite
                        } else {
                            Mp4BackgroundColor::Mp4BackgroundColorBlack
                        }
                    }),
                });
            let screen_color = json_str(obj.get("AfterTeleportScreenColor")).map(|s| {
                TransitionMp4PbScreenColorOneof::AfterTeleportScreenColor(if s == "White" {
                    AfterTeleportScreenColor::AfterTeleportScreenColorWhite
                } else {
                    AfterTeleportScreenColor::AfterTeleportScreenColorBlack
                })
            });
            Some(TransitionOptionPb {
                TransitionType: Some(TransitionType::PlayMp4),
                Option: Some(TransitionOptionPbOptionOneof::TransitionMp4(
                    TransitionMp4Pb {
                        ScreenColor: screen_color,
                        ResourePath: json_str(obj.get("Mp4Path"))
                            .unwrap_or("")
                            .as_bytes()
                            .to_vec(),
                        ReplayWhenReLogin: json_bool(obj.get("ReplayWhenReLogin"))
                            .unwrap_or(false),
                        IsFadeInScreenAfterTeleport: json_bool(
                            obj.get("IsFadeInScreenAfterTeleport"),
                        )
                        .unwrap_or(false),
                        Mp4BackgroundColor: bg_color,
                    },
                )),
            })
        }
        "CenterText" => {
            let flow = obj.get("CenterTextFlow").and_then(Value::as_object)?;
            Some(TransitionOptionPb {
                TransitionType: Some(TransitionType::CenterText),
                Option: Some(TransitionOptionPbOptionOneof::TransitionFlow(
                    TransitionFlowPb {
                        FlowListName: json_str(flow.get("FlowListName"))
                            .unwrap_or("")
                            .as_bytes()
                            .to_vec(),
                        FlowId: json_int(flow.get("FlowId")).unwrap_or(0),
                        StateId: json_int(flow.get("StateId")).unwrap_or(0),
                    },
                )),
            })
        }
        "FadeInScreen" => {
            let show_type = match json_str(obj.get("ScreenType")) {
                Some("White") => 0,
                _ => 1,
            };
            Some(TransitionOptionPb {
                TransitionType: Some(TransitionType::FadeInScreen),
                Option: Some(TransitionOptionPbOptionOneof::FadeInScreenShowTime(
                    show_type,
                )),
            })
        }
        "Seamless" => {
            let keep_states = obj
                .get("KeepMovementStates")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| match json_str(Some(v)) {
                            Some("Kite") => Some(KeepMovementState::Kite),
                            Some("Soar") => Some(KeepMovementState::Soar),
                            _ => None,
                        })
                        .collect()
                })
                .unwrap_or_default();
            let floor_params = obj.get("FloorParams").and_then(Value::as_object).map(|fp| {
                FloorParams {
                    FloorMeshPath: json_str(fp.get("FloorMeshPath"))
                        .unwrap_or("")
                        .as_bytes()
                        .to_vec(),
                    FloorMaterialPath: json_str(fp.get("FloorMaterialPath"))
                        .unwrap_or("")
                        .as_bytes()
                        .to_vec(),
                    PosX: json_float(fp.get("PosX")).unwrap_or(0.0),
                    PosY: json_float(fp.get("PosY")).unwrap_or(0.0),
                    FloorAppearTime: json_float(fp.get("FloorAppearTime")).unwrap_or(0.0),
                    FloorDisappearTime: json_float(fp.get("FloorDisappearTime")).unwrap_or(0.0),
                }
            });
            let config = obj
                .get("SeamlessTeleportFinishConfig")
                .and_then(Value::as_object)
                .map(|cfg| {
                    TransitionInSeamlessPbConfigOneof::SeamlessTeleportFinishConfig(
                        SeamlessTeleportFinishConfigPb {
                            IsnotStopScreenEffect: json_bool(cfg.get("IsNotStopScreenEffect"))
                                .unwrap_or(false),
                            EffectExtraState: json_int(cfg.get("EffectExtraState")).unwrap_or(0),
                        },
                    )
                });
            Some(TransitionOptionPb {
                TransitionType: Some(TransitionType::Seamless),
                Option: Some(TransitionOptionPbOptionOneof::TransitionInSeamless(
                    TransitionInSeamlessPb {
                        WeatherDaPath: json_str(obj.get("TransitionWeatherDaPath")).map(|p| {
                            TransitionInSeamlessPbWeatherDaPathOneof::TransitionWeatherDaPath(
                                p.as_bytes().to_vec(),
                            )
                        }),
                        EffectDaPath: json_str(obj.get("SceneEffectDaPath")).map(|p| {
                            TransitionInSeamlessPbEffectDaPathOneof::SceneEffectDaPath(
                                p.as_bytes().to_vec(),
                            )
                        }),
                        Config: config,
                        DOLLARiy: json_bool(obj.get("IsNormalStreamingLoad"))
                            .map(TransitionInSeamlessPbDOLLARiyOneof::NormalStreamingLoad),
                        EffectPath: json_str(obj.get("EffectDaPath"))
                            .unwrap_or("")
                            .as_bytes()
                            .to_vec(),
                        LeastTime: json_float(obj.get("LeastTime")).unwrap_or(0.0),
                        EffectExpandTime: json_float(obj.get("EffectExpandTime")).unwrap_or(0.0),
                        EffectCollapseTime: json_float(obj.get("EffectCollapseTime"))
                            .unwrap_or(0.0),
                        HasFloorParams: floor_params.is_some(),
                        FloorParams: floor_params,
                        IsTeleportInPlace: json_bool(obj.get("IsTeleportInPlace"))
                            .unwrap_or(false),
                        KeepStates: keep_states,
                    },
                )),
            })
        }
        "CharacterDisplay" => Some(TransitionOptionPb {
            TransitionType: Some(TransitionType::WithCharacterDisplay),
            Option: Some(TransitionOptionPbOptionOneof::TransitionWithCharacterDisplay(
                TransitionWithCharacterDisplayPb {
                    StyllId: json_int(obj.get("StyleId")).unwrap_or(0),
                },
            )),
        }),
        "CustomLoading" => Some(TransitionOptionPb {
            TransitionType: Some(TransitionType::WithCustomLoading),
            Option: Some(TransitionOptionPbOptionOneof::TransitionWithCustomLoading(
                TransitionWithCustomLoadingPb {
                    ConfigId: json_int(obj.get("ConfigId")).unwrap_or(0),
                },
            )),
        }),
        "CustomScreen" => {
            let screen_pb = obj.get("ScreenType").and_then(Value::as_object).and_then(|st| {
                let oneof = match json_str(st.get("Type"))? {
                    "Spine" => ICustomScreenTypeBasePbScreenPbOneof::ICustomScreenSpinePb(
                        ICustomScreenSpinePb {
                            SpineId: json_int(st.get("SpineId")).unwrap_or(0),
                        },
                    ),
                    "BackgroundImage" => {
                        ICustomScreenTypeBasePbScreenPbOneof::ICustomScreenBackgroundImagePb(
                            ICustomScreenBackgroundImagePb {
                                BgPath: json_str(st.get("BackgroundImagePath"))
                                    .unwrap_or("")
                                    .as_bytes()
                                    .to_vec(),
                            },
                        )
                    }
                    "Loading" => {
                        let ltype = st
                            .get("LoadingType")
                            .and_then(Value::as_object)
                            .and_then(|lt| json_str(lt.get("Type")))
                            .and_then(|t| {
                                (t == "Cyberpunk").then_some(
                                    ICustomScreenLoadingPbLoadingTypeOneof::ICustomScreenLoadingCyberpunkPb(
                                        ICustomScreenLoadingCyberpunkPb {},
                                    ),
                                )
                            });
                        ICustomScreenTypeBasePbScreenPbOneof::ICustomScreenLoadingPb(
                            ICustomScreenLoadingPb { LoadingType: ltype },
                        )
                    }
                    _ => return None,
                };
                Some(ICustomScreenTypeBasePb {
                    ScreenPb: Some(oneof),
                })
            });
            let custom_show_ui = obj.get("CustomShowUi").and_then(Value::as_object).map(|ui| {
                let ts_pb = ui.get("TextSetting").and_then(Value::as_object).map(|ts| {
                    ICustomShowUiPbCustomScreenTextSettingPbOneof::ICustomScreenTextSettingPb(
                        ICustomScreenTextSettingPb {
                            ShowTextInfo: json_bool(ts.get("IsShowTextInfo"))
                                .map(ICustomScreenTextSettingPbShowTextInfoOneof::IsShowTextInfo),
                            TextContent: json_str(ts.get("TidTextContent")).map(|s| {
                                ICustomScreenTextSettingPbTextContentOneof::TidTextContent(
                                    s.as_bytes().to_vec(),
                                )
                            }),
                            EdTextContent: json_str(ts.get("EdTidTextContent")).map(|s| {
                                ICustomScreenTextSettingPbEdTextContentOneof::EdTidTextContent(
                                    s.as_bytes().to_vec(),
                                )
                            }),
                        },
                    )
                });
                ICustomShowUiPb {
                    CustomScreenTextSettingPb: ts_pb,
                    HideCircle: json_bool(ui.get("IsHideCircle"))
                        .map(ICustomShowUiPbHideCircleOneof::IsHideCircle),
                }
            });
            Some(TransitionOptionPb {
                TransitionType: Some(TransitionType::WithSpine),
                Option: Some(TransitionOptionPbOptionOneof::TransitionWithSpineLoadingPb(
                    TransitionWithSpineLoadingPb {
                        BackgroundFadeInEffectPb: parse_fade_in_effect_pb(obj.get("FadeInEffect"))
                            .map(TransitionWithSpineLoadingPbBackgroundFadeInEffectPbOneof::FadeBackgroundFadeInEffectPb),
                        BackgroundFadeOutEffectPb: parse_fade_out_effect_pb(obj.get("FadeOutEffect"))
                            .map(TransitionWithSpineLoadingPbBackgroundFadeOutEffectPbOneof::FadeBackgroundFadeOutEffectPb),
                        Time: json_float(obj.get("KeepTime"))
                            .map(TransitionWithSpineLoadingPbTimeOneof::KeepTime),
                        CustomShowUiPb: custom_show_ui
                            .map(TransitionWithSpineLoadingPbCustomShowUiPbOneof::ICustomShowUiPb),
                        AkEvent: json_str(obj.get("StartAkEvent")).map(|s| {
                            TransitionWithSpineLoadingPbAkEventOneof::StartAkEvent(
                                s.as_bytes().to_vec(),
                            )
                        }),
                        ICustomScreenTypeBasePb: screen_pb,
                    },
                )),
            })
        }
        "SpecialCustomLoading" => {
            let ltype = obj
                .get("LoadingType")
                .and_then(Value::as_object)
                .and_then(|lt| {
                    (json_str(lt.get("Type")) == Some("HonamiStory")).then(|| {
                        TransitionWithSpecialCustomLoadingPbLoadingTypeOneof::HonamiStoryCustomLoadingPb(
                            HonamiStoryCustomLoadingPb {
                                LoadingId: json_int(lt.get("LoadingId")).unwrap_or(0),
                            },
                        )
                    })
                });
            Some(TransitionOptionPb {
                TransitionType: Some(TransitionType::WithSpecialCustomLoading),
                Option: Some(
                    TransitionOptionPbOptionOneof::TransitionWithSpecialCustomLoadingPb(
                        TransitionWithSpecialCustomLoadingPb { LoadingType: ltype },
                    ),
                ),
            })
        }
        "PlayFlow" => {
            let flow = obj.get("Flow").and_then(Value::as_object)?;
            Some(TransitionOptionPb {
                TransitionType: Some(TransitionType::PlayFlow),
                Option: Some(TransitionOptionPbOptionOneof::PlayFlowPb(
                    TransitionPlayFlowPb {
                        ActionParamPb: Some(TransitionPlayFlowActionParamPb {
                            FlowListName: json_str(flow.get("FlowListName"))
                                .unwrap_or("")
                                .as_bytes()
                                .to_vec(),
                            FlowId: json_int(flow.get("FlowId")).unwrap_or(0),
                            StateId: json_int(flow.get("StateId")).unwrap_or(0),
                            FlowGuid: json_str(flow.get("FlowGuid"))
                                .unwrap_or("")
                                .as_bytes()
                                .to_vec(),
                        }),
                        FadeBackgroundFadeInEffectPb: parse_fade_in_effect_pb(
                            obj.get("FadeInEffect"),
                        ),
                        FadeBackgroundFadeOutEffectPb: parse_fade_out_effect_pb(
                            obj.get("FadeOutEffect"),
                        ),
                    },
                )),
            })
        }
        _ => None,
    }
}

#[derive(Debug, Clone, Default)]
pub struct DungeonTeleportOpts {
    pub transition_option: Option<TransitionOptionPb>,
    pub use_location_gravity: bool,
    pub continue_save: Option<bool>,
    pub is_ban_map_sound: bool,
    pub is_need_secondary_confirmation: bool,
    pub is_regroup: bool,
}

pub fn resolve_teleport_dungeon_action<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    did: i32,
    opt_loc_eid: Option<i64>,
) -> io::Result<()> {
    resolve_teleport_dungeon_action_with_transition(ctx, did, opt_loc_eid, None)
}

pub fn resolve_teleport_dungeon_action_with_transition<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    did: i32,
    opt_loc_eid: Option<i64>,
    transition_option: Option<TransitionOptionPb>,
) -> io::Result<()> {
    resolve_teleport_dungeon_action_with_opts(
        ctx,
        did,
        opt_loc_eid,
        DungeonTeleportOpts {
            transition_option,
            ..Default::default()
        },
    )
}

pub fn resolve_teleport_dungeon_action_with_opts<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    did: i32,
    opt_loc_eid: Option<i64>,
    opts: DungeonTeleportOpts,
) -> io::Result<()> {
    if did <= 0 {
        return Ok(());
    }
    let mut opt_pos = None;
    let mut opt_rot = None;
    let mut opt_grav = None;
    if let Some(loc_eid) = opt_loc_eid
        && loc_eid > 0
        && let Some(cfg) = ctx.assets.find_level_entity(did, loc_eid)
        && let Some((pos, rot, gres)) = lifted_entity_marker_pose(ctx.assets, did, &cfg)
    {
        opt_pos = Some(pos);
        opt_rot = Some(rot);
        if opts.use_location_gravity && gres.configured {
            opt_grav = Some(gres.dir);
        }
    }
    if let Some(scene) = ctx.scene.as_deref_mut() {
        scene.pending_transition_gravity = opt_grav;
        scene.ban_map_sound_on_join = opts.is_ban_map_sound;
        if let Some(grav) = opt_grav
            && scene.instance_id == did
        {
            scene.login_rollback_gravity = Some(grav);
            let role_nid = scene.current_role_entity_id();
            if let Some(storage) = scene.entity_mut(role_nid) {
                storage.world_item.gravity =
                    Some(crate::component::entity::small::GravityComponent { location: grav });
            }
        }
    }
    let transition_opt = opts.transition_option.clone();
    let is_multi_coop_room = ctx
        .scene
        .as_deref()
        .is_some_and(|s| s.instance.players.len() > 1);
    if opts.is_need_secondary_confirmation && is_multi_coop_room {
        let inc_id = ctx
            .scene
            .as_deref_mut()
            .map_or(1, |s| s.alloc_action_inc_id());
        if let Some(scene) = ctx.scene.as_deref_mut() {
            scene.set_pending_confirm_dungeon_teleport(
                crate::scene::PendingConfirmDungeonTeleport {
                    inc_id,
                    dungeon_id: did,
                    opt_pos,
                    opt_rot,
                    transition_option: transition_opt.clone(),
                    gravity_dir: opt_grav,
                    continue_save: opts.continue_save.unwrap_or(true),
                },
            );
        }
        ctx.sink.push(
            sonoro_proto::pb::TeleportDungeonActionNotify::MSG_ID,
            &sonoro_proto::pb::TeleportDungeonActionNotify {
                HostPlayerId: ctx.basic_comp.player_id,
                IsNeedSecondaryConfirmation: true,
                IsRegroup: opts.is_regroup,
                IncId: inc_id,
                DungeonId: did,
                TransitionOption: transition_opt,
                ContinueLastInst: opts.continue_save.unwrap_or(false),
            },
        );
        return Ok(());
    }
    finish_dungeon_teleport(ctx, did, opt_pos, opt_rot, transition_opt, opts.continue_save)
}

pub fn apply_confirmed_dungeon_teleport<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    pending: crate::scene::PendingConfirmDungeonTeleport,
) -> io::Result<()> {
    if let Some(scene) = ctx.scene.as_deref_mut() {
        scene.pending_transition_gravity = pending.gravity_dir;
        if let Some(grav) = pending.gravity_dir
            && scene.instance_id == pending.dungeon_id
        {
            scene.login_rollback_gravity = Some(grav);
            let role_nid = scene.current_role_entity_id();
            if let Some(storage) = scene.entity_mut(role_nid) {
                storage.world_item.gravity =
                    Some(crate::component::entity::small::GravityComponent { location: grav });
            }
        }
    }
    finish_dungeon_teleport(
        ctx,
        pending.dungeon_id,
        pending.opt_pos,
        pending.opt_rot,
        pending.transition_option,
        Some(pending.continue_save),
    )
}

fn finish_dungeon_teleport<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    did: i32,
    opt_pos: Option<[f32; 3]>,
    opt_rot: Option<[f32; 3]>,
    transition_option: Option<TransitionOptionPb>,
    continue_save: Option<bool>,
) -> io::Result<()> {
    if continue_save == Some(false) && did != 8 {
        let _ = ctx
            .fs
            .delete_tree(&format!("player/{}/scene/{did}", ctx.basic_comp.player_id));
    }
    transition_to_scene_with_transition(ctx, did, opt_pos, opt_rot, transition_option)
}

fn push_teleport_notify<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    notify: &TeleportNotify,
) {
    if let Some(scene) = ctx.scene.as_deref_mut() {
        scene.player_reported_range_state.clear();
        if scene.is_scene_loading_or_transitioning() {
            scene.deferred_teleport_notify = Some(notify.clone());
            return;
        }
        scene.arm_teleport_fall_immunity(crate::scene::now_millis(), 6_000);
        scene.mark_client_teleport_in_flight(crate::scene::now_millis());
    }
    ctx.sink.push(TeleportNotify::MSG_ID, notify);
}

pub fn transition_to_scene<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    target_dungeon_id: i32,
    opt_pos: Option<[f32; 3]>,
    opt_rot: Option<[f32; 3]>,
) -> io::Result<()> {
    transition_to_scene_with_transition(ctx, target_dungeon_id, opt_pos, opt_rot, None)
}

pub fn transition_to_scene_with_transition<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    target_dungeon_id: i32,
    opt_pos: Option<[f32; 3]>,
    opt_rot: Option<[f32; 3]>,
    transition_option: Option<TransitionOptionPb>,
) -> io::Result<()> {
    if target_dungeon_id <= 0 {
        return Ok(());
    }
    let cur_inst_id = ctx.scene.as_deref().map_or(8, |s| s.instance_id);
    let Some(target_inst) = ctx
        .assets
        .tables
        .instance_dungeon
        .get_data_by_id(&target_dungeon_id)
    else {
        return Ok(());
    };

    if target_dungeon_id == cur_inst_id {
        if let Some(pos) = opt_pos {
            let rot = opt_rot.unwrap_or([0.0, 0.0, 0.0]);
            update_player_scene_state(ctx, pos, Some(rot))?;
            push_teleport_notify(
                ctx,
                &TeleportNotify {
                    MapId: ctx.assets.resolve_map_config_id(target_dungeon_id),
                    Pos: Some(Vector {
                        X: pos[0],
                        Y: pos[1],
                        Z: pos[2],
                    }),
                    Rot: Some(Vector {
                        X: rot[0],
                        Y: rot[1],
                        Z: rot[2],
                    }),
                    Reason: Some(TeleportReason::Action),
                    TransitionOption: transition_option,
                    ..Default::default()
                },
            );
        }
        return Ok(());
    }

    if let Some(scene) = ctx.scene.as_deref_mut()
        && scene.pending_transition_instance_id == Some(target_dungeon_id)
    {
        return Ok(());
    }

    cleanup_dungeon_trial_roles_on_exit(ctx, cur_inst_id, &target_inst)?;
    if target_inst.InstType != 1 {
        apply_instance_trial_roles(ctx, target_dungeon_id)?;
    }

    let mut sublevels_dirty = false;
    if cur_inst_id > 0
        && let Some(cur_inst) = ctx.assets.tables.instance_dungeon.get_data_by_id(&cur_inst_id)
        && cur_inst.InstType != 1
    {
        sublevels_dirty |= clear_instance_sublevels(
            &mut ctx.quest_comp.info.world.loaded_sublevels,
            &mut ctx.quest_comp.info.world.hidden_sublevels,
            &cur_inst,
        );
    }
    if target_inst.InstType != 1 && !target_inst.SubLevels.is_empty() {
        sublevels_dirty |= clear_instance_sublevels(
            &mut ctx.quest_comp.info.world.loaded_sublevels,
            &mut ctx.quest_comp.info.world.hidden_sublevels,
            &target_inst,
        );
        for lvl in &target_inst.SubLevels {
            if append_unique_str(&mut ctx.quest_comp.info.world.loaded_sublevels, lvl) {
                sublevels_dirty = true;
            }
        }
    }
    if sublevels_dirty {
        ctx.save_quest_dirty()?;
    }

    if let Some(scene) = ctx.scene.as_deref_mut() {
        if let Some(pc) = ctx.progress_comp.as_deref_mut() {
            crate::helpers::role::dismount_active_vehicle_with_dirty(
                ctx.sink,
                Some(scene),
                pc,
                ctx.assets,
                ctx.fs,
                ctx.basic_comp.player_id,
                ctx.dirty_saves.as_deref_mut(),
            );
        }
        scene.pending_transition_instance_id = Some(target_dungeon_id);
        if cur_inst_id == 8 && !scene.instance.players.is_empty() {
            scene.instance.prev_world_instance_id = 8;
            scene.instance.prev_world_location = scene.instance.players[0].location;
            scene.instance.prev_world_rotation = scene.instance.players[0].rotation;
        }
        scene.instance.active_dungeon_id = if target_dungeon_id == 8 {
            0
        } else {
            target_dungeon_id
        };
        let _ = ctx.save_scene_persistent_dirty();
    }

    if let Some(sc) = ctx.scene_comp.as_deref_mut() {
        sc.last_scene_info.instance_id = target_dungeon_id;
    }
    if let Some(ds) = ctx.dirty_saves.as_deref_mut() {
        ds.mark_last_scene_dirty();
    } else {
        let last_path = format!("player/{}/last_scene", ctx.basic_comp.player_id);
        comp_util::save_struct(
            ctx.fs,
            &LastSceneInfo {
                instance_id: target_dungeon_id,
            },
            &last_path,
        )?;
    }

    crate::helpers::level_play::leave_off_map_level_plays(
        ctx.assets,
        ctx.fs,
        ctx.sink,
        ctx.scene.as_deref_mut(),
        ctx.quest_comp,
        ctx.dirty_saves.as_deref_mut(),
        target_dungeon_id,
    )?;

    let is_seamless = transition_option
        .as_ref()
        .and_then(|t| t.TransitionType)
        == Some(TransitionType::Seamless);
    if !is_seamless {
        if cur_inst_id != 8 {
            if let Some(scene) = ctx.scene.as_deref_mut() {
                scene.operation_restriction_active = false;
                scene.operation_restriction_owner_quest = 0;
            }
            clear_persisted_operation_restriction(ctx);
            ctx.sink.push(
                OperationRestrictionNotify::MSG_ID,
                &OperationRestrictionNotify {
                    IsNull: true,
                    Params: Vec::new(),
                },
            );
        } else {
            clear_operation_restriction_if_active(ctx);
        }
    }

    ctx.sink.push(
        LeaveSceneNotify::MSG_ID,
        &LeaveSceneNotify {
            PlayerId: ctx.basic_comp.player_id,
            TransitionOption: transition_option.clone(),
            ..Default::default()
        },
    );

    let spawn_pos: Option<[f32; 3]> = opt_pos.or_else(|| {
        if target_dungeon_id != 8
            && (target_inst.BornPosition[0] != 0
                || target_inst.BornPosition[1] != 0
                || target_inst.BornPosition[2] != 0)
        {
            Some([
                target_inst.BornPosition[0] as f32,
                target_inst.BornPosition[1] as f32,
                target_inst.BornPosition[2] as f32,
            ])
        } else {
            None
        }
    });

    let spawn_rot: Option<[f32; 3]> = opt_rot.or_else(|| {
        if target_dungeon_id != 8
            && (target_inst.BornRotation[0] != 0
                || target_inst.BornRotation[1] != 0
                || target_inst.BornRotation[2] != 0)
        {
            Some([
                target_inst.BornRotation[0] as f32,
                target_inst.BornRotation[1] as f32,
                target_inst.BornRotation[2] as f32,
            ])
        } else {
            None
        }
    });

    ctx.events.enqueue(Event::InitialSceneJoin {
        player_id: ctx.basic_comp.player_id,
        map_config_id: ctx.assets.resolve_map_config_id(target_dungeon_id),
        instance_id: target_dungeon_id,
        location: spawn_pos,
        rotation: spawn_rot,
        pending_flow: None,
        transition_option,
    });
    Ok(())
}

pub fn leave_current_dungeon<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    pos_entity_id: i32,
) -> io::Result<()> {
    let cur_id = ctx.scene.as_deref().map_or(8, |s| s.instance_id);
    if cur_id == 8 {
        return Ok(());
    }

    let mut target_map_id = 8;
    let mut opt_pos = None;
    if let Some(cur_inst) = ctx.assets.tables.instance_dungeon.get_data_by_id(&cur_id)
        && cur_inst.RecoverWorldLocation.len() >= 4
        && cur_inst.RecoverWorldLocation[0] > 0
    {
        target_map_id = cur_inst.RecoverWorldLocation[0];
        let [rx, ry, rz] = [
            cur_inst.RecoverWorldLocation[1],
            cur_inst.RecoverWorldLocation[2],
            cur_inst.RecoverWorldLocation[3],
        ];
        if rx != 0 || ry != 0 || rz != 0 {
            opt_pos = Some([rx as f32, ry as f32, rz as f32]);
        }
    }

    if pos_entity_id > 0
        && let Some(cfg) = ctx
            .assets
            .find_level_entity(target_map_id, i64::from(pos_entity_id))
    {
        opt_pos = asset_indexes::entity_world_pos(&cfg);
    }

    remove_trial_roles(ctx, &[])?;
    transition_to_scene(ctx, target_map_id, opt_pos, None)
}

fn is_non_level_role_id(assets: &Assets, cfg_id: i32) -> bool {
    if cfg_id <= 0 {
        return false;
    }
    let is_role_cfg = assets.tables.role_info.get_data_by_id(&cfg_id).is_some()
        || assets
            .tables
            .trial_role_info
            .get_data_by_id(&cfg_id)
            .is_some();
    is_role_cfg
        && assets
            .indexes
            .level_entity_indices_by_id(i64::from(cfg_id))
            .is_empty()
}

fn is_quest_hide_exempt_entity(
    assets: &Assets,
    scene_opt: Option<&Scene>,
    cfg_id: i32,
) -> bool {
    if is_non_level_role_id(assets, cfg_id) {
        return true;
    }
    scene_opt.is_some_and(|scene| {
        scene
            .entities
            .iter()
            .any(|s| s.config.config_id == cfg_id && Scene::is_hide_exempt_entity(s))
    })
}

pub fn push_quest_entity_visibility_updates<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    entity_ids: &[i32],
    visible: bool,
) {
    let Some(scene) = ctx.scene.as_deref_mut() else {
        return;
    };
    if entity_ids.is_empty() {
        return;
    }
    let mut combat_pack = Vec::new();
    let mut flow_ids = Vec::with_capacity(entity_ids.len());
    for &target_cfg in entity_ids {
        if !visible
            && (is_non_level_role_id(ctx.assets, target_cfg)
                || scene
                    .entities
                    .iter()
                    .any(|s| s.config.config_id == target_cfg && Scene::is_hide_exempt_entity(s)))
        {
            continue;
        }
        let matched_nids: Vec<i64> = scene
            .entities
            .iter()
            .filter(|s| {
                s.config.config_id == target_cfg && (visible || !Scene::is_hide_exempt_entity(s))
            })
            .map(|s| s.net_id)
            .collect();
        for &nid in &matched_nids {
            let _ = scene.set_entity_visibility(nid, visible, &mut combat_pack);
        }
        flow_ids.push(target_cfg);
    }

    if !combat_pack.is_empty() {
        ctx.sink.push(
            sonoro_proto::pb::CombatReceivePackNotify::MSG_ID,
            &sonoro_proto::pb::CombatReceivePackNotify { Data: combat_pack },
        );
    }
    if !flow_ids.is_empty() {
        ctx.sink.push(
            FlowShowEntityNotify::MSG_ID,
            &FlowShowEntityNotify {
                EntityIds: flow_ids,
                IsHide: !visible,
            },
        );
    }
}

pub fn is_multi_map_entity(assets: &Assets, cfg_id: i64) -> bool {
    assets.indexes.level_entity_indices_by_id(cfg_id).len() > 1
}

fn action_list_changes_entity_state(val: &Value) -> bool {
    let Some(items) = val.as_array() else {
        return false;
    };
    items.iter().any(|act| {
        matches!(
            act.get("Name").and_then(Value::as_str),
            Some("ChangeSelfEntityState" | "ChangeEntityState")
        )
    })
}

pub fn is_reversible_proximity_trigger_entity(assets: &Assets, map_id: i32, cfg_id: i64) -> bool {
    if cfg_id <= 0 {
        return false;
    }
    if assets.is_exit_reset_to_default_target(map_id, cfg_id) {
        return true;
    }
    let Some(lcfg) = assets.find_level_entity(map_id, cfg_id) else {
        return false;
    };
    let mut comps = lcfg.ComponentsData.clone();
    if let Some(tpl) = assets.find_template_config(&lcfg.BlueprintType) {
        tpl.ComponentsData.merge_into(&mut comps);
    }
    let Some(trig) = comps.TriggerComponent.as_ref() else {
        return false;
    };
    let Some(exit_actions) = trig.ExitConfig.get("Actions") else {
        return false;
    };
    action_list_changes_entity_state(exit_actions)
}

pub fn send_quest_entity_visibility<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    entity_ids: &[i32],
    visible: bool,
) -> io::Result<()> {
    if ctx.scene.is_none() || entity_ids.is_empty() {
        return Ok(());
    }
    let map_id = ctx.scene.as_deref().map_or(0, |s| s.instance_id);

    if visible {
        if let Some(scene) = ctx.scene.as_deref_mut() {
            scene
                .flow_deferred_awake_ids
                .retain(|id| !entity_ids.contains(id));
        }
        for &eid in entity_ids {
            if eid <= 0 {
                continue;
            }
            // Update visibility flags before spawning so previously hidden entities aren't skipped.
            let multi_map = is_multi_map_entity(ctx.assets, i64::from(eid));
            ctx.quest_comp
                .info
                .set_entity_shown_in_map(map_id, eid, multi_map);
            ensure_quest_entity_spawned(ctx, eid);
        }
    } else {
        for &eid in entity_ids {
            if eid <= 0 || is_quest_hide_exempt_entity(ctx.assets, ctx.scene.as_deref(), eid) {
                continue;
            }
            let multi_map = is_multi_map_entity(ctx.assets, i64::from(eid));
            ctx.quest_comp
                .info
                .set_entity_hidden_in_map(map_id, eid, multi_map);
        }
    }

    push_quest_entity_visibility_updates(ctx, entity_ids, visible);
    Ok(())
}

/// Restores entities hidden by a transient hide group or range without permanently pinning
/// default-visible open-world entities in `shown_entities` or force-spawning distant ones.
fn restore_hidden_group_entities<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    entity_ids: &[i32],
) -> io::Result<()> {
    if ctx.scene.is_none() || entity_ids.is_empty() {
        return Ok(());
    }
    let map_id = ctx.scene.as_deref().map_or(0, |s| s.instance_id);
    let player_loc = ctx
        .scene
        .as_deref()
        .and_then(|s| s.instance.players.first().map(|p| p.location));
    if let Some(scene) = ctx.scene.as_deref_mut() {
        scene
            .flow_deferred_awake_ids
            .retain(|id| !entity_ids.contains(id));
    }

    for &eid in entity_ids {
        if eid <= 0 {
            continue;
        }
        let multi_map = is_multi_map_entity(ctx.assets, i64::from(eid));
        let lcfg_opt = ctx.assets.find_level_entity(map_id, i64::from(eid));
        if lcfg_opt.as_ref().is_some_and(|c| c.InSleep || c.IsHidden) {
            ctx.quest_comp
                .info
                .set_entity_shown_in_map(map_id, eid, multi_map);
        } else {
            ctx.quest_comp
                .info
                .unhide_entity_in_map(map_id, eid, multi_map);
        }

        let already_in_scene = ctx
            .scene
            .as_deref()
            .is_some_and(|s| s.entities.iter().any(|e| e.config.config_id == eid));
        let within_spawn_range = match (
            map_id == 8,
            player_loc,
            lcfg_opt.as_deref().and_then(asset_indexes::entity_world_pos),
        ) {
            (true, Some(loc), Some(pos)) => {
                let dx = pos[0] - loc[0];
                let dy = pos[1] - loc[1];
                let dz = pos[2] - loc[2];
                dx * dx + dy * dy + dz * dz <= 25_000.0 * 25_000.0
            }
            _ => true,
        };
        if already_in_scene || within_spawn_range {
            ensure_quest_entity_spawned(ctx, eid);
        }
    }

    push_quest_entity_visibility_updates(ctx, entity_ids, true);
    Ok(())
}

/// Clears quest-hidden visibility tags without pinning `InSleep` / distant entities in
/// `shown_entities` or force-spawning unspawned entities (e.g. periodic `FixProcessor` actions).
fn clear_entity_visible_tags<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    ids_opt: Option<&Value>,
) -> io::Result<()> {
    let entity_ids = parse_int_list(ids_opt);
    if ctx.scene.is_none() || entity_ids.is_empty() {
        return Ok(());
    }
    let map_id = ctx.scene.as_deref().map_or(0, |s| s.instance_id);
    if let Some(scene) = ctx.scene.as_deref_mut() {
        scene
            .flow_deferred_awake_ids
            .retain(|id| !entity_ids.contains(id));
    }
    let mut visible_update_ids = Vec::new();
    for &eid in &entity_ids {
        if eid <= 0 {
            continue;
        }
        let multi_map = is_multi_map_entity(ctx.assets, i64::from(eid));
        ctx.quest_comp
            .info
            .unhide_entity_in_map(map_id, eid, multi_map);
        let needs_show = ctx.scene.as_deref().is_some_and(|s| {
            s.entities
                .iter()
                .any(|e| e.config.config_id == eid && (!e.visible || !e.actor_visible))
        });
        if needs_show {
            visible_update_ids.push(eid);
        }
    }
    if !visible_update_ids.is_empty() {
        push_quest_entity_visibility_updates(ctx, &visible_update_ids, true);
    }
    Ok(())
}

pub fn should_persist_entity_state(
    assets: &Assets,
    map_id: i32,
    cfg_id: i64,
    state_str: &str,
) -> bool {
    if assets.is_exit_reset_to_default_target(map_id, cfg_id) {
        return false;
    }
    if state_str == "关卡.Common.状态.激活"
        && is_reversible_proximity_trigger_entity(assets, map_id, cfg_id)
    {
        return false;
    }
    true
}

pub fn apply_entity_state_change<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &ActionCallbacks<'_, S>,
    entity_cfg_id: i32,
    state_str: &str,
) -> io::Result<()> {
    let map_id = ctx.scene.as_deref().map_or(0, |s| s.instance_id);
    let persist = should_persist_entity_state(ctx.assets, map_id, i64::from(entity_cfg_id), state_str);
    apply_entity_state_change_with_persist(ctx, callbacks, entity_cfg_id, state_str, persist)
}

pub fn apply_entity_state_change_transient<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &ActionCallbacks<'_, S>,
    entity_cfg_id: i32,
    state_str: &str,
) -> io::Result<()> {
    apply_entity_state_change_with_persist(ctx, callbacks, entity_cfg_id, state_str, false)
}

fn is_scene_ref_or_air_wall(assets: &Assets, cfg: &sonoro_gamesv_data::tables::level_entity_config::LevelEntityConfig) -> bool {
    use sonoro_gamesv_data::tables::entity_components::extra::ExtraKind;
    cfg.ComponentsData.has_extra(ExtraKind::SceneActorRefComponent)
        || cfg.ComponentsData.has_extra(ExtraKind::AirWallSpawnerComponent)
        || assets.find_template_config(&cfg.BlueprintType).is_some_and(|t| {
            t.ComponentsData.has_extra(ExtraKind::SceneActorRefComponent)
                || t.ComponentsData.has_extra(ExtraKind::AirWallSpawnerComponent)
        })
}

fn scene_actor_groups_open_air_wall(groups: &Value, state_name: &str) -> bool {
    let Some(items) = groups.as_array() else {
        return false;
    };
    items.iter().any(|g| {
        json_str(g.get("EntityState")) == Some(state_name)
            && g.get("Actions")
                .and_then(Value::as_array)
                .is_some_and(|acts| {
                    acts.iter().any(|a| {
                        json_str(a.get("Name")) == Some("ToggleAirWall") && {
                            let toggle_ty = a
                                .get("Params")
                                .and_then(|p| {
                                    p.get("Option")
                                        .and_then(|o| json_str(o.get("Type")))
                                        .or_else(|| json_str(p.get("Type")))
                                })
                                .unwrap_or("Open");
                            toggle_ty != "Close"
                        }
                    })
                })
    })
}

/// Returns `true` when transitioning `entity_id` to `state_name` executes a `ToggleAirWall`
/// action with type `"Open"` (not `"Close"`).
pub fn entity_state_opens_air_wall(
    assets: &Assets,
    map_id: i32,
    entity_id: i64,
    state_name: &str,
) -> bool {
    use sonoro_gamesv_data::tables::entity_components::extra::{ExtraEntry, ExtraKind};
    if entity_id <= 0 || state_name.is_empty() {
        return false;
    }
    let Some(cfg) = assets.find_level_entity(map_id, entity_id) else {
        return false;
    };
    let (ent, tpl) = cfg
        .ComponentsData
        .find_extra_entry_pair(ExtraKind::SceneActorRefComponent);
    for entry in [ent, tpl].into_iter().flatten() {
        if let ExtraEntry::SceneActorRefComponent(comp) = entry
            && let Some(groups) = comp.ActorRefGroups.as_ref()
        {
            return scene_actor_groups_open_air_wall(groups, state_name);
        }
    }
    if let Some(tpl_cfg) = assets.find_template_config(&cfg.BlueprintType)
        && let Some(ExtraEntry::SceneActorRefComponent(comp)) = tpl_cfg
            .ComponentsData
            .find_extra_entry(ExtraKind::SceneActorRefComponent)
        && let Some(groups) = comp.ActorRefGroups.as_ref()
    {
        return scene_actor_groups_open_air_wall(groups, state_name);
    }
    false
}

fn apply_toggle_air_wall<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &ActionCallbacks<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let Some(target_eid) = json_int(params.get("EntityId")).or_else(|| {
        (callbacks.self_entity_config_id > 0).then_some(callbacks.self_entity_config_id)
    }) else {
        return Ok(());
    };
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
    apply_entity_state_change_with_persist(ctx, callbacks, target_eid, state_str, true)
}

fn apply_entity_state_change_with_persist<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &ActionCallbacks<'_, S>,
    entity_cfg_id: i32,
    state_str: &str,
    persist_world_state: bool,
) -> io::Result<()> {
    if entity_cfg_id <= 0 || state_str.is_empty() {
        return Ok(());
    }
    let map_id = ctx.scene.as_deref().map_or(0, |s| s.instance_id);
    let multi_map = is_multi_map_entity(ctx.assets, i64::from(entity_cfg_id));
    if persist_world_state {
        let cfg64 = i64::from(entity_cfg_id);
        ctx.quest_comp
            .info
            .set_entity_state_in_map(map_id, cfg64, state_str, multi_map);
    }

    let is_sleep = state_str.contains("休眠") || state_str.contains("未激活");
    let is_visible = !is_sleep && !state_str.contains("隐藏");
    if is_visible
        && !is_sleep
        && let Some(cfg) = ctx
            .assets
            .find_level_entity(map_id, i64::from(entity_cfg_id))
        && is_scene_ref_or_air_wall(ctx.assets, &cfg)
    {
        ctx.quest_comp
            .info
            .set_entity_shown_in_map(map_id, entity_cfg_id, multi_map);
    }
    if !is_sleep {
        ensure_quest_entity_spawned(ctx, entity_cfg_id);
    }

    if ctx.scene.is_some() {
        let mut combat_pack = Vec::new();
        let mut state_updates = Vec::new();
        let external_rev_default_reset = callbacks.self_entity_config_id != entity_cfg_id
            && state_str == "关卡.Common.状态.常态"
            && is_reversible_proximity_trigger_entity(
                ctx.assets,
                map_id,
                i64::from(entity_cfg_id),
            );
        let net_ids: Vec<i64> = {
            let scene = ctx.scene.as_deref_mut().expect("checked");
            scene
                .entities
                .iter()
                .filter(|s| s.config.config_id == entity_cfg_id)
                .map(|s| s.net_id)
                .collect()
        };
        for &nid in &net_ids {
            let scene = ctx.scene.as_deref_mut().expect("checked");
            if let Some(storage) = scene.entity_mut(nid) {
                storage.config.state = if state_str.contains("常态") {
                    EntityState::Default
                } else if is_sleep {
                    EntityState::Sleep
                } else {
                    EntityState::Other
                };
            }
            if let Some(upd) =
                scene.update_entity_state_tag(&ctx.assets.tables.gameplay_tag_remap, nid, state_str)
                && upd.old_tag_id != upd.new_tag_id
            {
                state_updates.push((nid, upd));
            }
            if external_rev_default_reset
                && let Some(st) = scene.player_range_states.get_mut(&nid)
            {
                st.enter_fired = false;
            }
            if scene
                .entity(nid)
                .is_some_and(|s| s.visible != is_visible || s.actor_visible != is_visible)
            {
                let _ = scene.set_entity_visibility(nid, is_visible, &mut combat_pack);
            }
        }
        for (nid, upd) in state_updates {
            emit_entity_state_tags(ctx, nid, upd);
        }
        if !combat_pack.is_empty() {
            ctx.sink.push(
                sonoro_proto::pb::CombatReceivePackNotify::MSG_ID,
                &sonoro_proto::pb::CombatReceivePackNotify { Data: combat_pack },
            );
        }
        sync_wuwago_movable_floor_pos(ctx, map_id, entity_cfg_id, state_str, &net_ids);
    }

    if let Some(cb) = callbacks.on_entity_state_changed {
        let queued = DEFERRED_ENTITY_STATE_CBS.with(|cell| {
            if let Some(buf) = cell.borrow_mut().as_mut() {
                buf.push((entity_cfg_id, state_str.to_string()));
                true
            } else {
                false
            }
        });
        if !queued {
            cb(ctx, entity_cfg_id, state_str)?;
        }
    }
    execute_entity_state_change_behaviors(ctx, callbacks, entity_cfg_id, state_str)?;
    Ok(())
}

/// Resets an `AirPassageComponent` entity back to `"关卡.Common.状态.常态"` without persisting or
/// re-spawning it if already destroyed/evicted, so exit/destroy cleanup removes its flight buffs cleanly.
fn deactivate_air_passage_state<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    entity_cfg_id: i32,
) -> io::Result<()> {
    if entity_cfg_id <= 0 {
        return Ok(());
    }
    const NORMAL_STATE: &str = "关卡.Common.状态.常态";
    if ctx.scene.is_some() {
        let mut state_updates = Vec::new();
        let net_ids: Vec<i64> = {
            let scene = ctx.scene.as_deref().expect("checked");
            scene
                .entities
                .iter()
                .filter(|s| s.config.config_id == entity_cfg_id)
                .map(|s| s.net_id)
                .collect()
        };
        for &nid in &net_ids {
            let scene = ctx.scene.as_deref_mut().expect("checked");
            if let Some(storage) = scene.entity_mut(nid) {
                storage.config.state = EntityState::Default;
            }
            if let Some(upd) =
                scene.update_entity_state_tag(&ctx.assets.tables.gameplay_tag_remap, nid, NORMAL_STATE)
                && upd.old_tag_id != upd.new_tag_id
            {
                state_updates.push((nid, upd));
            }
        }
        for (nid, upd) in state_updates {
            emit_entity_state_tags(ctx, nid, upd);
        }
    }
    execute_entity_state_change_behaviors(
        ctx,
        &ActionCallbacks::default(),
        entity_cfg_id,
        NORMAL_STATE,
    )
}

/// Handles player enter/leave transitions for `AirPassageComponent` tunnels so their transient
/// state (`激活` / `常态`) grants and removes flight stamina-lock & wind-tunnel buffs (`640012028`, `640012021`).
pub fn handle_air_passage_range_access<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    cfg_id: i32,
    is_enter: bool,
) -> io::Result<()> {
    if cfg_id <= 0 || ctx.scene.is_none() {
        return Ok(());
    }
    if is_enter {
        {
            let scene = ctx.scene.as_deref_mut().expect("checked");
            if scene.active_air_passage_cfg_ids.contains(&cfg_id) {
                return Ok(());
            }
            scene.active_air_passage_cfg_ids.push(cfg_id);
        }
        apply_entity_state_change_transient(
            ctx,
            &ActionCallbacks::default(),
            cfg_id,
            "关卡.Common.状态.激活",
        )?;
        return Ok(());
    }
    let remaining_cfg = {
        let scene = ctx.scene.as_deref_mut().expect("checked");
        scene.active_air_passage_cfg_ids.retain(|&id| id != cfg_id);
        scene.active_air_passage_cfg_ids.first().copied()
    };
    deactivate_air_passage_state(ctx, cfg_id)?;
    if let Some(other_cfg) = remaining_cfg {
        execute_entity_state_change_behaviors(
            ctx,
            &ActionCallbacks::default(),
            other_cfg,
            "关卡.Common.状态.激活",
        )?;
    }
    Ok(())
}

/// Clears active `AirPassageComponent` tunnels (all on teleport when `only_cfg_ids` is `None`, or
/// those being destroyed) and removes their transient buffs without re-spawning removed entities.
pub fn clear_active_air_passages<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    only_cfg_ids: Option<&[i32]>,
) -> io::Result<()> {
    let Some(scene) = ctx.scene.as_deref_mut() else {
        return Ok(());
    };
    if scene.active_air_passage_cfg_ids.is_empty() {
        return Ok(());
    }
    let mut cleared = Vec::new();
    match only_cfg_ids {
        None => {
            std::mem::swap(&mut cleared, &mut scene.active_air_passage_cfg_ids);
        }
        Some(filter_ids) => {
            let mut kept = Vec::new();
            for id in scene.active_air_passage_cfg_ids.drain(..) {
                if filter_ids.contains(&id) {
                    cleared.push(id);
                } else {
                    kept.push(id);
                }
            }
            scene.active_air_passage_cfg_ids = kept;
        }
    }
    if cleared.is_empty() {
        return Ok(());
    }
    let remaining_cfg = scene.active_air_passage_cfg_ids.first().copied();
    for cfg_id in cleared {
        deactivate_air_passage_state(ctx, cfg_id)?;
    }
    if let Some(other_cfg) = remaining_cfg {
        execute_entity_state_change_behaviors(
            ctx,
            &ActionCallbacks::default(),
            other_cfg,
            "关卡.Common.状态.激活",
        )?;
    }
    Ok(())
}

fn sync_wuwago_movable_floor_pos<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    map_id: i32,
    entity_cfg_id: i32,
    state_str: &str,
    net_ids: &[i64],
) {
    let Some(lcfg) = ctx.assets.find_level_entity(map_id, i64::from(entity_cfg_id)) else {
        return;
    };
    let mut comps = lcfg.ComponentsData.clone();
    if let Some(tpl) = ctx.assets.find_template_config(&lcfg.BlueprintType) {
        tpl.ComponentsData.merge_into(&mut comps);
    }
    let Some(move_data) = comps
        .extra
        .iter()
        .chain(comps.template_extra.iter())
        .find_map(|e| match e {
            sonoro_gamesv_data::tables::entity_components::extra::ExtraEntry::WuWaGoComponent(w) => {
                w.WuWaGoEntity
                    .as_ref()
                    .and_then(|v| v.get("MoveData"))
                    .and_then(Value::as_array)
            }
            _ => None,
        })
    else {
        return;
    };
    let Some(pos) = move_data.iter().find_map(|entry| {
        (json_str(entry.get("EntityState")) == Some(state_str))
            .then(|| parse_vector_pos(entry.get("GridPos")))
            .flatten()
    }) else {
        return;
    };
    for &nid in net_ids {
        let updated = ctx
            .scene
            .as_deref_mut()
            .is_some_and(|sc| sc.set_entity_position(nid, pos, None));
        if updated {
            if let Some(sc) = ctx.scene.as_deref() {
                push_entity_moved(ctx.sink, Some(sc), nid, pos, None);
            }
            let _ = persist_quest_entity_position(ctx, entity_cfg_id, nid, pos);
        }
    }
}

fn execute_entity_state_change_behaviors<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &ActionCallbacks<'_, S>,
    entity_cfg_id: i32,
    state_str: &str,
) -> io::Result<()> {
    use std::cell::RefCell;
    use std::collections::HashSet;
    use sonoro_gamesv_data::tables::entity_components::components::MergeFields;

    thread_local! {
        static ACTIVE_BEHAVIORS: RefCell<HashSet<(i32, String)>> = RefCell::new(HashSet::new());
    }

    let key = (entity_cfg_id, state_str.to_string());
    let inserted = ACTIVE_BEHAVIORS.with(|set| set.borrow_mut().insert(key.clone()));
    if !inserted {
        return Ok(());
    }

    struct ActiveBehaviorGuard((i32, String));
    impl Drop for ActiveBehaviorGuard {
        fn drop(&mut self) {
            ACTIVE_BEHAVIORS.with(|set| {
                set.borrow_mut().remove(&self.0);
            });
        }
    }
    let _guard = ActiveBehaviorGuard(key);

    let map_id = ctx
        .scene
        .as_deref()
        .map_or(8, |s| ctx.assets.resolve_map_config_id(s.instance_id));
    let Some(lcfg) = ctx.assets.find_level_entity(map_id, i64::from(entity_cfg_id)) else {
        return Ok(());
    };
    let mut esc = lcfg.ComponentsData.EntityStateComponent.clone();
    if let Some(tpl) = ctx.assets.find_template_config(&lcfg.BlueprintType)
        && let Some(tpl_esc) = &tpl.ComponentsData.EntityStateComponent
    {
        match &mut esc {
            Some(cur) => cur.merge_fields_from(tpl_esc),
            None => esc = Some(tpl_esc.clone()),
        }
    }
    let Some(esc) = esc.filter(|e| !e.Disabled.unwrap_or(false)) else {
        return Ok(());
    };
    if esc.StateChangeBehaviors.is_empty() {
        return Ok(());
    }

    let entity_ctx = ctx
        .scene
        .as_deref()
        .and_then(|s| s.find_entity_net_id_by_config_id(entity_cfg_id))
        .map(|net_id| EntityCtxPb {
            ConfigId: entity_cfg_id,
            IncId: net_id,
        });
    let mut matched_actions = Vec::new();
    for (idx, beh) in esc.StateChangeBehaviors.iter().enumerate() {
        let Some(obj) = beh.as_object() else {
            continue;
        };
        if json_str(obj.get("State")) != Some(state_str) {
            continue;
        }
        if let Some(cond_val) = obj.get("Condition")
            && !cond_val.is_null()
        {
            let mut eval_ctx = ctx.make_eval_context();
            eval_ctx.self_entity_config_id = entity_cfg_id;
            if !crate::helpers::condition::eval_inline_condition_block(&eval_ctx, cond_val) {
                continue;
            }
        }
        if let Some(acts) = obj
            .get("Action")
            .or_else(|| obj.get("Actions"))
            .and_then(|v| v.as_array())
        {
            if let Some(entity_ctx) = &entity_ctx {
                crate::helpers::quest_engine::triggers::push_entity_level_events(
                    ctx,
                    GameCtxType::EntityStateChangeAction,
                    GameCtxPbCtxInfoOneof::StateChangeAction(StateChangeActionCtxPb {
                        EntityCtx: Some(entity_ctx.clone()),
                        StateIndex: idx as i32,
                    }),
                    acts,
                );
            }
            matched_actions.extend(acts.iter().cloned());
        }
        if let Some(cond_actions) = obj.get("ConditionAction").and_then(|v| v.as_array()) {
            for (cond_idx, ca) in cond_actions.iter().enumerate() {
                let Some(ca_obj) = ca.as_object() else {
                    continue;
                };
                if let Some(cond_val) = ca_obj.get("Condition")
                    && !cond_val.is_null()
                {
                    let mut eval_ctx = ctx.make_eval_context();
                    eval_ctx.self_entity_config_id = entity_cfg_id;
                    if !crate::helpers::condition::eval_inline_condition_block(&eval_ctx, cond_val)
                    {
                        continue;
                    }
                }
                if let Some(acts) = ca_obj
                    .get("Action")
                    .or_else(|| ca_obj.get("Actions"))
                    .and_then(|v| v.as_array())
                {
                    if let Some(entity_ctx) = &entity_ctx {
                        crate::helpers::quest_engine::triggers::push_entity_level_events(
                            ctx,
                            GameCtxType::EntityStateChangeConditionAction,
                            GameCtxPbCtxInfoOneof::EntityStateChangeConditionAction(
                                SceneItemStateChangeConditionAction {
                                    EntityCtx: Some(entity_ctx.clone()),
                                    StateIndex: idx as i32,
                                    ConditionIndex: cond_idx as i32,
                                },
                            ),
                            acts,
                        );
                    }
                    matched_actions.extend(acts.iter().cloned());
                }
            }
        }
        if let Some(delay_obj) = obj.get("DelayChangeState").and_then(|v| v.as_object())
            && let Some(new_state) = json_str(delay_obj.get("NewState"))
            && !new_state.is_empty()
        {
            let secs = json_float(delay_obj.get("Time")).unwrap_or(0.0);
            let delay_ms = if secs.is_finite() && secs > 0.0 {
                (f64::from(secs) * 1000.0).round() as i64
            } else {
                0
            };
            if let Some(scene) = ctx.scene.as_deref_mut() {
                let due_ms = crate::scene::now_millis().saturating_add(delay_ms);
                scene.upsert_pending_state_change(
                    i64::from(entity_cfg_id),
                    state_str.to_string(),
                    new_state.to_string(),
                    due_ms,
                );
            }
        }
    }
    if matched_actions.is_empty() {
        return Ok(());
    }

    let mut behavior_cbs = ActionCallbacks {
        on_entity_state_changed: callbacks.on_entity_state_changed,
        on_alert_changed: callbacks.on_alert_changed,
        self_entity_config_id: entity_cfg_id,
        ..Default::default()
    };
    execute_state_actions_with_wait(ctx, &mut behavior_cbs, entity_cfg_id, 0, entity_cfg_id, &matched_actions)
}

pub fn clear_operation_restriction_on_scene<S: PushSink + ?Sized>(
    scene: &mut Scene,
    sink: &mut S,
) {
    if scene.operation_restriction_active {
        scene.operation_restriction_active = false;
        scene.operation_restriction_owner_quest = 0;
        sink.push(
            OperationRestrictionNotify::MSG_ID,
            &OperationRestrictionNotify {
                IsNull: true,
                Params: Vec::new(),
            },
        );
    }
}

pub fn clear_persisted_operation_restriction<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) {
    let env = &mut ctx.quest_comp.info.env;
    if env.op_restriction_active
        || env.op_restriction_owner_quest != 0
        || !env.op_restriction_params_json.is_empty()
    {
        env.op_restriction_active = false;
        env.op_restriction_owner_quest = 0;
        env.op_restriction_params_json.clear();
        let _ = ctx.save_quest_dirty();
    }
}

pub fn clear_operation_restriction_if_active<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) {
    clear_persisted_operation_restriction(ctx);
    if let Some(scene) = ctx.scene.as_deref_mut() {
        clear_operation_restriction_on_scene(scene, ctx.sink);
    }
}

pub fn sync_world_state_on_join<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<()> {
    let owner_quest = ctx.quest_comp.info.env.op_restriction_owner_quest;
    if ctx.quest_comp.info.env.op_restriction_active
        && owner_quest > 0
        && ctx.quest_comp.info.find_active_quest(owner_quest).is_none()
    {
        clear_persisted_operation_restriction(ctx);
    }
    if ctx.quest_comp.info.env.op_restriction_active {
        let params_bytes = ctx
            .quest_comp
            .info
            .env
            .op_restriction_params_json
            .as_bytes()
            .to_vec();
        if let Some(scene) = ctx.scene.as_deref_mut() {
            scene.operation_restriction_active = true;
            scene.operation_restriction_owner_quest = owner_quest;
        }
        ctx.sink.push(
            OperationRestrictionNotify::MSG_ID,
            &OperationRestrictionNotify {
                IsNull: false,
                Params: params_bytes,
            },
        );
    } else if let Some(scene) = ctx.scene.as_deref()
        && scene.instance_id == 8
        && !scene.operation_restriction_active
    {
        ctx.sink.push(
            OperationRestrictionNotify::MSG_ID,
            &OperationRestrictionNotify {
                IsNull: true,
                Params: Vec::new(),
            },
        );
    }
    restore_persisted_enable_functions(ctx);
    // Only push WeatherNotify when a quest or player action has explicitly set a weather;
    // otherwise leave weather unset so quest weather triggers apply at their proper step.
    if ctx.quest_comp.info.env.weather_id > 0 {
        ctx.sink.push(
            WeatherNotify::MSG_ID,
            &WeatherNotify {
                WeatherId: ctx.quest_comp.info.env.weather_id,
                IsClient: false,
            },
        );
    }
    if is_client_time_locked(ctx) {
        let (hour, min) = if ctx.quest_comp.info.env.time_locked {
            (
                ctx.quest_comp.info.env.time_lock_hour,
                ctx.quest_comp.info.env.time_lock_minute,
            )
        } else {
            ctx.scene.as_deref().map_or(
                (
                    ctx.quest_comp.info.env.time_lock_hour,
                    ctx.quest_comp.info.env.time_lock_minute,
                ),
                |s| (s.instance.map_time.hour, s.instance.map_time.minute),
            )
        };
        ctx.sink.push(
            TimeLockInfoNotify::MSG_ID,
            &TimeLockInfoNotify {
                IsLock: true,
                Hour: i64::from(hour),
                Minute: i64::from(min),
            },
        );
    }
    if let Some((cur_map_id, pos)) = ctx.scene.as_deref().and_then(|s| {
        s.instance
            .players
            .iter()
            .find(|p| p.id == s.player_id)
            .or_else(|| s.instance.players.first())
            .map(|p| (s.instance_id, p.location))
    }) {
        sync_trial_ranges_at_pos(ctx, cur_map_id, pos)?;
    }
    if !ctx.quest_comp.info.env.trial_roles.is_empty() {
        let trial_roles_copy = ctx.quest_comp.info.env.trial_roles.clone();
        let is_temp_team = !ctx.quest_comp.info.env.pre_trial_roles.is_empty();
        let enable_map_and_tp = ctx.quest_comp.info.env.trial_enable_map_and_tp;
        apply_trial_roles_with_options(
            ctx,
            &trial_roles_copy,
            enable_map_and_tp,
            is_temp_team,
            is_temp_team,
            &[],
        )?;
    }
    for &mark_id in &ctx.quest_comp.info.world.unlocked_map_marks {
        ctx.sink.push(
            MapMarkShowIdInfoUpdateNotify::MSG_ID,
            &MapMarkShowIdInfoUpdateNotify {
                ShowFlag: 1,
                IsShow: true,
                MarkId: mark_id,
                NeedFocus: false,
            },
        );
    }
    for &mark_id in &ctx.quest_comp.info.world.hidden_map_marks {
        ctx.sink.push(
            MapMarkShowIdInfoUpdateNotify::MSG_ID,
            &MapMarkShowIdInfoUpdateNotify {
                ShowFlag: 0,
                IsShow: false,
                MarkId: mark_id,
                NeedFocus: false,
            },
        );
    }
    if let Some(pc) = ctx.progress_comp.as_deref() {
        for entry in &pc.info.dynamic.ints {
            if entry.val != 0
                && let Some(id_str) = entry.key.strip_prefix("map_mark:disabled:")
                && let Ok(mark_id) = id_str.parse::<i32>()
                && mark_id > 0
            {
                ctx.sink.push(
                    MapMarkShowIdInfoUpdateNotify::MSG_ID,
                    &MapMarkShowIdInfoUpdateNotify {
                        ShowFlag: 2,
                        IsShow: true,
                        MarkId: mark_id,
                        NeedFocus: false,
                    },
                );
            }
        }
    }

    let mut pruned_stale_hidden_roles = false;
    {
        let world = &mut ctx.quest_comp.info.world;
        let before_hidden = world.hidden_entities.len();
        world
            .hidden_entities
            .retain(|&id| !is_non_level_role_id(ctx.assets, id));
        if world.hidden_entities.len() != before_hidden {
            pruned_stale_hidden_roles = true;
        }
        let before_scoped = world.scoped_hidden_entities.len();
        world
            .scoped_hidden_entities
            .retain(|rec| !is_non_level_role_id(ctx.assets, rec.entity_id));
        if world.scoped_hidden_entities.len() != before_scoped {
            pruned_stale_hidden_roles = true;
        }
        for grp in &mut world.hidden_groups {
            let before_grp = grp.entity_ids.len();
            grp.entity_ids
                .retain(|&id| !is_non_level_role_id(ctx.assets, id));
            if grp.entity_ids.len() != before_grp {
                pruned_stale_hidden_roles = true;
            }
        }
    }
    if pruned_stale_hidden_roles {
        ctx.save_quest_dirty()?;
    }

    if ctx.scene.is_some() {
        let map_id = ctx.scene.as_deref().map_or(0, |s| s.instance_id);
        let mut combat_pack = Vec::new();
        {
            let hidden_entities = ctx
                .quest_comp
                .info
                .collect_hidden_entities_for_map(map_id, |eid| {
                    is_multi_map_entity(ctx.assets, i64::from(eid))
                });
            let hidden_groups = ctx.quest_comp.info.world.hidden_groups.clone();
            let scene = ctx.scene.as_deref_mut().expect("checked");
            for hid_cfg in hidden_entities {
                if is_quest_hide_exempt_entity(ctx.assets, Some(&*scene), hid_cfg) {
                    continue;
                }
                if let Some(nid) = scene.find_entity_net_id_by_config_id(hid_cfg) {
                    let _ = scene.set_entity_visibility(nid, false, &mut combat_pack);
                }
            }
            for grp in &hidden_groups {
                for &eid in &grp.entity_ids {
                    if is_quest_hide_exempt_entity(ctx.assets, Some(&*scene), eid) {
                        continue;
                    }
                    if let Some(nid) = scene.find_entity_net_id_by_config_id(eid) {
                        let _ = scene.set_entity_visibility(nid, false, &mut combat_pack);
                    }
                }
            }
        }

        let entity_states: Vec<(i64, String)> = ctx
            .quest_comp
            .info
            .collect_entity_states_for_map(map_id, |eid| is_multi_map_entity(ctx.assets, eid))
            .into_iter()
            .map(|(eid, st)| (eid, st.to_string()))
            .collect();
        let active_tag_id = gameplay_tags::id_from_name(
            &ctx.assets.tables.gameplay_tag_remap,
            "关卡.Common.状态.激活",
        )
        .unwrap_or(0);
        let mut state_updates = Vec::new();
        {
            let scene = ctx.scene.as_deref_mut().expect("checked");
            for (entity_id, state_name) in &entity_states {
                let Ok(cfg_id) = i32::try_from(*entity_id) else {
                    continue;
                };
                let Some(nid) = scene.find_entity_net_id_by_config_id(cfg_id) else {
                    continue;
                };
                if state_name == "关卡.Common.状态.常态"
                    && active_tag_id != 0
                    && is_reversible_proximity_trigger_entity(ctx.assets, map_id, *entity_id)
                    && scene
                        .entity(nid)
                        .is_some_and(|s| s.state_tag.is_some_and(|st| st.state_tag_id == active_tag_id))
                    && scene
                        .player_range_states
                        .get(&nid)
                        .is_some_and(|st| st.in_range)
                {
                    continue;
                }
                if let Some(upd) = scene.update_entity_state_tag(
                    &ctx.assets.tables.gameplay_tag_remap,
                    nid,
                    state_name,
                ) && upd.old_tag_id != upd.new_tag_id
                {
                    state_updates.push((nid, upd));
                }
            }
        }
        for (nid, upd) in state_updates {
            emit_entity_state_tags(ctx, nid, upd);
        }

        if let Some(pc) = ctx.progress_comp.as_deref() {
            let ints_snapshot = pc.info.dynamic.ints.clone();
            let vehicle_id = i32::try_from(pc.info.get_key_int("vehicle:cur")).unwrap_or(0);
            let vehicle_seat = i32::try_from(pc.info.get_key_int("vehicle:seat")).unwrap_or(0);
            {
                let scene = ctx.scene.as_deref_mut().expect("checked");
                let cur_map_id = scene.instance_id;
                for entry in &ints_snapshot {
                    if let Some(config_id) = crate::helpers::entity_motion::parse_scoped_entity_key_id(
                        ctx.assets,
                        cur_map_id,
                        &entry.key,
                        "gravity:",
                    )
                        && (0..=3).contains(&entry.val)
                        && let Some(nid) = scene.find_entity_net_id_by_config_id(config_id)
                        && let Some(storage) = scene.entity_mut(nid)
                    {
                        let flip_val = entry.val as i32;
                        if storage.world_item.gravity_flip == Some(flip_val) {
                            continue;
                        }
                        storage.world_item.gravity_flip = Some(flip_val);
                        if let Some(lcfg) =
                            ctx.assets.find_level_entity(cur_map_id, i64::from(config_id))
                            && let Some(pos) = storage.position.as_mut()
                        {
                            pos.rotation = crate::helpers::gravity::gravity_flip_world_rot(
                                asset_indexes::entity_world_rot(&lcfg),
                                flip_val,
                            );
                        }
                        ctx.sink.push(
                            GravityFlipUpdateTypeNotify::MSG_ID,
                            &GravityFlipUpdateTypeNotify {
                                NewGravityFlipType: Some(GravityFlipType::from_i32_or_default(
                                    flip_val,
                                )),
                                EntityId: nid,
                            },
                        );
                    }
                }
                for entry in &ints_snapshot {
                    if let Some(config_id) = crate::helpers::entity_motion::parse_scoped_entity_key_id(
                        ctx.assets,
                        cur_map_id,
                        &entry.key,
                        "lift_target:",
                    )
                        && let Some(net_id) = scene.find_entity_net_id_by_config_id(config_id)
                        && let Ok(location) = i32::try_from(entry.val)
                        && location > 0
                        && let Some(storage) = scene.entity_mut(net_id)
                    {
                        if storage.world_item.lift.is_some_and(|l| l.location == location) {
                            continue;
                        }
                        storage.world_item.lift = Some(LiftComponent {
                            location,
                        });
                        ctx.sink.push(
                            ElevatorMoveNotify::MSG_ID,
                            &ElevatorMoveNotify {
                                EntityId: net_id,
                                Location: location,
                                MoveType: None,
                            },
                        );
                    }
                }
            }
            if vehicle_id > 0 {
                let dismounted_on_join = {
                    let scene = ctx.scene.as_deref_mut().expect("checked");
                    let flag = std::mem::take(&mut scene.login_dismounted_vehicle);
                    let player_loc = scene
                        .instance
                        .players
                        .first()
                        .map(|p| p.location);
                    let far = if let Some(ploc) = player_loc {
                        let vloc = scene
                            .find_entity_net_id_by_config_id(vehicle_id)
                            .and_then(|nid| scene.entity(nid))
                            .and_then(|s| s.position.map(|p| p.location))
                            .or_else(|| {
                                ctx.assets
                                    .find_level_entity(scene.instance_id, i64::from(vehicle_id))
                                    .and_then(|cfg| asset_indexes::entity_world_pos(&cfg))
                            });
                        match vloc {
                            Some(vl) => {
                                let dx = vl[0] - ploc[0];
                                let dy = vl[1] - ploc[1];
                                dx * dx + dy * dy > 400.0 * 400.0
                            }
                            None => true,
                        }
                    } else {
                        false
                    };
                    flag || far
                };
                if dismounted_on_join {
                    if let Some(pc) = ctx.progress_comp.as_deref_mut() {
                        pc.info.set_key_int("vehicle:cur", 0);
                        pc.info.set_key_int("vehicle:seat", -1);
                        pc.info.set_key_int("motor:riding", 0);
                        pc.info.set_key_int("motor:entity_id", 0);
                        let _ = ctx.save_progress_dirty();
                    }
                    if let Some(scene) = ctx.scene.as_deref_mut() {
                        crate::helpers::role::sync_player_vehicle_position_state(scene, false);
                    }
                } else {
                    ensure_quest_entity_spawned(ctx, vehicle_id);
                    let player_id = ctx.basic_comp.player_id;
                    let scene = ctx.scene.as_deref_mut().expect("checked");
                    if let Some(net_id) = scene.find_entity_net_id_by_config_id(vehicle_id)
                        && let Some(storage) = scene.entity_mut(net_id)
                        && let Some(veh) = storage.vehicle.as_mut()
                    {
                        veh.occupied = true;
                        ctx.sink.push(
                            VehicleUpdateNotify::MSG_ID,
                            &VehicleUpdateNotify {
                                EntityId: net_id,
                                PlayerId: player_id,
                                SeatId: vehicle_seat,
                                ExitType: Some(ExitVehicleType::ExitVehicleTypeNormal),
                                ..Default::default()
                            },
                        );
                    }
                }
            }
            if let (Some(scene), Some(pc)) = (ctx.scene.as_deref_mut(), ctx.progress_comp.as_deref())
            {
                sync_persisted_vehicle_npc_links(scene, pc, ctx.sink, None);
            }
        }
        if !combat_pack.is_empty() {
            ctx.sink.push(
                sonoro_proto::pb::CombatReceivePackNotify::MSG_ID,
                &sonoro_proto::pb::CombatReceivePackNotify { Data: combat_pack },
            );
        }

        let slash_hook_cfg_id = ctx.scene.as_deref().and_then(|scene| {
            scene.entities.iter().find_map(|s| {
                let cid = i64::from(s.config.config_id);
                (cid > 0
                    && s.visible
                    && crate::helpers::trial_roles::entity_needs_slash_hook_phantom(
                        ctx.assets,
                        map_id,
                        cid,
                    ))
                .then_some(cid)
            })
        });
        if let Some(cid) = slash_hook_cfg_id {
            ensure_slash_hook_phantom_preloaded_for_entity(ctx, cid);
        }
    }

    if !ctx.quest_comp.info.env.audio_states.is_empty() {
        let states = ctx
            .quest_comp
            .info
            .env
            .audio_states
            .iter()
            .map(|rec| AudioStatePb {
                Group: rec.group.as_bytes().to_vec(),
                State: rec.state.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect();
        ctx.sink.push(
            AudioStateUpdateNotify::MSG_ID,
            &AudioStateUpdateNotify {
                AudioStates: states,
            },
        );
    }
    for &gid in &ctx.quest_comp.info.world.active_guests {
        ctx.sink.push(
            AddGuestNotify::MSG_ID,
            &AddGuestNotify { GuestId: gid },
        );
    }
    if let Some(temp_tps) = crate::handlers::misc::build_temporary_teleport_all_info_notify(ctx.map_comp) {
        ctx.sink
            .push(TemporaryTeleportAllInfoNotify::MSG_ID, &temp_tps);
    }
    if let Some(pc) = ctx.progress_comp.as_deref()
        && let Some(tb) = crate::handlers::misc::build_treasure_box_slot_all_info_notify(pc)
    {
        ctx.sink.push(TreasureBoxSlotAllInfoNotify::MSG_ID, &tb);
    }
    crate::helpers::alert::sync_alert_areas_on_join(ctx);
    Ok(())
}

pub fn emit_entity_state_tag_update_checked<S: PushSink + ?Sized>(
    scene: &Scene,
    assets: Option<&Assets>,
    sink: &mut S,
    net_id: i64,
    upd: StateTagUpdate,
) {
    if tags_handler::has_client_level_tag_component(scene, assets, net_id) {
        emit_entity_state_tag_update(sink, net_id, upd);
        return;
    }
    if upd.new_tag_id != 0 {
        sink.push(
            EntityStateReadyNotify::MSG_ID,
            &EntityStateReadyNotify {
                EntityId: net_id,
                TagId: upd.new_tag_id,
                Ready: true,
            },
        );
    }
}

pub fn emit_entity_state_tag_update<S: PushSink + ?Sized>(
    sink: &mut S,
    net_id: i64,
    upd: StateTagUpdate,
) {
    let mut tag_notify = EntityCommonTagNotify {
        Id: net_id,
        Tags: Vec::new(),
    };
    if upd.old_tag_id != 0 && upd.old_tag_id != upd.new_tag_id {
        tag_notify.Tags.push(CommonTagData {
            TagId: upd.old_tag_id,
            RemoveTagIds: false,
        });
    }
    if upd.new_tag_id != 0 {
        tag_notify.Tags.push(CommonTagData {
            TagId: upd.new_tag_id,
            RemoveTagIds: true,
        });
    }
    if !tag_notify.Tags.is_empty() {
        sink.push(EntityCommonTagNotify::MSG_ID, &tag_notify);
    }
    if upd.new_tag_id != 0 {
        sink.push(
            EntityStateReadyNotify::MSG_ID,
            &EntityStateReadyNotify {
                EntityId: net_id,
                TagId: upd.new_tag_id,
                Ready: true,
            },
        );
    }
}

fn emit_entity_state_tags<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    net_id: i64,
    upd: StateTagUpdate,
) {
    if let Some(scene) = ctx.scene.as_deref() {
        emit_entity_state_tag_update_checked(scene, Some(ctx.assets), ctx.sink, net_id, upd);
    } else {
        emit_entity_state_tag_update(ctx.sink, net_id, upd);
    }
}

fn apply_change_entity_state<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &ActionCallbacks<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let action_type = json_str(params.get("Type")).unwrap_or("Directly");
    if action_type == "BatchDirectly" {
        let Some(state_str) = json_str(params.get("State")) else {
            return Ok(());
        };
        for eid in parse_int_list(params.get("EntityIds")) {
            apply_entity_state_change(ctx, callbacks, eid, state_str)?;
        }
        return Ok(());
    }
    let Some(entity_id) = json_int(params.get("EntityId")) else {
        return Ok(());
    };
    if action_type == "Loop" {
        let map_id = ctx.scene.as_deref().map_or(0, |s| s.instance_id);
        let eid64 = i64::from(entity_id);
        let multi_map = is_multi_map_entity(ctx.assets, eid64);
        let mut cycle_states: Vec<String> = Vec::new();
        let mut initial_state: Option<String> = None;
        if let Some(lcfg) = ctx.assets.find_level_entity(map_id, eid64) {
            let mut comps = lcfg.ComponentsData.clone();
            if let Some(tpl) = ctx.assets.find_template_config(&lcfg.BlueprintType) {
                tpl.ComponentsData.merge_into(&mut comps);
            }
            if let Some(tg_cs) = comps.extra.iter().find_map(|e| {
                if let sonoro_gamesv_data::tables::entity_components::extra::ExtraEntry::TargetGearComponent(tg) = e {
                    tg.CycleStates.clone()
                } else {
                    None
                }
            }) {
                cycle_states = tg_cs;
            }
            if let Some(esc) = comps.EntityStateComponent {
                initial_state = esc.State;
            }
        }
        let cur = ctx
            .quest_comp
            .info
            .get_entity_state_in_map(map_id, eid64, multi_map)
            .or(initial_state.as_deref())
            .unwrap_or("");
        let prev = json_str(params.get("Circulation")) == Some("Prev");
        let next_state_owned: String;
        let next_state: &str = if cycle_states.len() >= 2 {
            let len = cycle_states.len();
            let cur_idx = cycle_states.iter().position(|s| s == cur);
            let next_idx = match cur_idx {
                Some(i) if prev => (i + len - 1) % len,
                Some(i) => (i + 1) % len,
                None if prev => len - 1,
                None => 0,
            };
            next_state_owned = cycle_states[next_idx].clone();
            &next_state_owned
        } else if cur.contains("激活") {
            "关卡.Common.状态.常态"
        } else {
            "关卡.Common.状态.激活"
        };
        return apply_entity_state_change(ctx, callbacks, entity_id, next_state);
    }
    let Some(state_str) = json_str(params.get("State")) else {
        return Ok(());
    };
    apply_entity_state_change(ctx, callbacks, entity_id, state_str)
}

fn apply_change_self_entity_state<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &ActionCallbacks<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let Some(state_str) = json_str(params.get("EntityState"))
        .or_else(|| json_str(params.get("State")))
    else {
        return Ok(());
    };
    let Some(cfg_id) = (if callbacks.self_entity_config_id > 0 {
        Some(callbacks.self_entity_config_id)
    } else {
        ctx.scene.as_deref().and_then(|s| {
            let owner_nid = s.active_flow_owner_entity_id;
            if owner_nid == 0 {
                None
            } else {
                s.entity(owner_nid).map(|e| e.config.config_id)
            }
        })
    }) else {
        return Ok(());
    };
    let map_id = ctx.scene.as_deref().map_or(0, |s| s.instance_id);
    let persist = should_persist_entity_state(ctx.assets, map_id, i64::from(cfg_id), state_str);
    apply_entity_state_change_with_persist(ctx, callbacks, cfg_id, state_str, persist)
}

fn apply_set_entity_visible<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let visible = json_bool(params.get("Visible")).unwrap_or(true);
    let ids = parse_int_list(params.get("EntityIds"));
    if !visible {
        crate::helpers::quest_engine::triggers::fire_trigger_exit_actions_on_destroy(
            ctx, &ids, false,
        )?;
    }
    send_quest_entity_visibility(ctx, &ids, visible)
}

fn apply_entity_visibility_list<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    ids_opt: Option<&Value>,
    visible: bool,
) -> io::Result<()> {
    let ids = parse_int_list(ids_opt);
    if !visible {
        crate::helpers::quest_engine::triggers::fire_trigger_exit_actions_on_destroy(
            ctx, &ids, false,
        )?;
    }
    send_quest_entity_visibility(ctx, &ids, visible)
}

fn apply_hide_group<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let group_key = json_str(params.get("GroupKey")).unwrap_or("");
    let Some(cfg_val) = params.get("HideConfig").and_then(|v| v.as_object()) else {
        return Ok(());
    };
    let hide_ty = json_str(cfg_val.get("Type")).unwrap_or("");
    let mut entities_to_hide = Vec::new();
    let mut layers_to_unload = Vec::new();
    let mut lps_to_hide = Vec::new();

    match hide_ty {
        "SpecifyEntity" => {
            entities_to_hide.extend(parse_int_list(cfg_val.get("EntityIds")));
        }
        "SpecifyDataLayers" => {
            layers_to_unload.extend(parse_int_list(cfg_val.get("DataLayers")));
        }
        "SpecifyLevelPlay" => {
            let lps = parse_int_list(cfg_val.get("LevelPlays"));
            lps_to_hide.extend_from_slice(&lps);
            for lpid in lps {
                if let Some(lp) = ctx.assets.tables.level_play_data.get_data_by_id(&lpid)
                    && lp.Data.LevelPlayEntityId > 0
                {
                    entities_to_hide.push(lp.Data.LevelPlayEntityId);
                }
            }
        }
        "WorldEntityAndLevelPlay" | "WorldMonsterAndMonsterTreasure" => {
            let only_m_and_c = hide_ty == "WorldMonsterAndMonsterTreasure";
            for rid in parse_int_list(cfg_val.get("HideRangeEntities")) {
                collect_config_ids_in_range_entity(
                    ctx,
                    rid,
                    only_m_and_c,
                    params,
                    cfg_val,
                    &mut entities_to_hide,
                );
            }
            for append_id in parse_int_list(cfg_val.get("AppendEntities")) {
                if append_id > 0 && !entities_to_hide.contains(&append_id) {
                    entities_to_hide.push(append_id);
                }
            }
            filter_excluded_hide_targets(ctx, cfg_val, &mut entities_to_hide);
        }
        _ => {}
    }

    entities_to_hide
        .retain(|&id| id > 0 && !is_quest_hide_exempt_entity(ctx.assets, ctx.scene.as_deref(), id));
    if !group_key.is_empty() {
        ctx.quest_comp.info.set_hidden_group(
            group_key,
            &entities_to_hide,
            &layers_to_unload,
            &lps_to_hide,
        );
    }
    if !entities_to_hide.is_empty() {
        if hide_ty == "SpecifyEntity" {
            crate::helpers::quest_engine::triggers::fire_trigger_exit_actions_on_destroy(
                ctx,
                &entities_to_hide,
                false,
            )?;
        }
        send_quest_entity_visibility(ctx, &entities_to_hide, false)?;
    }
    if !layers_to_unload.is_empty() {
        apply_data_layer_change(ctx, &[], &layers_to_unload)?;
    }
    Ok(())
}

fn apply_show_hided_group<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let Some(group_key) = json_str(params.get("GroupKey")) else {
        return Ok(());
    };
    let Some(rec) = ctx.quest_comp.info.pop_hidden_group(group_key) else {
        return Ok(());
    };
    if !rec.entity_ids.is_empty() {
        restore_hidden_group_entities(ctx, &rec.entity_ids)?;
    }
    if !rec.data_layers.is_empty() {
        apply_data_layer_change(ctx, &rec.data_layers, &[])?;
    }
    Ok(())
}

fn apply_hide_target_range<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let Some(rid) = json_int(params.get("RangeEntity")) else {
        return Ok(());
    };
    let empty_cfg = Map::new();
    let hide_cfg = params
        .get("HideConfig")
        .and_then(|v| v.as_object())
        .unwrap_or(&empty_cfg);
    let only_m_and_c = json_str(hide_cfg.get("Type")) == Some("WorldMonsterAndMonsterTreasure");
    let mut ids = Vec::new();
    collect_config_ids_in_range_entity(ctx, rid, only_m_and_c, params, hide_cfg, &mut ids);
    for append_id in parse_int_list(hide_cfg.get("AppendEntities")) {
        if append_id > 0 && !ids.contains(&append_id) {
            ids.push(append_id);
        }
    }
    filter_excluded_hide_targets(ctx, hide_cfg, &mut ids);
    ids.retain(|&id| id > 0 && !is_quest_hide_exempt_entity(ctx.assets, ctx.scene.as_deref(), id));
    ctx.quest_comp
        .info
        .set_hidden_group(&format!("__range_{rid}"), &ids, &[], &[]);
    if !ids.is_empty() {
        send_quest_entity_visibility(ctx, &ids, false)?;
    }
    Ok(())
}

fn apply_show_target_range<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    for rid in parse_int_list(params.get("RangeEntities")) {
        if let Some(rec) = ctx.quest_comp.info.pop_hidden_group(&format!("__range_{rid}"))
            && !rec.entity_ids.is_empty()
        {
            restore_hidden_group_entities(ctx, &rec.entity_ids)?;
        }
    }
    Ok(())
}

fn apply_hide_by_range_in_flow<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let mut ids = parse_int_list(params.get("EntityIds"));
    if let Some(scene) = ctx.scene.as_deref()
        && let Some(center) = parse_vector_pos(params.get("Center"))
    {
        let radius = json_float(params.get("Radius")).unwrap_or(2000.0);
        let mut net_ids = Vec::new();
        scene.collect_entities_in_radius(center, radius, false, &mut net_ids);
        for &nid in &net_ids {
            if let Some(storage) = scene.entity(nid) {
                if Scene::is_hide_exempt_entity(storage) {
                    continue;
                }
                let cfg_id = storage.config.config_id;
                if cfg_id > 0
                    && !is_non_level_role_id(ctx.assets, cfg_id)
                    && !ids.contains(&cfg_id)
                {
                    ids.push(cfg_id);
                }
            }
        }
    }
    ids.retain(|&id| id > 0 && !is_quest_hide_exempt_entity(ctx.assets, ctx.scene.as_deref(), id));
    ctx.quest_comp
        .info
        .set_hidden_group("__flow_range", &ids, &[], &[]);
    if !ids.is_empty() {
        send_quest_entity_visibility(ctx, &ids, false)?;
    }
    Ok(())
}

pub(crate) fn restore_flow_range_hidden_group<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<()> {
    let Some(rec) = ctx.quest_comp.info.pop_hidden_group("__flow_range") else {
        return Ok(());
    };
    if !rec.entity_ids.is_empty() {
        restore_hidden_group_entities(ctx, &rec.entity_ids)?;
    }
    Ok(())
}

fn restore_all_hidden_groups<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<()> {
    while !ctx.quest_comp.info.world.hidden_groups.is_empty() {
        let key_copy = ctx.quest_comp.info.world.hidden_groups[0]
            .group_key
            .clone();
        let Some(rec) = ctx.quest_comp.info.pop_hidden_group(&key_copy) else {
            break;
        };
        if !rec.entity_ids.is_empty() {
            restore_hidden_group_entities(ctx, &rec.entity_ids)?;
        }
        if !rec.data_layers.is_empty() {
            apply_data_layer_change(ctx, &rec.data_layers, &[])?;
        }
    }
    Ok(())
}

fn filter_excluded_hide_targets<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    cfg_val: &Map<String, Value>,
    out: &mut Vec<i32>,
) {
    let mut excluded = parse_int_list(cfg_val.get("ExcludeEntities"));
    for lpid in parse_int_list(cfg_val.get("ExcludeLevelPlays")) {
        if let Some(lp) = ctx.assets.tables.level_play_data.get_data_by_id(&lpid) {
            if lp.Data.LevelPlayEntityId > 0 {
                excluded.push(lp.Data.LevelPlayEntityId);
            }
            for child_key in &lp.Data.Children {
                if let Some(cid) = child_key.rsplit('_').next().and_then(|s| s.parse::<i32>().ok())
                    && cid > 0
                {
                    excluded.push(cid);
                }
            }
        }
    }
    if !excluded.is_empty() {
        out.retain(|id| !excluded.contains(id));
    }
}

fn collect_config_ids_in_range_entity<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    range_cfg_id: i32,
    only_monsters_and_chests: bool,
    params: &Map<String, Value>,
    _cfg_val: &Map<String, Value>,
    out: &mut Vec<i32>,
) {
    let Some(scene) = ctx.scene.as_deref() else {
        return;
    };
    let Some(cfg) = ctx
        .assets
        .find_level_entity(scene.instance_id, i64::from(range_cfg_id))
    else {
        return;
    };
    let Some(center) = asset_indexes::entity_world_pos(&cfg) else {
        return;
    };
    let rot = asset_indexes::entity_world_rot(&cfg);

    let mut comps = cfg.ComponentsData.clone();
    if let Some(tpl) = ctx.assets.find_template_config(&cfg.BlueprintType) {
        tpl.ComponentsData.merge_into(&mut comps);
    }
    let shape = comps
        .RangeComponent
        .filter(|rc| !rc.Disabled.unwrap_or(false))
        .and_then(|rc| rc.Shape)
        .unwrap_or_else(|| ShapeConfig {
            Radius: Some(3000.0),
            ..Default::default()
        });

    let hide_passerby_npc = json_bool(params.get("IsHidePasserByNpc")).unwrap_or(true);
    let hide_simple_npc = json_bool(params.get("IsHideSimpleNpc")).unwrap_or(true);
    for storage in &scene.entities {
        if Scene::is_hide_exempt_entity(storage) {
            continue;
        }
        let cid = storage.config.config_id;
        if cid <= 0 || is_non_level_role_id(ctx.assets, cid) {
            continue;
        }
        if storage.config.entity_type == EntityType::Npc {
            if storage.world_item.npc_spawn_id > 0 && !hide_passerby_npc {
                continue;
            }
            if storage.world_item.npc_spawn_id == 0 && !hide_simple_npc {
                continue;
            }
        }
        let ent_cfg_opt = ctx
            .assets
            .find_level_entity(scene.instance_id, i64::from(cid));
        let tpl_opt = ent_cfg_opt
            .as_ref()
            .and_then(|ent_cfg| ctx.assets.find_template_config(&ent_cfg.BlueprintType));
        let not_allowed = ent_cfg_opt
            .as_ref()
            .and_then(|ent_cfg| ent_cfg.ComponentsData.BaseInfoComponent.as_ref())
            .and_then(|bi| bi.NotAllowHidedByTargetRange)
            .or_else(|| {
                tpl_opt
                    .as_ref()
                    .and_then(|tpl| tpl.ComponentsData.BaseInfoComponent.as_ref())
                    .and_then(|bi| bi.NotAllowHidedByTargetRange)
            })
            .unwrap_or(false);
        if not_allowed {
            continue;
        }
        // WorldEntityAndLevelPlay / WorldMonsterAndMonsterTreasure only hide open-world
        // (non-InSleep) entities; never hide quest/flow-awakened or InSleep quest entities.
        let is_shown = ctx.quest_comp.info.is_entity_shown_in_map(
            scene.instance_id,
            cid,
            is_multi_map_entity(ctx.assets, i64::from(cid)),
        );
        if is_shown {
            continue;
        }
        if let Some(ent_cfg) = ent_cfg_opt.as_ref()
            && (ent_cfg.InSleep || ent_cfg.IsHidden)
        {
            continue;
        }
        if only_monsters_and_chests {
            if !matches!(
                storage.config.entity_type,
                EntityType::Monster | EntityType::SceneItem
            ) {
                continue;
            }
            if !storage.visible {
                continue;
            }
            if let Some(ent_cfg) = ent_cfg_opt.as_ref() {
                if storage.config.entity_type == EntityType::SceneItem {
                    let is_treasure = ent_cfg.BlueprintType.contains("Treasure")
                        || ent_cfg.ComponentsData.TreasureBoxComponent.is_some()
                        || tpl_opt.as_ref().is_some_and(|tpl| {
                            tpl.ComponentsData.TreasureBoxComponent.is_some()
                        });
                    if !is_treasure {
                        continue;
                    }
                }
            } else if storage.config.entity_type == EntityType::SceneItem {
                continue;
            }
        }
        let Some(pos) = storage.position.map(|p| p.location) else {
            continue;
        };
        if !is_pos_inside_range_shape(pos, center, rot, &shape, 3000.0, 0.0) {
            continue;
        }
        if !out.contains(&cid) {
            out.push(cid);
        }
    }
}

pub fn sync_entity_lock_tag(
    assets: &Assets,
    quest_info: &QuestInfo,
    map_id: i32,
    config_id: i32,
    storage: &mut crate::component::entity::EntityComponentStorage,
) {
    if config_id <= 0 {
        return;
    }
    let Some(lock_tid) =
        gameplay_tags::id_from_name(&assets.tables.gameplay_tag_remap, "关卡.Common.属性.锁定")
    else {
        return;
    };
    if lock_tid == 0 {
        return;
    }
    let multi_map = is_multi_map_entity(assets, i64::from(config_id));
    let locked = quest_info.is_entity_locked_in_map(map_id, config_id, multi_map);
    if locked {
        let tags = storage.tag.get_or_insert_with(TagComponent::default);
        if !tags.entity_common_tags.contains(&lock_tid) {
            tags.entity_common_tags.push(lock_tid);
        }
        let cur = tags.tag_count(lock_tid);
        if cur <= 0 {
            tags.add_tag(lock_tid, 1 - cur);
        }
    } else if let Some(tags) = storage.tag.as_mut() {
        tags.entity_common_tags.retain(|&t| t != lock_tid);
        tags.remove_tag(lock_tid);
    }
}

fn set_entity_locked<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    eid: i32,
    locked: bool,
) -> io::Result<()> {
    if eid <= 0 {
        return Ok(());
    }
    let map_id = ctx.scene.as_deref().map_or(0, |s| s.instance_id);
    let multi_map = is_multi_map_entity(ctx.assets, i64::from(eid));
    ctx.quest_comp
        .info
        .set_entity_locked_in_map(map_id, eid, locked, multi_map);
    if let Some(lock_tid) =
        gameplay_tags::id_from_name(&ctx.assets.tables.gameplay_tag_remap, "关卡.Common.属性.锁定")
        && lock_tid != 0
        && let Some(net_id) = ctx
            .scene
            .as_deref()
            .and_then(|s| s.find_entity_net_id_by_config_id(eid))
    {
        apply_entity_gameplay_tag_change(ctx, net_id, &[lock_tid], locked);
    }
    if !locked {
        let is_seal_locked = {
            let saved = ctx
                .quest_comp
                .info
                .get_entity_state_in_map(map_id, i64::from(eid), multi_map)
                .map(str::to_owned);
            match saved {
                Some(st) => st == "关卡.Common.状态.封锁",
                None => ctx.assets.find_level_entity(map_id, i64::from(eid)).is_some_and(|lcfg| {
                    let mut comps = lcfg.ComponentsData.clone();
                    if let Some(tpl) = ctx.assets.find_template_config(&lcfg.BlueprintType) {
                        tpl.ComponentsData.merge_into(&mut comps);
                    }
                    comps
                        .EntityStateComponent
                        .and_then(|esc| esc.State)
                        .as_deref()
                        == Some("关卡.Common.状态.封锁")
                }),
            }
        };
        if is_seal_locked {
            let cbs = ActionCallbacks::default();
            apply_entity_state_change(ctx, &cbs, eid, "关卡.Common.状态.常态")?;
        }
    }
    ctx.save_quest_dirty()?;
    Ok(())
}

fn apply_lock_entities<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    ids_opt: Option<&Value>,
    locked: bool,
) -> io::Result<()> {
    for eid in parse_int_list(ids_opt) {
        set_entity_locked(ctx, eid, locked)?;
    }
    Ok(())
}

fn apply_stop_scene_item_move<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let map_id = ctx.scene.as_deref().map_or(0, |s| s.instance_id);
    for eid in parse_int_list(params.get("EntityIds")) {
        if eid <= 0 {
            continue;
        }
        if let Some(pc) = ctx.progress_comp.as_deref_mut() {
            crate::helpers::entity_motion::set_scoped_progress_int(
                &mut pc.info,
                Some(ctx.assets),
                map_id,
                "quest_spline_active",
                i64::from(eid),
                "",
                0,
            );
            crate::helpers::entity_motion::set_scoped_progress_int(
                &mut pc.info,
                Some(ctx.assets),
                map_id,
                "scene_item_spline_active",
                i64::from(eid),
                "",
                0,
            );
            ctx.save_progress_dirty()?;
        }
        if let Some(scene) = ctx.scene.as_deref_mut()
            && let Some(net_id) = scene.find_entity_net_id_by_config_id(eid)
        {
            scene.movement.cancel(net_id);
            if let Some(storage) = scene.entity_mut(net_id) {
                storage.world_item.move_spline = None;
            }
            push_spline_status(ctx.sink, net_id, MoveStatus::Stop, 0, None, None);
        }
    }
    Ok(())
}

fn apply_reset_player_pos_presentation<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let Some(inst_id) = ctx.scene.as_deref().map(|s| s.instance_id) else {
        return Ok(());
    };
    let pres_obj = params.get("Presentation").and_then(|v| v.as_object());
    let pres_type = pres_obj
        .and_then(|o| json_str(o.get("Type")))
        .unwrap_or("");
    let Some(rpc) = params.get("ResetPosConfig").and_then(|v| v.as_object()) else {
        return Ok(());
    };
    if json_str(rpc.get("Type")).unwrap_or("") != "PosEntity" {
        return Ok(());
    }
    let Some(eid) = json_int(rpc.get("Entity")) else {
        return Ok(());
    };
    let Some(cfg) = ctx.assets.find_level_entity(inst_id, i64::from(eid)) else {
        return Ok(());
    };

    if pres_type == "Failure" {
        let next_seq = ctx
            .progress_comp
            .as_ref()
            .map(|p| p.info.get_key_int("act:reset_pos_seq") + 1)
            .unwrap_or(1)
            .max(1);
        let inc_id = i32::try_from(next_seq).unwrap_or(1);
        record_progress_int(ctx, "act:reset_pos_seq", i64::from(inc_id), false)?;
        record_progress_int(
            ctx,
            &format!("act:reset_pos_target:{inc_id}:0"),
            i64::from(eid),
            false,
        )?;
        record_progress_int(
            ctx,
            &format!("act:reset_pos_map:{inc_id}:0"),
            i64::from(inst_id),
            false,
        )?;
        ctx.sink.push(
            ActionResetPosPrePerformanceNotify::MSG_ID,
            &ActionResetPosPrePerformanceNotify {
                Params: serde_json::to_vec(&Value::Object(params.clone())).unwrap_or_default(),
                GameCtx: None,
                IncId: inc_id,
                Index: 0,
                PlayerId: ctx.basic_comp.player_id,
            },
        );
        return Ok(());
    }

    if let Some(pres) = pres_obj {
        for cue_id in parse_int_list(pres.get("GamePlayCues")) {
            ctx.sink.push(
                GameplayCueNotify::MSG_ID,
                &GameplayCueNotify {
                    GameplayCueId: i64::from(cue_id),
                },
            );
        }
    }
    let Some((pos, rot, _)) = lifted_entity_marker_pose(ctx.assets, inst_id, &cfg) else {
        return Ok(());
    };
    update_player_scene_state(ctx, pos, Some(rot))?;
    push_teleport_notify(
        ctx,
        &TeleportNotify {
            MapId: inst_id,
            Pos: Some(Vector {
                X: pos[0],
                Y: pos[1],
                Z: pos[2],
            }),
            Rot: Some(Vector {
                X: rot[0],
                Y: rot[1],
                Z: rot[2],
            }),
            Reason: Some(TeleportReason::Action),
            ..Default::default()
        },
    );
    Ok(())
}

fn is_tracked_or_client_action(name: &str) -> bool {
    matches!(
        name,
        "ActiveAntiGravitySafePoint"
            | "AdjustPlayerCameraGravity"
            | "BvbPlayDialog"
            | "BvbPlayerOperationConstraint"
            | "BvbSendAiEvent"
            | "BvbSendSystemEvent"
            | "ChangeNpcAbpState"
            | "ClearFishingCabinInSaleItems"
            | "ClientChangeTeamPosition"
            | "ClientPreEnableSubLevels"
            | "ClientSetPlayerOperationRestriction"
            | "ClientSetPlayerPos"
            | "ClientSetSeasonState"
            | "ClientVehicleTeleport"
            | "CloseWalkingOverlayMontage"
            | "DisableEntityLookAt"
            | "EnableActor"
            | "EnableAoiNotify"
            | "EnableKey4Func"
            | "EnableTakePhotoClip"
            | "EndCommonTip"
            | "EnterOrbitalCamera"
            | "ExecBpActorFunc"
            | "ExitOrbitalCamera"
            | "FireBullet"
            | "FireBulletEffect"
            | "ModifyActorMaterial"
            | "ModifyActorMedia"
            | "MotorSoarInWindField"
            | "OpenQte"
            | "OpenQuickHackSystem"
            | "PlayLevelSequence"
            | "PlayWalkingOverlayMontage"
            | "PlayerInput"
            | "PlayerLookTowards"
            | "RemovePreloadResource"
            | "ReportTrackingEvent"
            | "RequestSystemFunction"
            | "ResumeSystemRewardPopup"
            | "RunActorCustomEvent"
            | "SendAiEvent"
            | "SendClientEvent"
            | "SendSceneActorsEvent"
            | "SeqEventAddTagToSelf"
            | "SeqEventFireBullet"
            | "SetActorVar"
            | "SetAudioEnable"
            | "SetSkillButtonEffect"
            | "SetSportsState"
            | "SetTargetElementalAbility"
            | "SlidePerformStart"
            | "SlideRailStart"
            | "SpecialOpModifyActorMaterialParamBySplineProgress"
            | "StartMotorCruise"
            | "TetrisThrowBlock"
            | "TetrisTriggerDelayFall"
            | "TrapDefenseChangeMiniMap"
            | "TrapDefensePlayerOperationConstraint"
            | "TriggerDeadeyeMode"
            | "TriggerSpecificScanEffect"
            | "UsePhantomSkill"
            | "VehiclePlayPassengerVoice"
            | "VehicleSetSpeedImmediately"
            | "VehicleSprint"
            | "VehicleWaterfallClimbing"
            | "VisionDisplayTarget"
            | "AdjustPlayerCamera"
            | "CameraLookAt"
            | "CharacterLookAt"
            | "CommonTip"
            | "CommonTip2"
            | "EnableClientFunction"
            | "EnableEntityLookAt"
            | "EnterMovieCamera"
            | "EnterMovieMode"
            | "EntityLookAt"
            | "EntityTurnTo"
            | "ExitMovieCamera"
            | "ExitMovieMode"
            | "FadeInScreen"
            | "FadeOutScreen"
            | "GuestOperateUiAnimation"
            | "Log"
            | "PlayEffect"
            | "PlayEffect2"
            | "PlayMontage"
            | "PlayRegisteredMontage"
            | "PlayerLookAt"
            | "PostAkEvent"
            | "Prompt"
            | "ResetPlayerCameraFocus"
            | "RestorePlayerCameraAdjustment"
            | "SetSubScreenMode"
            | "SetTimeScale"
            | "StopCameraLookAt"
            | "StopUiScreenEffect"
            | "ToggleHighlightExploreUi"
            | "ToggleScanSplineEffect"
            | "TriggerCameraShake"
            | "TriggerGamepadShake"
            | "Wait"
    )
}

fn collect_trial_role_ids(params: &Map<String, Value>) -> Vec<i32> {
    let mut ids = Vec::new();
    if let Some(Value::Array(arr)) = params.get("CharacterGroupNew") {
        for entry in arr {
            if let Some(obj) = entry.as_object()
                && let Some(cid) = json_int(obj.get("CharacterId"))
                && cid > 0
            {
                ids.push(cid);
            }
        }
    }
    if ids.is_empty() {
        ids.extend(parse_int_list(params.get("CharacterGroup")));
    }
    ids
}

fn apply_add_trial_character<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let mut ids = collect_trial_role_ids(params);
    if ids.is_empty()
        && let Some(cid) = json_int(params.get("CharacterId"))
        && cid > 0
    {
        ids.push(cid);
    }
    if ids.is_empty() {
        return Ok(());
    }
    let auto_change = json_bool(params.get("AutoChange")).unwrap_or(false);
    let create_temp_team = json_bool(params.get("CreateTempTeam")).unwrap_or(false);
    let enable_map_and_tp = json_bool(params.get("EnableMapAndTeleport")).unwrap_or(true);
    let dungeon_ids = parse_int_list(params.get("DungeonList"));

    if let Some(range_obj) = params.get("ActiveRange").and_then(|v| v.as_object())
        && let Some(center) = parse_vector_pos(range_obj.get("CheckPoint"))
    {
        let enter_r = json_float(range_obj.get("CheckEnterRange")).unwrap_or(3000.0).max(0.0);
        let leave_r = json_float(range_obj.get("CheckLeaveRange")).unwrap_or(enter_r);
        let rule = sonoro_gamesv_fs::quest_info::TrialRangeRule {
            role_ids: ids.clone(),
            dungeon_ids: dungeon_ids.clone(),
            center_bits: [center[0].to_bits(), center[1].to_bits(), center[2].to_bits()],
            enter_range_bits: enter_r.to_bits(),
            leave_range_bits: leave_r.to_bits(),
            create_temp_team,
            auto_change,
            enable_map_and_tp,
            currently_active: false,
        };
        ctx.quest_comp
            .info
            .env
            .trial_ranges
            .retain(|r| r.role_ids != rule.role_ids);
        ctx.quest_comp.info.env.trial_ranges.push(rule);
        ctx.save_quest_dirty()?;
        if let Some((cur_map_id, pos)) = ctx.scene.as_deref().and_then(|s| {
            s.instance
                .players
                .iter()
                .find(|p| p.id == s.player_id)
                .or_else(|| s.instance.players.first())
                .map(|p| (s.instance_id, p.location))
        }) {
            sync_trial_ranges_at_pos(ctx, cur_map_id, pos)?;
        }
        return Ok(());
    }

    apply_trial_roles_with_options(
        ctx,
        &ids,
        enable_map_and_tp,
        create_temp_team,
        auto_change,
        &dungeon_ids,
    )?;
    Ok(())
}

pub fn sync_trial_ranges_at_pos<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    cur_map_id: i32,
    pos: [f32; 3],
) -> io::Result<()> {
    if ctx.quest_comp.info.env.trial_ranges.is_empty() {
        return Ok(());
    }
    let rules = ctx.quest_comp.info.env.trial_ranges.clone();
    let mut dirty = false;
    for (idx, rule) in rules.iter().enumerate() {
        let map_ok = rule.dungeon_ids.is_empty() || rule.dungeon_ids.contains(&cur_map_id);
        let center = [
            f32::from_bits(rule.center_bits[0]),
            f32::from_bits(rule.center_bits[1]),
            f32::from_bits(rule.center_bits[2]),
        ];
        let dx = pos[0] - center[0];
        let dy = pos[1] - center[1];
        let dz = pos[2] - center[2];
        let dist2 = dx * dx + dy * dy + dz * dz;
        let enter_r = f32::from_bits(rule.enter_range_bits);
        let leave_r = f32::from_bits(rule.leave_range_bits);
        if !rule.currently_active {
            if map_ok && dist2 <= enter_r * enter_r {
                if let Some(slot) = ctx.quest_comp.info.env.trial_ranges.get_mut(idx) {
                    slot.currently_active = true;
                    dirty = true;
                }
                apply_trial_roles_with_options(
                    ctx,
                    &rule.role_ids,
                    rule.enable_map_and_tp,
                    rule.create_temp_team,
                    rule.auto_change,
                    &rule.dungeon_ids,
                )?;
            }
        } else {
            let left_map = !map_ok;
            let left_dist = leave_r > 0.0 && dist2 > leave_r * leave_r;
            if left_map || left_dist {
                if let Some(slot) = ctx.quest_comp.info.env.trial_ranges.get_mut(idx) {
                    slot.currently_active = false;
                    dirty = true;
                }
                remove_trial_roles_with_rule_cleanup(ctx, &rule.role_ids, false)?;
            }
        }
    }
    if dirty {
        ctx.save_quest_dirty()?;
    }
    Ok(())
}

fn apply_remove_trial_character<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let mut ids = parse_int_list(params.get("CharacterGroup"));
    if ids.is_empty()
        && let Some(cid) = json_int(params.get("CharacterId"))
        && cid > 0
    {
        ids.push(cid);
    }
    remove_trial_roles(ctx, &ids)
}

fn apply_change_phantom_formation<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    formation_id: i32,
    params: &Map<String, Value>,
) {
    let (Some(scene), Some(role_comp)) = (ctx.scene.as_deref_mut(), ctx.role_comp.as_deref_mut())
    else {
        return;
    };
    let buff_ids: Vec<i64> = match params.get("AppendBuffIds") {
        Some(Value::Array(ids)) => ids.iter().filter_map(|v| json_i64(Some(v))).collect(),
        _ => Vec::new(),
    };
    if let Err(err) = crate::helpers::trial_roles::change_phantom_formation(
        scene,
        ctx.fs,
        ctx.assets,
        ctx.sink,
        ctx.events,
        role_comp,
        ctx.weapon_comp,
        ctx.echo_comp,
        formation_id,
        &buff_ids,
    ) {
        tracing::warn!("ChangePhantomFormation {formation_id}: {err}");
    }
}

fn apply_restore_phantom_formation<S: PushSink + ?Sized>(ctx: &mut QuestContext<'_, S>) {
    let (Some(scene), Some(role_comp)) = (ctx.scene.as_deref_mut(), ctx.role_comp.as_deref_mut())
    else {
        return;
    };
    crate::helpers::trial_roles::restore_phantom_formation(
        scene,
        ctx.fs,
        ctx.sink,
        role_comp,
        ctx.weapon_comp,
        ctx.echo_comp,
        &ctx.quest_comp.info.env.trial_roles,
    );
}

fn apply_preload_action<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) {
    let Some(obj) = params.get("PreloadObjectType").and_then(Value::as_object) else {
        return;
    };
    if json_str(obj.get("Type")) != Some("PreloadPhantomCharacterForSkill") {
        return;
    }
    let Some(formation_id) = json_int(obj.get("Id")) else {
        return;
    };
    if formation_id <= 0 {
        return;
    }
    let (Some(scene), Some(role_comp)) = (ctx.scene.as_deref_mut(), ctx.role_comp.as_deref_mut())
    else {
        return;
    };
    if let Err(err) = crate::helpers::trial_roles::preload_phantom_formation(
        scene,
        ctx.fs,
        ctx.assets,
        ctx.sink,
        ctx.events,
        role_comp,
        ctx.weapon_comp,
        ctx.echo_comp,
        formation_id,
    ) {
        tracing::warn!("PreloadPhantomCharacterForSkill {formation_id}: {err}");
    }
}

fn apply_remove_preload_action<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) {
    let Some(obj) = params
        .get("RemovePreloadResourceObjectType")
        .and_then(Value::as_object)
    else {
        return;
    };
    if json_str(obj.get("Type")) != Some("RemovePreloadResourcePhantomCharacter") {
        return;
    }
    let (Some(scene), Some(role_comp)) = (ctx.scene.as_deref_mut(), ctx.role_comp.as_deref_mut())
    else {
        return;
    };
    crate::helpers::trial_roles::unload_phantom_formation(
        scene,
        ctx.fs,
        ctx.sink,
        role_comp,
        ctx.weapon_comp,
        ctx.echo_comp,
        &ctx.quest_comp.info.env.trial_roles,
    );
}

pub(crate) fn ensure_slash_hook_phantom_preloaded_for_entity<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    entity_config_id: i64,
) {
    if entity_config_id <= 0 {
        return;
    }
    let Some(scene) = ctx.scene.as_deref_mut() else {
        return;
    };
    if !scene.join_scene_pushed || scene.phantom_cur_role != 0 {
        return;
    }
    let map_id = ctx.assets.resolve_map_config_id(scene.instance_id);
    if !crate::helpers::trial_roles::entity_needs_slash_hook_phantom(
        ctx.assets,
        map_id,
        entity_config_id,
    ) {
        return;
    }
    let Some(role_comp) = ctx.role_comp.as_deref_mut() else {
        return;
    };
    if let Err(err) = crate::helpers::trial_roles::preload_phantom_formation(
        scene,
        ctx.fs,
        ctx.assets,
        ctx.sink,
        ctx.events,
        role_comp,
        ctx.weapon_comp,
        ctx.echo_comp,
        crate::helpers::trial_roles::SLASH_HOOK_PHANTOM_FORMATION_ID,
    ) {
        tracing::warn!(
            "auto preload SlashHook phantom formation {} for entity {entity_config_id}: {err}",
            crate::helpers::trial_roles::SLASH_HOOK_PHANTOM_FORMATION_ID
        );
    }
}

fn apply_area_time_state<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let Some(cfg_val) = params.get("SetAreaTimeConfig").and_then(|v| v.as_object()) else {
        return Ok(());
    };
    let op_type = json_int(cfg_val.get("Type")).unwrap_or(0);
    let locked = op_type == 0;
    let mut hour = ctx.quest_comp.info.env.time_lock_hour;
    let mut min = ctx.quest_comp.info.env.time_lock_minute;
    if let Some(lt) = cfg_val.get("LockTime").and_then(|v| v.as_object()) {
        hour = json_int(lt.get("Hour")).unwrap_or(hour);
        min = json_int(lt.get("Minutes"))
            .or_else(|| json_int(lt.get("Minute")))
            .unwrap_or(min);
    }
    for area_id in parse_int_list(cfg_val.get("AreaIds")) {
        ctx.quest_comp.info.set_area_time(area_id, hour, min, locked);
    }
    apply_time_lock_state(ctx, locked, Some(hour), Some(min))
}

fn apply_phone_system_interact<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &ActionCallbacks<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let Some(itype) = params.get("InteractType").and_then(|v| v.as_object()) else {
        return Ok(());
    };
    let kind = json_str(itype.get("Type")).unwrap_or("");
    if kind == "SendPhoneMessage" {
        if let Some(cfg) = itype
            .get("PhoneRecordActionConfig")
            .and_then(|v| v.as_object())
            && let Some(pmid) = json_int(cfg.get("PhoneMessageId"))
            && pmid > 0
        {
            let unlock_sec = now_unix_secs();
            let (newly_unlocked, info_pb) = if let Some(pc) = ctx.progress_comp.as_deref_mut() {
                pc.info.remove_claim(&format!("sm:del:{pmid}"));
                let fresh = pc.info.mark_claim(&format!("sm:unlock:{pmid}"));
                let saved_time = if fresh {
                    pc.info.set_key_int(&format!("sm:time:{pmid}"), unlock_sec);
                    unlock_sec
                } else {
                    pc.info.get_key_int(&format!("sm:time:{pmid}"))
                };
                let saved_last = pc.info.get_key_int(&format!("sm:last:{pmid}"));
                let out = (
                    fresh,
                    ShortMessageInfo {
                        ConfigId: pmid,
                        LastConfigId: if saved_last > 0 { saved_last as i32 } else { pmid },
                        IsRead: pc.info.has_claim(&format!("sm:read:{pmid}")),
                        IsReceived: pc.info.has_claim(&format!("sm:recv:{pmid}")),
                        IsFinish: pc.info.has_claim(&format!("sm:fin:{pmid}")),
                        UnlockTime: if saved_time > 0 { saved_time } else { unlock_sec },
                        ..Default::default()
                    },
                );
                let _ = ctx.save_progress_dirty();
                out
            } else {
                (
                    true,
                    ShortMessageInfo {
                        ConfigId: pmid,
                        LastConfigId: pmid,
                        UnlockTime: unlock_sec,
                        ..Default::default()
                    },
                )
            };
            if newly_unlocked {
                ctx.sink.push(
                    ShortMessageUpdateNotify::MSG_ID,
                    &ShortMessageUpdateNotify {
                        Adds: vec![info_pb],
                        Reason: Some(ChangeReason::ActionFinish),
                        ..Default::default()
                    },
                );
            }
        }
    } else if kind == "DeletePhoneMessage" {
        if let Some(pmid) = json_int(itype.get("PhoneMessageId"))
            && pmid > 0
        {
            if remove_int_value(&mut ctx.quest_comp.info.progress.read_phone_messages, pmid) {
                ctx.save_quest_dirty()?;
            }
            let removed = if let Some(pc) = ctx.progress_comp.as_deref_mut() {
                let was_unlocked = pc.info.remove_claim(&format!("sm:unlock:{pmid}"));
                pc.info.mark_claim(&format!("sm:del:{pmid}"));
                let _ = ctx.save_progress_dirty();
                was_unlocked
            } else {
                true
            };
            if removed {
                ctx.sink.push(
                    ShortMessageUpdateNotify::MSG_ID,
                    &ShortMessageUpdateNotify {
                        Removes: vec![pmid],
                        Reason: Some(ChangeReason::ActionFinish),
                        ..Default::default()
                    },
                );
            }
        }
    } else if let Some(tid) = json_int(itype.get("TelecomId")) {
        if append_unique_int(&mut ctx.quest_comp.info.progress.received_telecoms, tid) {
            ctx.save_quest_dirty()?;
        }
        if let Some(cb) = callbacks.on_phone_message {
            cb(ctx, 0, tid)?;
        }
    }
    Ok(())
}

fn apply_send_npc_mail<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &ActionCallbacks<'_, S>,
    mail_id: i32,
) -> io::Result<()> {
    if mail_id <= 0 {
        return Ok(());
    }
    let now_sec = now_unix_secs();
    let pb_entry = if let Some(mail_comp) = ctx.mail_comp.as_deref_mut() {
        let entry_pb = mail_comp.info.upsert_npc_mail(mail_id, now_sec).to_proto();
        ctx.save_mail_dirty()?;
        entry_pb
    } else {
        sonoro_proto::pb::PbMailInfo {
            Id: mail_id.to_string().into_bytes(),
            ConfigId: mail_id,
            ReceivedTime: now_sec,
            State: 0,
            ValidTime: 2_592_000,
            ReadValidTime: 2_592_000,
            ExpiryTime: now_sec + 2_592_000,
            ..Default::default()
        }
    };
    ctx.sink.push(
        MailInfosNotify::MSG_ID,
        &MailInfosNotify {
            MailInfos: vec![pb_entry],
        },
    );
    if let Some(cb) = callbacks.on_npc_mail {
        cb(ctx, mail_id)?;
    }
    Ok(())
}

fn apply_enable_level_play<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &ActionCallbacks<'_, S>,
    quest_id: i32,
    node_id: i32,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let Some(Value::Array(cfgs)) = params.get("Configs") else {
        return Ok(());
    };
    for entry in cfgs {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(lpid) = json_int(obj.get("LevelPlayId")) else {
            continue;
        };
        let enable = json_bool(obj.get("Enable")).unwrap_or(true);
        if enable
            && callbacks.bt_type == BtType::BtTypeQuest
            && callbacks.on_level_play_enabled.is_some()
        {
            let now_ms = now_millis();
            let defer_until = ctx.scene.as_deref().and_then(|scene| {
                if scene.is_client_teleport_in_flight(now_ms) {
                    scene.client_teleport_in_flight_until_ms
                } else if scene.is_scene_loading_or_transitioning() {
                    Some(now_ms.saturating_add(15_000))
                } else {
                    None
                }
            });
            if let Some(until_ms) = defer_until
                && let Some(scene) = ctx.scene.as_deref_mut()
            {
                scene.enqueue_post_teleport_actions(
                    until_ms,
                    callbacks.bt_type,
                    quest_id,
                    node_id,
                    callbacks.self_entity_config_id,
                    vec![serde_json::json!({
                        "Name": "EnableLevelPlay",
                        "Params": { "Configs": [entry.clone()] }
                    })],
                );
                continue;
            }
        }
        if enable
            && let Some(lp) = ctx.assets.tables.level_play_data.get_data_by_id(&lpid)
            && lp.Data.LevelPlayEntityId > 0
        {
            ensure_quest_entity_spawned(ctx, lp.Data.LevelPlayEntityId);
        }
        record_progress_int(ctx, &format!("lp_state:{lpid}"), if enable { 2 } else { 0 }, false)?;
        ctx.sink.push(
            LevelPlayStateNotify::MSG_ID,
            &LevelPlayStateNotify {
                Id: lpid,
                State: if enable { 2 } else { 0 },
                CompleteNumber: 0,
            },
        );
        if let Some(cb) = callbacks.on_level_play_enabled {
            cb(ctx, lpid, enable)?;
        }
    }
    Ok(())
}

fn grant_action_items<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &ActionCallbacks<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let Some(Value::Array(arr)) = params.get("Items") else {
        return Ok(());
    };
    let ui_type = json_int(params.get("UiType")).unwrap_or(0);
    let show_popup = ui_type > 0;
    let mut list = Vec::new();
    for it in arr {
        let Some(obj) = it.as_object() else {
            continue;
        };
        let Some(iid) = json_int(obj.get("ItemId")) else {
            continue;
        };
        let cnt = json_int(obj.get("Count")).unwrap_or(1);
        if iid > 0 && cnt > 0 {
            list.push(RewardItem {
                item_id: iid,
                count: cnt,
            });
        }
    }
    if !list.is_empty() {
        {
            let mut rctx = ctx.make_reward_context();
            let _ = reward::grant_items(&mut rctx, 0, show_popup, &list, 2)?;
        }
        if let Some(cb) = callbacks.on_item_gained {
            for it in &list {
                cb(ctx, it.item_id)?;
            }
        }
    }
    Ok(())
}

fn destroy_quest_items<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let Some(iid) = json_int(params.get("ItemId")) else {
        return Ok(());
    };
    if iid <= 0 {
        return Ok(());
    }
    let is_all = json_bool(params.get("IsAll")).unwrap_or(false);
    let owned = ctx.inventory_comp.info.normal_item_count(iid);
    if owned <= 0 {
        return Ok(());
    }
    let to_take = if is_all {
        owned
    } else {
        owned.min(json_int(params.get("Count")).unwrap_or(1))
    };
    if to_take <= 0 {
        return Ok(());
    }
    if ctx.inventory_comp.info.consume_normal_item(iid, to_take) {
        let i_path = format!(
            "player/{}/{}",
            ctx.inventory_comp.player_id,
            InventoryInfo::DATA_PATH
        );
        ctx.save_inventory_dirty()?;
        ctx.sink.push(
            NormalItemUpdateNotify::MSG_ID,
            &NormalItemUpdateNotify {
                NormalItemList: vec![NormalItem {
                    Id: iid,
                    Count: ctx.inventory_comp.info.normal_item_count(iid),
                    ExpireTime: 0,
                }],
                NoTips: false,
            },
        );
    }
    Ok(())
}

fn player_buff_targets(scene: &Scene, include_stashed: bool) -> Vec<crate::events::EntityHandle> {
    let mut t: Vec<_> = scene
        .entities
        .iter()
        .enumerate()
        .filter(|(_, s)| {
            s.config.entity_type == EntityType::Player
                && (include_stashed
                    || !scene.stashed_role_entities.values().any(|&sid| sid == s.net_id))
        })
        .map(|(index, s)| crate::events::EntityHandle {
            index,
            net_id: s.net_id,
        })
        .collect();
    if t.is_empty() {
        let role_nid = scene.current_role_entity_id();
        if let Some(handle) = scene.entity_handle(role_nid) {
            t.push(handle);
        }
    }
    t
}

/// Removes matching buffs immediately from live/stashed entities (so subsequent synchronous
/// role removal cannot orphan formation buffs on the client) and enqueues `BuffRemovalById`
/// for any remaining IDs in case an earlier same-tick `BuffAddition` is still queued.
fn remove_buffs_from_targets<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    targets: &[crate::events::EntityHandle],
    buff_ids: &[i64],
) {
    let valid_ids: Vec<i64> = buff_ids.iter().copied().filter(|&id| id > 0).collect();
    if valid_ids.is_empty() || targets.is_empty() {
        return;
    }
    let Some(scene) = ctx.scene.as_deref_mut() else {
        return;
    };
    for &target_entity in targets {
        let removed_now = crate::handlers::buff::remove_buffs_by_ids_immediate(
            target_entity,
            &valid_ids,
            scene,
            ctx.assets,
            ctx.sink,
            ctx.events,
            None,
        );
        for &raw_id in &valid_ids {
            if !removed_now.contains(&raw_id) {
                ctx.events.enqueue(Event::BuffRemovalById {
                    entity: target_entity,
                    buff_id: raw_id,
                });
            }
        }
    }
}

/// Removes the given buff IDs from all currently active or stashed player role entities in the scene.
pub fn remove_player_buffs_by_ids<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    buff_ids: &[i64],
) {
    if buff_ids.is_empty() {
        return;
    }
    let Some(scene) = ctx.scene.as_deref() else {
        return;
    };
    let targets = player_buff_targets(scene, true);
    remove_buffs_from_targets(ctx, &targets, buff_ids);
}

fn apply_quest_buff_action<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
    is_player: bool,
    is_remove: bool,
    lp_buff_restore_owner: Option<i32>,
) {
    let Some(Value::Array(buff_ids)) = params.get("BuffIds") else {
        return;
    };
    if buff_ids.is_empty() || ctx.scene.is_none() {
        return;
    }

    let targets = if is_player {
        player_buff_targets(ctx.scene.as_deref().expect("checked"), is_remove)
    } else {
        let mut cfg_ids = Vec::new();
        if let Some(eid) = json_int(params.get("EntityId"))
            && eid > 0
        {
            cfg_ids.push(eid);
        }
        cfg_ids.extend(parse_int_list(params.get("EntityIds")));
        let mut t = Vec::new();
        for cfg_id in cfg_ids {
            if !is_remove {
                ensure_quest_entity_spawned(ctx, cfg_id);
            }
            let scene = ctx.scene.as_deref().expect("checked");
            if let Some((index, s)) = scene
                .entities
                .iter()
                .enumerate()
                .find(|(_, s)| s.config.config_id == cfg_id)
            {
                t.push(crate::events::EntityHandle {
                    index,
                    net_id: s.net_id,
                });
            }
        }
        t
    };

    if is_remove {
        let parsed_ids: Vec<i64> = buff_ids
            .iter()
            .filter_map(|v| json_i64(Some(v)))
            .collect();
        remove_buffs_from_targets(ctx, &targets, &parsed_ids);
    } else {
        let additions: Vec<BuffAdditionEntry> = buff_ids
            .iter()
            .filter_map(|v| json_i64(Some(v)))
            .filter(|&raw_id| raw_id > 0)
            .map(|raw_id| BuffAdditionEntry {
                id: raw_id,
                stack_count: 1,
                is_active: true,
                ..Default::default()
            })
            .collect();
        if !additions.is_empty() {
            for target_entity in targets {
                ctx.events.enqueue(Event::BuffAddition {
                    target: target_entity,
                    instigator: target_entity,
                    buffs: additions.clone(),
                });
            }
        }
    }
    if !is_remove
        && is_player
        && let Some(lp_id) = lp_buff_restore_owner
        && ctx
            .assets
            .tables
            .level_play_data
            .get_data_by_id(&lp_id)
            .is_some_and(|lp| lp.Data.AutoRestoreTreeAddedPlayerBuff)
        && let Some(scene) = ctx.scene.as_deref_mut()
    {
        let tracked = scene.lp_added_player_buffs.entry(lp_id).or_default();
        for v in buff_ids {
            if let Some(raw_id) = json_i64(Some(v))
                && raw_id > 0
                && !tracked.contains(&raw_id)
            {
                tracked.push(raw_id);
            }
        }
    }
}

fn apply_enable_system_action<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) {
    let Some(sys_id) = json_int(params.get("SystemType")) else {
        return;
    };
    let enabled = json_bool(params.get("IsEnable")).unwrap_or(true);
    if let Some(pc) = ctx.progress_comp.as_deref_mut() {
        pc.info
            .set_key_int(&format!("enable_sys:{sys_id}"), i64::from(enabled));
        let _ = ctx.save_progress_dirty();
    }
    if enabled {
        let newly_unlocked = ctx.quest_comp.info.unlock_system(sys_id);
        push_func_open(ctx);
        if newly_unlocked {
            ctx.sink.push(
                FuncOpenUpdateNotify::MSG_ID,
                &FuncOpenUpdateNotify {
                    Silent: false,
                    Func: vec![Function {
                        Id: sys_id,
                        Flag: 2,
                    }],
                },
            );
            let _ = ctx.save_quest_dirty();
        }
    }
    ctx.sink.push(
        UpdateEnableSystemNotify::MSG_ID,
        &UpdateEnableSystemNotify {
            FuncInfo: vec![EnableSystemFuncInfo {
                FuncId: sys_id,
                IsOpen: enabled,
            }],
        },
    );
}

fn restore_persisted_enable_functions<S: PushSink + ?Sized>(ctx: &mut QuestContext<'_, S>) {
    let Some(pc) = ctx.progress_comp.as_deref() else {
        return;
    };
    let mut infos: Vec<EnableFunctionInfo> = Vec::new();
    let mut sys_infos: Vec<EnableSystemFuncInfo> = Vec::new();
    let mut enabled_tp_dungeons: Vec<i32> = Vec::new();
    let mut disabled_tp_dungeons: Vec<i32> = Vec::new();

    for entry in &pc.info.dynamic.ints {
        if let Some(sys_str) = entry.key.strip_prefix("enable_sys:")
            && let Ok(sys_id) = sys_str.parse::<i32>()
            && sys_id > 0
        {
            sys_infos.push(EnableSystemFuncInfo {
                FuncId: sys_id,
                IsOpen: entry.val != 0,
            });
            continue;
        }
        match entry.key.as_str() {
            "func:interactive_items" => infos.push(EnableFunctionInfo {
                Type: Some(EnableFunctionType::IinteractiveItems),
                IsEnable: entry.val != 0,
                FBParamList: None,
            }),
            "func:motor_radio_ui" => infos.push(EnableFunctionInfo {
                Type: Some(EnableFunctionType::MotorRadioUi),
                IsEnable: entry.val != 0,
                FBParamList: None,
            }),
            "func:tp_dungeon_all" => infos.push(EnableFunctionInfo {
                Type: Some(EnableFunctionType::TeleportDungeon),
                IsEnable: entry.val != 0,
                FBParamList: None,
            }),
            other => {
                if let Some(did_str) = other.strip_prefix("func:tp_dungeon:")
                    && let Ok(did) = did_str.parse::<i32>()
                    && did > 0
                {
                    if entry.val != 0 {
                        enabled_tp_dungeons.push(did);
                    } else {
                        disabled_tp_dungeons.push(did);
                    }
                }
            }
        }
    }
    if !enabled_tp_dungeons.is_empty() {
        infos.push(EnableFunctionInfo {
            Type: Some(EnableFunctionType::TeleportDungeon),
            IsEnable: true,
            FBParamList: Some(EnableFBParam {
                ParamIntList: enabled_tp_dungeons,
            }),
        });
    }
    if !disabled_tp_dungeons.is_empty() {
        infos.push(EnableFunctionInfo {
            Type: Some(EnableFunctionType::TeleportDungeon),
            IsEnable: false,
            FBParamList: Some(EnableFBParam {
                ParamIntList: disabled_tp_dungeons,
            }),
        });
    }
    if !infos.is_empty() {
        ctx.sink.push(
            UpdateEnableFunctionNotify::MSG_ID,
            &UpdateEnableFunctionNotify { FuncInfo: infos },
        );
    }
    if !sys_infos.is_empty() {
        ctx.sink.push(
            UpdateEnableSystemNotify::MSG_ID,
            &UpdateEnableSystemNotify {
                FuncInfo: sys_infos,
            },
        );
    }
}

fn apply_enable_function_action<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let Some(ty) = json_str(params.get("Type")) else {
        return Ok(());
    };
    match ty {
        "InteractiveItems" => {
            let enable = json_bool(params.get("Enable")).unwrap_or(true);
            record_progress_int(ctx, "func:interactive_items", i64::from(enable), false)?;
            ctx.sink.push(
                UpdateEnableFunctionNotify::MSG_ID,
                &UpdateEnableFunctionNotify {
                    FuncInfo: vec![EnableFunctionInfo {
                        Type: Some(EnableFunctionType::IinteractiveItems),
                        IsEnable: enable,
                        FBParamList: None,
                    }],
                },
            );
        }
        "MotorRadioUI" => {
            let enable = if let Some(dm) = params.get("DisplayMode").and_then(|v| v.as_object()) {
                json_str(dm.get("Type")) == Some("EnableAll")
            } else {
                json_bool(params.get("Enable")).unwrap_or(true)
            };
            record_progress_int(ctx, "func:motor_radio_ui", i64::from(enable), false)?;
            ctx.sink.push(
                UpdateEnableFunctionNotify::MSG_ID,
                &UpdateEnableFunctionNotify {
                    FuncInfo: vec![EnableFunctionInfo {
                        Type: Some(EnableFunctionType::MotorRadioUi),
                        IsEnable: enable,
                        FBParamList: None,
                    }],
                },
            );
        }
        "TeleportDungeon" => {
            let enable = json_bool(params.get("Enable")).unwrap_or(true);
            let dlist = parse_int_list(params.get("DungeonList"));
            if dlist.is_empty() {
                record_progress_int(ctx, "func:tp_dungeon_all", i64::from(enable), false)?;
            } else {
                for &did in &dlist {
                    record_progress_int(ctx, &format!("func:tp_dungeon:{did}"), i64::from(enable), false)?;
                }
            }
            ctx.sink.push(
                UpdateEnableFunctionNotify::MSG_ID,
                &UpdateEnableFunctionNotify {
                    FuncInfo: vec![EnableFunctionInfo {
                        Type: Some(EnableFunctionType::TeleportDungeon),
                        IsEnable: enable,
                        FBParamList: (!dlist.is_empty()).then_some(EnableFBParam {
                            ParamIntList: dlist,
                        }),
                    }],
                },
            );
        }
        _ => {
            if let Some(fid) = json_int(params.get("FunctionId")) {
                let enable = json_bool(params.get("Enable")).unwrap_or(true);
                let changed = if enable {
                    ctx.quest_comp.info.unlock_system(fid)
                } else {
                    remove_int_value(&mut ctx.quest_comp.info.unlocked_systems, fid)
                };
                if changed {
                    push_func_open(ctx);
                    if enable {
                        ctx.sink.push(
                            FuncOpenUpdateNotify::MSG_ID,
                            &FuncOpenUpdateNotify {
                                Silent: false,
                                Func: vec![Function { Id: fid, Flag: 2 }],
                            },
                        );
                    }
                    ctx.sink.push(
                        UpdateEnableSystemNotify::MSG_ID,
                        &UpdateEnableSystemNotify {
                            FuncInfo: vec![EnableSystemFuncInfo {
                                FuncId: fid,
                                IsOpen: enable,
                            }],
                        },
                    );
                }
            }
        }
    }
    Ok(())
}

fn teleport_player_from_action<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
    action_id: i32,
    is_flow_action: bool,
    flow_action_ctx: Option<&(String, i32, i32)>,
) {
    teleport_player_from_action_with_fade_hint(
        ctx,
        params,
        action_id,
        is_flow_action,
        flow_action_ctx,
        false,
    );
}

fn teleport_player_from_action_with_fade_hint<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
    action_id: i32,
    is_flow_action: bool,
    flow_action_ctx: Option<&(String, i32, i32)>,
    trailing_fade_out: bool,
) {
    let Some(inst_id) = ctx.scene.as_deref().map(|s| s.instance_id) else {
        return;
    };
    if ctx
        .scene
        .as_deref()
        .is_some_and(|s| s.pending_transition_instance_id.is_some())
    {
        // A scene transition (e.g. TeleportDungeon -> InitialSceneJoin) is already in flight;
        // do not mutate the outgoing scene's player coords or push a colliding TeleportNotify.
        return;
    }
    let mut pos_xyz = None;
    let mut rot_xyz = [0.0f32; 3];
    let mut resolved_gravity: Option<[f32; 3]> = None;

    if let Some(tp_cfg) = params.get("TelePortConfig") {
        let Some(tp_obj) = tp_cfg.as_object() else {
            return;
        };
        let tp_type = json_int(tp_obj.get("Type")).unwrap_or(0);
        if tp_type == 0 {
            if let Some(tp) = tp_obj.get("TargetPos")
                && let Some(tp_map) = tp.as_object()
                && let Some(vec) = parse_vector_pos(Some(tp))
            {
                pos_xyz = Some(vec);
                rot_xyz[2] = json_float(tp_map.get("A")).unwrap_or(0.0);
            }
        } else if tp_type == 1 {
            if let Some(Value::Array(arr)) = tp_obj.get("EntityIds")
                && let Some(first) = arr.first()
                && let Some(eid) = json_i64(Some(first))
                && let Some(cfg) = ctx.assets.find_level_entity(inst_id, eid)
                && let Some((lifted_pos, entity_rot, _)) =
                    lifted_entity_marker_pose(ctx.assets, inst_id, &cfg)
            {
                pos_xyz = Some(lifted_pos);
                rot_xyz = entity_rot;
            }
        } else if tp_type == 2
            && let Some(eid) = json_i64(tp_obj.get("GravityAndPosEntityId"))
            && let Some(cfg) = ctx.assets.find_level_entity(inst_id, eid)
            && let Some((lifted_pos, entity_rot, gres)) =
                lifted_entity_marker_pose(ctx.assets, inst_id, &cfg)
        {
            pos_xyz = Some(lifted_pos);
            rot_xyz = entity_rot;
            if gres.configured {
                resolved_gravity = Some(gres.dir);
                if let Some(scene) = ctx.scene.as_deref_mut() {
                    let role_nid = scene.current_role_entity_id();
                    if let Some(storage) = scene.entity_mut(role_nid) {
                        storage.world_item.gravity =
                            Some(crate::component::entity::small::GravityComponent {
                                location: gres.dir,
                            });
                    }
                }
            }
        } else if tp_type == 3 {
            let cur_pos = ctx
                .scene
                .as_deref()
                .and_then(|s| s.entity(s.current_role_entity_id()).and_then(|e| e.position))
                .map(|p| p.location)
                .unwrap_or([0.0; 3]);
            let resolved = ctx
                .scene
                .as_deref()
                .and_then(|s| {
                    crate::helpers::role::find_active_resurrection_point(s, ctx.assets, cur_pos, true)
                })
                .or_else(|| {
                    tp_obj
                        .get("FinalSafePosEntityId")
                        .or_else(|| tp_obj.get("SafePositionEntityId"))
                        .and_then(|v| json_i64(Some(v)))
                        .and_then(|eid| ctx.assets.find_level_entity(inst_id, eid))
                        .and_then(|cfg| lifted_entity_marker_pose(ctx.assets, inst_id, &cfg))
                        .map(|(p, r, g)| (p, r, g.configured.then_some(g.dir)))
                })
                .or_else(|| {
                    ctx.scene.as_deref().and_then(|s| {
                        crate::helpers::role::find_active_resurrection_point(
                            s,
                            ctx.assets,
                            cur_pos,
                            false,
                        )
                    })
                });
            if let Some((lifted_pos, entity_rot, grav_opt)) = resolved {
                pos_xyz = Some(lifted_pos);
                rot_xyz = entity_rot;
                if let Some(g) = grav_opt {
                    resolved_gravity = Some(g);
                    if let Some(scene) = ctx.scene.as_deref_mut() {
                        let role_nid = scene.current_role_entity_id();
                        if let Some(storage) = scene.entity_mut(role_nid) {
                            storage.world_item.gravity =
                                Some(crate::component::entity::small::GravityComponent {
                                    location: g,
                                });
                        }
                    }
                }
            }
        }
    } else if let Some(pos_val) = params.get("Pos") {
        if let Some(pos_map) = pos_val.as_object()
            && let Some(vec) = parse_vector_pos(Some(pos_val))
        {
            pos_xyz = Some(vec);
            rot_xyz[2] = json_float(pos_map.get("A")).unwrap_or(0.0);
        }
    } else {
        return;
    }

    let Some(pos) = pos_xyz else {
        return;
    };
    if let Some(scene) = ctx.scene.as_deref_mut() {
        if let Some(pc) = ctx.progress_comp.as_deref_mut() {
            crate::helpers::role::dismount_active_vehicle_with_dirty(
                ctx.sink,
                Some(scene),
                pc,
                ctx.assets,
                ctx.fs,
                ctx.basic_comp.player_id,
                ctx.dirty_saves.as_deref_mut(),
            );
        }
        scene.arm_teleport_fall_immunity(crate::scene::now_millis(), 6_000);
        scene.flow_teleported_player = true;
    }
    let _ = clear_active_air_passages(ctx, None);
    if update_player_scene_state(ctx, pos, Some(rot_xyz)).is_err() {
        return;
    }
    if let Some(scene) = ctx.scene.as_deref_mut() {
        crate::helpers::quest_engine::triggers::sync_teleport_range_states_after_teleport(
            scene,
            ctx.assets,
            pos,
        );
    }

    let explicit_disable_auto_fade = params
        .get("DisableAutoFadeInScreen")
        .or_else(|| params.get("DisableAutoFade"))
        .or_else(|| {
            params.get("TelePortConfig").and_then(|tp| {
                tp.get("DisableAutoFadeInScreen")
                    .or_else(|| tp.get("DisableAutoFade"))
            })
        })
        .and_then(Value::as_bool);
    let _online_precise_transport =
        json_bool(params.get("OnlinePreciseTransport")).unwrap_or(false);
    let has_teammate_tp_cfg = params
        .get("TeammateTeleportConfig")
        .is_some_and(Value::is_object);
    let transition_option = parse_transition_option_pb(
        params.get("TransitionOption").or_else(|| {
            params
                .get("TelePortConfig")
                .and_then(|tp| tp.get("TransitionOption"))
        }),
    );
    let black_screen_or_fade_out = trailing_fade_out
        || ctx.scene.as_deref().is_some_and(|s| {
            s.client_black_screen_open
                || s.has_any_active_blocking_flow()
                || crate::helpers::quest_engine::has_upcoming_tree_fade_out(
                    ctx.assets,
                    ctx.quest_comp,
                    ctx.progress_comp.as_deref(),
                    s,
                )
        });
    let disable_auto_fade = explicit_disable_auto_fade
        .unwrap_or_else(|| transition_option.is_none() && black_screen_or_fade_out);
    if has_teammate_tp_cfg
        && let Some(scene) = ctx.scene.as_deref_mut()
    {
        for p in scene.instance.players.iter_mut().skip(1) {
            p.location = pos;
            p.rotation = rot_xyz;
        }
    }

    let mut notify = TeleportNotify {
        MapId: ctx.assets.resolve_map_config_id(inst_id),
        Pos: Some(Vector {
            X: pos[0],
            Y: pos[1],
            Z: pos[2],
        }),
        Rot: Some(Vector {
            X: rot_xyz[0],
            Y: rot_xyz[1],
            Z: rot_xyz[2],
        }),
        Gravity: resolved_gravity
            .or_else(|| gravity::gravity_from_rotation(rot_xyz))
            .map(|g| Vector {
                X: g[0],
                Y: g[1],
                Z: g[2],
            }),
        Reason: Some(TeleportReason::Action),
        TransitionOption: transition_option,
        DisableAutoFade: disable_auto_fade,
        ..Default::default()
    };
    let resolved_flow_ctx = flow_action_ctx
        .filter(|(name, _, _)| !name.is_empty())
        .map(|(name, flow_id, state_id)| (name.as_str(), *flow_id, *state_id))
        .or_else(|| {
            ctx.scene.as_deref().and_then(|scene| {
                (!scene.active_flow_list_name.is_empty()).then_some((
                    scene.active_flow_list_name.as_str(),
                    scene.active_flow_id,
                    scene.active_flow_state_id,
                ))
            })
        });
    if is_flow_action
        && action_id > 0
        && let Some((flow_list_name, flow_id, state_id)) = resolved_flow_ctx
    {
        notify.Reason = Some(TeleportReason::FlowAction);
        notify.GameCtx = Some(GameCtxPb {
            CtxType: Some(GameCtxType::FlowActionCtx),
            CtxInfo: Some(GameCtxPbCtxInfoOneof::FlowAction(FlowActionCtxPb {
                FlowListName: flow_list_name.as_bytes().to_vec(),
                FlowId: flow_id,
                StateId: state_id,
                ActionId: action_id,
            })),
        });
    }
    if !is_flow_action
        && ctx
            .scene
            .as_deref_mut()
            .is_some_and(|s| s.take_matching_login_prepositioned_pos(pos))
    {
        return;
    }
    push_teleport_notify(ctx, &notify);
}

pub fn apply_quest_rollback_teleport<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    pos: [f32; 3],
    rot_opt: Option<[f32; 3]>,
    grav_opt: Option<[f32; 3]>,
) -> io::Result<()> {
    let inst_id = match ctx.scene.as_deref_mut() {
        Some(scene) => {
            if let Some(pc) = ctx.progress_comp.as_deref_mut() {
                crate::helpers::role::dismount_active_vehicle_with_dirty(
                    ctx.sink,
                    Some(scene),
                    pc,
                    ctx.assets,
                    ctx.fs,
                    ctx.basic_comp.player_id,
                    ctx.dirty_saves.as_deref_mut(),
                );
            }
            scene.arm_teleport_fall_immunity(crate::scene::now_millis(), 6_000);
            if let Some(g) = grav_opt {
                scene.set_current_role_gravity(g);
            }
            scene.instance_id
        }
        None => return Ok(()),
    };
    let _ = clear_active_air_passages(ctx, None);
    let rot = rot_opt.unwrap_or([0.0, 0.0, 0.0]);
    update_player_scene_state(ctx, pos, Some(rot))?;
    if let Some(scene) = ctx.scene.as_deref_mut() {
        crate::helpers::quest_engine::triggers::sync_teleport_range_states_after_teleport(
            scene,
            ctx.assets,
            pos,
        );
    }
    let notify = TeleportNotify {
        MapId: ctx.assets.resolve_map_config_id(inst_id),
        Pos: Some(Vector {
            X: pos[0],
            Y: pos[1],
            Z: pos[2],
        }),
        Rot: Some(Vector {
            X: rot[0],
            Y: rot[1],
            Z: rot[2],
        }),
        Gravity: grav_opt.map(|g| Vector {
            X: g[0],
            Y: g[1],
            Z: g[2],
        }),
        Reason: Some(TeleportReason::BtRollbackFailed),
        ..Default::default()
    };
    tracing::info!(
        target: "quest_actions",
        "rollback teleport player {} -> inst {} pos=({:.1}, {:.1}, {:.1})",
        ctx.basic_comp.player_id,
        inst_id,
        pos[0],
        pos[1],
        pos[2]
    );
    push_teleport_notify(ctx, &notify);
    Ok(())
}

fn resolve_target_entity_var_cfg_id<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    callbacks: &ActionCallbacks<'_, S>,
    owner_id: i32,
    var_obj: &Map<String, Value>,
) -> Option<i32> {
    let src = json_str(var_obj.get("Source")).unwrap_or("Self");
    if src == "Other" {
        if json_str(var_obj.get("RefType")).unwrap_or("Entity") == "Entity" {
            return json_int(var_obj.get("RefId")).filter(|&id| id > 0);
        }
        return None;
    }
    if src == "Self" && owner_id <= 0 {
        if callbacks.self_entity_config_id > 0 {
            return Some(callbacks.self_entity_config_id);
        }
        return ctx
            .scene
            .as_deref()
            .and_then(|sc| {
                (sc.active_flow_owner_entity_id != 0)
                    .then(|| sc.entity(sc.active_flow_owner_entity_id).map(|e| e.config.config_id))
                    .flatten()
            })
            .filter(|&id| id > 0);
    }
    None
}

fn persist_and_emit_entity_var<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    target_cfg_id: i32,
    var_name: &str,
    var_define: &VarDefinePb,
) {
    if target_cfg_id <= 0 || var_name.is_empty() {
        return;
    }
    if let Some(pc) = ctx.progress_comp.as_deref_mut() {
        let ov_key = format!("ent_var:{target_cfg_id}:{var_name}");
        match &var_define.Value {
            Some(VarDefinePbValueOneof::Boolean(b)) => {
                pc.info.set_key_int(&ov_key, i64::from(*b));
            }
            Some(VarDefinePbValueOneof::Int(iv)) => {
                pc.info.set_key_int(&ov_key, *iv);
            }
            Some(VarDefinePbValueOneof::String(bytes)) => {
                pc.info.set_key_str(&ov_key, &String::from_utf8_lossy(bytes));
            }
            Some(VarDefinePbValueOneof::Float(fv)) => {
                pc.info.set_key_str(&ov_key, &fv.to_string());
            }
            _ => {}
        }
        let _ = ctx.save_progress_dirty();
    }
    let Some(scene) = ctx.scene.as_deref() else {
        return;
    };
    let should_spawn = scene.find_entity_net_id_by_config_id(target_cfg_id).is_none()
        && ctx
            .assets
            .find_level_entity(scene.instance_id, i64::from(target_cfg_id))
            .is_some_and(|lcfg| {
                let is_var_mgr = ctx
                    .assets
                    .find_blueprint_config(&lcfg.BlueprintType)
                    .is_some_and(|bp| {
                        bp.EntityType
                            == sonoro_gamesv_data::tables::blueprint_config::EntityType::VarManager
                    });
                let has_pinned_var_comp = lcfg
                    .ComponentsData
                    .VarComponent
                    .as_ref()
                    .is_some_and(|vc| !vc.Disabled.unwrap_or(false) && !vc.Vars.is_empty())
                    && lcfg
                        .ComponentsData
                        .BaseInfoComponent
                        .as_ref()
                        .and_then(|bi| bi.NotAllowHidedByTargetRange)
                        == Some(true);
                is_var_mgr || has_pinned_var_comp
            });
    if should_spawn {
        ensure_quest_entity_spawned(ctx, target_cfg_id);
    }
    let Some(scene) = ctx.scene.as_deref_mut() else {
        return;
    };
    let net_ids: Vec<i64> = scene
        .entities
        .iter()
        .filter(|s| s.config.config_id == target_cfg_id)
        .map(|s| s.net_id)
        .collect();
    let var_key = var_name.as_bytes().to_vec();
    for net_id in net_ids {
        if let Some(storage) = scene.entity_mut(net_id) {
            storage
                .world_item
                .entity_vars
                .get_or_insert_with(BTreeMap::new)
                .insert(var_key.clone(), var_define.clone());
        }
        ctx.sink.push(
            EntityVarUpdateNotify::MSG_ID,
            &EntityVarUpdateNotify {
                EntityId: net_id,
                VarName: var_key.clone(),
                VarDefine: Some(var_define.clone()),
            },
        );
    }
}

fn emit_var_changed<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &mut ActionCallbacks<'_, S>,
    owner_id: i32,
    var_name: &str,
    var_define: VarDefinePb,
    is_global: bool,
    target_entity_cfg_id: Option<i32>,
) -> io::Result<()> {
    if let Some(target_cfg_id) = target_entity_cfg_id {
        persist_and_emit_entity_var(ctx, target_cfg_id, var_name, &var_define);
    }
    if is_global {
        let mut entries = BTreeMap::new();
        entries.insert(var_name.as_bytes().to_vec(), var_define.clone());
        ctx.sink.push(
            PlayerVarNotify::MSG_ID,
            &PlayerVarNotify { VarInfos: entries },
        );
    }
    if owner_id > 0 && target_entity_cfg_id.is_none() {
        if let Some(deferred) = callbacks.deferred_bt_vars.as_deref_mut() {
            deferred.push(DeferredBtVar {
                bt_type: callbacks.bt_type,
                owner_id,
                var_name: var_name.to_string(),
                var_define,
            });
        } else {
            ctx.sink.push(
                BtVarUpdateNotify::MSG_ID,
                &BtVarUpdateNotify {
                    TreeOwnerId: owner_id,
                    TreeIncId: crate::helpers::quest_types::bt_tree_inc_id(
                        callbacks.bt_type,
                        owner_id,
                    ),
                    VarName: var_name.as_bytes().to_vec(),
                    VarDefine: Some(var_define),
                },
            );
        }
    }
    if let Some(cb) = callbacks.on_var_changed {
        cb(ctx, owner_id, var_name)?;
    }
    ctx.save_quest_dirty()
}

fn persist_global_var_int<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    name: &str,
    val: i64,
) {
    if let Some(pc) = ctx.progress_comp.as_deref_mut() {
        pc.info.set_key_int(&format!("var:{name}"), val);
        let _ = ctx.save_progress_dirty();
    }
}

fn persist_global_var_str<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    name: &str,
    val: &str,
) {
    if let Some(pc) = ctx.progress_comp.as_deref_mut() {
        pc.info.set_key_str(&format!("var:{name}"), val);
        let _ = ctx.save_progress_dirty();
    }
}

fn resolve_var_write_keys<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    callbacks: &ActionCallbacks<'_, S>,
    owner_id: i32,
    var_obj: &Map<String, Value>,
    base_name: &str,
) -> (String, Option<String>, bool) {
    let src = json_str(var_obj.get("Source")).unwrap_or("Self");
    let is_global = src == "Global";
    if is_global {
        return (base_name.to_string(), None, true);
    }
    let mut store_key = scoped_var_key_with_bt(
        ctx.scene.as_deref(),
        callbacks.bt_type,
        owner_id,
        var_obj,
        base_name,
    )
    .unwrap_or_else(|| base_name.to_string());
    let mut mirror_key = None;
    if src == "Self" && owner_id <= 0 {
        let self_cfg_id = if callbacks.self_entity_config_id > 0 {
            callbacks.self_entity_config_id
        } else if let Some(sc) = ctx.scene.as_deref()
            && sc.active_flow_owner_entity_id != 0
        {
            sc.entity(sc.active_flow_owner_entity_id)
                .map_or(0, |e| e.config.config_id)
        } else {
            0
        };
        if self_cfg_id > 0 {
            let entity_key = format!("Entity:{self_cfg_id}:{base_name}");
            if store_key == base_name {
                store_key = entity_key;
            } else if store_key != entity_key {
                mirror_key = Some(entity_key);
            }
        }
    }
    (store_key, mirror_key, false)
}

#[allow(clippy::too_many_arguments)]
fn write_set_var_int_and_emit<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &mut ActionCallbacks<'_, S>,
    owner_id: i32,
    base_name: &str,
    store_key: &str,
    iv: i32,
    raw_i64: i64,
    is_global: bool,
    target_entity_cfg_id: Option<i32>,
) -> io::Result<()> {
    ctx.quest_comp.info.set_var_int(store_key, iv);
    if !ctx.quest_comp.info.get_var_str(store_key).is_empty() {
        ctx.quest_comp.info.set_var_str(store_key, "");
    }
    if is_global && let Some(pc) = ctx.progress_comp.as_deref_mut() {
        let gk = format!("var:{base_name}");
        pc.info.set_key_int(&gk, raw_i64);
        if !pc.info.get_key_str(&gk).is_empty() {
            pc.info.set_key_str(&gk, "");
        }
        let _ = ctx.save_progress_dirty();
    }
    emit_var_changed(
        ctx,
        callbacks,
        owner_id,
        base_name,
        VarDefinePb {
            VarType: 1,
            Value: Some(VarDefinePbValueOneof::Int(raw_i64)),
        },
        is_global,
        target_entity_cfg_id,
    )
}

#[allow(clippy::too_many_arguments)]
fn write_set_var_float_and_emit<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &mut ActionCallbacks<'_, S>,
    owner_id: i32,
    base_name: &str,
    store_key: &str,
    f: f64,
    is_global: bool,
    target_entity_cfg_id: Option<i32>,
) -> io::Result<()> {
    let f = if f.is_finite() { f } else { 0.0 };
    let iv = f.round().clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32;
    let f_str = f.to_string();
    ctx.quest_comp.info.set_var_int(store_key, iv);
    ctx.quest_comp.info.set_var_str(store_key, &f_str);
    if is_global {
        let scaled = (f * 1000.0)
            .round()
            .clamp(i64::MIN as f64, i64::MAX as f64) as i64;
        if let Some(pc) = ctx.progress_comp.as_deref_mut() {
            let gk = format!("var:{base_name}");
            pc.info.set_key_int(&gk, scaled);
            pc.info.set_key_str(&gk, &f_str);
            let _ = ctx.save_progress_dirty();
        }
    }
    emit_var_changed(
        ctx,
        callbacks,
        owner_id,
        base_name,
        VarDefinePb {
            VarType: 3,
            Value: Some(VarDefinePbValueOneof::Float(f as f32)),
        },
        is_global,
        target_entity_cfg_id,
    )
}

fn apply_set_var<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &mut ActionCallbacks<'_, S>,
    owner_id: i32,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let Some(left) = params.get("VarLeft").and_then(|v| v.as_object()) else {
        return Ok(());
    };
    let Some(base_name) = resolve_var_name(left) else {
        return Ok(());
    };
    let Some(right_val) = params.get("VarRight") else {
        return Ok(());
    };
    let Some(right) = right_val.as_object() else {
        return Ok(());
    };

    let left_is_float = json_str(left.get("Type")) == Some("Float");
    let target_entity_cfg_id = resolve_target_entity_var_cfg_id(ctx, callbacks, owner_id, left);
    let (store_key, mirror_key, is_global) =
        resolve_var_write_keys(ctx, callbacks, owner_id, left, base_name);

    if let Some(val) = right.get("Value") {
        match val {
            Value::Bool(b) => {
                ctx.quest_comp.info.set_var_bool(&store_key, *b);
                ctx.quest_comp.info.set_var_int(&store_key, i32::from(*b));
                if let Some(mk) = &mirror_key {
                    ctx.quest_comp.info.set_var_bool(mk, *b);
                    ctx.quest_comp.info.set_var_int(mk, i32::from(*b));
                }
                if is_global {
                    persist_global_var_int(ctx, base_name, i64::from(*b));
                }
                emit_var_changed(
                    ctx,
                    callbacks,
                    owner_id,
                    base_name,
                    VarDefinePb {
                        VarType: 0,
                        Value: Some(VarDefinePbValueOneof::Boolean(*b)),
                    },
                    is_global,
                    target_entity_cfg_id,
                )?;
            }
            Value::Number(n) => {
                if !left_is_float && let Some(i) = n.as_i64() {
                    let iv = i.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
                    if let Some(mk) = &mirror_key {
                        ctx.quest_comp.info.set_var_int(mk, iv);
                        if !ctx.quest_comp.info.get_var_str(mk).is_empty() {
                            ctx.quest_comp.info.set_var_str(mk, "");
                        }
                    }
                    write_set_var_int_and_emit(
                        ctx,
                        callbacks,
                        owner_id,
                        base_name,
                        &store_key,
                        iv,
                        i,
                        is_global,
                        target_entity_cfg_id,
                    )?;
                } else if let Some(f) = n.as_f64() {
                    if let Some(mk) = &mirror_key {
                        let f = if f.is_finite() { f } else { 0.0 };
                        let iv = f.round().clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32;
                        ctx.quest_comp.info.set_var_int(mk, iv);
                        ctx.quest_comp.info.set_var_str(mk, &f.to_string());
                    }
                    write_set_var_float_and_emit(
                        ctx,
                        callbacks,
                        owner_id,
                        base_name,
                        &store_key,
                        f,
                        is_global,
                        target_entity_cfg_id,
                    )?;
                }
            }
            Value::String(s) => {
                ctx.quest_comp.info.set_var_str(&store_key, s);
                if let Some(mk) = &mirror_key {
                    ctx.quest_comp.info.set_var_str(mk, s);
                }
                if is_global {
                    persist_global_var_str(ctx, base_name, s);
                }
                emit_var_changed(
                    ctx,
                    callbacks,
                    owner_id,
                    base_name,
                    VarDefinePb {
                        VarType: 2,
                        Value: Some(VarDefinePbValueOneof::String(s.as_bytes().to_vec())),
                    },
                    is_global,
                    target_entity_cfg_id,
                )?;
            }
            _ => {}
        }
    } else if json_str(right.get("Source")) == Some("System") {
        let val_f = crate::helpers::condition::eval_system_var(
            &ctx.make_eval_context_for_bt(callbacks.bt_type, owner_id),
            right,
        )
        .unwrap_or(0.0);
        if left_is_float {
            if let Some(mk) = &mirror_key {
                let f = if val_f.is_finite() { val_f } else { 0.0 };
                let iv = f.round().clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32;
                ctx.quest_comp.info.set_var_int(mk, iv);
                ctx.quest_comp.info.set_var_str(mk, &f.to_string());
            }
            write_set_var_float_and_emit(
                ctx,
                callbacks,
                owner_id,
                base_name,
                &store_key,
                val_f,
                is_global,
                target_entity_cfg_id,
            )?;
        } else {
            let iv = val_f.round() as i32;
            if let Some(mk) = &mirror_key {
                ctx.quest_comp.info.set_var_int(mk, iv);
                if !ctx.quest_comp.info.get_var_str(mk).is_empty() {
                    ctx.quest_comp.info.set_var_str(mk, "");
                }
            }
            write_set_var_int_and_emit(
                ctx,
                callbacks,
                owner_id,
                base_name,
                &store_key,
                iv,
                i64::from(iv),
                is_global,
                target_entity_cfg_id,
            )?;
        }
    } else if let Some(src_name) = resolve_var_name(right) {
        let src_type = json_str(right.get("Type")).unwrap_or("");
        let src_is_global = json_str(right.get("Source")) == Some("Global");
        if src_type == "String" {
            let sk = scoped_var_key_with_bt(ctx.scene.as_deref(), callbacks.bt_type, owner_id, right, src_name)
                .unwrap_or_else(|| src_name.to_string());
            let s1 = ctx.quest_comp.info.get_var_str(&sk);
            let sv = if !s1.is_empty() {
                s1.to_string()
            } else if callbacks.bt_type == BtType::BtTypeLevelPlay
                && owner_id > 0
                && !src_is_global
                && !ctx
                    .quest_comp
                    .info
                    .get_var_str(&format!("Self:{owner_id}:{src_name}"))
                    .is_empty()
            {
                ctx.quest_comp
                    .info
                    .get_var_str(&format!("Self:{owner_id}:{src_name}"))
                    .to_string()
            } else if src_is_global
                && let Some(ps) = ctx
                    .progress_comp
                    .as_deref()
                    .map(|pc| pc.info.get_key_str(&format!("var:{src_name}")))
                    .filter(|s| !s.is_empty())
            {
                ps.to_string()
            } else {
                ctx.quest_comp.info.get_var_str(src_name).to_string()
            };
            ctx.quest_comp.info.set_var_str(&store_key, &sv);
            if let Some(mk) = &mirror_key {
                ctx.quest_comp.info.set_var_str(mk, &sv);
            }
            if is_global {
                persist_global_var_str(ctx, base_name, &sv);
            }
            emit_var_changed(
                ctx,
                callbacks,
                owner_id,
                base_name,
                VarDefinePb {
                    VarType: 2,
                    Value: Some(VarDefinePbValueOneof::String(sv.into_bytes())),
                },
                is_global,
                target_entity_cfg_id,
            )?;
        } else if left_is_float || src_type == "Float" {
            let eval_ctx = ctx.make_eval_context_for_bt(callbacks.bt_type, owner_id);
            let fv = crate::helpers::condition::resolve_var_float(&eval_ctx, Some(right_val));
            if let Some(mk) = &mirror_key {
                let f = if fv.is_finite() { fv } else { 0.0 };
                let iv = f.round().clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32;
                ctx.quest_comp.info.set_var_int(mk, iv);
                ctx.quest_comp.info.set_var_str(mk, &f.to_string());
            }
            write_set_var_float_and_emit(
                ctx,
                callbacks,
                owner_id,
                base_name,
                &store_key,
                fv,
                is_global,
                target_entity_cfg_id,
            )?;
        } else {
            let iv = resolve_var_int_for_bt(ctx, callbacks.bt_type, owner_id, Some(right_val));
            if let Some(mk) = &mirror_key {
                ctx.quest_comp.info.set_var_int(mk, iv);
                if !ctx.quest_comp.info.get_var_str(mk).is_empty() {
                    ctx.quest_comp.info.set_var_str(mk, "");
                }
            }
            write_set_var_int_and_emit(
                ctx,
                callbacks,
                owner_id,
                base_name,
                &store_key,
                iv,
                i64::from(iv),
                is_global,
                target_entity_cfg_id,
            )?;
        }
    }
    Ok(())
}

fn apply_calculate_var<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &mut ActionCallbacks<'_, S>,
    owner_id: i32,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let Some(res_obj) = params.get("Result").and_then(|v| v.as_object()) else {
        return Ok(());
    };
    let Some(base_name) = resolve_var_name(res_obj) else {
        return Ok(());
    };
    let target_entity_cfg_id = resolve_target_entity_var_cfg_id(ctx, callbacks, owner_id, res_obj);
    let (store_key, mirror_key, is_global) =
        resolve_var_write_keys(ctx, callbacks, owner_id, res_obj, base_name);

    let op = json_str(params.get("Op")).unwrap_or("Add");
    let is_float = json_str(res_obj.get("Type")) == Some("Float")
        || params
            .get("Var1")
            .and_then(Value::as_object)
            .and_then(|v| json_str(v.get("Type")))
            == Some("Float")
        || params
            .get("Var2")
            .and_then(Value::as_object)
            .and_then(|v| json_str(v.get("Type")))
            == Some("Float");
    if is_float {
        let eval_ctx = ctx.make_eval_context_for_bt(callbacks.bt_type, owner_id);
        let f1 = crate::helpers::condition::resolve_var_float(&eval_ctx, params.get("Var1"));
        let f2 = crate::helpers::condition::resolve_var_float(&eval_ctx, params.get("Var2"));
        let out_f = match op {
            "Add" => f1 + f2,
            "Sub" => f1 - f2,
            "Mul" | "Mut" => f1 * f2,
            "Div" if f2.abs() > f64::EPSILON => f1 / f2,
            _ => f1,
        };
        if let Some(mk) = &mirror_key {
            let f = if out_f.is_finite() { out_f } else { 0.0 };
            let iv = f.round().clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32;
            ctx.quest_comp.info.set_var_int(mk, iv);
            ctx.quest_comp.info.set_var_str(mk, &f.to_string());
        }
        return write_set_var_float_and_emit(
            ctx,
            callbacks,
            owner_id,
            base_name,
            &store_key,
            out_f,
            is_global,
            target_entity_cfg_id,
        );
    }

    let v1 = resolve_var_int_for_bt(ctx, callbacks.bt_type, owner_id, params.get("Var1"));
    let v2 = resolve_var_int_for_bt(ctx, callbacks.bt_type, owner_id, params.get("Var2"));
    let out = match op {
        "Add" => v1.saturating_add(v2),
        "Sub" => v1.saturating_sub(v2),
        "Mul" | "Mut" => v1.saturating_mul(v2),
        "Div" if v2 != 0 => v1.saturating_div(v2),
        _ => v1,
    };

    if let Some(mk) = &mirror_key {
        ctx.quest_comp.info.set_var_int(mk, out);
        if !ctx.quest_comp.info.get_var_str(mk).is_empty() {
            ctx.quest_comp.info.set_var_str(mk, "");
        }
    }
    write_set_var_int_and_emit(
        ctx,
        callbacks,
        owner_id,
        base_name,
        &store_key,
        out,
        i64::from(out),
        is_global,
        target_entity_cfg_id,
    )
}

/// Returns true if `lcfg` or its template carries a trigger or QTE component whose client
/// range trigger still fires even when spawned with `IsVisible = false`.
pub fn is_trigger_or_qte_entity(assets: &Assets, lcfg: &LevelEntityConfig) -> bool {
    let has_in_comps =
        |c: &sonoro_gamesv_data::tables::entity_components::components::Components| {
            c.TriggerComponent.is_some()
                || c.has_extra(sonoro_gamesv_data::tables::entity_components::extra::ExtraKind::ClientTriggerComponent)
                || c.has_extra(sonoro_gamesv_data::tables::entity_components::extra::ExtraKind::LevelQteComponent)
        };
    if has_in_comps(&lcfg.ComponentsData) {
        return true;
    }
    assets
        .find_template_config(&lcfg.BlueprintType)
        .is_some_and(|tpl| has_in_comps(&tpl.ComponentsData))
}

/// Returns true if `lcfg` or its template carries a `LevelQteComponent`.
pub fn is_qte_entity(assets: &Assets, lcfg: &LevelEntityConfig) -> bool {
    let has_qte = |c: &sonoro_gamesv_data::tables::entity_components::components::Components| {
        c.has_extra(sonoro_gamesv_data::tables::entity_components::extra::ExtraKind::LevelQteComponent)
    };
    if has_qte(&lcfg.ComponentsData) {
        return true;
    }
    assets
        .find_template_config(&lcfg.BlueprintType)
        .is_some_and(|tpl| has_qte(&tpl.ComponentsData))
}

/// Splits an `AwakeEntity` action into `(non_qte_ids, qte_ids)` when it awakens at least one QTE entity.
fn split_awake_entity_qte_ids(
    assets: &Assets,
    map_id: i32,
    act: &Value,
) -> Option<(Vec<i32>, Vec<i32>)> {
    let obj = act.as_object()?;
    if json_str(obj.get("Name")) != Some("AwakeEntity") {
        return None;
    }
    let params = obj.get("Params").and_then(Value::as_object)?;
    let mut ids = Vec::new();
    if let Some(eid) = json_int(params.get("EntityId"))
        && eid > 0
    {
        ids.push(eid);
    }
    for eid in parse_int_list(params.get("EntityIds")) {
        if eid > 0 && !ids.contains(&eid) {
            ids.push(eid);
        }
    }
    let mut non_qte_ids = Vec::new();
    let mut qte_ids = Vec::new();
    for eid in ids {
        if assets
            .find_level_entity(map_id, i64::from(eid))
            .is_some_and(|cfg| is_qte_entity(assets, &cfg))
        {
            qte_ids.push(eid);
        } else {
            non_qte_ids.push(eid);
        }
    }
    (!qte_ids.is_empty()).then_some((non_qte_ids, qte_ids))
}

/// Returns true if `act` is an `AwakeEntity` action whose target IDs are all QTE entities.
pub fn action_awakens_only_qte_entities(assets: &Assets, map_id: i32, act: &Value) -> bool {
    split_awake_entity_qte_ids(assets, map_id, act)
        .is_some_and(|(non_qte_ids, qte_ids)| non_qte_ids.is_empty() && !qte_ids.is_empty())
}

fn flow_has_dialogue_or_cutscene(
    assets: &Assets,
    flow_name: &str,
    flow_id: i32,
    state_id: i32,
) -> bool {
    let Ok(Some(state_val)) = assets.flow_states.get_flow_state(flow_name, flow_id, state_id) else {
        return false;
    };
    let Some(Value::Array(acts)) = state_val.get("Actions") else {
        return false;
    };
    if acts.iter().any(|act| {
        !is_action_disabled(act)
            && matches!(
                act.get("Name").and_then(Value::as_str),
                Some("PlayMovie" | "PlaySequence")
            )
    }) {
        return true;
    }
    let is_hud_level_d = acts.iter().any(|act| {
        !is_action_disabled(act)
            && act.get("Name").and_then(Value::as_str) == Some("SetPlotMode")
            && act
                .get("Params")
                .and_then(|p| p.get("Mode"))
                .and_then(Value::as_str)
                == Some("LevelD")
    });
    if is_hud_level_d {
        return false;
    }
    acts.iter().any(|act| {
        !is_action_disabled(act) && act.get("Name").and_then(Value::as_str) == Some("ShowTalk")
    })
}

/// Pre-spawns a post-boundary flow entity in a hidden state so UE4 finishes loading it
/// during cutscene setup without rendering it prematurely or timing out on `FlowActionAwakeEntity`.
pub fn ensure_quest_entity_pre_spawned_hidden<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    entity_config_id: i32,
) {
    ensure_quest_entity_pre_spawned_hidden_inner(ctx, entity_config_id, false);
}

pub fn ensure_quest_entity_pre_spawned_hidden_for_flow<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    entity_config_id: i32,
) {
    ensure_quest_entity_pre_spawned_hidden_inner(ctx, entity_config_id, true);
}

fn ensure_quest_entity_pre_spawned_hidden_inner<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    entity_config_id: i32,
    allow_if_quest_hidden: bool,
) {
    if ctx.scene.is_none() || entity_config_id <= 0 {
        return;
    }
    if ctx.quest_comp.info.has_opened_chest(entity_config_id) {
        return;
    }
    let map_id = ctx.scene.as_deref().map_or(0, |s| s.instance_id);
    let multi_map = is_multi_map_entity(ctx.assets, i64::from(entity_config_id));
    if !allow_if_quest_hidden
        && ctx
            .quest_comp
            .info
            .is_entity_hidden_in_map(map_id, entity_config_id, multi_map)
    {
        return;
    }
    {
        let scene = ctx.scene.as_deref().expect("checked");
        if scene
            .entities
            .iter()
            .any(|s| s.config.config_id == entity_config_id)
        {
            return;
        }
        if let Some(entity_cfg) = ctx
            .assets
            .find_level_entity(scene.instance_id, i64::from(entity_config_id))
        {
            if !entity_data_layers_active(
                ctx.assets,
                &ctx.quest_comp.info,
                scene.instance_id,
                &entity_cfg,
            ) {
                return;
            }
            if is_trigger_or_qte_entity(ctx.assets, &entity_cfg) {
                return;
            }
        }
    }
    let spawned = {
        let scene = ctx.scene.as_deref_mut().expect("checked");
        prologue_quest::spawn_quest_entity_hidden_with_dirty(
            ctx.events,
            scene,
            ctx.fs,
            ctx.assets,
            ctx.sink,
            ctx.basic_comp,
            i64::from(entity_config_id),
            ctx.dirty_saves.as_deref_mut(),
        )
    };
    if spawned && let Some(scene) = ctx.scene.as_deref_mut()
        && !scene.flow_deferred_awake_ids.contains(&entity_config_id)
    {
        scene.flow_deferred_awake_ids.push(entity_config_id);
    }
}

/// Removes any post-boundary flow entities that were pre-spawned hidden for a flow state
/// but never awakened before the flow ended or was interrupted.
pub fn cleanup_unawakened_flow_deferred_entities<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) {
    let pending: Vec<i32> = ctx
        .scene
        .as_deref_mut()
        .map(|s| std::mem::take(&mut s.flow_deferred_awake_ids))
        .unwrap_or_default();
    if !pending.is_empty() {
        let _ = remove_entities_by_config_ids(ctx, &pending, false);
    }
}

/// Clears any persisted hidden state and guarantees the quest/flow entity is spawned in the active scene.
pub fn ensure_quest_entity_awakened<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    entity_config_id: i32,
) {
    if entity_config_id <= 0 {
        return;
    }
    if let Some(scene) = ctx.scene.as_deref_mut() {
        scene
            .flow_deferred_awake_ids
            .retain(|&id| id != entity_config_id);
        scene.instance.clear_respawn_cooldown(entity_config_id);
    }
    if let Some(prog) = ctx.progress_comp.as_deref_mut()
        && prog.info.get_key_int(&format!("entity_dead:{entity_config_id}")) != 0
    {
        prog.info
            .set_key_int(&format!("entity_dead:{entity_config_id}"), 0);
    }
    let map_id = ctx.scene.as_deref().map_or(0, |s| s.instance_id);
    let multi_map = is_multi_map_entity(ctx.assets, i64::from(entity_config_id));
    ctx.quest_comp
        .info
        .set_entity_shown_in_map(map_id, entity_config_id, multi_map);
    for grp in &mut ctx.quest_comp.info.world.hidden_groups {
        grp.entity_ids.retain(|&id| id != entity_config_id);
    }
    ensure_quest_entity_spawned(ctx, entity_config_id);
}

/// Collects entity config IDs declared on an `AwakeAndLoadEntity` condition (`EntityId` / `EntityIds`).
pub fn extract_awake_and_load_entity_ids(cond: &Map<String, Value>) -> Vec<i32> {
    if json_str(cond.get("Type")) != Some("AwakeAndLoadEntity") {
        return Vec::new();
    }
    let mut out = Vec::new();
    if let Some(eid) = json_int(cond.get("EntityId"))
        && eid > 0
        && !out.contains(&eid)
    {
        out.push(eid);
    }
    if let Some(Value::Array(arr)) = cond.get("EntityIds") {
        for v in arr {
            if let Some(eid) = json_int(Some(v))
                && eid > 0
                && !out.contains(&eid)
            {
                out.push(eid);
            }
        }
    }
    out
}

/// Ensures every non-hidden target of an `AwakeAndLoadEntity` condition is awakened and visible in `scene`.
pub fn ensure_awake_and_load_targets_awakened<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    cond: &Map<String, Value>,
) -> Vec<i32> {
    let ids = extract_awake_and_load_entity_ids(cond);
    if ids.is_empty() || ctx.scene.is_none() {
        return Vec::new();
    }
    let map_id = ctx.scene.as_deref().map_or(0, |s| s.instance_id);
    let mut awakened = Vec::new();
    for eid in ids {
        let multi_map = is_multi_map_entity(ctx.assets, i64::from(eid));
        if ctx
            .quest_comp
            .info
            .is_entity_hidden_in_map(map_id, eid, multi_map)
        {
            continue;
        }
        let needs_spawn = ctx
            .scene
            .as_deref()
            .and_then(|s| s.find_entity_net_id_by_config_id(eid))
            .and_then(|nid| ctx.scene.as_deref().and_then(|s| s.entity(nid)))
            .is_none_or(|ent| !ent.visible || !ent.actor_visible);
        if needs_spawn {
            ensure_quest_entity_awakened(ctx, eid);
            awakened.push(eid);
        }
    }
    awakened
}

fn reset_trigger_counts_for_config_ids<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    ids: &[i32],
) -> io::Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    if let Some(scene) = ctx.scene.as_deref_mut() {
        for &eid in ids {
            if let Some(nid) = scene.find_entity_net_id_by_config_id(eid) {
                scene.player_range_states.remove(&nid);
            }
        }
    }
    let mut dirty = false;
    if let Some(pc) = ctx.progress_comp.as_deref_mut() {
        for &eid in ids {
            if eid <= 0 {
                continue;
            }
            let key = format!("trig:cnt:{eid}");
            if pc.info.get_key_int(&key) != 0 {
                pc.info.set_key_int(&key, 0);
                dirty = true;
            }
        }
        if dirty {
            ctx.save_progress_dirty()?;
        }
    }
    Ok(())
}

fn collect_trigger_hook_point_ids(val: &Value, out: &mut Vec<i32>) {
    match val {
        Value::Object(obj) => {
            if obj.get("Type").and_then(Value::as_str) == Some("TriggerHookPointSkill")
                && let Some(hid) = obj.get("HookEntityId").and_then(|v| json_int(Some(v)))
                && hid > 0
                && !out.contains(&hid)
            {
                out.push(hid);
            }
            for child in obj.values() {
                collect_trigger_hook_point_ids(child, out);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_trigger_hook_point_ids(item, out);
            }
        }
        _ => {}
    }
}

fn visit_entity_qte_configs(
    assets: &Assets,
    map_id: i32,
    cfg_id: i32,
    mut f: impl FnMut(&Value),
) {
    use sonoro_gamesv_data::tables::entity_components::extra::{ExtraEntry, ExtraKind};
    let Some(lcfg) = assets.find_level_entity(map_id, i64::from(cfg_id)) else {
        return;
    };
    if let Some(ExtraEntry::LevelQteComponent(qte)) =
        lcfg.ComponentsData.find_extra_entry(ExtraKind::LevelQteComponent)
        && let Some(cfg) = qte.QteConfig.as_ref()
    {
        f(cfg);
    }
    if let Some(tpl) = assets.find_template_config(&lcfg.BlueprintType)
        && let Some(ExtraEntry::LevelQteComponent(qte)) =
            tpl.ComponentsData.find_extra_entry(ExtraKind::LevelQteComponent)
        && let Some(cfg) = qte.QteConfig.as_ref()
    {
        f(cfg);
    }
}

fn collect_awakened_qte_hook_ids(assets: &Assets, map_id: i32, cfg_id: i32, out: &mut Vec<i32>) {
    visit_entity_qte_configs(assets, map_id, cfg_id, |cfg| {
        collect_trigger_hook_point_ids(cfg, out);
    });
}

/// Collects configured `QteId` values and `SendSelfEvent` keys from a QTE entity's `LevelQteComponent`.
pub fn collect_entity_qte_ids_and_events(
    assets: &Assets,
    map_id: i32,
    cfg_id: i32,
    qte_ids: &mut Vec<i64>,
    qte_events: &mut Vec<String>,
) {
    visit_entity_qte_configs(assets, map_id, cfg_id, |qcfg| {
        let qid = qcfg.get("QteId").and_then(Value::as_i64).unwrap_or(1);
        if qid > 0 && !qte_ids.contains(&qid) {
            qte_ids.push(qid);
        }
        for (cb_key, default_ev) in [
            ("SuccessCallback", "LevelQteSuccess"),
            ("FailureCallback", "LevelQteFailure"),
        ] {
            if let Some(cb) = qcfg.get(cb_key) {
                let ev_name = cb
                    .get("SendSelfEvent")
                    .and_then(Value::as_str)
                    .unwrap_or(default_ev);
                if !qte_events.iter().any(|s| s == ev_name) {
                    qte_events.push(ev_name.to_owned());
                }
            }
        }
    });
}

fn apply_awake_entity<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let mut ids = Vec::new();
    if let Some(eid) = json_int(params.get("EntityId"))
        && eid > 0
    {
        ids.push(eid);
    }
    for eid in parse_int_list(params.get("EntityIds")) {
        if eid > 0 && !ids.contains(&eid) {
            ids.push(eid);
        }
    }
    if !ids.is_empty()
        && let Some(map_id) = ctx.scene.as_deref().map(|s| s.instance_id)
    {
        let mut hook_ids = Vec::new();
        for &eid in &ids {
            collect_awakened_qte_hook_ids(ctx.assets, map_id, eid, &mut hook_ids);
        }
        for hid in hook_ids {
            if !ids.contains(&hid)
                && !ctx.quest_comp.info.has_opened_chest(hid)
                && ctx
                    .assets
                    .find_level_entity(map_id, i64::from(hid))
                    .is_some_and(|c| c.InSleep)
            {
                ids.push(hid);
            }
        }
    }
    if !ids.is_empty()
        && let Some(scene) = ctx.scene.as_deref_mut()
    {
        for &eid in &ids {
            scene.instance.clear_respawn_cooldown(eid);
        }
        let _ = ctx.save_scene_instance_dirty();
    }
    reset_trigger_counts_for_config_ids(ctx, &ids)?;
    for &eid in &ids {
        ensure_quest_entity_awakened(ctx, eid);
    }
    if !ids.is_empty() {
        send_quest_entity_visibility(ctx, &ids, true)?;
        for &eid in &ids {
            crate::helpers::level_ai::evaluate_entity_level_ai(ctx, eid)?;
        }
        if let Some(p) = crate::helpers::condition::current_player_pos_3d(&ctx.make_eval_context()) {
            crate::helpers::quest_engine::triggers::evaluate_preload_range_triggers(ctx, p)?;
        }
        crate::helpers::world_controllers::tick_world_controllers(ctx)?;
    }
    Ok(())
}

pub fn ensure_quest_entity_spawned<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    entity_config_id: i32,
) {
    if ctx.scene.is_none() || entity_config_id <= 0 {
        return;
    }
    if ctx.quest_comp.info.has_opened_chest(entity_config_id) {
        return;
    }
    let map_id = ctx.scene.as_deref().map_or(0, |s| s.instance_id);
    let multi_map = is_multi_map_entity(ctx.assets, i64::from(entity_config_id));
    if ctx
        .quest_comp
        .info
        .is_entity_hidden_in_map(map_id, entity_config_id, multi_map)
    {
        return;
    }
    let is_shown = ctx
        .quest_comp
        .info
        .is_entity_shown_in_map(map_id, entity_config_id, multi_map);
    {
        let scene = ctx.scene.as_deref().expect("checked");
        if let Some(entity_cfg) = ctx
            .assets
            .find_level_entity(scene.instance_id, i64::from(entity_config_id))
            && !entity_data_layers_active(
                ctx.assets,
                &ctx.quest_comp.info,
                scene.instance_id,
                &entity_cfg,
            )
        {
            return;
        }
        if let Some(existing) = scene
            .entities
            .iter()
            .find(|s| s.config.config_id == entity_config_id)
        {
            if is_shown && (!existing.visible || !existing.actor_visible) {
                push_quest_entity_visibility_updates(ctx, &[entity_config_id], true);
            }
            let cfg64 = i64::from(entity_config_id);
            if let Some(scene_mut) = ctx.scene.as_deref_mut() {
                if scene_mut.join_scene_pushed {
                    let _ = crate::helpers::quest_engine::sync_dynamic_interact_options_for_entity(
                        scene_mut,
                        ctx.assets,
                        ctx.sink,
                        &ctx.quest_comp.info,
                        ctx.progress_comp.as_deref(),
                        cfg64,
                    );
                } else {
                    let _ = crate::helpers::quest_engine::register_dynamic_interact_options_for_entity(
                        scene_mut,
                        ctx.assets,
                        &ctx.quest_comp.info,
                        ctx.progress_comp.as_deref(),
                        cfg64,
                    );
                }
            }
            ensure_slash_hook_phantom_preloaded_for_entity(ctx, cfg64);
            return;
        }
    }

    {
        let pi_opt = ctx.progress_comp.as_deref().map(|p| p.info.clone());
        let default_pi = sonoro_gamesv_fs::progress_info::ProgressInfo::default();
        let cfg_opt = ctx.scene.as_deref().and_then(|s| {
            ctx.assets
                .find_level_entity(s.instance_id, i64::from(entity_config_id))
        });
        let spawned_deferred = if let (Some(cfg), Some(pos)) = (
            cfg_opt.as_ref(),
            cfg_opt.as_ref().and_then(|c| asset_indexes::entity_world_pos(c)),
        ) && ctx
            .scene
            .as_deref()
            .is_some_and(|s| s.debug_spawn_route(i64::from(entity_config_id)).is_none())
        {
            let scene = ctx.scene.as_deref_mut().expect("checked");
            if let Ok(Some(handle)) = crate::commands::entity::spawn_with_location_and_progress(
                ctx.events,
                scene,
                ctx.fs,
                ctx.assets,
                ctx.sink,
                ctx.basic_comp,
                i64::from(entity_config_id),
                None,
                None,
                Some(cfg.MapId),
                Some(pos),
                true,
                pi_opt.as_ref().unwrap_or(&default_pi),
                false,
                true,
            ) {
                if let Some(storage) = scene.entity_mut(handle.net_id) {
                    crate::component::entity::apply_quest_info_entity_vars(
                        storage,
                        &ctx.quest_comp.info,
                        pi_opt.as_ref(),
                    );
                }
                if let Some(ds) = ctx.dirty_saves.as_deref_mut() {
                    ds.mark_entity_dirty(handle.net_id);
                } else {
                    let _ = scene.save_entity_by_net_id(ctx.fs, handle.net_id);
                }
                let _ = crate::commands::entity::publish_world_spawn(
                    scene,
                    ctx.fs,
                    ctx.assets,
                    ctx.sink,
                    handle,
                    i64::from(entity_config_id),
                    cfg.MapId,
                );
                true
            } else {
                false
            }
        } else {
            false
        };
        if !spawned_deferred {
            let scene = ctx.scene.as_deref_mut().expect("checked");
            prologue_quest::spawn_quest_entity_with_progress(
                ctx.events,
                scene,
                ctx.fs,
                ctx.assets,
                ctx.sink,
                ctx.basic_comp,
                pi_opt.as_ref(),
                i64::from(entity_config_id),
            );
        }
    }

    if is_shown
        && ctx
            .scene
            .as_deref()
            .and_then(|s| s.entities.iter().find(|e| e.config.config_id == entity_config_id))
            .is_some_and(|e| !e.visible || !e.actor_visible)
    {
        push_quest_entity_visibility_updates(ctx, &[entity_config_id], true);
    }

    let nid_opt = ctx
        .scene
        .as_deref()
        .and_then(|s| s.find_entity_net_id_by_config_id(entity_config_id));
    let Some(nid) = nid_opt else {
        return;
    };

    if let Some(lock_tid) =
        gameplay_tags::id_from_name(&ctx.assets.tables.gameplay_tag_remap, "关卡.Common.属性.锁定")
        && lock_tid != 0
        && ctx
            .quest_comp
            .info
            .is_entity_locked_in_map(map_id, entity_config_id, multi_map)
    {
        apply_entity_gameplay_tag_change(ctx, nid, &[lock_tid], true);
    }

    if let Some(pc) = ctx.progress_comp.as_deref() {
        let map_id = ctx.scene.as_deref().map_or(0, |s| s.instance_id);
        let eid = i64::from(entity_config_id);
        let xr = crate::helpers::entity_motion::get_scoped_progress_int(
            &pc.info,
            Some(ctx.assets),
            map_id,
            "world_pos",
            eid,
            ":x",
        )
        .unwrap_or(0);
        let yr = crate::helpers::entity_motion::get_scoped_progress_int(
            &pc.info,
            Some(ctx.assets),
            map_id,
            "world_pos",
            eid,
            ":y",
        )
        .unwrap_or(0);
        let zr = crate::helpers::entity_motion::get_scoped_progress_int(
            &pc.info,
            Some(ctx.assets),
            map_id,
            "world_pos",
            eid,
            ":z",
        )
        .unwrap_or(0);
        let cval = crate::helpers::entity_motion::get_scoped_progress_int(
            &pc.info,
            Some(ctx.assets),
            map_id,
            "world_camp",
            eid,
            "",
        )
        .unwrap_or(0);
        let scene = ctx.scene.as_deref_mut().expect("checked");
        if xr != 0 || yr != 0 || zr != 0 {
            let fx = f32::from_bits(xr as u32);
            let fy = f32::from_bits(yr as u32);
            let fz = f32::from_bits(zr as u32);
            let _ = scene.set_entity_position(nid, [fx, fy, fz], None);
        }
        if cval > 0
            && let Some(storage) = scene.entity_mut(nid)
            && let Ok(c32) = i32::try_from(cval)
        {
            storage.config.camp = c32;
        }
    }

    let eid64 = i64::from(entity_config_id);
    if let Some(saved_state) = ctx
        .quest_comp
        .info
        .get_entity_state_in_map(map_id, eid64, is_multi_map_entity(ctx.assets, eid64))
        && !saved_state.is_empty()
    {
        let upd_opt = ctx.scene.as_deref_mut().and_then(|scene| {
            scene.update_entity_state_tag(&ctx.assets.tables.gameplay_tag_remap, nid, saved_state)
        });
        if let Some(upd) = upd_opt
            && upd.old_tag_id != upd.new_tag_id
        {
            let scene = ctx.scene.as_deref().expect("checked");
            emit_entity_state_tag_update_checked(scene, Some(ctx.assets), ctx.sink, nid, upd);
        }
    }

    if let Some(scene) = ctx.scene.as_deref_mut() {
        let cfg64 = i64::from(entity_config_id);
        if scene.join_scene_pushed {
            let _ = crate::helpers::quest_engine::sync_dynamic_interact_options_for_entity(
                scene,
                ctx.assets,
                ctx.sink,
                &ctx.quest_comp.info,
                ctx.progress_comp.as_deref(),
                cfg64,
            );
        } else {
            let _ = crate::helpers::quest_engine::register_dynamic_interact_options_for_entity(
                scene,
                ctx.assets,
                &ctx.quest_comp.info,
                ctx.progress_comp.as_deref(),
                cfg64,
            );
        }
        if scene
            .entity(nid)
            .and_then(|s| s.vehicle.as_ref())
            .is_some()
        {
            spawn_default_passengers_for_vehicle(
                ctx.events,
                scene,
                ctx.fs,
                ctx.assets,
                ctx.sink,
                ctx.basic_comp,
                &ctx.quest_comp.info,
                cfg64,
                nid,
                None,
            );
        }
    }
    ensure_slash_hook_phantom_preloaded_for_entity(ctx, i64::from(entity_config_id));
}

#[allow(clippy::too_many_arguments)]
pub fn spawn_default_passengers_for_vehicle<S: PushSink + ?Sized>(
    events: &mut crate::event_queue::EventQueue,
    scene: &mut crate::scene::Scene,
    fs: &sonoro_common::fs::FileSystem,
    assets: &Assets,
    sink: &mut S,
    basic_comp: &crate::component::player::PlayerBasicComponent,
    quest_info: &QuestInfo,
    veh_cfg_id: i64,
    veh_net_id: i64,
    source_map_id: Option<i32>,
) {
    if scene
        .entity(veh_net_id)
        .and_then(|s| s.vehicle.as_ref())
        .is_none()
    {
        return;
    }
    let map_hint = source_map_id.unwrap_or(scene.instance_id);
    let Some(veh_cfg) = assets
        .find_level_entity(map_hint, veh_cfg_id)
        .or_else(|| assets.find_level_entity(scene.instance_id, veh_cfg_id))
    else {
        return;
    };
    let mut passengers: Vec<(i64, i32)> = Vec::new();
    for entry in &veh_cfg.ComponentsData.extra {
        if let sonoro_gamesv_data::tables::entity_components::extra::ExtraEntry::VehicleComponent(vc) =
            entry
            && !vc.Disabled.unwrap_or(false)
            && let Some(list) = &vc.DefaultPassengers
        {
            for p in list {
                if let Some(npc_id) = p.PassengerNpc
                    && npc_id > 0
                {
                    passengers.push((npc_id, p.Seat.unwrap_or(0)));
                }
            }
        }
    }
    if passengers.is_empty()
        && let Some(tpl) = assets.find_template_config(&veh_cfg.BlueprintType)
    {
        for entry in &tpl.ComponentsData.extra {
            if let sonoro_gamesv_data::tables::entity_components::extra::ExtraEntry::VehicleComponent(vc) =
                entry
                && !vc.Disabled.unwrap_or(false)
                && let Some(list) = &vc.DefaultPassengers
            {
                for p in list {
                    if let Some(npc_id) = p.PassengerNpc
                        && npc_id > 0
                    {
                        passengers.push((npc_id, p.Seat.unwrap_or(0)));
                    }
                }
            }
        }
    }

    let mut occupied_seats: std::collections::BTreeSet<i32> = scene
        .entities
        .iter()
        .filter_map(|e| {
            e.npc_drive_vehicle
                .filter(|nd| nd.vehicle_entity_id == veh_net_id)
                .map(|nd| nd.seat)
        })
        .collect();

    for (npc_id, seat) in passengers {
        let Ok(npc_cid32) = i32::try_from(npc_id) else {
            continue;
        };
        if occupied_seats.contains(&seat) {
            continue;
        }
        if quest_info.is_entity_hidden_in_map(
            scene.instance_id,
            npc_cid32,
            is_multi_map_entity(assets, npc_id),
        ) {
            continue;
        }
        let npc_nid = if let Some(existing) = scene.find_entity_net_id_by_config_id(npc_cid32) {
            existing
        } else {
            prologue_quest::spawn_quest_entity(
                events,
                scene,
                fs,
                assets,
                sink,
                basic_comp,
                npc_id,
            );
            let Some(spawned) = scene.find_entity_net_id_by_config_id(npc_cid32) else {
                continue;
            };
            spawned
        };
        if let Some(ns) = scene.entity_mut(npc_nid) {
            if ns
                .npc_drive_vehicle
                .is_some_and(|nd| nd.vehicle_entity_id == veh_net_id && nd.seat == seat)
            {
                continue;
            }
            ns.npc_drive_vehicle = Some(crate::component::entity::small::NpcDriveVehicleComponent {
                vehicle_entity_id: veh_net_id,
                seat,
            });
        }
        occupied_seats.insert(seat);
        sink.push(
            VehicleUpdateEntityNotify::MSG_ID,
            &VehicleUpdateEntityNotify {
                EntityId: npc_nid,
                VehicleCreatureId: veh_net_id,
                Seat: seat,
                IsEntering: true,
                ..Default::default()
            },
        );
    }
}

fn apply_destroy_entity<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
    force_remove: bool,
    force_camera_restore_exit: bool,
) -> io::Result<()> {
    let mut ids = Vec::new();
    if let Some(eid) = json_int(params.get("EntityId"))
        && eid > 0
    {
        ids.push(eid);
    }
    for eid in parse_int_list(params.get("EntityIds")) {
        if eid > 0 && !ids.contains(&eid) {
            ids.push(eid);
        }
    }
    destroy_config_ids_with_opts(ctx, &ids, force_remove, force_camera_restore_exit)
}

pub(crate) fn apply_destroy_self<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    self_entity_cfg_id: i32,
) -> io::Result<()> {
    if self_entity_cfg_id > 0 {
        return destroy_config_ids(ctx, &[self_entity_cfg_id]);
    }
    let Some(scene) = ctx.scene.as_deref() else {
        return Ok(());
    };
    let owner_nid = scene.active_flow_owner_entity_id;
    if owner_nid == 0 {
        return Ok(());
    }
    if let Some(cfg_id) = scene.find_config_id_by_net_id(owner_nid)
        && cfg_id > 0
    {
        return destroy_config_ids(ctx, &[cfg_id]);
    }
    let scene = ctx.scene.as_deref_mut().expect("checked");
    let eff_type = effective_remove_entity_type(
        ctx.assets,
        scene,
        owner_nid,
        ERemoveEntityType::RemoveTypeNormal,
    );
    let _ = scene.remove(ctx.fs, owner_nid);
    scene.push_entity_remove(
        ctx.sink,
        vec![EntityRemoveInfo {
            EntityId: owner_nid,
            Type: Some(eff_type),
        }],
        true,
    );
    Ok(())
}

fn resolve_action_entity_cfg_id(
    scene_opt: Option<&Scene>,
    self_entity_cfg_id: i32,
    params: &Map<String, Value>,
) -> Option<i32> {
    let is_self = json_bool(params.get("IsSelf")).unwrap_or(false);
    let param_eid = json_int(params.get("EntityId")).unwrap_or(0);
    if is_self && self_entity_cfg_id > 0 {
        return Some(self_entity_cfg_id);
    }
    if !is_self && param_eid > 0 {
        return Some(param_eid);
    }
    if self_entity_cfg_id > 0 {
        return Some(self_entity_cfg_id);
    }
    if let Some(scene) = scene_opt
        && scene.active_flow_owner_entity_id != 0
        && let Some(oc) = scene.find_config_id_by_net_id(scene.active_flow_owner_entity_id)
        && oc > 0
    {
        return Some(oc);
    }
    if param_eid > 0 { Some(param_eid) } else { None }
}

/// The client has no LevelEvent for EnableNearbyTracking; it only sets
/// SceneItemNearbyTrackingComponent.EnableTracking from EnableNearbyTrackingNotify.
fn apply_enable_nearby_tracking<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    owner_id: i32,
    params: &Map<String, Value>,
) {
    let Some(scene) = ctx.scene.as_deref_mut() else {
        return;
    };
    let is_enable = json_bool(params.get("IsEnable")).unwrap_or(true);
    let control = params.get("ControlType").and_then(Value::as_object);
    let net_ids: Vec<i64> = match control.and_then(|c| json_str(c.get("Type"))) {
        None | Some("Self") => nearby_tracking_self_net_id(scene, owner_id).into_iter().collect(),
        Some("Other") => parse_int_list(control.and_then(|c| c.get("Entities")))
            .into_iter()
            .filter_map(|cfg_id| scene.find_entity_net_id_by_config_id(cfg_id))
            .collect(),
        Some(_) => Vec::new(),
    };
    if net_ids.is_empty() {
        return;
    }
    for &nid in &net_ids {
        if let Some(storage) = scene.entity_mut(nid)
            && storage.world_item.nearby_tracking_enable.is_some()
        {
            storage.world_item.nearby_tracking_enable = Some(is_enable);
        }
    }
    ctx.sink.push(
        EnableNearbyTrackingNotify::MSG_ID,
        &EnableNearbyTrackingNotify {
            EntityIds: net_ids,
            IsEnable: is_enable,
        },
    );
}

fn nearby_tracking_self_net_id(scene: &Scene, owner_id: i32) -> Option<i64> {
    let flow_owner = scene.active_flow_owner_entity_id;
    if owner_id > 0 {
        if flow_owner != 0 && scene.find_config_id_by_net_id(flow_owner) == Some(owner_id) {
            return Some(flow_owner);
        }
        if let Some(nid) = scene.find_entity_net_id_by_config_id(owner_id) {
            return Some(nid);
        }
    }
    (flow_owner != 0 && scene.entity(flow_owner).is_some()).then_some(flow_owner)
}

fn apply_toggle_elemental_ability<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let Some(scene) = ctx.scene.as_deref_mut() else {
        return Ok(());
    };
    let enable = json_bool(params.get("Enable")).unwrap_or(true);
    let cfg_id = resolve_action_entity_cfg_id(Some(scene), 0, params).unwrap_or(0);
    let net_id = if cfg_id > 0 {
        scene.find_entity_net_id_by_config_id(cfg_id)
    } else if scene.active_flow_owner_entity_id != 0 {
        Some(scene.active_flow_owner_entity_id)
    } else {
        None
    };
    if let Some(nid) = net_id
        && let Some(storage) = scene.entity_mut(nid)
    {
        storage.world_item.elemental_holder_enable = Some(enable);
    }
    if cfg_id > 0 {
        record_progress_int(ctx, &format!("elem_ability:{cfg_id}"), i64::from(enable), false)?;
    }
    Ok(())
}

fn apply_interact_collect_or_reward<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &ActionCallbacks<'_, S>,
    name: &str,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let Some(inst_id) = ctx.scene.as_deref().map(|s| s.instance_id) else {
        return Ok(());
    };
    let cfg_id = resolve_action_entity_cfg_id(
        ctx.scene.as_deref(),
        callbacks.self_entity_config_id,
        params,
    )
    .unwrap_or(0);
    let is_collect = name == "Collect";
    let is_sun_spirit = name == "CollectSunSpirit";
    let is_lp_reward = name == "ClaimLevelPlayReward";
    let is_dyn_reward = name == "ClaimDynamicEntityReward";

    let mut reward_id = 0i32;
    let mut first_reward_id = 0i32;
    let mut tb_type = 0i32;
    let mut has_refresh = false;
    let mut completed_lp_id = None;

    if cfg_id > 0 {
        if let Some(lcfg) = ctx.assets.find_level_entity(inst_id, i64::from(cfg_id)) {
            let mut comps = lcfg.ComponentsData.clone();
            if let Some(tpl) = ctx.assets.find_template_config(&lcfg.BlueprintType) {
                tpl.ComponentsData.merge_into(&mut comps);
            }
            if let Some(rc) = &comps.RewardComponent {
                reward_id = rc.RewardId.unwrap_or(0);
            }
            has_refresh = comps.RefreshComponent.is_some();
            if let Some(tb) = &comps.TreasureBoxComponent {
                tb_type = tb.TypeId.unwrap_or(0);
            }
        }
        if is_lp_reward {
            let scene_map = ctx.assets.resolve_map_config_id(inst_id);
            for &lp_idx in ctx
                .assets
                .indexes
                .level_play_indices_for_reward_entity(cfg_id)
            {
                let lp = &ctx.assets.tables.level_play_data.items[lp_idx as usize];
                let lp_src = if lp.Data.InstanceId != 0 {
                    lp.Data.InstanceId
                } else {
                    lp.Data.LevelId
                };
                let lp_map = ctx.assets.resolve_map_config_id(lp_src);
                if lp.Data.InstanceId != inst_id
                    && lp.Data.LevelId != inst_id
                    && lp_map != scene_map
                {
                    continue;
                }
                if let Some(rc) = &lp.Data.LevelPlayRewardConfig {
                    if reward_id == 0 && rc.RewardId > 0 {
                        reward_id = rc.RewardId;
                    }
                    if first_reward_id == 0 && rc.FirstRewardId > 0 {
                        first_reward_id = rc.FirstRewardId;
                    }
                }
                completed_lp_id = Some(lp.LevelPlayId);
                break;
            }
        }
    }

    let now_ms = now_millis();
    let already_taken = cfg_id > 0
        && (ctx.quest_comp.info.has_opened_chest(cfg_id)
            || ctx
                .scene
                .as_deref()
                .expect("checked")
                .instance
                .is_on_respawn_cooldown(cfg_id, now_ms));

    if !already_taken {
        if is_lp_reward || tb_type > 0 {
            let mut rctx = ctx.make_reward_context();
            let _ = reward::grant_treasure_box_reward(
                &mut rctx,
                tb_type,
                reward_id,
                crate::helpers::reward::CHEST_REWARD_REASON,
            )?;
            if let Some(lp_id) = completed_lp_id {
                let first_claim_key = format!("lp:first_reward:{lp_id}");
                let is_first = ctx
                    .progress_comp
                    .as_deref_mut()
                    .map_or(false, |pc| pc.info.mark_claim(&first_claim_key));
                if is_first {
                    if first_reward_id > 0 {
                        let mut rctx = ctx.make_reward_context();
                        let _ = reward::grant_treasure_box_reward(
                            &mut rctx,
                            tb_type,
                            first_reward_id,
                            crate::helpers::reward::CHEST_REWARD_REASON,
                        )?;
                    }
                    let _ = ctx.save_progress_dirty();
                }
            }
        } else if reward_id > 0 {
            let mut rctx = ctx.make_reward_context();
            let res = reward::grant_drop_package(&mut rctx, reward_id, 1)?;
            if res.granted_count == 0 && is_collect {
                let fallback = [RewardItem {
                    item_id: 2,
                    count: 150,
                }];
                let _ = reward::grant_items(&mut rctx, 0, false, &fallback, 1)?;
            }
        } else if is_collect || is_sun_spirit {
            let mut rctx = ctx.make_reward_context();
            let fallback = [RewardItem {
                item_id: 2,
                count: 150,
            }];
            let _ = reward::grant_items(&mut rctx, 0, false, &fallback, 1)?;
        }

        if cfg_id > 0 {
            if is_sun_spirit {
                record_progress_claim(ctx, &format!("sun_spirit:{cfg_id}"))?;
                if ctx.quest_comp.info.mark_chest_opened(cfg_id) {
                    ctx.save_quest_dirty()?;
                }
            } else if is_lp_reward || tb_type > 0 || !has_refresh {
                if ctx.quest_comp.info.mark_chest_opened(cfg_id) {
                    ctx.save_quest_dirty()?;
                    if is_lp_reward || tb_type > 0 {
                        record_progress_add(ctx, "explore:chest_cnt", 1)?;
                        record_progress_add(ctx, "explore:treasure_opened", 1)?;
                    }
                }
            } else {
                let due_ms = crate::helpers::world_controllers::resolve_entity_refresh_due_ms(
                    ctx.assets,
                    inst_id,
                    i64::from(cfg_id),
                    now_ms,
                    300_000,
                )
                .map_or(now_ms + 300_000, |(_, due)| due);
                if let Some(scene) = ctx.scene.as_deref_mut() {
                    scene.instance.set_respawn_cooldown(cfg_id, now_ms, due_ms);
                    let _ = ctx.save_scene_persistent_dirty();
                }
            }
            if is_dyn_reward {
                record_progress_claim(ctx, &format!("dyn_rw:{cfg_id}"))?;
            }
        }
    }

    if let Some(lp_id) = completed_lp_id {
        if let Some(mut lp_ctx) = crate::helpers::level_play::LevelPlayContext::from_quest_ctx(ctx)
        {
            crate::helpers::level_play::complete_level_play(&mut lp_ctx, lp_id)?;
        } else {
            let was_completed = ctx.quest_comp.info.completed_level_plays.contains(&lp_id);
            let was_entered =
                remove_int_value(&mut ctx.quest_comp.info.progress.entered_level_plays, lp_id);
            ctx.quest_comp.info.mark_level_play_completed(lp_id);
            ctx.save_quest_dirty()?;
            record_progress_int(ctx, &format!("lp_state:{lp_id}"), 3, false)?;
            let reward_cnt = if cfg_id > 0 {
                ctx.progress_comp
                    .as_deref()
                    .map_or(0, |pc| pc.info.get_key_int(&format!("lp:reward_cnt:{cfg_id}")))
                    .clamp(0, i64::from(i32::MAX)) as i32
            } else {
                1
            };
            if was_entered && !was_completed {
                ctx.sink.push(
                    sonoro_proto::pb::LevelPlayFirstNotify::MSG_ID,
                    &sonoro_proto::pb::LevelPlayFirstNotify { Id: lp_id },
                );
            }
            ctx.sink.push(
                LevelPlayStateNotify::MSG_ID,
                &LevelPlayStateNotify {
                    Id: lp_id,
                    State: 3,
                    CompleteNumber: 1,
                },
            );
            ctx.sink.push(
                sonoro_proto::pb::LevelPlayInfoNotify::MSG_ID,
                &sonoro_proto::pb::LevelPlayInfoNotify {
                    LevelPlayInfo: vec![sonoro_proto::pb::LevelPlayInfo {
                        Id: lp_id,
                        IsFirst: was_entered && !was_completed,
                        State: 3,
                        UpdateTime: 0,
                        GetRewardCount: reward_cnt,
                    }],
                },
            );
            if !was_completed {
                crate::helpers::quest_engine::events::on_level_play_completed(ctx, lp_id)?;
            }
        }
    }

    if is_lp_reward && cfg_id > 0 {
        apply_entity_state_change(ctx, callbacks, cfg_id, "关卡.Common.状态.激活")?;
    }
    if is_collect && has_refresh && cfg_id > 0 {
        // Repeatable collectibles with RefreshComponent rely on respawn cooldown;
        // do not persist them in permanent world.hidden_entities.
        if let Some(scene) = ctx.scene.as_deref_mut() {
            let mut to_remove = Vec::new();
            for storage in &scene.entities {
                if storage.config.config_id == cfg_id {
                    to_remove.push(storage.net_id);
                }
            }
            if !to_remove.is_empty() {
                let mut remove_infos = Vec::with_capacity(to_remove.len());
                for net_id in to_remove {
                    let eff_type = effective_remove_entity_type(
                        ctx.assets,
                        scene,
                        net_id,
                        ERemoveEntityType::RemoveTypeNormal,
                    );
                    scene.remove(ctx.fs, net_id)?;
                    remove_infos.push(EntityRemoveInfo {
                        EntityId: net_id,
                        Type: Some(eff_type),
                    });
                }
                scene.push_entity_remove(ctx.sink, remove_infos, true);
            }
        }
    } else if is_collect || is_sun_spirit {
        apply_destroy_self(ctx, callbacks.self_entity_config_id)?;
    }
    Ok(())
}

fn apply_reset_point_action<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    self_entity_cfg_id: i32,
    is_activate: bool,
) -> io::Result<()> {
    let Some(scene) = ctx.scene.as_deref() else {
        return Ok(());
    };
    let inst_id = scene.instance_id;
    let map_id = ctx.assets.resolve_map_config_id(inst_id);
    if is_activate {
        let empty = Map::new();
        let cfg_id = resolve_action_entity_cfg_id(Some(scene), self_entity_cfg_id, &empty).unwrap_or(0);
        let mut pos_opt = None;
        if cfg_id > 0
            && let Some(lcfg) = ctx.assets.find_level_entity(inst_id, i64::from(cfg_id))
            && let Some((lifted, _, _)) = lifted_entity_marker_pose(ctx.assets, inst_id, &lcfg)
        {
            pos_opt = Some(lifted);
        }
        if pos_opt.is_none() && !scene.instance.players.is_empty() {
            pos_opt = Some(scene.instance.players[0].location);
        }
        record_progress_int(ctx, "reset_point:cfg", i64::from(cfg_id), false)?;
        if let Some(pos) = pos_opt {
            record_progress_int(ctx, "reset_point:x", i64::from(pos[0].to_bits() as i32), false)?;
            record_progress_int(ctx, "reset_point:y", i64::from(pos[1].to_bits() as i32), false)?;
            record_progress_int(ctx, "reset_point:z", i64::from(pos[2].to_bits() as i32), false)?;
        }
        return Ok(());
    }

    let mut target_pos = None;
    let mut target_rot = None;
    let mut target_grav = None;
    if let Some(pc) = ctx.progress_comp.as_deref() {
        let cfg_id = i32::try_from(pc.info.get_key_int("reset_point:cfg")).unwrap_or(0);
        let xb = pc.info.get_key_int("reset_point:x");
        let yb = pc.info.get_key_int("reset_point:y");
        let zb = pc.info.get_key_int("reset_point:z");
        if xb != 0 || yb != 0 || zb != 0 {
            target_pos = Some([
                f32::from_bits(xb as u32),
                f32::from_bits(yb as u32),
                f32::from_bits(zb as u32),
            ]);
        } else if cfg_id > 0
            && let Some(lcfg) = ctx.assets.find_level_entity(inst_id, i64::from(cfg_id))
            && let Some((lifted, rot, gres)) = lifted_entity_marker_pose(ctx.assets, inst_id, &lcfg)
        {
            target_pos = Some(lifted);
            target_rot = Some(rot);
            target_grav = gres.configured.then_some(gres.dir);
        }
    }
    if target_pos.is_none()
        && let Some(scene) = ctx.scene.as_deref()
    {
        let cur_pos = scene
            .entity(scene.current_role_entity_id())
            .and_then(|e| e.position)
            .map(|p| p.location)
            .unwrap_or([0.0; 3]);
        if let Some((pos, rot, grav)) =
            crate::helpers::role::find_active_resurrection_point(scene, ctx.assets, cur_pos, false)
        {
            target_pos = Some(pos);
            target_rot = Some(rot);
            target_grav = grav;
        }
    }
    if let Some(pos) = target_pos {
        if target_rot.is_some() || target_grav.is_some() {
            apply_quest_rollback_teleport(ctx, pos, target_rot, target_grav)?;
        } else {
            update_player_scene_state(ctx, pos, None)?;
            push_teleport_notify(
                ctx,
                &TeleportNotify {
                    MapId: map_id,
                    Pos: Some(Vector {
                        X: pos[0],
                        Y: pos[1],
                        Z: pos[2],
                    }),
                    Reason: Some(TeleportReason::Action),
                    ..Default::default()
                },
            );
        }
    }
    Ok(())
}

fn apply_reset_level_play_action<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let mut dirty_q = false;
    let mut dirty_p = false;
    for lpid in parse_int_list(params.get("ResetLevelPlayList")) {
        if lpid <= 0 {
            continue;
        }
        if remove_int_value(&mut ctx.quest_comp.info.completed_level_plays, lpid) {
            dirty_q = true;
        }
        if remove_int_value(&mut ctx.quest_comp.info.progress.entered_level_plays, lpid) {
            dirty_q = true;
        }
        if let Some(pc) = ctx.progress_comp.as_deref_mut() {
            let prefix_act = format!("lp_act:{lpid}:");
            let prefix_kill = format!("lp_kill:{lpid}:");
            let prefix_node = format!("lp_node:{lpid}:");
            let prefix_done = format!("lp_done:{lpid}:");
            let prefix_fin = format!("lp_fin:{lpid}:");
            let prefix_node_fin = format!("lp_node_fin:{lpid}:");
            let prefix_interact = format!("lp_interact:{lpid}:");
            let prefix_score = format!("lp_score:{lpid}:");
            let prefix_active = format!("lp_node_active:{lpid}:");
            let bt_key = format!("lp_bt:{lpid}");
            let state_key = format!("lp_state:{lpid}");
            let awake_key = format!("lp_awake_node:{lpid}");
            let claim_key = format!("lp_reward_claimed:{lpid}");
            let matches_reset_key = |k: &str| {
                k.starts_with(&prefix_act)
                    || k.starts_with(&prefix_kill)
                    || k.starts_with(&prefix_node)
                    || k.starts_with(&prefix_done)
                    || k.starts_with(&prefix_fin)
                    || k.starts_with(&prefix_node_fin)
                    || k.starts_with(&prefix_interact)
                    || k.starts_with(&prefix_score)
                    || k.starts_with(&prefix_active)
                    || k == bt_key
                    || k == state_key
                    || k == awake_key
                    || k == claim_key
            };
            if pc.info.retain_claims(|k| !matches_reset_key(k)) {
                dirty_p = true;
            }
            if pc.info.retain_key_ints(|kv| !matches_reset_key(&kv.key)) {
                dirty_p = true;
            }
        }
        if let Ok(nodes) = ctx.assets.level_play_nodes.get_owner_nodes(lpid) {
            for node in nodes.iter() {
                crate::helpers::quest_engine::remove_do_interact_options_for_bt_node(
                    ctx,
                    BtType::BtTypeLevelPlay,
                    lpid,
                    node.id,
                );
            }
        }
        if let Some(scene) = ctx.scene.as_deref_mut() {
            scene.lp_timers.cancel_quest(lpid);
            scene.lp_fail_timers.cancel_quest(lpid);
            scene.remove_bt_timers_for_bt(BtType::BtTypeLevelPlay, lpid);
            scene.clear_repeater_state_for_bt(BtType::BtTypeLevelPlay, lpid);
            scene.clear_save_nodes_for_bt(BtType::BtTypeLevelPlay, lpid);
            scene.clear_action_node_progress_for_bt(BtType::BtTypeLevelPlay, lpid);
            scene.clear_deferred_actions_for_bt(BtType::BtTypeLevelPlay, lpid);
            scene.clear_lp_killed_entities(lpid);
            scene.sent_lp_bt_trees.remove(&lpid);
            scene.release_occupations_for_tree_bt(
                BtType::BtTypeLevelPlay,
                lpid,
                crate::helpers::quest_types::bt_tree_inc_id(BtType::BtTypeLevelPlay, lpid),
            );
        }
        if let Some(lp) = ctx.assets.tables.level_play_data.get_data_by_id(&lpid) {
            if let Some(scene) = ctx.scene.as_deref_mut() {
                for r in &lp.Data.Reference {
                    if let Some(rcfg) = sonoro_gamesv_data::asset_indexes::parse_ref_suffix_id(r) {
                        scene.instance.clear_respawn_cooldown(rcfg);
                    }
                }
                let _ = ctx.save_scene_instance_dirty();
            }
            if let Some(rc) = &lp.Data.LevelPlayRewardConfig
                && rc.RewardEntityId > 0
            {
                remove_int_value(&mut ctx.quest_comp.info.opened_chests, rc.RewardEntityId);
                dirty_q = true;
            }
        }
        ctx.sink.push(
            sonoro_proto::pb::LevelPlayInfoNotify::MSG_ID,
            &sonoro_proto::pb::LevelPlayInfoNotify {
                LevelPlayInfo: vec![sonoro_proto::pb::LevelPlayInfo {
                    Id: lpid,
                    IsFirst: false,
                    State: 1,
                    UpdateTime: 0,
                    GetRewardCount: 0,
                }],
            },
        );
    }
    if dirty_p && ctx.progress_comp.is_some() {
        ctx.save_progress_dirty()?;
    }
    if dirty_q {
        ctx.save_quest_dirty()?;
    }
    Ok(())
}

pub(crate) fn resolve_spawn_anchor<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    pos_eid: i32,
) -> ([f32; 3], [f32; 3]) {
    if let Some(scene) = ctx.scene.as_deref() {
        if pos_eid > 0 {
            if let Some(nid) = scene.find_entity_net_id_by_config_id(pos_eid)
                && let Some(pos) = scene.entity(nid).and_then(|s| s.position)
            {
                return (pos.location, pos.rotation);
            }
            if let Some(cfg) = ctx
                .assets
                .find_level_entity(scene.instance_id, i64::from(pos_eid))
                && let Some(loc) = asset_indexes::entity_world_pos(&cfg)
            {
                return (loc, asset_indexes::entity_world_rot(&cfg));
            }
        }
        if let Some(p) = scene.instance.players.first() {
            return (p.location, p.rotation);
        }
    }
    ([0.0, 0.0, 0.0], [0.0, 0.0, 0.0])
}

fn despawn_tracked_net_ids<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    net_ids: Vec<i64>,
) {
    let Some(scene) = ctx.scene.as_deref_mut() else {
        return;
    };
    let mut infos = Vec::new();
    for nid in net_ids {
        let eff_type = effective_remove_entity_type(
            ctx.assets,
            scene,
            nid,
            ERemoveEntityType::RemoveTypeNormal,
        );
        if scene.remove(ctx.fs, nid).is_ok() {
            infos.push(EntityRemoveInfo {
                EntityId: nid,
                Type: Some(eff_type),
            });
        }
    }
    scene.push_entity_remove(ctx.sink, infos, true);
}

fn apply_summon_entity_action<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let Some(cfg_val) = params.get("SummonEntityConfig").and_then(|v| v.as_object()) else {
        return Ok(());
    };
    let Some(tpl_id) = json_str(cfg_val.get("TemplateId")) else {
        return Ok(());
    };
    let pos_eid = json_int(cfg_val.get("PositionEntityId")).unwrap_or(0);
    let (loc, rot) = resolve_spawn_anchor(ctx, pos_eid);
    let (player_nid, spawned_nid) = {
        let Some(scene) = ctx.scene.as_deref_mut() else {
            return record_progress_int(
                ctx,
                &format!("summon:{tpl_id}"),
                if pos_eid > 0 { i64::from(pos_eid) } else { 1 },
                true,
            );
        };
        let pn = scene.current_role_entity_id();
        let nid = crate::commands::entity::spawn_synthetic_template_entity(
            scene,
            ctx.fs,
            ctx.assets,
            ctx.sink,
            ctx.basic_comp,
            tpl_id,
            i64::from(pos_eid),
            loc,
            rot,
        );
        if let Some(id) = nid {
            scene
                .summoned_entities
                .entry(tpl_id.to_string())
                .or_default()
                .push(id);
        }
        (pn, nid)
    };
    if let Some(id) = spawned_nid {
        ctx.sink.push(
            SummonEntityNotify::MSG_ID,
            &SummonEntityNotify {
                SummonerId: player_nid,
                SummonIds: vec![id],
            },
        );
    }
    record_progress_int(
        ctx,
        &format!("summon:{tpl_id}"),
        if pos_eid > 0 { i64::from(pos_eid) } else { 1 },
        true,
    )
}

fn apply_destroy_summoned_action<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    name: &str,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let Some(cfg_val) = params
        .get("DestroyEntitiesConfig")
        .and_then(|v| v.as_object())
    else {
        return Ok(());
    };
    if let Some(tpl_id) = json_str(cfg_val.get("TemplateId")) {
        let removed = ctx
            .scene
            .as_deref_mut()
            .and_then(|s| s.summoned_entities.remove(tpl_id))
            .unwrap_or_default();
        despawn_tracked_net_ids(ctx, removed);
        return record_progress_int(ctx, &format!("summon:{tpl_id}"), 0, false);
    }
    if name == "DestroyDynamicEntities" {
        let dtype = json_str(cfg_val.get("Type")).unwrap_or("dynamic");
        let all_summoned = ctx
            .scene
            .as_deref_mut()
            .map(|s| s.summoned_entities.drain().flat_map(|(_, v)| v).collect())
            .unwrap_or_default();
        despawn_tracked_net_ids(ctx, all_summoned);
        return record_progress_int(ctx, &format!("dyn_ent:{dtype}"), 0, false);
    }
    Ok(())
}

fn apply_prefab_action<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    name: &str,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let pname = params
        .get("VarName")
        .and_then(Value::as_object)
        .and_then(|vn| json_str(vn.get("Name")))
        .unwrap_or("prefab");
    if name == "DestroyPrefab" {
        let removed = ctx
            .scene
            .as_deref_mut()
            .and_then(|s| s.prefab_entities.remove(pname))
            .unwrap_or_default();
        despawn_tracked_net_ids(ctx, removed);
        return record_progress_int(ctx, &format!("prefab:{pname}"), 0, false);
    }

    let pos_eid = json_int(params.get("PosEntityId")).unwrap_or(0);
    let prefab_id = params
        .get("Config")
        .and_then(Value::as_object)
        .and_then(|c| json_int(c.get("PrefabId")))
        .unwrap_or(0);
    let (anchor_loc, anchor_rot) = resolve_spawn_anchor(ctx, pos_eid);
    if prefab_id > 0
        && let Some(prefab) = ctx
            .assets
            .tables
            .prefab_config
            .get_data_by_id(&prefab_id)
            .map(|p| p.into_owned())
    {
        let mut spawned = Vec::new();
        if let Some(scene) = ctx.scene.as_deref_mut() {
            for ent in &prefab.Entities {
                let Some(ed) = ent.get("EntityData").and_then(Value::as_object) else {
                    continue;
                };
                let Some(bp) = json_str(ed.get("BlueprintType")) else {
                    continue;
                };
                let cfg_id = json_i64(ed.get("Id")).unwrap_or(0);
                let tf = ed.get("Transform").and_then(Value::as_object);
                let pos = tf
                    .and_then(|t| t.get("Pos"))
                    .and_then(Value::as_object)
                    .map_or(anchor_loc, |p| {
                        [
                            anchor_loc[0] + json_float(p.get("X")).unwrap_or(0.0),
                            anchor_loc[1] + json_float(p.get("Y")).unwrap_or(0.0),
                            anchor_loc[2] + json_float(p.get("Z")).unwrap_or(0.0),
                        ]
                    });
                let rot = tf
                    .and_then(|t| t.get("Rot"))
                    .and_then(Value::as_object)
                    .map_or(anchor_rot, |r| {
                        [
                            json_float(r.get("X")).unwrap_or(0.0),
                            json_float(r.get("Y")).unwrap_or(0.0),
                            json_float(r.get("Z")).unwrap_or(0.0),
                        ]
                    });
                if let Some(nid) = crate::commands::entity::spawn_synthetic_template_entity(
                    scene,
                    ctx.fs,
                    ctx.assets,
                    ctx.sink,
                    ctx.basic_comp,
                    bp,
                    cfg_id,
                    pos,
                    rot,
                ) {
                    spawned.push(nid);
                }
            }
            if !spawned.is_empty() {
                scene
                    .prefab_entities
                    .entry(pname.to_string())
                    .or_default()
                    .extend(spawned);
            }
        }
    }
    record_progress_int(ctx, &format!("prefab:{pname}"), 1, false)
}

pub(crate) fn detach_npc_passengers_from_vehicles<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    veh_nids: &[i64],
) {
    if veh_nids.is_empty() {
        return;
    }
    let Some(scene) = ctx.scene.as_deref_mut() else {
        return;
    };
    let mut detached = Vec::new();
    for storage in &mut scene.entities {
        if let Some(nd) = storage.npc_drive_vehicle
            && veh_nids.contains(&nd.vehicle_entity_id)
        {
            storage.npc_drive_vehicle = None;
            detached.push((storage.net_id, storage.config.config_id));
        }
    }
    let mut dirty_progress = false;
    for (npc_nid, npc_cid) in detached {
        if npc_cid > 0
            && let Some(pc) = ctx.progress_comp.as_deref_mut()
        {
            pc.info.set_key_int(&format!("vehicle:npc:{npc_cid}"), 0);
            pc.info
                .set_key_int(&format!("vehicle:npc_seat:{npc_cid}"), -1);
            dirty_progress = true;
        }
        ctx.sink.push(
            VehicleUpdateEntityNotify::MSG_ID,
            &VehicleUpdateEntityNotify {
                EntityId: npc_nid,
                VehicleCreatureId: 0,
                Seat: -1,
                IsEntering: false,
                ExitType: Some(ExitVehicleType::ExitVehicleTypeNormal),
                ..Default::default()
            },
        );
    }
    if dirty_progress && ctx.progress_comp.is_some() {
        let _ = ctx.save_progress_dirty();
    }
}

/// Resolves the wire `ERemoveEntityType` for an entity before `scene.remove`.
///
/// Client `SceneItemStateComponent.HandleDestroyState` only invokes
/// `DelayRemoveEntityFinished` under `RemoveTypeNormal` when the item is in
/// `关卡.Common.状态.销毁` with an enabled `SceneItemLifeCycleComponent` (or has a
/// `SceneItemReferenceComponent` with a matching init-state `ActorRefGroup`).
/// All other `SceneItem`s silently leak forever in `DelayRemoveContainer` (leaving
/// invisible UE collision boxes in the world, e.g. burned thorn door `109750426`),
/// whereas `RemoveTypeForce` destroys the actor/collider cleanly while still
/// honoring `ModelComponent.AoiFadeOut` (`CreatureController.cs:2193-2212`).
pub fn effective_remove_entity_type(
    assets: &Assets,
    scene: &Scene,
    net_id: i64,
    requested: ERemoveEntityType,
) -> ERemoveEntityType {
    if requested != ERemoveEntityType::RemoveTypeNormal {
        return requested;
    }
    let Some(storage) = scene.entity(net_id) else {
        return requested;
    };
    if storage.config.entity_type != EntityType::SceneItem {
        return requested;
    }
    let destroy_tag_id =
        gameplay_tags::id_from_name(&assets.tables.gameplay_tag_remap, "关卡.Common.状态.销毁")
            .unwrap_or(0);
    let in_destroy_state = destroy_tag_id != 0
        && storage
            .state_tag
            .is_some_and(|st| st.state_tag_id == destroy_tag_id);
    if in_destroy_state
        && storage.config.config_id > 0
        && let Some(lcfg) =
            assets.find_level_entity(scene.instance_id, i64::from(storage.config.config_id))
    {
        let mut merged = lcfg.ComponentsData.clone();
        if let Some(tpl) = assets.find_template_config(&lcfg.BlueprintType) {
            tpl.ComponentsData.merge_into(&mut merged);
        }
        if merged
            .SceneItemLifeCycleComponent
            .as_ref()
            .is_some_and(|lc| !lc.Disabled.unwrap_or(false))
        {
            return ERemoveEntityType::RemoveTypeNormal;
        }
    }
    ERemoveEntityType::RemoveTypeForce
}

pub(crate) fn remove_entities_by_config_ids<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    ids: &[i32],
    detach_npc_passengers: bool,
) -> io::Result<()> {
    remove_entities_by_config_ids_with_type(
        ctx,
        ids,
        detach_npc_passengers,
        ERemoveEntityType::RemoveTypeNormal,
    )
}

pub(crate) fn remove_entities_by_config_ids_with_type<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    ids: &[i32],
    detach_npc_passengers: bool,
    remove_type: ERemoveEntityType,
) -> io::Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let Some(scene) = ctx.scene.as_deref_mut() else {
        return Ok(());
    };
    let mut to_remove = Vec::new();
    for &target_cfg in ids {
        for storage in &scene.entities {
            if storage.config.config_id == target_cfg && !to_remove.contains(&storage.net_id) {
                to_remove.push(storage.net_id);
            }
        }
    }
    if to_remove.is_empty() {
        return Ok(());
    }
    if detach_npc_passengers {
        detach_npc_passengers_from_vehicles(ctx, &to_remove);
    }
    let removing_occupied = ctx.scene.as_deref().is_some_and(|scene| {
        to_remove.iter().any(|&nid| {
            scene
                .entity(nid)
                .and_then(|s| s.vehicle.as_ref())
                .is_some_and(|v| v.occupied)
        })
    });
    if removing_occupied && let Some(pc) = ctx.progress_comp.as_deref_mut() {
        let scene_mut = ctx.scene.as_deref_mut();
        crate::helpers::role::dismount_active_vehicle_with_dirty(
            ctx.sink,
            scene_mut,
            pc,
            ctx.assets,
            ctx.fs,
            ctx.basic_comp.player_id,
            ctx.dirty_saves.as_deref_mut(),
        );
    }
    crate::helpers::quest_engine::triggers::fire_trigger_exit_actions_on_destroy(ctx, ids, false)?;
    let Some(scene) = ctx.scene.as_deref_mut() else {
        return Ok(());
    };
    let mut remove_infos = Vec::with_capacity(to_remove.len());
    for net_id in to_remove {
        let eff_type = effective_remove_entity_type(ctx.assets, scene, net_id, remove_type);
        scene.remove(ctx.fs, net_id)?;
        remove_infos.push(EntityRemoveInfo {
            EntityId: net_id,
            Type: Some(eff_type),
        });
    }
    scene.push_entity_remove(ctx.sink, remove_infos, true);
    Ok(())
}

fn destroy_config_ids<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    ids: &[i32],
) -> io::Result<()> {
    destroy_config_ids_with_opts(ctx, ids, false, false)
}

fn destroy_config_ids_with_opts<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    ids: &[i32],
    force_remove: bool,
    force_camera_restore_exit: bool,
) -> io::Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    crate::helpers::quest_engine::triggers::fire_trigger_exit_actions_on_destroy(
        ctx,
        ids,
        force_camera_restore_exit,
    )?;
    clear_active_air_passages(ctx, Some(ids))?;
    reset_trigger_counts_for_config_ids(ctx, ids)?;
    let map_id = ctx.scene.as_deref().map_or(0, |s| s.instance_id);
    for &target_cfg in ids {
        let multi_map = is_multi_map_entity(ctx.assets, i64::from(target_cfg));
        ctx.quest_comp
            .info
            .set_entity_hidden_in_map(map_id, target_cfg, multi_map);
    }
    let remove_type = if force_remove {
        ERemoveEntityType::RemoveTypeForce
    } else {
        ERemoveEntityType::RemoveTypeNormal
    };
    remove_entities_by_config_ids_with_type(ctx, ids, false, remove_type)
}

/// Pre-destroys live `EntityType::Monster` entities at flow start when a pre-boundary
/// `DestroyEntity` sits behind a black screen (so combat hatred/BGM clears before ShowTalk).
/// Strictly skips `SceneItem`/`Npc` so destroy stage animations and NPC scripts remain intact.
pub(crate) fn destroy_live_monsters_by_config_ids<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    ids: &[i32],
) -> io::Result<()> {
    let Some(scene) = ctx.scene.as_deref() else {
        return Ok(());
    };
    let mut monster_ids = Vec::new();
    for &cfg_id in ids {
        if cfg_id <= 0 || monster_ids.contains(&cfg_id) {
            continue;
        }
        let has_live_monster = scene.entities.iter().any(|s| {
            s.config.config_id == cfg_id
                && s.config.entity_type == crate::component::entity::small::EntityType::Monster
        });
        if has_live_monster {
            monster_ids.push(cfg_id);
        }
    }
    if monster_ids.is_empty() {
        return Ok(());
    }
    destroy_config_ids_with_opts(ctx, &monster_ids, true, false)
}

fn parse_vector_pos(val_opt: Option<&Value>) -> Option<[f32; 3]> {
    let v = val_opt?.as_object()?;
    let x = json_float(v.get("X"))?;
    let y = json_float(v.get("Y"))?;
    let z = json_float(v.get("Z")).unwrap_or(0.0);
    Some([x, y, z])
}

fn push_entity_moved<S: PushSink + ?Sized>(
    sink: &mut S,
    scene: Option<&Scene>,
    net_id: i64,
    pos: [f32; 3],
    yaw_opt: Option<f32>,
) {
    if !crate::helpers::entity_motion::entity_supports_move_package(scene, net_id) {
        return;
    }
    let rot = yaw_opt.map(|yaw| [0.0, 0.0, yaw]);
    let notify = crate::helpers::entity_motion::build_move_package_notify(
        net_id,
        pos,
        rot,
        crate::scene::now_millis(),
        true,
    );
    sink.push(MovePackageNotify::MSG_ID, &notify);
}

fn push_spline_status<S: PushSink + ?Sized>(
    sink: &mut S,
    net_id: i64,
    status: MoveStatus,
    spline_entity_id: i32,
    runtime_data: Option<SceneItemSplineRuntimeData>,
    move_spline_config: Option<MoveSplineConfig>,
) {
    sink.push(
        MoveSplineStatusNotify::MSG_ID,
        &MoveSplineStatusNotify {
            SceneItemRuntimeData: runtime_data,
            MoveStatus: Some(status),
            EntityId: net_id,
            SplineEntityId: spline_entity_id,
            MoveSplineConfig: move_spline_config,
        },
    );
}

fn move_spline_config_from_action(params: &Map<String, Value>) -> Option<MoveSplineConfig> {
    let mut config = MoveSplineConfig::default();
    let mut has_config = false;
    if let Some(index) = json_int(params.get("StartPointIndex")) {
        config.StartPoint = Some(MoveSplineConfigStartPointOneof::StartPointIndex(index));
        has_config = true;
    }
    if let Some(index) = json_int(params.get("EndPointIndex")) {
        config.EndPoint = Some(MoveSplineConfigEndPointOneof::EndPointIndex(index));
        has_config = true;
    }
    let look_dir = json_bool(params.get("IsLookDir")).or_else(|| {
        params
            .get("MoveTarget")
            .and_then(|v| v.as_object())
            .and_then(|o| json_bool(o.get("IsLookDir")))
    });
    if let Some(enabled) = look_dir {
        config.LookDir = Some(MoveSplineConfigLookDirOneof::IsLookDir(enabled));
        has_config = true;
    }
    if let Some(cycle) = json_int(params.get("CycleCount")).or_else(|| json_int(params.get("Cycle"))) {
        config.Cycle = Some(MoveSplineConfigCycleOneof::CycleCount(cycle));
        has_config = true;
    }
    if let Some(circle) = json_bool(params.get("IsCircle")).or_else(|| json_bool(params.get("Circle"))) {
        config.Circle = Some(MoveSplineConfigCircleOneof::IsCircle(circle));
        has_config = true;
    }
    has_config.then_some(config)
}

fn apply_set_audio_state<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    bt_type: BtType,
    quest_id: i32,
    params: &Map<String, Value>,
) {
    let Some(cfg) = params.get("AudioConfig").and_then(|v| v.as_object()) else {
        return;
    };
    let Some(group) = json_str(cfg.get("Group")) else {
        return;
    };
    let Some(state) = json_str(cfg.get("State")) else {
        return;
    };
    ctx.quest_comp.info.set_audio_state(group, state);
    let _ = ctx.save_quest_dirty();
    ctx.sink.push(
        AudioStateUpdateNotify::MSG_ID,
        &AudioStateUpdateNotify {
            AudioStates: vec![AudioStatePb {
                TreeOwnerId: quest_id,
                TreeIncId: crate::helpers::quest_types::bt_tree_inc_id(bt_type, quest_id),
                Group: group.as_bytes().to_vec(),
                State: state.as_bytes().to_vec(),
            }],
        },
    );
}

fn apply_add_play_bubble<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
    guid: &str,
) {
    if guid.is_empty() {
        return;
    }
    let Some(scene) = ctx.scene.as_deref_mut() else {
        return;
    };
    let mut cfg_ids = parse_int_list(params.get("EntityIds"));
    if let Some(eid) = json_int(params.get("EntityId"))
        && eid > 0
        && !cfg_ids.contains(&eid)
    {
        cfg_ids.push(eid);
    }
    for cfg_id in cfg_ids {
        if cfg_id <= 0 {
            continue;
        }
        scene.add_play_bubble(cfg_id, guid);
        if let Some(nid) = scene.find_entity_net_id_by_config_id(cfg_id) {
            if let Some(st) = scene.entity_mut(nid)
                && !st.world_item.bubble_guids.iter().any(|g| g == guid)
            {
                st.world_item.bubble_guids.push(guid.to_string());
            }
            ctx.sink.push(
                EntityAddBubbleNotify::MSG_ID,
                &EntityAddBubbleNotify {
                    EntityId: nid,
                    ActionGuid: guid.as_bytes().to_vec(),
                },
            );
        }
    }
}

fn apply_clear_play_bubble<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) {
    let Some(scene) = ctx.scene.as_deref_mut() else {
        return;
    };
    let mut cfg_ids = parse_int_list(params.get("EntityIds"));
    if let Some(eid) = json_int(params.get("EntityId"))
        && eid > 0
        && !cfg_ids.contains(&eid)
    {
        cfg_ids.push(eid);
    }
    for cfg_id in cfg_ids {
        if cfg_id <= 0 {
            continue;
        }
        let removed = scene.take_play_bubbles_for_entity(cfg_id);
        let net_id = scene.find_entity_net_id_by_config_id(cfg_id);
        if let Some(nid) = net_id
            && let Some(st) = scene.entity_mut(nid)
        {
            st.world_item.bubble_guids.clear();
        }
        for rec in removed {
            if let Some(nid) = net_id {
                ctx.sink.push(
                    EntityRemoveBubbleNotify::MSG_ID,
                    &EntityRemoveBubbleNotify {
                        EntityId: nid,
                        ActionGuid: rec.action_guid.into_bytes(),
                    },
                );
            }
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PersistedFlowInteractOption {
    pub guid: String,
    pub cfg_id: i32,
    pub bt_type: i32,
    pub quest_id: i32,
    pub node_id: i32,
    pub kind: u8,
    pub flow_list_name: String,
    pub flow_id: i32,
    pub state_id: i32,
    pub actions_json: String,
    pub text: String,
}

pub fn load_persisted_flow_interact_options(
    progress: &sonoro_gamesv_fs::progress_info::ProgressInfo,
    cfg_id: i32,
) -> Vec<PersistedFlowInteractOption> {
    if cfg_id <= 0 {
        return Vec::new();
    }
    let key = format!("flow_interact:{cfg_id}");
    let raw = progress.get_key_str(&key);
    if raw.is_empty() {
        return Vec::new();
    }
    serde_json::from_str::<Vec<PersistedFlowInteractOption>>(raw).unwrap_or_default()
}

fn upsert_persisted_flow_interact_option<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    opt: PersistedFlowInteractOption,
) {
    let Some(pc) = ctx.progress_comp.as_deref_mut() else {
        return;
    };
    let key = format!("flow_interact:{}", opt.cfg_id);
    let mut list = load_persisted_flow_interact_options(&pc.info, opt.cfg_id);
    if let Some(pos) = list.iter().position(|o| o.guid == opt.guid) {
        list.remove(pos);
    }
    list.push(opt);
    if let Ok(encoded) = serde_json::to_string(&list) {
        pc.info.set_key_str(&key, &encoded);
        let _ = ctx.save_progress_dirty();
    }
}

fn remove_persisted_flow_interact_options<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    cfg_id: i32,
    flow_name_opt: Option<&str>,
    flow_id_opt: Option<i32>,
) {
    let Some(pc) = ctx.progress_comp.as_deref_mut() else {
        return;
    };
    let target_key = (cfg_id > 0).then(|| format!("flow_interact:{cfg_id}"));
    let keys: Vec<String> = if let Some(k) = target_key {
        if pc.info.get_key_str(&k).is_empty() {
            Vec::new()
        } else {
            vec![k]
        }
    } else {
        pc.info
            .dynamic
            .strs
            .iter()
            .filter(|e| e.key.starts_with("flow_interact:") && !e.val.is_empty())
            .map(|e| e.key.clone())
            .collect()
    };
    let mut changed = false;
    for key in keys {
        let raw = pc.info.get_key_str(&key);
        let Ok(mut list) = serde_json::from_str::<Vec<PersistedFlowInteractOption>>(raw) else {
            continue;
        };
        let before = list.len();
        list.retain(|o| {
            let matches = (cfg_id <= 0 || o.cfg_id == cfg_id)
                && flow_name_opt.is_none_or(|fname| o.flow_list_name == fname)
                && flow_id_opt.is_none_or(|fid| fid <= 0 || o.flow_id == fid);
            !matches
        });
        if list.len() != before {
            let encoded = if list.is_empty() {
                String::new()
            } else {
                serde_json::to_string(&list).unwrap_or_default()
            };
            pc.info.set_key_str(&key, &encoded);
            changed = true;
        }
    }
    if changed {
        let _ = ctx.save_progress_dirty();
    }
}

fn apply_add_flow_interact_option<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    bt_type: BtType,
    quest_id: i32,
    node_id: i32,
    params: &Map<String, Value>,
) {
    let Some(cfg_id) = json_int(params.get("EntityId")) else {
        return;
    };
    if cfg_id <= 0 {
        return;
    }
    let Some(opt_val) = params.get("Option").and_then(|v| v.as_object()) else {
        return;
    };
    let Some(guid) = json_str(opt_val.get("Guid")) else {
        return;
    };
    if guid.is_empty() {
        return;
    }
    let text = json_str(opt_val.get("TidContent")).unwrap_or("");

    let mut kind = DynamicInteractKind::None;
    let mut flow_name = String::new();
    let mut flow_id = 0;
    let mut state_id = 1;
    let mut actions_json = String::new();

    if let Some(ty_val) = opt_val.get("Type").and_then(|v| v.as_object()) {
        let ty_name = json_str(ty_val.get("Type")).unwrap_or("");
        if ty_name == "Flow" {
            if let Some(fv) = ty_val.get("Flow").and_then(|v| v.as_object()) {
                flow_name = json_str(fv.get("FlowListName")).unwrap_or("").to_string();
                flow_id = json_int(fv.get("FlowId")).unwrap_or(0);
                state_id = json_int(fv.get("StateId")).unwrap_or(1);
                if !flow_name.is_empty() && flow_id > 0 {
                    kind = DynamicInteractKind::Flow;
                }
            }
        } else if ty_name == "Actions" {
            kind = DynamicInteractKind::Actions;
            if let Some(Value::Array(av)) = ty_val.get("Actions")
                && !av.is_empty()
            {
                actions_json = serde_json::to_string(av).unwrap_or_else(|_| "[]".to_string());
            } else {
                actions_json = "[]".to_string();
            }
        }
    }
    if kind == DynamicInteractKind::None {
        kind = DynamicInteractKind::Actions;
        actions_json = "[]".to_string();
    }

    let kind_code = match kind {
        DynamicInteractKind::Flow => 1u8,
        DynamicInteractKind::Actions => 2u8,
        DynamicInteractKind::None => 0u8,
    };
    upsert_persisted_flow_interact_option(
        ctx,
        PersistedFlowInteractOption {
            guid: guid.to_string(),
            cfg_id,
            bt_type: bt_type.to_i32(),
            quest_id,
            node_id,
            kind: kind_code,
            flow_list_name: flow_name.clone(),
            flow_id,
            state_id,
            actions_json: actions_json.clone(),
            text: text.to_string(),
        },
    );

    let Some(scene) = ctx.scene.as_deref_mut() else {
        return;
    };
    let Some(net_id) = scene.find_entity_net_id_by_config_id(cfg_id) else {
        return;
    };

    scene.upsert_dynamic_interact_option_with_bt(
        guid,
        net_id,
        cfg_id,
        bt_type,
        quest_id,
        node_id,
        kind,
        &flow_name,
        flow_id,
        state_id,
        &actions_json,
        text,
    );

    let game_ctx = if quest_id > 0 {
        GameCtxPb {
            CtxType: Some(GameCtxType::BehaviorTree),
            CtxInfo: Some(GameCtxPbCtxInfoOneof::BehaviorTree(BehaviorTreeCtxPb {
                IncId: crate::helpers::quest_types::bt_tree_inc_id(bt_type, quest_id),
                BtType: Some(bt_type),
                BtId: quest_id,
                NodeId: node_id,
            })),
        }
    } else {
        GameCtxPb {
            CtxType: Some(GameCtxType::Entity),
            CtxInfo: Some(GameCtxPbCtxInfoOneof::Entity(EntityCtxPb {
                ConfigId: cfg_id,
                IncId: net_id,
            })),
        }
    };

    ctx.sink.push(
        EntityAddDynamicInteractNotify::MSG_ID,
        &EntityAddDynamicInteractNotify {
            GameCtx: Some(game_ctx),
            EntityId: net_id,
            DelayRemove: false,
            Text: text.as_bytes().to_vec(),
            OptionGuid: guid.as_bytes().to_vec(),
        },
    );
}

fn apply_remove_flow_interact_option<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) {
    let cfg_id = json_int(params.get("EntityId")).unwrap_or(0);
    let mut flow_name_opt = None;
    let mut flow_id_opt = None;
    if let Some(fv) = params.get("Flow").and_then(|v| v.as_object()) {
        flow_name_opt = json_str(fv.get("FlowListName")).map(str::to_string);
        flow_id_opt = json_int(fv.get("FlowId"));
    }
    remove_persisted_flow_interact_options(
        ctx,
        cfg_id,
        flow_name_opt.as_deref(),
        flow_id_opt,
    );
    let Some(scene) = ctx.scene.as_deref_mut() else {
        return;
    };
    let removed = scene.take_matching_dynamic_interact_options(
        cfg_id,
        flow_name_opt.as_deref(),
        flow_id_opt,
    );
    for opt in removed {
        ctx.sink.push(
            EntityRemoveDynamicInteractNotify::MSG_ID,
            &EntityRemoveDynamicInteractNotify {
                OptionGuid: opt.option_guid.into_bytes(),
                EntityId: opt.entity_net_id,
            },
        );
    }
}

fn apply_set_entity_pos<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let Some(cfg_id) = json_int(params.get("EntityId")) else {
        return Ok(());
    };
    let Some(pos) = parse_vector_pos(params.get("Pos")) else {
        return Ok(());
    };
    let yaw_opt = params
        .get("Rot")
        .and_then(|v| v.as_object())
        .and_then(|o| json_float(o.get("Z")))
        .or_else(|| {
            params
                .get("Pos")
                .and_then(|v| v.as_object())
                .and_then(|o| json_float(o.get("A")))
        });
    let Some(scene) = ctx.scene.as_deref_mut() else {
        return Ok(());
    };
    let Some(net_id) = scene.find_entity_net_id_by_config_id(cfg_id) else {
        return Ok(());
    };
    if !scene.set_entity_position(net_id, pos, yaw_opt) {
        return Ok(());
    }
    push_entity_moved(ctx.sink, Some(scene), net_id, pos, yaw_opt);
    let _ = persist_quest_entity_position(ctx, cfg_id, net_id, pos);
    Ok(())
}

fn apply_reset_entity_pos<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let Some(scene) = ctx.scene.as_deref() else {
        return Ok(());
    };
    let Some(cfg_id) = json_int(params.get("EntityId")) else {
        return Ok(());
    };
    let Some(cfg) = ctx
        .assets
        .find_level_entity(scene.instance_id, i64::from(cfg_id))
    else {
        return Ok(());
    };
    let Some(base_pos) = asset_indexes::entity_world_pos(&cfg) else {
        return Ok(());
    };
    let rot = asset_indexes::entity_world_rot(&cfg);
    let gres = gravity::resolve_entity_gravity_with_assets(ctx.assets, scene.instance_id, &cfg, rot);
    let half_h = ctx
        .assets
        .tables
        .blueprint_config
        .items
        .iter()
        .find(|b| b.BlueprintType == cfg.BlueprintType)
        .map_or(0.0, crate::commands::entity::spawn_capsule_half_height);
    let pos = gravity::offset_along_up(base_pos, rot, gres.configured.then_some(gres.dir), half_h);
    if let Some(net_id) = scene.find_entity_net_id_by_config_id(cfg_id) {
        push_entity_moved(ctx.sink, Some(scene), net_id, pos, None);
        let _ = persist_quest_entity_position(ctx, cfg_id, net_id, pos);
    }
    ctx.sink.push(
        EntityPosResetNotify::MSG_ID,
        &EntityPosResetNotify { EntityId: cfg_id },
    );
    Ok(())
}

fn apply_change_entity_camp<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    if ctx.scene.is_none() {
        return Ok(());
    }
    let Some(cfg_id) = json_int(params.get("TargetEntity"))
        .or_else(|| json_int(params.get("EntityId")))
    else {
        return Ok(());
    };
    let Some(camp) = json_int(params.get("Camp")) else {
        return Ok(());
    };
    let map_id = ctx.scene.as_deref().map_or(0, |s| s.instance_id);
    if let Some(pc) = ctx.progress_comp.as_deref_mut() {
        crate::helpers::entity_motion::set_scoped_progress_int(
            &mut pc.info,
            Some(ctx.assets),
            map_id,
            "world_camp",
            i64::from(cfg_id),
            "",
            i64::from(camp),
        );
        ctx.save_progress_dirty()?;
    }
    let scene = ctx.scene.as_deref_mut().expect("checked");
    let Some(net_id) = scene.find_entity_net_id_by_config_id(cfg_id) else {
        return Ok(());
    };
    if let Some(storage) = scene.entity_mut(net_id) {
        storage.config.camp = camp;
    }
    scene.push_combat_receive_pack(
        ctx.sink,
        vec![sonoro_proto::pb::CombatReceiveData {
            Message: Some(
                sonoro_proto::pb::CombatReceiveDataMessageOneof::CombatNotifyData(
                    sonoro_proto::pb::CombatNotifyData {
                        CombatCommon: Some(sonoro_proto::pb::CombatCommon {
                            EntityId: net_id,
                            ..Default::default()
                        }),
                        Message: Some(
                            sonoro_proto::pb::CombatNotifyDataMessageOneof::ModifyEntityCampNotify(
                                ModifyEntityCampNotify {
                                    TargetEntityId: net_id,
                                    Camp: camp,
                                },
                            ),
                        ),
                    },
                ),
            ),
        }],
    );
    Ok(())
}

fn apply_guest_character<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
    add: bool,
) {
    let Some(gid) = json_int(params.get("GuestCharacterId"))
        .or_else(|| json_int(params.get("GuestId")))
    else {
        return;
    };
    if gid <= 0 {
        return;
    }
    if add {
        append_unique_int(&mut ctx.quest_comp.info.world.active_guests, gid);
        ctx.sink
            .push(AddGuestNotify::MSG_ID, &AddGuestNotify { GuestId: gid });
    } else {
        remove_int_value(&mut ctx.quest_comp.info.world.active_guests, gid);
        ctx.sink.push(
            RemoveGuestNotify::MSG_ID,
            &RemoveGuestNotify { GuestId: gid },
        );
    }
    let _ = ctx.save_quest_dirty();
}

fn apply_update_trial_character<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let ids = collect_trial_role_ids(params);
    if ids.is_empty() && ctx.quest_comp.info.env.trial_roles.is_empty() {
        return Ok(());
    }
    let target_ids = if !ids.is_empty() {
        ids
    } else {
        ctx.quest_comp.info.env.trial_roles.clone()
    };
    let auto_change = json_bool(params.get("AutoChange")).unwrap_or(false);
    let enable_map = json_bool(params.get("EnableMapAndTeleport")).unwrap_or(true);
    let dungeon_ids = parse_int_list(params.get("DungeonList"));
    apply_trial_roles_with_options(ctx, &target_ids, enable_map, false, auto_change, &dungeon_ids)
}

fn apply_exec_resurrection<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let revive_id = json_int(params.get("ReviveId")).unwrap_or(1);
    record_progress_add(ctx, "combat:revive_cnt", 1)?;
    let (Some(scene), Some(role_comp)) = (ctx.scene.as_deref_mut(), ctx.role_comp.as_deref_mut())
    else {
        return Ok(());
    };
    let (loc, rot) = crate::helpers::role::push_revive_notify_and_heal_with_dirty(
        ctx.sink,
        scene,
        ctx.assets,
        ctx.fs,
        role_comp,
        Some(&ctx.map_comp.info),
        ctx.events,
        revive_id,
        None,
        ctx.dirty_saves.as_deref_mut(),
    );
    update_player_scene_state(ctx, loc, Some(rot))?;
    Ok(())
}

fn apply_guide_trigger<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &ActionCallbacks<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let Some(gid) = json_int(params.get("GuideId")) else {
        return Ok(());
    };
    if gid <= 0 {
        return Ok(());
    }
    if sonoro_gamesv_data::GameConfig::embedded().autocomplete_guides {
        if let Some(cb) = callbacks.complete_guide {
            return cb(ctx, gid);
        }
        if let Some(gc) = ctx.guide_comp.as_deref_mut() {
            gc.info.add_finished(gid);
            ctx.save_guide_dirty()?;
        }
        return Ok(());
    }
    if ctx
        .guide_comp
        .as_deref()
        .is_some_and(|gc| gc.info.has_finished(gid))
    {
        return Ok(());
    }
    if let Some(Value::Array(conds)) = params.get("Conditions")
        && !conds.is_empty()
    {
        let block = Value::Object(Map::from_iter([
            ("Type".to_owned(), Value::from(0)),
            ("Conditions".to_owned(), Value::Array(conds.clone())),
        ]));
        if !crate::helpers::condition::eval_inline_condition_block(&ctx.make_eval_context(), &block) {
            return Ok(());
        }
    }
    ctx.sink.push(
        GuideCondDoneNotify::MSG_ID,
        &GuideCondDoneNotify { GroupId: gid },
    );
    Ok(())
}

fn apply_finish_dungeon_with_event<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
    fire_dungeon_event: bool,
) -> io::Result<Option<i32>> {
    let is_success = json_bool(params.get("IsSuccess")).unwrap_or(true);
    let inst_id = ctx.scene.as_deref().map_or(0, |s| s.instance_id);
    if is_success && inst_id > 0 {
        ctx.quest_comp.info.mark_dungeon_completed(inst_id);
        ctx.save_quest_dirty()?;
        record_progress_add(ctx, "inst:finish_cnt", 1)?;
    }
    if inst_id > 0 {
        ctx.sink.push(
            InstResultNotify::MSG_ID,
            &InstResultNotify {
                Id: inst_id,
                Succ: is_success,
                IsRecReward: is_success,
                Reason: 1,
            },
        );
        if is_success && inst_id != 8 {
            if fire_dungeon_event {
                crate::helpers::quest_engine::events::on_dungeon_event(ctx, inst_id, true)?;
            } else {
                return Ok(Some(inst_id));
            }
        }
    }
    Ok(None)
}

fn apply_finish_dungeon<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let _ = apply_finish_dungeon_with_event(ctx, params, true)?;
    Ok(())
}

fn apply_settlement_dungeon<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<()> {
    let inst_id = ctx.scene.as_deref().map_or(0, |s| s.instance_id);
    if inst_id > 0 {
        ctx.quest_comp.info.mark_dungeon_completed(inst_id);
        ctx.save_quest_dirty()?;
    }
    ctx.sink.push(
        InstSettleNotify::MSG_ID,
        &InstSettleNotify {
            IsSuccess: true,
            Magnification: 1,
            ..Default::default()
        },
    );
    Ok(())
}

fn apply_timer_action<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &ActionCallbacks<'_, S>,
    quest_id: i32,
    name: &str,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let timer_ty = json_str(params.get("TimerType")).unwrap_or("CountDownChallenge");
    let timer_id = json_int(params.get("TimerId"))
        .or_else(|| json_int(params.get("Id")))
        .unwrap_or_else(|| match timer_ty {
            "CountDownChallenge" => 0,
            "GameStartCountDown" | "PlayStartCountDown" => 1,
            "PublicTime" => 2,
            "WaitTime" => 3,
            "BehaviorTreeTimer1" => 4,
            "BehaviorTreeTimer2" => 5,
            "BehaviorTreeTimer3" => 6,
            "BehaviorTreeTimer4" => 7,
            "BehaviorTreeTimer5" => 8,
            _ => 1,
        });
    let paused_key = format!("inst:timer:{timer_ty}:paused");
    let remain_key = format!("inst:timer:{timer_ty}:remain");
    let now_ms = now_millis();

    let mut is_pause = if name == "ToggleTimerPauseState" {
        json_bool(params.get("IsPause")).unwrap_or(true)
    } else {
        json_bool(params.get("IsPause")).unwrap_or_else(|| {
            ctx.progress_comp
                .as_deref()
                .is_some_and(|pc| pc.info.get_key_int(&paused_key) != 0)
        })
    };

    let bt_remain_secs = ctx.scene.as_deref().and_then(|sc| {
        sc.bt_timers
            .iter()
            .find(|t| (quest_id <= 0 || t.owner_id == quest_id) && t.timer_type == timer_ty)
            .map(|t| {
                let eff_now = if t.paused && t.pause_time_ms > 0 {
                    t.pause_time_ms
                } else {
                    now_ms
                };
                ((t.end_time_ms - eff_now).max(0) / 1000) as i64
            })
    });

    let cur_remain = ctx
        .progress_comp
        .as_deref()
        .and_then(|pc| {
            pc.info
                .dynamic
                .ints
                .iter()
                .find(|kv| kv.key == remain_key)
                .map(|kv| kv.val)
        })
        .or(bt_remain_secs)
        .unwrap_or(0);

    let remain_tick = if name == "ChangeTimer" {
        let ct = params.get("ChangeType").and_then(Value::as_object);
        let op = ct.and_then(|c| json_str(c.get("Type"))).unwrap_or("Set");
        let delta = ct
            .and_then(|c| json_int(c.get("Time")))
            .or_else(|| {
                ct.and_then(|c| c.get("VarForTime"))
                    .map(|v| resolve_var_int_for_bt(ctx, callbacks.bt_type, quest_id, Some(v)))
            })
            .or_else(|| json_int(params.get("Time")))
            .or_else(|| json_int(params.get("RemainTick")))
            .unwrap_or(0);
        let new_remain = match op {
            "Add" => (cur_remain + i64::from(delta)).max(0),
            "Reduce" => (cur_remain - i64::from(delta)).max(0),
            "Set" => i64::from(delta).max(0),
            _ => i64::from(delta).max(0),
        };
        record_progress_int(ctx, &remain_key, new_remain, false)?;
        let set_mode = match op {
            "Add" => TimerSetType::Add,
            "Reduce" => TimerSetType::Sub,
            _ => TimerSetType::Set,
        };
        let mut updated_bt = None;
        if let Some(scene) = ctx.scene.as_deref_mut()
            && let Some(idx) = scene
                .bt_timers
                .iter()
                .position(|t| (quest_id <= 0 || t.owner_id == quest_id) && t.timer_type == timer_ty)
        {
            let owner = scene.bt_timers[idx].owner_id;
            let inc = scene.bt_timers[idx].inc_id;
            let nid = scene.bt_timers[idx].node_id;
            updated_bt = Some(scene.adjust_bt_timer(
                owner, inc, nid, timer_ty, now_ms, delta, set_mode,
            ));
        }
        if let Some(bt) = updated_bt {
            let flow_end = ctx
                .scene
                .as_deref()
                .map_or(bt.end_time_ms, |s| s.wall_to_flow_timestamp(bt.end_time_ms, now_ms));
            let flow_pause = if bt.pause_time_ms > 0 {
                ctx.scene
                    .as_deref()
                    .map_or(bt.pause_time_ms, |s| s.wall_to_flow_timestamp(bt.pause_time_ms, now_ms))
            } else {
                0
            };
            ctx.sink.push(
                UpdateTimerInfoNotify::MSG_ID,
                &UpdateTimerInfoNotify {
                    TreeOwnerId: bt.owner_id,
                    TreeIncId: bt.inc_id,
                    TimerInfo: Some(TimerInfoPb {
                        TimerType: bt.timer_type.into_bytes(),
                        NodeId: bt.node_id,
                        EndTime: flow_end,
                        PauseTime: flow_pause,
                    }),
                },
            );
        }
        new_remain
    } else {
        if let Some(b) = json_bool(params.get("IsPause")) {
            is_pause = b;
        }
        record_progress_int(ctx, &paused_key, i64::from(is_pause), false)?;
        let mut updated_bt = None;
        if let Some(scene) = ctx.scene.as_deref_mut()
            && let Some(t) = scene
                .bt_timers
                .iter_mut()
                .find(|t| (quest_id <= 0 || t.owner_id == quest_id) && t.timer_type == timer_ty)
        {
            if is_pause && !t.paused {
                t.paused = true;
                t.pause_time_ms = now_ms;
            } else if !is_pause && t.paused {
                if t.pause_time_ms > 0 {
                    t.end_time_ms += (now_ms - t.pause_time_ms).max(0);
                }
                t.paused = false;
                t.pause_time_ms = 0;
            }
            updated_bt = Some(t.clone());
        }
        if let Some(bt) = updated_bt {
            let flow_end = ctx
                .scene
                .as_deref()
                .map_or(bt.end_time_ms, |s| s.wall_to_flow_timestamp(bt.end_time_ms, now_ms));
            let flow_pause = if bt.pause_time_ms > 0 {
                ctx.scene
                    .as_deref()
                    .map_or(bt.pause_time_ms, |s| s.wall_to_flow_timestamp(bt.pause_time_ms, now_ms))
            } else {
                0
            };
            ctx.sink.push(
                UpdateTimerInfoNotify::MSG_ID,
                &UpdateTimerInfoNotify {
                    TreeOwnerId: bt.owner_id,
                    TreeIncId: bt.inc_id,
                    TimerInfo: Some(TimerInfoPb {
                        TimerType: bt.timer_type.into_bytes(),
                        NodeId: bt.node_id,
                        EndTime: flow_end,
                        PauseTime: flow_pause,
                    }),
                },
            );
        }
        json_int(params.get("RemainTick"))
            .or_else(|| json_int(params.get("Time")))
            .map(i64::from)
            .unwrap_or(cur_remain)
    };

    let status = if is_pause { 2 } else { 1 };
    let mut timers = BTreeMap::new();
    timers.insert(
        timer_id,
        InstanceTimer {
            Status: status,
            RemainTick: remain_tick.clamp(0, i64::from(i32::MAX)) as i32,
        },
    );
    ctx.sink.push(
        InstanceTimerNotify::MSG_ID,
        &InstanceTimerNotify {
            InstanceTimers: timers,
        },
    );
    Ok(())
}

pub(crate) fn record_progress_add<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    key: &str,
    delta: i64,
) -> io::Result<i64> {
    let Some(pc) = ctx.progress_comp.as_deref_mut() else {
        return Ok(0);
    };
    let next = pc.info.add_key_int(key, delta);
    ctx.save_progress_dirty()?;
    Ok(next)
}

pub(crate) fn record_progress_int<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    key: &str,
    val: i64,
    also_claim: bool,
) -> io::Result<()> {
    let Some(pc) = ctx.progress_comp.as_deref_mut() else {
        return Ok(());
    };
    pc.info.set_key_int(key, val);
    if also_claim {
        pc.info.mark_claim(key);
    }
    ctx.save_progress_dirty()
}

pub(crate) fn record_progress_claim<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    key: &str,
) -> io::Result<()> {
    let Some(pc) = ctx.progress_comp.as_deref_mut() else {
        return Ok(());
    };
    if pc.info.mark_claim(key) {
        ctx.save_progress_dirty()?;
    }
    Ok(())
}

fn apply_random_var<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &mut ActionCallbacks<'_, S>,
    owner_id: i32,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let Some(rv) = params
        .get("Result")
        .or_else(|| params.get("Var"))
        .and_then(|v| v.as_object())
    else {
        return Ok(());
    };
    let Some(base_name) = resolve_var_name(rv) else {
        return Ok(());
    };
    let target_entity_cfg_id = resolve_target_entity_var_cfg_id(ctx, callbacks, owner_id, rv);
    let (store_key, mirror_key, is_global) =
        resolve_var_write_keys(ctx, callbacks, owner_id, rv, base_name);
    let is_float = json_str(rv.get("Type")) == Some("Float");
    let now_ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0u64, |d| d.as_nanos() as u64);

    if is_float {
        let eval_ctx = ctx.make_eval_context_for_bt(callbacks.bt_type, owner_id);
        let lo = params.get("LeftVar").map_or(0.0, |v| {
            crate::helpers::condition::resolve_var_float(&eval_ctx, Some(v))
        });
        let hi = params.get("RightVar").map_or(1.0, |v| {
            crate::helpers::condition::resolve_var_float(&eval_ctx, Some(v))
        });
        let (min_f, max_f) = if lo <= hi { (lo, hi) } else { (hi, lo) };
        let unit = ((now_ns % 1_000_003) as f64) / 1_000_002.0;
        let chosen = min_f + (max_f - min_f) * unit;
        if let Some(mk) = &mirror_key {
            let f = if chosen.is_finite() { chosen } else { 0.0 };
            let iv = f.round().clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32;
            ctx.quest_comp.info.set_var_int(mk, iv);
            ctx.quest_comp.info.set_var_str(mk, &f.to_string());
        }
        return write_set_var_float_and_emit(
            ctx,
            callbacks,
            owner_id,
            base_name,
            &store_key,
            chosen,
            is_global,
            target_entity_cfg_id,
        );
    }

    let has_left = params.get("LeftVar").is_some();
    let chosen = if has_left {
        let lo = resolve_var_int_for_bt(ctx, callbacks.bt_type, owner_id, params.get("LeftVar"));
        let hi = resolve_var_int_for_bt(ctx, callbacks.bt_type, owner_id, params.get("RightVar"));
        let (min_i, max_i) = if lo <= hi { (lo, hi) } else { (hi, lo) };
        let span = i64::from(max_i) - i64::from(min_i) + 1;
        let offset = if span > 0 {
            (now_ns % (span as u64)) as i64
        } else {
            0
        };
        (i64::from(min_i) + offset).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
    } else {
        let max_val = params
            .get("RightVar")
            .map(|rw| resolve_var_int_for_bt(ctx, callbacks.bt_type, owner_id, Some(rw)))
            .unwrap_or(1)
            .max(1);
        (now_ns % (max_val as u64)) as i32
    };

    if let Some(mk) = &mirror_key {
        ctx.quest_comp.info.set_var_int(mk, chosen);
        if !ctx.quest_comp.info.get_var_str(mk).is_empty() {
            ctx.quest_comp.info.set_var_str(mk, "");
        }
    }
    write_set_var_int_and_emit(
        ctx,
        callbacks,
        owner_id,
        base_name,
        &store_key,
        chosen,
        i64::from(chosen),
        is_global,
        target_entity_cfg_id,
    )
}

fn apply_reset_entity_action<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) {
    let Some(scene) = ctx.scene.as_deref_mut() else {
        return;
    };
    let cfg_obj = params
        .get("ResetEntityConfig")
        .and_then(|rc| rc.as_object())
        .unwrap_or(params);
    for cfg_id in parse_int_list(cfg_obj.get("EntityIds")) {
        scene.instance.clear_respawn_cooldown(cfg_id);
        if let Some(net_id) = scene.find_entity_net_id_by_config_id(cfg_id) {
            scene.remove_combine_relations_for_entity(net_id);
            if let Some(ecfg) = ctx
                .assets
                .find_level_entity(scene.instance_id, i64::from(cfg_id))
                && let Some(pos) = asset_indexes::entity_world_pos(&ecfg)
            {
                let rot = asset_indexes::entity_world_rot(&ecfg);
                let _ = scene.set_entity_position(net_id, pos, Some(rot[2]));
                push_entity_moved(ctx.sink, Some(scene), net_id, pos, Some(rot[2]));
            }
        }
    }
    let _ = ctx.save_scene_persistent_dirty();
}

fn apply_change_other_state<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &ActionCallbacks<'_, S>,
    quest_id: i32,
    node_id: i32,
    params: &Map<String, Value>,
) -> io::Result<()> {
    if callbacks.start_flow_state.is_some()
        && let Some(sv) = params.get("State").and_then(|v| v.as_object())
    {
        let fname = json_str(sv.get("FlowListName")).unwrap_or("");
        let fid = json_int(sv.get("FlowId")).unwrap_or(0);
        let sid = json_int(sv.get("StateId")).unwrap_or(1);
        if !fname.is_empty() && fid > 0 {
            crate::helpers::quest_engine::triggers::start_flow_params_bt(
                ctx,
                quest_id,
                node_id,
                callbacks.bt_type,
                fname,
                fid,
                sid,
                true,
                false,
            )?;
        }
    }
    Ok(())
}

fn wake_entity_fsm(scene: &mut Scene, cfg_id: i32, reason: u16) {
    if let Some(net_id) = scene.find_entity_net_id_by_config_id(cfg_id) {
        scene.mark_fsm_dirty(net_id, reason);
    }
}

pub fn apply_entity_gameplay_tag_change<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    net_id: i64,
    tag_ids: &[i32],
    is_add: bool,
) {
    if tag_ids.is_empty() {
        return;
    }
    let Some(scene) = ctx.scene.as_deref_mut() else {
        return;
    };
    if scene.entity(net_id).is_none() {
        return;
    }

    let mut notify_tags = Vec::new();
    if let Some(storage) = scene.entity_mut(net_id) {
        for &tid in tag_ids {
            if tid == 0 {
                continue;
            }
            if is_add {
                let tags = storage.tag.get_or_insert_with(TagComponent::default);
                if !tags.entity_common_tags.contains(&tid) {
                    tags.entity_common_tags.push(tid);
                }
                let cur = tags.tag_count(tid);
                tags.add_tag(tid, 1 - cur);
            } else if let Some(tags) = storage.tag.as_mut() {
                tags.entity_common_tags.retain(|&t| t != tid);
                tags.remove_tag(tid);
            }
            notify_tags.push(CommonTagData {
                TagId: tid,
                RemoveTagIds: is_add,
            });
        }
    }

    if !notify_tags.is_empty()
        && tags_handler::has_client_level_tag_component(scene, Some(ctx.assets), net_id)
    {
        ctx.sink.push(
            EntityCommonTagNotify::MSG_ID,
            &EntityCommonTagNotify {
                Id: net_id,
                Tags: notify_tags,
            },
        );
    }
    scene.mark_fsm_dirty(net_id, wake_reason::TAG);
}

const MONSTER_MOVE_WALK_TAG: &str = "怪物.common.关卡.朝目标点移动.走";
const MONSTER_MOVE_RUN_TAG: &str = "怪物.common.关卡.朝目标点移动.跑";
const MONSTER_WUYINQU_FIRST_APPEAR_TAG: &str = "怪物.common.关卡.无音区专用.怪物首次出场";

fn resolve_battle_tag_id(assets: &Assets, tag_config_id: i32) -> Option<i32> {
    if let Some(entry) = assets.battle_tag(tag_config_id)
        && !entry.AddTag.is_empty()
    {
        return gameplay_tags::id_from_name(&assets.tables.gameplay_tag_remap, &entry.AddTag);
    }
    // Allow synthetic hashed gameplay tag IDs in tests, but never forward raw small config IDs.
    (tag_config_id.unsigned_abs() > 10_000_000).then_some(tag_config_id)
}

fn persist_entity_battle_tag<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    cfg_id: i32,
    tag_id: i32,
    is_add: bool,
) -> io::Result<()> {
    if cfg_id > 0 && tag_id != 0 {
        record_progress_int(
            ctx,
            &format!("battle_tag_ent:{cfg_id}:{tag_id}"),
            i64::from(is_add),
            false,
        )?;
    }
    Ok(())
}

fn schedule_delayed_battle_action<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    owner_id: i32,
    node_id: i32,
    self_entity_config_id: i32,
    bt_type: BtType,
    delay_secs: f32,
    action_val: Value,
) -> bool {
    if !delay_secs.is_finite() || delay_secs <= 0.0 {
        return false;
    }
    let Some(scene) = ctx.scene.as_deref_mut() else {
        return false;
    };
    let delay_ms = ((f64::from(delay_secs) * 1000.0).round() as i64).clamp(1, 300_000);
    let due_ms = crate::scene::now_millis().saturating_add(delay_ms);
    scene
        .pending_delayed_actions
        .push(crate::scene::PendingDelayedActions {
            owner_id,
            node_id,
            self_entity_config_id,
            bt_type,
            actions: vec![action_val],
            due_ms,
        });
    true
}

fn apply_set_battle_state_action<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &ActionCallbacks<'_, S>,
    owner_id: i32,
    node_id: i32,
    params: &Map<String, Value>,
) -> io::Result<()> {
    if ctx.scene.is_none() {
        return Ok(());
    }
    if let Some(so) = params.get("StateOption").and_then(|v| v.as_object())
        && json_str(so.get("Type")) == Some("SetBattleTag")
        && let Some(Value::Array(arr)) = so.get("SetTags")
    {
        for item in arr {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let cfg_id = json_int(obj.get("EntityId")).unwrap_or(0);
            if cfg_id <= 0 {
                continue;
            }
            if json_bool(obj.get("BeforeHide")) == Some(true)
                && let Some(hide_tid) = gameplay_tags::id_from_name(
                    &ctx.assets.tables.gameplay_tag_remap,
                    MONSTER_WUYINQU_FIRST_APPEAR_TAG,
                )
            {
                persist_entity_battle_tag(ctx, cfg_id, hide_tid, true)?;
                if let Some(net_id) = ctx
                    .scene
                    .as_deref()
                    .and_then(|s| s.find_entity_net_id_by_config_id(cfg_id))
                {
                    apply_entity_gameplay_tag_change(ctx, net_id, &[hide_tid], true);
                }
            }
            let delay_secs = json_float(obj.get("DelayTime")).unwrap_or(0.0);
            if delay_secs > 0.0 {
                let mut clean_entry = obj.clone();
                clean_entry.remove("DelayTime");
                clean_entry.remove("BeforeHide");
                let delayed_action = serde_json::json!({
                    "Name": "SetBattleState",
                    "Params": {
                        "StateOption": {
                            "Type": "SetBattleTag",
                            "SetTags": [clean_entry],
                        }
                    }
                });
                if schedule_delayed_battle_action(
                    ctx,
                    owner_id,
                    node_id,
                    callbacks.self_entity_config_id,
                    callbacks.bt_type,
                    delay_secs,
                    delayed_action,
                ) {
                    continue;
                }
            }
            let set_type = json_str(obj.get("SetType")).unwrap_or("Add");
            let is_add = set_type != "Remove";
            let Some(tag_name) = json_str(obj.get("GameplayTag")) else {
                continue;
            };
            let Some(tid) = gameplay_tags::id_from_name(&ctx.assets.tables.gameplay_tag_remap, tag_name)
            else {
                continue;
            };
            persist_entity_battle_tag(ctx, cfg_id, tid, is_add)?;
            if is_add {
                ensure_quest_entity_spawned(ctx, cfg_id);
            }
            if let Some(net_id) = ctx
                .scene
                .as_deref()
                .and_then(|s| s.find_entity_net_id_by_config_id(cfg_id))
            {
                apply_entity_gameplay_tag_change(ctx, net_id, &[tid], is_add);
            }
        }
        return Ok(());
    }
    let in_battle = json_bool(params.get("InBattle"))
        .or_else(|| json_bool(params.get("IsInBattle")))
        .unwrap_or(true);
    if let Some(scene) = ctx.scene.as_deref_mut() {
        scene.force_battle_state(in_battle);
    }
    Ok(())
}

fn wake_ecology_if_unsealed(scene: &mut Scene, cfg_id: i32) {
    let Some(net_id) = scene.find_entity_net_id_by_config_id(cfg_id) else {
        return;
    };
    let in_ecology = scene.entity(net_id).and_then(|st| st.fsm.as_ref()).is_some_and(|fsm| {
        fsm.runtime_nodes.iter().any(|r| {
            crate::fsm::state_hierarchy::path_contains(
                fsm,
                r.active(),
                crate::fsm::types::FSM_STATE_ECOLOGY,
            )
        })
    });
    if in_ecology && let Some(st) = scene.entity_mut(net_id) {
        let tags = st.tag.get_or_insert_with(TagComponent::default);
        if tags.tag_count(crate::fsm::types::ECOLOGY_WAKE_FIGHT_TAG_ID) <= 0 {
            tags.add_tag(crate::fsm::types::ECOLOGY_WAKE_FIGHT_TAG_ID, 1);
        }
        scene.mark_fsm_dirty(net_id, wake_reason::TAG);
    }
}

fn apply_battle_tag_configs<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &ActionCallbacks<'_, S>,
    owner_id: i32,
    node_id: i32,
    btype: &str,
    configs: &[Value],
    wake_on_untagged: bool,
) -> io::Result<()> {
    for entry in configs {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let cfg_id = json_int(obj.get("EntityId")).unwrap_or(0);
        let tag_cfg_id = json_int(obj.get("TagConfigId")).unwrap_or(0);
        if cfg_id <= 0 || (!wake_on_untagged && tag_cfg_id == 0) {
            continue;
        }
        let delay_secs = json_float(obj.get("DelayTime")).unwrap_or(0.0);
        if delay_secs > 0.0 {
            let mut clean_entry = obj.clone();
            clean_entry.remove("DelayTime");
            let delayed_action = serde_json::json!({
                "Name": "ExecBattleAction",
                "Params": {
                    "BattleOption": {
                        "Type": btype,
                        "Configs": [clean_entry],
                    }
                }
            });
            if schedule_delayed_battle_action(
                ctx,
                owner_id,
                node_id,
                callbacks.self_entity_config_id,
                callbacks.bt_type,
                delay_secs,
                delayed_action,
            ) {
                continue;
            }
        }
        if tag_cfg_id != 0
            && let Some(real_tid) = resolve_battle_tag_id(ctx.assets, tag_cfg_id)
        {
            persist_entity_battle_tag(ctx, cfg_id, real_tid, true)?;
            ensure_quest_entity_spawned(ctx, cfg_id);
            if let Some(net_id) = ctx
                .scene
                .as_deref()
                .and_then(|s| s.find_entity_net_id_by_config_id(cfg_id))
            {
                apply_entity_gameplay_tag_change(ctx, net_id, &[real_tid], true);
            }
            if real_tid == crate::fsm::types::BARRIER_UNLOCK_TAG_ID
                && let Some(scene) = ctx.scene.as_deref_mut()
            {
                wake_ecology_if_unsealed(scene, cfg_id);
            }
        }
        if wake_on_untagged && let Some(scene) = ctx.scene.as_deref_mut() {
            wake_entity_fsm(scene, cfg_id, wake_reason::EVENT | wake_reason::TAG);
        }
    }
    Ok(())
}

fn apply_exec_battle_action<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &ActionCallbacks<'_, S>,
    owner_id: i32,
    node_id: i32,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let Some(bo_val) = params.get("BattleOption") else {
        if let Some(scene) = ctx.scene.as_deref_mut() {
            scene.force_battle_state(true);
        }
        return Ok(());
    };
    let Some(bo) = bo_val.as_object() else {
        return Ok(());
    };
    let Some(btype) = json_str(bo.get("Type")) else {
        return Ok(());
    };
    let Some(inst_id) = ctx.scene.as_deref().map(|s| s.instance_id) else {
        return Ok(());
    };

    let walk_tid = gameplay_tags::id_from_name(&ctx.assets.tables.gameplay_tag_remap, MONSTER_MOVE_WALK_TAG)
        .unwrap_or(0);
    let run_tid = gameplay_tags::id_from_name(&ctx.assets.tables.gameplay_tag_remap, MONSTER_MOVE_RUN_TAG)
        .unwrap_or(0);

    match btype {
        "SetBattleTags" => {
            if let Some(Value::Array(cfgs)) = bo.get("Configs") {
                apply_battle_tag_configs(ctx, callbacks, owner_id, node_id, btype, cfgs, false)?;
            }
        }
        "SendBattleEvents" => {
            if let Some(Value::Array(cfgs)) = bo.get("Configs") {
                apply_battle_tag_configs(ctx, callbacks, owner_id, node_id, btype, cfgs, true)?;
            }
        }
        "SetMonsterMoveTarget" => {
            let target_eid = json_int(bo.get("TargetEntityId")).unwrap_or(0);
            let mut target_pos = None;
            if target_eid > 0 {
                if let Some(scene) = ctx.scene.as_deref()
                    && let Some(tnid) = scene.find_entity_net_id_by_config_id(target_eid)
                    && let Some(storage) = scene.entity(tnid)
                    && let Some(tp) = storage.position
                {
                    target_pos = Some(tp.location);
                }
                if target_pos.is_none()
                    && let Some(lcfg) = ctx.assets.find_level_entity(inst_id, i64::from(target_eid))
                {
                    target_pos = asset_indexes::entity_world_pos(&lcfg);
                }
            }
            let move_event_name = json_str(bo.get("MoveEvent")).unwrap_or(MONSTER_MOVE_RUN_TAG);
            let move_tid =
                gameplay_tags::id_from_name(&ctx.assets.tables.gameplay_tag_remap, move_event_name)
                    .unwrap_or(0);
            for mid in parse_int_list(bo.get("MonsterEntityIds")) {
                if mid <= 0 {
                    continue;
                }
                ensure_quest_entity_spawned(ctx, mid);
                if move_tid != 0 {
                    for &other_tid in &[walk_tid, run_tid] {
                        if other_tid != 0 && other_tid != move_tid {
                            persist_entity_battle_tag(ctx, mid, other_tid, false)?;
                            if let Some(mnid) = ctx
                                .scene
                                .as_deref()
                                .and_then(|s| s.find_entity_net_id_by_config_id(mid))
                                && ctx
                                    .scene
                                    .as_deref()
                                    .and_then(|s| s.entity(mnid))
                                    .and_then(|st| st.tag.as_ref())
                                    .is_some_and(|t| t.has_direct_tag(other_tid))
                            {
                                apply_entity_gameplay_tag_change(ctx, mnid, &[other_tid], false);
                            }
                        }
                    }
                    persist_entity_battle_tag(ctx, mid, move_tid, true)?;
                    if let Some(mnid) = ctx
                        .scene
                        .as_deref()
                        .and_then(|s| s.find_entity_net_id_by_config_id(mid))
                    {
                        apply_entity_gameplay_tag_change(ctx, mnid, &[move_tid], true);
                    }
                }
                if let Some(pos) = target_pos
                    && let Some(mnid) = ctx
                        .scene
                        .as_deref()
                        .and_then(|s| s.find_entity_net_id_by_config_id(mid))
                {
                    persist_quest_entity_position(ctx, mid, mnid, pos)?;
                    push_entity_moved(ctx.sink, ctx.scene.as_deref(), mnid, pos, None);
                }
                if let Some(scene) = ctx.scene.as_deref_mut() {
                    wake_entity_fsm(scene, mid, wake_reason::EVENT | wake_reason::TAG);
                }
            }
        }
        "ExitMonsterMoveTarget" => {
            let mut targets = parse_int_list(bo.get("TargetEntities"));
            if targets.is_empty() {
                targets = parse_int_list(bo.get("MonsterEntityIds"));
            }
            let move_tags: Vec<i32> = [walk_tid, run_tid]
                .into_iter()
                .filter(|&tid| tid != 0)
                .collect();
            for cfg_id in targets {
                if cfg_id <= 0 {
                    continue;
                }
                for &tid in &move_tags {
                    persist_entity_battle_tag(ctx, cfg_id, tid, false)?;
                }
                if let Some(net_id) = ctx
                    .scene
                    .as_deref()
                    .and_then(|s| s.find_entity_net_id_by_config_id(cfg_id))
                {
                    apply_entity_gameplay_tag_change(ctx, net_id, &move_tags, false);
                }
                if let Some(scene) = ctx.scene.as_deref_mut() {
                    wake_entity_fsm(scene, cfg_id, wake_reason::TAG | wake_reason::EVENT);
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn apply_battle_tag_replay_entry<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    cfg_id: i32,
    tid: i32,
    is_add: bool,
    spawn_if_add: bool,
) -> (bool, bool) {
    if cfg_id <= 0 || tid == 0 {
        return (false, false);
    }
    let key = format!("battle_tag_ent:{cfg_id}:{tid}");
    let persisted = ctx
        .progress_comp
        .as_deref()
        .map_or(0, |pc| pc.info.get_key_int(&key));
    let mut progress_dirty = false;
    if is_add {
        let mut live_ok = ctx
            .scene
            .as_deref()
            .and_then(|s| s.find_entity_net_id_by_config_id(cfg_id))
            .and_then(|nid| ctx.scene.as_deref().and_then(|s| s.entity(nid)))
            .is_none_or(|st| {
                st.tag
                    .as_ref()
                    .is_some_and(|t| t.tag_count(tid) > 0 && t.entity_common_tags.contains(&tid))
            });
        if persisted == 1 && live_ok {
            return (false, false);
        }
        if persisted != 1
            && let Some(pc) = ctx.progress_comp.as_deref_mut()
        {
            pc.info.set_key_int(&key, 1);
            progress_dirty = true;
        }
        if spawn_if_add && let Some(scene) = ctx.scene.as_deref() && scene.find_entity_net_id_by_config_id(cfg_id).is_none() {
            ensure_quest_entity_spawned(ctx, cfg_id);
            live_ok = ctx
                .scene
                .as_deref()
                .and_then(|s| s.find_entity_net_id_by_config_id(cfg_id))
                .and_then(|nid| ctx.scene.as_deref().and_then(|s| s.entity(nid)))
                .is_none_or(|st| {
                    st.tag
                        .as_ref()
                        .is_some_and(|t| t.tag_count(tid) > 0 && t.entity_common_tags.contains(&tid))
                });
        }
        if !live_ok
            && let Some(net_id) = ctx
                .scene
                .as_deref()
                .and_then(|s| s.find_entity_net_id_by_config_id(cfg_id))
        {
            apply_entity_gameplay_tag_change(ctx, net_id, &[tid], true);
            if tid == crate::fsm::types::BARRIER_UNLOCK_TAG_ID
                && let Some(scene) = ctx.scene.as_deref_mut()
            {
                wake_ecology_if_unsealed(scene, cfg_id);
            }
            return (progress_dirty, true);
        }
        if progress_dirty && let Some(scene) = ctx.scene.as_deref_mut() {
            wake_entity_fsm(scene, cfg_id, wake_reason::TAG | wake_reason::EVENT);
        }
        (progress_dirty, progress_dirty)
    } else {
        let has_live = ctx
            .scene
            .as_deref()
            .and_then(|s| s.find_entity_net_id_by_config_id(cfg_id))
            .and_then(|nid| ctx.scene.as_deref().and_then(|s| s.entity(nid)))
            .is_some_and(|st| {
                st.tag
                    .as_ref()
                    .is_some_and(|t| t.tag_count(tid) > 0 || t.entity_common_tags.contains(&tid))
            });
        if persisted == 0 && !has_live {
            return (false, false);
        }
        if persisted != 0
            && let Some(pc) = ctx.progress_comp.as_deref_mut()
        {
            pc.info.set_key_int(&key, 0);
            progress_dirty = true;
        }
        if has_live
            && let Some(net_id) = ctx
                .scene
                .as_deref()
                .and_then(|s| s.find_entity_net_id_by_config_id(cfg_id))
        {
            apply_entity_gameplay_tag_change(ctx, net_id, &[tid], false);
            return (progress_dirty, true);
        }
        (progress_dirty, progress_dirty)
    }
}

fn replay_battle_tag_actions_recursive<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    actions: &[Value],
    walk_tid: i32,
    run_tid: i32,
    depth: usize,
    progress_dirty: &mut bool,
    any_applied: &mut bool,
) {
    if depth > 8 {
        return;
    }
    for act in actions {
        let Some(obj) = act.as_object() else {
            continue;
        };
        let Some(name) = json_str(obj.get("Name")) else {
            continue;
        };
        let Some(params) = obj.get("Params").and_then(Value::as_object) else {
            continue;
        };
        match name {
            "RunActions" => {
                if let Some(Value::Array(list)) = params.get("ActionList") {
                    replay_battle_tag_actions_recursive(
                        ctx,
                        list,
                        walk_tid,
                        run_tid,
                        depth + 1,
                        progress_dirty,
                        any_applied,
                    );
                }
            }
            "ExecBattleAction" => {
                let Some(bo) = params.get("BattleOption").and_then(Value::as_object) else {
                    continue;
                };
                let Some(btype) = json_str(bo.get("Type")) else {
                    continue;
                };
                match btype {
                    "SetBattleTags" | "SendBattleEvents" => {
                        let wake_untagged = btype == "SendBattleEvents";
                        if let Some(Value::Array(cfgs)) = bo.get("Configs") {
                            for entry in cfgs {
                                let Some(eobj) = entry.as_object() else {
                                    continue;
                                };
                                let cfg_id = json_int(eobj.get("EntityId")).unwrap_or(0);
                                let tag_cfg_id = json_int(eobj.get("TagConfigId")).unwrap_or(0);
                                if cfg_id <= 0 {
                                    continue;
                                }
                                if tag_cfg_id != 0
                                    && let Some(real_tid) =
                                        resolve_battle_tag_id(ctx.assets, tag_cfg_id)
                                {
                                    let (dirty, applied) = apply_battle_tag_replay_entry(
                                        ctx, cfg_id, real_tid, true, true,
                                    );
                                    *progress_dirty |= dirty;
                                    *any_applied |= applied;
                                } else if wake_untagged
                                    && let Some(scene) = ctx.scene.as_deref_mut()
                                {
                                    wake_entity_fsm(
                                        scene,
                                        cfg_id,
                                        wake_reason::EVENT | wake_reason::TAG,
                                    );
                                }
                            }
                        }
                    }
                    "SetMonsterMoveTarget" => {
                        let move_event_name =
                            json_str(bo.get("MoveEvent")).unwrap_or(MONSTER_MOVE_RUN_TAG);
                        let move_tid = gameplay_tags::id_from_name(
                            &ctx.assets.tables.gameplay_tag_remap,
                            move_event_name,
                        )
                        .unwrap_or(0);
                        for mid in parse_int_list(bo.get("MonsterEntityIds")) {
                            if mid <= 0 || move_tid == 0 {
                                continue;
                            }
                            for &other_tid in &[walk_tid, run_tid] {
                                if other_tid != 0 && other_tid != move_tid {
                                    let (dirty, applied) = apply_battle_tag_replay_entry(
                                        ctx, mid, other_tid, false, false,
                                    );
                                    *progress_dirty |= dirty;
                                    *any_applied |= applied;
                                }
                            }
                            let (dirty, applied) =
                                apply_battle_tag_replay_entry(ctx, mid, move_tid, true, true);
                            *progress_dirty |= dirty;
                            *any_applied |= applied;
                        }
                    }
                    "ExitMonsterMoveTarget" => {
                        let mut targets = parse_int_list(bo.get("TargetEntities"));
                        if targets.is_empty() {
                            targets = parse_int_list(bo.get("MonsterEntityIds"));
                        }
                        for cfg_id in targets {
                            if cfg_id <= 0 {
                                continue;
                            }
                            for &tid in &[walk_tid, run_tid] {
                                if tid != 0 {
                                    let (dirty, applied) = apply_battle_tag_replay_entry(
                                        ctx, cfg_id, tid, false, false,
                                    );
                                    *progress_dirty |= dirty;
                                    *any_applied |= applied;
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            "SetBattleState" => {
                if let Some(so) = params.get("StateOption").and_then(Value::as_object)
                    && json_str(so.get("Type")) == Some("SetBattleTag")
                    && let Some(Value::Array(arr)) = so.get("SetTags")
                {
                    for item in arr {
                        let Some(eobj) = item.as_object() else {
                            continue;
                        };
                        let cfg_id = json_int(eobj.get("EntityId")).unwrap_or(0);
                        let is_add = json_str(eobj.get("SetType")).unwrap_or("Add") != "Remove";
                        let Some(tag_name) = json_str(eobj.get("GameplayTag")) else {
                            continue;
                        };
                        let Some(tid) =
                            gameplay_tags::id_from_name(&ctx.assets.tables.gameplay_tag_remap, tag_name)
                        else {
                            continue;
                        };
                        let (dirty, applied) =
                            apply_battle_tag_replay_entry(ctx, cfg_id, tid, is_add, is_add);
                        *progress_dirty |= dirty;
                        *any_applied |= applied;
                    }
                }
            }
            "ClientModifyTargetTag" => {
                let is_add = json_bool(params.get("IsAddTag")).unwrap_or(true);
                let Some(cfg_id) = params
                    .get("Target")
                    .and_then(Value::as_object)
                    .and_then(|t| json_int(t.get("EntityId")))
                    .filter(|&eid| eid > 0)
                else {
                    continue;
                };
                for tname in parse_str_list(params.get("PerformanceTag")) {
                    if let Some(tid) =
                        gameplay_tags::id_from_name(&ctx.assets.tables.gameplay_tag_remap, &tname)
                    {
                        let (dirty, applied) =
                            apply_battle_tag_replay_entry(ctx, cfg_id, tid, is_add, is_add);
                        *progress_dirty |= dirty;
                        *any_applied |= applied;
                    }
                }
            }
            _ => {}
        }
    }
}

pub fn replay_battle_tag_actions_idempotent<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    actions: &[Value],
) -> io::Result<bool> {
    if ctx.scene.is_none() || actions.is_empty() {
        return Ok(false);
    }
    let walk_tid = gameplay_tags::id_from_name(
        &ctx.assets.tables.gameplay_tag_remap,
        MONSTER_MOVE_WALK_TAG,
    )
    .unwrap_or(0);
    let run_tid = gameplay_tags::id_from_name(
        &ctx.assets.tables.gameplay_tag_remap,
        MONSTER_MOVE_RUN_TAG,
    )
    .unwrap_or(0);
    let mut progress_dirty = false;
    let mut any_applied = false;
    replay_battle_tag_actions_recursive(
        ctx,
        actions,
        walk_tid,
        run_tid,
        0,
        &mut progress_dirty,
        &mut any_applied,
    );
    if progress_dirty && let Some(pc) = ctx.progress_comp.as_deref_mut() {
        pc.save(ctx.fs)?;
    }
    Ok(any_applied)
}

pub fn execute_state_actions_with_wait<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &mut ActionCallbacks<'_, S>,
    owner_id: i32,
    node_id: i32,
    self_entity_config_id: i32,
    actions: &[Value],
) -> io::Result<()> {
    if actions.is_empty() {
        return Ok(());
    }
    let mut deferred_wait_ms: i64 = 0;
    for (idx, item) in actions.iter().enumerate() {
        let Some(obj) = item.as_object() else {
            continue;
        };
        if json_str(obj.get("Name")) == Some("Wait") {
            let secs = obj
                .get("Params")
                .and_then(|v| v.as_object())
                .and_then(|p| json_float(p.get("Time")))
                .unwrap_or(0.0);
            if secs.is_finite() && secs > 0.0 && idx + 1 < actions.len() {
                deferred_wait_ms = ((f64::from(secs) * 1000.0).round() as i64).clamp(1, 300_000);
                if let Some(scene) = ctx.scene.as_deref_mut() {
                    let due_ms = crate::scene::now_millis().saturating_add(deferred_wait_ms);
                    scene.pending_delayed_actions.push(crate::scene::PendingDelayedActions {
                        owner_id,
                        node_id,
                        self_entity_config_id,
                        bt_type: callbacks.bt_type,
                        actions: actions[idx + 1..].to_vec(),
                        due_ms,
                    });
                    break;
                }
            }
            continue;
        }
        let mut child_cbs = ActionCallbacks {
            bt_type: callbacks.bt_type,
            is_flow_action: callbacks.is_flow_action,
            flow_action_ctx: callbacks.flow_action_ctx.clone(),
            defer_flow_transition: callbacks.defer_flow_transition,
            deferred_bt_vars: None,
            start_flow: callbacks.start_flow,
            start_flow_state: callbacks.start_flow_state,
            complete_guide: callbacks.complete_guide,
            on_entity_state_changed: callbacks.on_entity_state_changed,
            on_phone_message: callbacks.on_phone_message,
            on_npc_mail: callbacks.on_npc_mail,
            on_time_changed: callbacks.on_time_changed,
            on_weather_changed: callbacks.on_weather_changed,
            on_item_gained: callbacks.on_item_gained,
            on_level_play_enabled: callbacks.on_level_play_enabled,
            on_accept_focus_wait: callbacks.on_accept_focus_wait,
            on_finish_flow_state: callbacks.on_finish_flow_state,
            on_destroy_quest: callbacks.on_destroy_quest,
            on_finish_condition: callbacks.on_finish_condition,
            on_trace_current_quest: callbacks.on_trace_current_quest,
            on_var_changed: callbacks.on_var_changed,
            on_alert_changed: callbacks.on_alert_changed,
            self_entity_config_id: if self_entity_config_id > 0 {
                self_entity_config_id
            } else {
                callbacks.self_entity_config_id
            },
            force_destroy_entities: callbacks.force_destroy_entities,
            bt_level_event: None,
            client_level_events_pushed: callbacks.client_level_events_pushed,
        };
        execute_action(ctx, &mut child_cbs, owner_id, node_id, item)?;
    }
    let _ = deferred_wait_ms;
    Ok(())
}

fn apply_elemental_box_action<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    name: &str,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let Some(target) = params.get("Target").and_then(|v| v.as_object()) else {
        return Ok(());
    };
    let ttype = json_str(target.get("Type")).unwrap_or("");
    if name == "SetElementalBoxToTarget" {
        let Some(box_id) = json_i64(params.get("ElementalBoxId")) else {
            return Ok(());
        };
        let k = if ttype == "Target" {
            let Some(eid) = json_i64(target.get("EntityId")) else {
                return Ok(());
            };
            format!("elemental_box:ent:{eid}")
        } else {
            "elemental_box:player".to_string()
        };
        record_progress_int(ctx, &k, box_id, false)?;
    } else if name == "ChangeElementalBoxState" {
        let Some(state_str) = json_str(params.get("State")) else {
            return Ok(());
        };
        if ttype == "TargetBoxId" {
            let Some(box_id) = json_int(target.get("TargetBoxId")) else {
                return Ok(());
            };
            if box_id <= 0 {
                return Ok(());
            }
            ctx.quest_comp
                .info
                .set_entity_state(i64::from(box_id), state_str);
            ctx.save_quest_dirty()?;
            let upd_opt = ctx.scene.as_deref_mut().and_then(|scene| {
                let nid = scene.find_entity_net_id_by_config_id(box_id)?;
                scene
                    .update_entity_state_tag(&ctx.assets.tables.gameplay_tag_remap, nid, state_str)
                    .map(|upd| (nid, upd))
            });
            if let Some((nid, upd)) = upd_opt {
                emit_entity_state_tags(ctx, nid, upd);
            }
        } else {
            let box_id = ctx
                .progress_comp
                .as_deref()
                .map_or(0, |pc| pc.info.get_key_int("elemental_box:player"));
            record_progress_int(ctx, &format!("elemental_box:state:{box_id}"), 1, false)?;
            ctx.quest_comp
                .info
                .set_var_str("elemental_box_state", state_str);
            ctx.save_quest_dirty()?;
        }
    }
    Ok(())
}

fn apply_ai_control_action<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    name: &str,
    params: &Map<String, Value>,
) -> io::Result<()> {
    for cfg_id in parse_int_list(params.get("EntityIds")) {
        if cfg_id <= 0 {
            continue;
        }
        match name {
            "EnableHostility" => {
                let en = json_bool(params.get("IsEnable")).unwrap_or(true);
                record_progress_int(ctx, &format!("hostility:{cfg_id}"), i64::from(en), false)?;
                if let Some(scene) = ctx.scene.as_deref_mut() {
                    wake_entity_fsm(scene, cfg_id, wake_reason::HATE);
                }
            }
            "EnableAI" => {
                let en = json_bool(params.get("IsEnable")).unwrap_or(true);
                record_progress_int(ctx, &format!("ai_enabled:{cfg_id}"), i64::from(en), false)?;
                if let Some(scene) = ctx.scene.as_deref_mut()
                    && let Some(nid) = scene.find_entity_net_id_by_config_id(cfg_id)
                {
                    if !en {
                        scene.set_battle_entity_active(nid, false);
                    }
                    scene.mark_fsm_dirty(nid, wake_reason::INITIAL);
                }
            }
            "OverrideAiBehaviorTree" => {
                let bt_id = i64::from(json_int(params.get("BehaviorTree")).unwrap_or(0));
                let bkey = json_str(params.get("Key")).unwrap_or("default");
                record_progress_int(ctx, &format!("ai_bt:{cfg_id}:{bkey}"), bt_id, false)?;
                record_progress_int(ctx, &format!("ai_bt_cur:{cfg_id}"), bt_id, false)?;
                if let Some(scene) = ctx.scene.as_deref_mut() {
                    wake_entity_fsm(scene, cfg_id, wake_reason::BLACKBOARD);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn apply_occupation_action<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    bt_type: BtType,
    quest_id: i32,
    node_id: i32,
    is_force: bool,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let otype = json_str(params.get("OccupationType")).unwrap_or("Request");
    let is_req = otype != "Release";
    let inc_id = if quest_id > 0 {
        crate::helpers::quest_types::bt_tree_inc_id(bt_type, quest_id)
    } else {
        0
    };
    let mut occ_names = Vec::new();
    if let Some(Value::Array(arr)) = params.get("Occupations") {
        for item in arr {
            let Some(occ_name) = json_str(Some(item)) else {
                continue;
            };
            occ_names.push(occ_name.to_string());
            record_progress_int(ctx, &format!("occ:{occ_name}"), i64::from(is_req), false)?;
        }
    }
    if let Some(scene) = ctx.scene.as_deref_mut() {
        if is_req {
            for occ_name in &occ_names {
                if is_force
                    && let Some(prev) = scene
                        .bt_occupations
                        .iter()
                        .find(|o| {
                            o.resource_name == *occ_name
                                && !(o.bt_type == bt_type && o.owner_id == quest_id && o.inc_id == inc_id)
                        })
                        .cloned()
                {
                    ctx.sink.push(
                        BtSuspendNotify::MSG_ID,
                        &BtSuspendNotify {
                            NodeId: prev.node_id,
                            SuspendType: SuspendType::Occupation as i32,
                            OccupationInfo: vec![OccupationPbInfo {
                                ResourceName: occ_name.as_bytes().to_vec(),
                                NodeId: node_id,
                                IncId: inc_id,
                            }],
                            TreeOwnerId: prev.owner_id,
                            TreeIncId: prev.inc_id,
                            IsScreenOccupy: false,
                        },
                    );
                }
                scene.upsert_occupation(bt_type, quest_id, inc_id, node_id, occ_name);
            }
        } else if !occ_names.is_empty() {
            scene
                .bt_occupations
                .retain(|o| !occ_names.iter().any(|n| n == &o.resource_name));
        } else if quest_id > 0 {
            scene.release_occupations_for_node_bt(bt_type, quest_id, node_id);
        }
    }
    record_progress_int(ctx, "world:occupation", i64::from(is_req), false)
}

fn apply_set_npc_group_perform<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let pkey = json_str(params.get("Key")).unwrap_or("");
    let Some(pt) = params.get("PerformType").and_then(|v| v.as_object()) else {
        return Ok(());
    };
    if !pkey.is_empty() {
        record_progress_int(ctx, &format!("npc:group_perform:{pkey}"), 1, false)?;
    }
    if let Some(tv) = pt.get("Type") {
        match tv {
            Value::String(pt_type) => {
                if pt_type == "SupportedWalking" {
                    record_progress_int(ctx, "npc:supported_walking", 1, false)?;
                } else if pt_type == "CancelSupportedWalking" {
                    record_progress_int(ctx, "npc:supported_walking", 0, false)?;
                }
            }
            Value::Number(n) => {
                if let Some(pt_id) = n.as_i64() {
                    if pt_id == 0 {
                        if let Some(role_id) = ctx
                            .scene
                            .as_deref()
                            .map(|s| s.current_role_entity_id())
                            .filter(|&id| id > 0)
                        {
                            record_progress_int(ctx, &format!("hold_hand:{role_id}"), 1, false)?;
                        }
                    } else if pt_id == 5 || pt_id == 6 {
                        record_progress_int(ctx, "npc:supported_walking", 1, false)?;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn apply_modify_scene_tag_action<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &ActionCallbacks<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    if ctx.scene.is_none() {
        return Ok(());
    }
    let mut ids = parse_int_list(params.get("EntityIds"));
    if ids.is_empty()
        && json_str(params.get("Type")) == Some("Self")
        && callbacks.self_entity_config_id > 0
    {
        ids.push(callbacks.self_entity_config_id);
    }
    let tags = parse_int_list(params.get("PerformanceTag"));
    if tags.is_empty() {
        return Ok(());
    }
    let is_add = json_bool(params.get("IsAddTag")).unwrap_or(true);
    for cfg_id in ids {
        for &t in &tags {
            record_progress_int(ctx, &format!("tag_ent:{cfg_id}:{t}"), i64::from(is_add), false)?;
        }
        if is_add {
            ensure_quest_entity_spawned(ctx, cfg_id);
        }
        let Some(net_id) = ctx
            .scene
            .as_deref()
            .and_then(|s| s.find_entity_net_id_by_config_id(cfg_id))
        else {
            continue;
        };
        apply_entity_gameplay_tag_change(ctx, net_id, &tags, is_add);
        if let Some(scene) = ctx.scene.as_deref_mut()
            && let Some(storage) = scene.entity_mut(net_id)
        {
            let attrs = storage
                .world_item
                .scene_item_attributes
                .get_or_insert_with(Vec::new);
            if is_add {
                for &t in &tags {
                    if !attrs.contains(&t) {
                        attrs.push(t);
                    }
                }
            } else {
                attrs.retain(|id| !tags.contains(id));
            }
        }
        for &t in &tags {
            ctx.sink.push(
                sonoro_proto::pb::SceneItemAttributeChangeNotify::MSG_ID,
                &sonoro_proto::pb::SceneItemAttributeChangeNotify {
                    EntityId: net_id,
                    IsAdd: is_add,
                    AttributeId: t,
                },
            );
        }
    }
    Ok(())
}

fn resolve_quest_spline_end_pos(
    assets: &Assets,
    instance_id: i32,
    spline_cfg_id: i64,
) -> Option<[f32; 3]> {
    let lcfg = assets.find_level_entity(instance_id, spline_cfg_id)?;
    let base = asset_indexes::entity_world_pos(&lcfg).unwrap_or([0.0, 0.0, 0.0]);
    let rot = asset_indexes::entity_world_rot(&lcfg);
    let mut components = lcfg.ComponentsData.clone();
    if let Some(tpl) = assets.find_template_config(&lcfg.BlueprintType) {
        tpl.ComponentsData.merge_into(&mut components);
    }
    let spline = components.SplineComponent?;
    let opt = spline.Option?.as_object().cloned()?;
    let pts = opt.get("Points")?.as_array()?;
    let last = pts.last()?.as_object()?;
    let off = gravity::rotate_local_offset_ue(parse_vector_pos(last.get("Position"))?, rot);
    Some([base[0] + off[0], base[1] + off[1], base[2] + off[2]])
}

fn parse_lift_move_type_pb(params: &Map<String, Value>) -> Option<LiftMoveTypePb> {
    let mt = params.get("MoveType")?.as_object()?;
    let mt_type = json_str(mt.get("Type")).unwrap_or("Default");
    match mt_type {
        "Teleport" => Some(LiftMoveTypePb {
            Type: Some(LiftMoveType::Teleport),
            MoveTeleport: Some(LiftMoveTypeTeleportPb {
                StartTeleportOffsetDistance: json_float(mt.get("StartTeleportOffsetDistance"))
                    .unwrap_or(0.0),
                EndTeleportOffsetDistance: json_float(mt.get("EndTeleportOffsetDistance"))
                    .unwrap_or(0.0),
                SendTeleportEvent: json_bool(mt.get("SendTeleportEvent")).unwrap_or(false),
                TeleportStartEventOffsetDistance: json_float(
                    mt.get("TeleportStartEventOffsetDistance"),
                )
                .unwrap_or(0.0),
            }),
            ..Default::default()
        }),
        "CustomSpeed" => Some(LiftMoveTypePb {
            Type: Some(LiftMoveType::CustomSpeed),
            CustomSpeed: Some(LiftMoveTypeCustomSpeedPb {
                TotalTime: json_float(mt.get("TotalTime")).unwrap_or(0.0),
                TimePathCurve: json_str(mt.get("TimePathCurve"))
                    .unwrap_or("")
                    .as_bytes()
                    .to_vec(),
            }),
            ..Default::default()
        }),
        _ => Some(LiftMoveTypePb {
            Type: Some(LiftMoveType::Default),
            MoveDefault: Some(LiftMoveTypeDefaultPb {}),
            ..Default::default()
        }),
    }
}

fn apply_server_move_action<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    callbacks: &ActionCallbacks<'_, S>,
    name: &str,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let Some(inst_id) = ctx.scene.as_deref().map(|s| s.instance_id) else {
        return Ok(());
    };
    match name {
        "MoveSceneItem" => {
            let Some(cfg_id) = json_int(params.get("EntityId")) else {
                return Ok(());
            };
            let Some(mc) = params.get("MoveConfig").and_then(|v| v.as_object()) else {
                return Ok(());
            };
            let Some(point) = parse_vector_pos(mc.get("Point")) else {
                return Ok(());
            };
            let mc_type = json_str(mc.get("Type")).unwrap_or("MoveToPoint");
            let move_time = json_float(mc.get("Time"))
                .filter(|&t| t > 0.0)
                .or_else(|| {
                    mc.get("MoveMotion")
                        .and_then(Value::as_object)
                        .and_then(|mm| json_float(mm.get("Time")))
                        .filter(|&t| t > 0.0)
                })
                .unwrap_or(0.0);
            ensure_quest_entity_spawned(ctx, cfg_id);
            let target_pos = if mc_type == "MoveToRelativePosition" {
                let cur_pose = ctx
                    .scene
                    .as_deref()
                    .and_then(|s| {
                        s.find_entity_net_id_by_config_id(cfg_id)
                            .and_then(|nid| s.entity(nid))
                            .and_then(|e| e.position)
                            .map(|p| (p.location, p.rotation))
                    })
                    .or_else(|| {
                        let inst_id = ctx.scene.as_deref().map_or(8, |s| s.instance_id);
                        ctx.assets
                            .find_level_entity(inst_id, i64::from(cfg_id))
                            .and_then(|cfg| {
                                asset_indexes::entity_world_pos(&cfg)
                                    .map(|p| (p, asset_indexes::entity_world_rot(&cfg)))
                            })
                    });
                if let Some((cur_pos, cur_rot)) = cur_pose {
                    let rel = gravity::rotate_local_offset_ue(point, cur_rot);
                    [cur_pos[0] + rel[0], cur_pos[1] + rel[1], cur_pos[2] + rel[2]]
                } else {
                    point
                }
            } else {
                point
            };
            let mut moved_nid = None;
            if let Some(scene) = ctx.scene.as_deref_mut()
                && let Some(net_id) = scene.find_entity_net_id_by_config_id(cfg_id)
            {
                let _ = scene.set_entity_position(net_id, target_pos, None);
                moved_nid = Some(net_id);
            }
            if let Some(net_id) = moved_nid {
                persist_quest_entity_position(ctx, cfg_id, net_id, target_pos)?;
                if move_time > 0.0 {
                    ctx.sink.push(
                        SceneItemMoveTargetNotify::MSG_ID,
                        &SceneItemMoveTargetNotify {
                            MoveInfo: Some(SceneItemMoveTargetInfo {
                                EntityId: net_id,
                                Location: Some(Vector {
                                    X: target_pos[0],
                                    Y: target_pos[1],
                                    Z: target_pos[2],
                                }),
                                MoveTime: move_time,
                                ..Default::default()
                            }),
                        },
                    );
                } else {
                    push_entity_moved(ctx.sink, ctx.scene.as_deref(), net_id, target_pos, None);
                }
            }
        }
        "NpcMoveToPoint" => {
            let Some(cfg_id) =
                parse_quest_entity_id(params.get("Target").or_else(|| params.get("EntityId")))
            else {
                return Ok(());
            };
            let mut pos_opt =
                parse_vector_pos(params.get("Pos")).or_else(|| parse_vector_pos(params.get("TargetPos")));
            if pos_opt.is_none()
                && let Some(Value::Array(pts)) = params.get("Points")
                && let Some(last) = pts.last()
            {
                pos_opt = last
                    .as_object()
                    .and_then(|o| parse_vector_pos(o.get("Position").or(Some(last))));
            }
            let Some(pos) = pos_opt else {
                return Ok(());
            };
            ensure_quest_entity_spawned(ctx, cfg_id);
            if let Some(net_id) = ctx
                .scene
                .as_deref()
                .and_then(|s| s.find_entity_net_id_by_config_id(cfg_id))
            {
                persist_quest_entity_position(ctx, cfg_id, net_id, pos)?;
                push_entity_moved(ctx.sink, ctx.scene.as_deref(), net_id, pos, None);
            }
        }
        "CharacterMoveToPoint" => {
            let Some(cfg_id) = parse_quest_entity_id(params.get("Target")) else {
                return Ok(());
            };
            let Some(pos) = parse_vector_pos(params.get("Pos")) else {
                return Ok(());
            };
            ensure_quest_entity_spawned(ctx, cfg_id);
            if let Some(net_id) = ctx
                .scene
                .as_deref()
                .and_then(|s| s.find_entity_net_id_by_config_id(cfg_id))
            {
                persist_quest_entity_position(ctx, cfg_id, net_id, pos)?;
                push_entity_moved(ctx.sink, ctx.scene.as_deref(), net_id, pos, None);
            }
        }
        "MoveWithSpline" | "NewMoveWithSpline" => {
            let mut target = parse_quest_entity_id(params.get("MoveTarget")).unwrap_or(0);
            if target <= 0
                && let Some(scene) = ctx.scene.as_deref()
                && scene.active_flow_owner_entity_id != 0
            {
                target = scene
                    .find_config_id_by_net_id(scene.active_flow_owner_entity_id)
                    .unwrap_or(0);
            }
            let Some(spline_id) = json_int(params.get("SplineEntityId")) else {
                return Ok(());
            };
            if target <= 0 || spline_id <= 0 {
                return Ok(());
            }
            ensure_quest_entity_spawned(ctx, target);
            let move_spline_config = move_spline_config_from_action(params);
            let now_ms = crate::scene::now_millis();
            let assets = ctx.assets;
            let net_id_opt = ctx.scene.as_deref_mut().and_then(|scene| {
                let net_id = scene.find_entity_net_id_by_config_id(target)?;
                let storage = scene.entity_mut(net_id)?;
                storage.world_item.move_spline = Some(MoveSplineComponent {
                    move_status: Some(MoveStatus::Moving),
                    spline_entity_id: spline_id,
                    runtime_data: None,
                    move_spline_config: move_spline_config.clone(),
                });
                let _ = crate::helpers::entity_motion::start_entity_spline_motion(
                    scene,
                    assets,
                    net_id,
                    target,
                    spline_id,
                    now_ms,
                    crate::schedulers::MotionSource::QuestSpline,
                    true,
                );
                Some(net_id)
            });
            if let Some(net_id) = net_id_opt {
                if let Some(pc) = ctx.progress_comp.as_deref_mut() {
                    let tid = i64::from(target);
                    crate::helpers::entity_motion::set_scoped_progress_int(
                        &mut pc.info,
                        Some(ctx.assets),
                        inst_id,
                        "quest_spline",
                        tid,
                        "",
                        i64::from(spline_id),
                    );
                    crate::helpers::entity_motion::set_scoped_progress_int(
                        &mut pc.info,
                        Some(ctx.assets),
                        inst_id,
                        "quest_spline_active",
                        tid,
                        "",
                        1,
                    );
                    crate::helpers::entity_motion::set_scoped_progress_int(
                        &mut pc.info,
                        Some(ctx.assets),
                        inst_id,
                        "scene_item_spline_active",
                        tid,
                        "",
                        0,
                    );
                    crate::helpers::entity_motion::set_scoped_progress_int(
                        &mut pc.info,
                        Some(ctx.assets),
                        inst_id,
                        "vehicle:spline_active",
                        tid,
                        "",
                        0,
                    );
                    crate::helpers::entity_motion::clear_scoped_world_pos(
                        &mut pc.info,
                        Some(ctx.assets),
                        inst_id,
                        tid,
                    );
                    spline_state::persist_move_spline_config_scoped(
                        &mut pc.info,
                        Some(ctx.assets),
                        inst_id,
                        target,
                        move_spline_config.as_ref(),
                    );
                    pc.save(ctx.fs)?;
                }
                push_spline_status(
                    ctx.sink,
                    net_id,
                    MoveStatus::Moving,
                    spline_id,
                    None,
                    move_spline_config,
                );
            }
        }
        "PlayerMoveToPoint" => {
            if let Some(pos) =
                parse_vector_pos(params.get("Pos")).or_else(|| parse_vector_pos(params.get("TargetPos")))
            {
                let map_id = ctx.assets.resolve_map_config_id(inst_id);
                update_player_scene_state(ctx, pos, None)?;
                push_teleport_notify(
                    ctx,
                    &TeleportNotify {
                        MapId: map_id,
                        Pos: Some(Vector {
                            X: pos[0],
                            Y: pos[1],
                            Z: pos[2],
                        }),
                        Reason: Some(TeleportReason::Action),
                        ..Default::default()
                    },
                );
            }
        }
        "ChangeLiftTarget" => {
            if let Some(cfg_id) = resolve_action_entity_cfg_id(
                ctx.scene.as_deref(),
                callbacks.self_entity_config_id,
                params,
            ) {
                let prev_persisted = ctx.progress_comp.as_deref().and_then(|pc| {
                    let v = crate::helpers::entity_motion::get_scoped_progress_int(
                        &pc.info,
                        Some(ctx.assets),
                        inst_id,
                        "elevator",
                        i64::from(cfg_id),
                        "",
                    )
                    .unwrap_or(0);
                    (v > 0).then_some(v as i32)
                });
                let loc = json_int(params.get("Location")).unwrap_or(0);
                if let Some(pc) = ctx.progress_comp.as_deref_mut() {
                    crate::helpers::entity_motion::set_scoped_progress_int(
                        &mut pc.info,
                        Some(ctx.assets),
                        inst_id,
                        "lift_target",
                        i64::from(cfg_id),
                        "",
                        i64::from(loc),
                    );
                    crate::helpers::entity_motion::set_scoped_progress_int(
                        &mut pc.info,
                        Some(ctx.assets),
                        inst_id,
                        "elevator",
                        i64::from(cfg_id),
                        "",
                        i64::from(loc),
                    );
                    pc.save(ctx.fs)?;
                }
                ensure_quest_entity_spawned(ctx, cfg_id);
                let move_type = parse_lift_move_type_pb(params);
                let move_info = ctx.scene.as_deref_mut().and_then(|scene| {
                    let net_id = scene.find_entity_net_id_by_config_id(cfg_id)?;
                    let storage = scene.entity_mut(net_id)?;
                    let prev_loc = storage.world_item.lift.map(|l| l.location).or(prev_persisted);
                    storage.world_item.lift = Some(LiftComponent { location: loc });
                    Some((net_id, prev_loc))
                });
                if let Some((net_id, prev_loc)) = move_info
                    && loc > 0
                    && prev_loc != Some(loc)
                {
                    let moving_state = if loc > prev_loc.unwrap_or(1) {
                        "关卡.电梯.上升"
                    } else {
                        "关卡.电梯.下降"
                    };
                    ctx.sink.push(
                        ElevatorMoveNotify::MSG_ID,
                        &ElevatorMoveNotify {
                            EntityId: net_id,
                            Location: loc,
                            MoveType: move_type,
                        },
                    );
                    let mut state_cbs = ActionCallbacks {
                        on_entity_state_changed: Some(
                            callbacks
                                .on_entity_state_changed
                                .unwrap_or(crate::helpers::quest_engine::events::on_entity_state_changed),
                        ),
                        ..Default::default()
                    };
                    apply_entity_state_change(ctx, &mut state_cbs, cfg_id, moving_state)?;
                    let _ = crate::helpers::quest_engine::on_condition_state_changed(ctx)?;
                } else {
                    let _ = crate::helpers::quest_engine::on_condition_state_changed(ctx)?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn parse_quest_entity_id(value_opt: Option<&Value>) -> Option<i32> {
    let value = value_opt?;
    if let Some(id) = json_int(Some(value)) {
        return Some(id);
    }
    value
        .as_object()
        .and_then(|o| json_int(o.get("EntityId")))
}

fn persist_quest_entity_position<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    config_id: i32,
    net_id: i64,
    pos: [f32; 3],
) -> io::Result<()> {
    if !pos.iter().all(|v| v.is_finite()) {
        return Ok(());
    }
    let (entity_type, is_player_entity, position_opt) = {
        let Some(scene) = ctx.scene.as_deref_mut() else {
            return Ok(());
        };
        if !scene.set_entity_position(net_id, pos, None) {
            return Ok(());
        }
        if let Some(ds) = ctx.dirty_saves.as_deref_mut() {
            ds.mark_entity_dirty(net_id);
        } else {
            scene.save_entity_by_net_id(ctx.fs, net_id)?;
        }
        let Some(storage) = scene.entity(net_id) else {
            return Ok(());
        };
        (
            storage.config.entity_type,
            storage.player_id.is_some(),
            storage.position,
        )
    };

    if !matches!(entity_type, EntityType::Player | EntityType::PlayerEntity) && !is_player_entity
    {
        let Some(pc) = ctx.progress_comp.as_deref_mut() else {
            return Ok(());
        };
        let Some(position) = position_opt else {
            return Ok(());
        };
        let fields = ["x", "y", "z", "roll", "pitch", "yaw"];
        let values = [
            position.location[0],
            position.location[1],
            position.location[2],
            position.rotation[0],
            position.rotation[1],
            position.rotation[2],
        ];
        let map_id = ctx.scene.as_deref().map_or(0, |s| s.instance_id);
        for (field, value) in fields.into_iter().zip(values) {
            crate::helpers::entity_motion::set_scoped_progress_int(
                &mut pc.info,
                Some(ctx.assets),
                map_id,
                "world_pos",
                i64::from(config_id),
                &format!(":{field}"),
                i64::from(value.to_bits()),
            );
        }
        pc.save(ctx.fs)?;
    }
    Ok(())
}

fn apply_vehicle_enter_for_player<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    veh_cid: i32,
    seat: i32,
    is_teleport_enter: bool,
) -> io::Result<()> {
    record_progress_int(ctx, "vehicle:cur", i64::from(veh_cid), false)?;
    record_progress_int(ctx, "vehicle:seat", i64::from(seat), false)?;
    ensure_quest_entity_spawned(ctx, veh_cid);
    let player_id = ctx.basic_comp.player_id;
    let found = ctx.scene.as_deref_mut().and_then(|scene| {
        let inst_id = scene.instance_id;
        let veh_nid = scene.find_entity_net_id_by_config_id(veh_cid)?;
        for ent in &mut scene.entities {
            if ent.net_id != veh_nid
                && let Some(veh) = ent.vehicle.as_mut()
            {
                veh.occupied = false;
            }
        }
        let mut tp_pos = None;
        if let Some(storage) = scene.entity_mut(veh_nid) {
            storage.vehicle.get_or_insert_with(Default::default).occupied = true;
            if is_teleport_enter {
                tp_pos = storage.position;
            }
        }
        Some((inst_id, veh_nid, tp_pos))
    });
    if let Some((inst_id, veh_nid, tp_pos)) = found {
        if let Some(vp) = tp_pos {
            if let Some(scene) = ctx.scene.as_deref_mut() {
                scene.flow_teleported_player = true;
            }
            update_player_scene_state(ctx, vp.location, Some(vp.rotation))?;
            push_teleport_notify(
                ctx,
                &TeleportNotify {
                    MapId: inst_id,
                    Pos: Some(Vector {
                        X: vp.location[0],
                        Y: vp.location[1],
                        Z: vp.location[2],
                    }),
                    Rot: Some(Vector {
                        X: vp.rotation[0],
                        Y: vp.rotation[1],
                        Z: vp.rotation[2],
                    }),
                    Reason: Some(TeleportReason::Action),
                    ..Default::default()
                },
            );
        }
        ctx.sink.push(
            VehicleUpdateNotify::MSG_ID,
            &VehicleUpdateNotify {
                EntityId: veh_nid,
                PlayerId: player_id,
                SeatId: seat,
                ExitType: Some(ExitVehicleType::ExitVehicleTypeNormal),
                ..Default::default()
            },
        );
        if let Some(scene) = ctx.scene.as_deref_mut() {
            crate::helpers::role::sync_player_vehicle_position_state(scene, true);
        }
    }
    Ok(())
}

fn apply_vehicle_waterfall_climbing<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    params: &Map<String, Value>,
) -> io::Result<()> {
    let spline_id = json_int(params.get("SplineEntityId")).unwrap_or(0);
    if spline_id > 0
        && let Some(scene) = ctx.scene.as_deref_mut()
        && let Some(end_pos) =
            resolve_quest_spline_end_pos(ctx.assets, scene.instance_id, i64::from(spline_id))
    {
        scene.last_waterfall_spline_end = Some((end_pos, crate::scene::now_millis()));
    }
    let Some(cg) = params.get("ChangeGravity").and_then(Value::as_object) else {
        return Ok(());
    };
    let Some(raw_dir) = cg.get("GravityDirection") else {
        return Ok(());
    };
    let grav_dir = match raw_dir {
        Value::String(axis) => sonoro_gamesv_data::tables::entity_components::base_info::GravityDirection {
            Type: Some("WorldAxis".to_string()),
            WorldAxis: Some(axis.clone()),
            Direction: None,
        },
        Value::Object(_) => serde_json::from_value(raw_dir.clone()).unwrap_or_default(),
        _ => return Ok(()),
    };
    let resolved = crate::helpers::gravity::resolve_direction(&grav_dir, [0.0; 3]);
    if resolved.configured
        && let Some(scene) = ctx.scene.as_deref_mut()
    {
        scene.set_current_role_gravity(resolved.dir);
    }
    Ok(())
}

fn apply_vehicle_action<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    name: &str,
    params: &Map<String, Value>,
    self_entity_cfg_id: i32,
) -> io::Result<()> {
    let resolved_self_cfg_id: Option<i32> = if self_entity_cfg_id > 0 {
        Some(self_entity_cfg_id)
    } else {
        ctx.scene.as_deref().and_then(|scene| {
            (scene.active_flow_owner_entity_id != 0)
                .then(|| scene.find_config_id_by_net_id(scene.active_flow_owner_entity_id))
                .flatten()
                .filter(|&id| id > 0)
        })
    };
    let fallback_self_cfg_id = || resolved_self_cfg_id;
    match name {
        "VehicleEnter" | "TeleportToAndEnterVehicle" => {
            let seat = json_int(params.get("Seat")).unwrap_or(0);
            let is_teleport_enter = name == "TeleportToAndEnterVehicle";
            let vt_obj = params.get("VehicleTarget").and_then(|v| v.as_object());
            let vt_type = vt_obj.and_then(|vt| json_str(vt.get("Type"))).unwrap_or("");
            let vt_vid = vt_obj.and_then(|vt| json_int(vt.get("VehicleId")));

            if params.get("ForceExitLastVehicle").and_then(Value::as_bool) == Some(true)
                && let (Some(scene), Some(pc)) =
                    (ctx.scene.as_deref_mut(), ctx.progress_comp.as_deref_mut())
            {
                crate::helpers::role::dismount_active_vehicle_with_dirty(
                    ctx.sink,
                    Some(scene),
                    pc,
                    ctx.assets,
                    ctx.fs,
                    ctx.basic_comp.player_id,
                    ctx.dirty_saves.as_deref_mut(),
                );
            }

            if vt_type == "PlayerMotor" {
                if let Some(motor_cfg_id) = ctx.assets.get_motorcycle_config_id() {
                    let inst_id = ctx.scene.as_deref().map_or(8, |s| s.instance_id);
                    let summon_pose = vt_obj
                        .and_then(|vt| json_i64(vt.get("SummonPositionEntityId")))
                        .and_then(|eid| ctx.assets.find_level_entity(inst_id, eid))
                        .and_then(|cfg| lifted_entity_marker_pose(ctx.assets, inst_id, &cfg))
                        .map(|(pos, rot, _)| (pos, rot[2]));
                    let mut motor_nid_opt = None;
                    let mut moved_pose = None;
                    if let Some(scene) = ctx.scene.as_deref_mut()
                        && let Some(motor_nid) = scene.find_entity_net_id_by_config_id(motor_cfg_id)
                    {
                        motor_nid_opt = Some(motor_nid);
                        let cur_pos = scene
                            .entity(motor_nid)
                            .and_then(|e| e.position)
                            .map(|p| p.location);
                        let target_pose = summon_pose.or_else(|| {
                            let is_offscreen = cur_pos.is_none_or(|p| p[0] <= -9999.0 && p[2] <= -9999.0);
                            is_offscreen
                                .then(|| {
                                    scene
                                        .instance
                                        .players
                                        .first()
                                        .map(|p| (p.location, p.rotation[2]))
                                })
                                .flatten()
                        });
                        if let Some((pos, yaw)) = target_pose {
                            let _ = scene.set_entity_position(motor_nid, pos, Some(yaw));
                            moved_pose = Some((pos, yaw));
                        }
                    }
                    if let (Some(motor_nid), Some((pos, yaw))) = (motor_nid_opt, moved_pose) {
                        push_entity_moved(ctx.sink, ctx.scene.as_deref(), motor_nid, pos, Some(yaw));
                    }
                    if let Some(motor_nid) = motor_nid_opt {
                        record_progress_int(ctx, "motor:summoned", 1, false)?;
                        record_progress_int(ctx, "motor:riding", 1, false)?;
                        record_progress_int(ctx, "motor:entity_id", motor_nid, false)?;
                    }
                    return apply_vehicle_enter_for_player(
                        ctx,
                        motor_cfg_id,
                        seat,
                        is_teleport_enter || summon_pose.is_some(),
                    );
                }
                return Ok(());
            }

            if let Some(et) = params.get("EnteringTarget").and_then(|v| v.as_object()) {
                let target_ty = json_str(et.get("Type")).unwrap_or("Player");
                if let Some(vid) = json_int(et.get("TargetVehicle"))
                    .or(vt_vid)
                    .or_else(|| json_int(params.get("VehicleEntityId")))
                    .or_else(fallback_self_cfg_id)
                {
                    ensure_quest_entity_spawned(ctx, vid);
                    if target_ty == "Npc" {
                        if let Some(npc_cid) = json_int(et.get("TargetNpc")) {
                            ensure_quest_entity_spawned(ctx, npc_cid);
                            record_vehicle_npc_link(ctx, i64::from(npc_cid), i64::from(vid), seat)?;
                            if let Some(scene) = ctx.scene.as_deref_mut()
                                && let (Some(npc_nid), Some(veh_nid)) = (
                                    scene.find_entity_net_id_by_config_id(npc_cid),
                                    scene.find_entity_net_id_by_config_id(vid),
                                )
                            {
                                if let Some(ns) = scene.entity_mut(npc_nid) {
                                    ns.npc_drive_vehicle = Some(
                                        crate::component::entity::small::NpcDriveVehicleComponent {
                                            vehicle_entity_id: veh_nid,
                                            seat,
                                        },
                                    );
                                }
                                ctx.sink.push(
                                    VehicleUpdateEntityNotify::MSG_ID,
                                    &VehicleUpdateEntityNotify {
                                        EntityId: npc_nid,
                                        VehicleCreatureId: veh_nid,
                                        Seat: seat,
                                        IsEntering: true,
                                        ..Default::default()
                                    },
                                );
                            }
                        }
                        return Ok(());
                    }
                    return apply_vehicle_enter_for_player(ctx, vid, seat, is_teleport_enter);
                }
            }

            if let Some(vid) = json_int(params.get("VehicleEntityId"))
                .or_else(|| json_int(params.get("TargetVehicle")))
                .or(vt_vid)
                .or_else(fallback_self_cfg_id)
            {
                ensure_quest_entity_spawned(ctx, vid);
                if vid > 0 {
                    apply_vehicle_enter_for_player(ctx, vid, seat, is_teleport_enter)?;
                }
            } else if let Some(tv) = params.get("ToVehicle").and_then(|v| v.as_object()) {
                let tv_type = json_str(tv.get("Type")).unwrap_or("");
                if let Some(vid) = json_int(tv.get("EntityId")) {
                    ensure_quest_entity_spawned(ctx, vid);
                    if let Some(pc) = ctx.progress_comp.as_deref() {
                        let prev_vid = pc.info.get_key_int("vehicle:cur") as i32;
                        if prev_vid > 0 && prev_vid != vid {
                            let mut old_veh_nid = 0i64;
                            if let Some(scene) = ctx.scene.as_deref_mut()
                                && let Some(old_nid) = scene.find_entity_net_id_by_config_id(prev_vid)
                            {
                                old_veh_nid = old_nid;
                                if let Some(os) = scene.entity_mut(old_nid)
                                    && let Some(old_veh) = os.vehicle.as_mut()
                                {
                                    old_veh.occupied = false;
                                }
                            }
                            ctx.sink.push(
                                VehicleUpdateNotify::MSG_ID,
                                &VehicleUpdateNotify {
                                    EntityId: old_veh_nid,
                                    PlayerId: ctx.basic_comp.player_id,
                                    SeatId: -1,
                                    ExitType: Some(ExitVehicleType::ExitVehicleTypeNormal),
                                    ..Default::default()
                                },
                            );
                        }
                    }
                    apply_vehicle_enter_for_player(ctx, vid, seat, is_teleport_enter)?;
                } else if tv_type == "FishingBoat" {
                    record_progress_int(ctx, "fish:boat_active", 1, false)?;
                    let matched = ctx.scene.as_deref_mut().and_then(|scene| {
                        for storage in &mut scene.entities {
                            if let Some(veh) = storage.vehicle.as_mut() {
                                veh.occupied = true;
                                return Some((storage.net_id, storage.config.config_id, storage.position));
                            }
                        }
                        None
                    });
                    if let Some((nid, cfg_id, pos_opt)) = matched {
                        record_progress_int(ctx, "vehicle:cur", i64::from(cfg_id), false)?;
                        record_progress_int(ctx, "vehicle:seat", i64::from(seat), false)?;
                        if is_teleport_enter
                            && let Some(vp) = pos_opt
                            && let Some(inst_id) = ctx.scene.as_deref().map(|s| s.instance_id)
                        {
                            let map_id = ctx.assets.resolve_map_config_id(inst_id);
                            update_player_scene_state(ctx, vp.location, Some(vp.rotation))?;
                            push_teleport_notify(
                                ctx,
                                &TeleportNotify {
                                    MapId: map_id,
                                    Pos: Some(Vector {
                                        X: vp.location[0],
                                        Y: vp.location[1],
                                        Z: vp.location[2],
                                    }),
                                    Rot: Some(Vector {
                                        X: vp.rotation[0],
                                        Y: vp.rotation[1],
                                        Z: vp.rotation[2],
                                    }),
                                    Reason: Some(TeleportReason::Action),
                                    ..Default::default()
                                },
                            );
                        }
                        ctx.sink.push(
                            VehicleUpdateNotify::MSG_ID,
                            &VehicleUpdateNotify {
                                EntityId: nid,
                                PlayerId: ctx.basic_comp.player_id,
                                SeatId: seat,
                                ExitType: Some(ExitVehicleType::ExitVehicleTypeNormal),
                                ..Default::default()
                            },
                        );
                        if let Some(scene) = ctx.scene.as_deref_mut() {
                            crate::helpers::role::sync_player_vehicle_position_state(scene, true);
                        }
                    }
                }
            }
        }
        "VehicleExitPlayer" => {
            let vehicle_id = ctx
                .progress_comp
                .as_deref()
                .map_or(0, |pc| pc.info.get_key_int("vehicle:cur") as i32);
            let motor_riding = ctx
                .progress_comp
                .as_deref()
                .is_some_and(|pc| pc.info.get_key_int("motor:riding") > 0);
            let motor_eid = ctx
                .progress_comp
                .as_deref()
                .map_or(0, |pc| pc.info.get_key_int("motor:entity_id"));
            record_progress_int(ctx, "vehicle:cur", 0, false)?;
            record_progress_int(ctx, "vehicle:seat", -1, false)?;
            record_progress_int(ctx, "motor:riding", 0, false)?;
            record_progress_int(ctx, "motor:entity_id", 0, false)?;
            let exit_type = match params
                .get("ExitType")
                .and_then(|v| v.get("Type"))
                .and_then(Value::as_str)
            {
                Some("Launch") => ExitVehicleType::ExitVehicleTypeLaunch,
                Some("DelayShow") => ExitVehicleType::ExitVehicleTypeDelayShow,
                Some("SeatStandUp") => ExitVehicleType::ExitVehicleTypeSeatStandUp,
                Some("AllRole") => ExitVehicleType::ExitVehicleTypeAllRole,
                _ => ExitVehicleType::ExitVehicleTypeNormal,
            };
            if ctx.scene.is_some() {
                let mut veh_nid = 0i64;
                let mut was_occupied = false;
                if let Some(scene) = ctx.scene.as_deref_mut() {
                    crate::helpers::role::sync_player_vehicle_position_state(scene, false);
                    if vehicle_id > 0
                        && let Some(nid) = scene.find_entity_net_id_by_config_id(vehicle_id)
                    {
                        veh_nid = nid;
                    } else if let Some(found) = scene
                        .entities
                        .iter()
                        .find(|e| e.vehicle.as_ref().is_some_and(|v| v.occupied))
                    {
                        veh_nid = found.net_id;
                    } else if motor_eid > 0 {
                        veh_nid = motor_eid;
                    }
                    if veh_nid != 0
                        && let Some(vs) = scene.entity_mut(veh_nid)
                        && let Some(veh) = vs.vehicle.as_mut()
                    {
                        was_occupied = veh.occupied;
                        veh.occupied = false;
                    }
                }
                if veh_nid != 0 || vehicle_id > 0 || motor_riding || was_occupied {
                    ctx.sink.push(
                        VehicleUpdateNotify::MSG_ID,
                        &VehicleUpdateNotify {
                            EntityId: veh_nid,
                            PlayerId: ctx.basic_comp.player_id,
                            SeatId: -1,
                            ExitType: Some(exit_type),
                            ..Default::default()
                        },
                    );
                }
                if params.get("DestroyVehicle").and_then(Value::as_bool) == Some(true)
                    && vehicle_id > 0
                {
                    destroy_config_ids(ctx, &[vehicle_id])?;
                }
            }
        }
        "VehicleEnterNpc" => {
            if let Some(npc_cfg) = json_int(params.get("Target"))
                .or_else(|| json_int(params.get("NpcEntityId")))
                .or_else(|| json_int(params.get("TargetNpc")))
                && npc_cfg > 0
            {
                let seat = json_int(params.get("Seat")).unwrap_or(0);
                let veh_cfg = json_int(params.get("VehicleEntityId"))
                    .or_else(|| json_int(params.get("VehicleId")))
                    .or_else(|| {
                        resolve_action_entity_cfg_id(
                            ctx.scene.as_deref(),
                            self_entity_cfg_id,
                            params,
                        )
                    })
                    .or_else(|| {
                        ctx.scene.as_deref().and_then(|s| {
                            s.entities
                                .iter()
                                .find(|e| e.vehicle.is_some_and(|v| v.occupied))
                                .map(|e| e.config.config_id)
                        })
                    })
                    .unwrap_or(0);
                if veh_cfg > 0 {
                    ensure_quest_entity_spawned(ctx, npc_cfg);
                    ensure_quest_entity_spawned(ctx, veh_cfg);
                    record_vehicle_npc_link(ctx, i64::from(npc_cfg), i64::from(veh_cfg), seat)?;
                    if let Some(scene) = ctx.scene.as_deref_mut()
                        && let (Some(npc_nid), Some(veh_nid)) = (
                            scene.find_entity_net_id_by_config_id(npc_cfg),
                            scene.find_entity_net_id_by_config_id(veh_cfg),
                        )
                    {
                        if let Some(ns) = scene.entity_mut(npc_nid) {
                            ns.npc_drive_vehicle = Some(
                                crate::component::entity::small::NpcDriveVehicleComponent {
                                    vehicle_entity_id: veh_nid,
                                    seat,
                                },
                            );
                        }
                        ctx.sink.push(
                            VehicleUpdateEntityNotify::MSG_ID,
                            &VehicleUpdateEntityNotify {
                                EntityId: npc_nid,
                                VehicleCreatureId: veh_nid,
                                Seat: seat,
                                IsEntering: true,
                                ..Default::default()
                            },
                        );
                    }
                }
            }
        }
        "VehicleExitNpc" => {
            if let Some(npc_cfg) = json_int(params.get("NpcEntityId"))
                .or_else(|| json_int(params.get("TargetNpc")))
            {
                let exit_obj = params.get("ExitType").and_then(Value::as_object);
                let exit_type_str = exit_obj
                    .and_then(|o| json_str(o.get("Type")))
                    .unwrap_or("Normal");
                let exit_pb = match exit_type_str {
                    "Launch" => ExitVehicleType::ExitVehicleTypeLaunch,
                    "DelayShow" => ExitVehicleType::ExitVehicleTypeDelayShow,
                    "SeatStandUp" => ExitVehicleType::ExitVehicleTypeSeatStandUp,
                    "AllRole" => ExitVehicleType::ExitVehicleTypeAllRole,
                    _ => ExitVehicleType::ExitVehicleTypeNormal,
                };
                let teleport_pos = if exit_type_str == "Teleport" {
                    exit_obj.and_then(|o| parse_vector_pos(o.get("Pos")))
                } else {
                    None
                };
                record_vehicle_npc_link(ctx, i64::from(npc_cfg), 0, -1)?;
                let exited_nid = if let Some(scene) = ctx.scene.as_deref_mut()
                    && npc_cfg > 0
                    && let Some(npc_nid) = scene.find_entity_net_id_by_config_id(npc_cfg)
                {
                    let prev_veh_nid = scene
                        .entity_mut(npc_nid)
                        .and_then(|ns| ns.npc_drive_vehicle.take())
                        .map_or(0, |v| v.vehicle_entity_id);
                    ctx.sink.push(
                        VehicleUpdateEntityNotify::MSG_ID,
                        &VehicleUpdateEntityNotify {
                            EntityId: npc_nid,
                            VehicleCreatureId: prev_veh_nid,
                            Seat: -1,
                            IsEntering: false,
                            ExitType: Some(exit_pb),
                            ..Default::default()
                        },
                    );
                    Some(npc_nid)
                } else {
                    None
                };
                if let (Some(npc_nid), Some(pos)) = (exited_nid, teleport_pos) {
                    persist_quest_entity_position(ctx, npc_cfg, npc_nid, pos)?;
                    push_entity_moved(ctx.sink, ctx.scene.as_deref(), npc_nid, pos, None);
                }
            }
        }
        "VehicleTeleport" => {
            let mut pos_opt = parse_vector_pos(params.get("Pos"));
            let mut rot_opt = params
                .get("Rot")
                .and_then(|v| v.as_object())
                .map(|r| {
                    [
                        json_float(r.get("X")).unwrap_or(0.0),
                        json_float(r.get("Y")).unwrap_or(0.0),
                        json_float(r.get("Z")).or_else(|| json_float(r.get("A"))).unwrap_or(0.0),
                    ]
                });
            let target_veh = params.get("TargetVehicle").and_then(|v| v.as_object());
            let tv_type = target_veh
                .and_then(|tv| json_str(tv.get("Type")))
                .unwrap_or("Current");
            let appointed_vid = target_veh
                .and_then(|tv| json_int(tv.get("VehicleId")))
                .unwrap_or(0);
            if pos_opt.is_none()
                && tv_type == "FishingBoat"
                && let Some(dock_id) = json_int(params.get("AppointedDock"))
                && dock_id > 0
            {
                let sailing_pt = ctx
                    .assets
                    .read_raw_json_array("FishingPort")
                    .into_iter()
                    .find(|p| json_int(p.get("Id")) == Some(dock_id))
                    .and_then(|p| json_int(p.get("SailingPoint")));
                if let Some(sp_id) = sailing_pt
                    && let Some(fp) = ctx
                        .assets
                        .read_raw_json_array("FishingPosition")
                        .into_iter()
                        .find(|p| json_int(p.get("Id")) == Some(sp_id))
                {
                    if let Some(arr) = fp.get("Position").and_then(Value::as_array)
                        && arr.len() >= 3
                    {
                        pos_opt = Some([
                            json_float(arr.first()).unwrap_or(0.0),
                            json_float(arr.get(1)).unwrap_or(0.0),
                            json_float(arr.get(2)).unwrap_or(0.0),
                        ]);
                    }
                    if rot_opt.is_none()
                        && let Some(arr) = fp.get("Rotation").and_then(Value::as_array)
                        && arr.len() >= 3
                    {
                        rot_opt = Some([
                            json_float(arr.first()).unwrap_or(0.0),
                            json_float(arr.get(1)).unwrap_or(0.0),
                            json_float(arr.get(2)).unwrap_or(0.0),
                        ]);
                    }
                }
            }
            if let Some(pos) = pos_opt
                && ctx.scene.is_some()
            {
                update_player_scene_state(ctx, pos, rot_opt)?;
                let target_vehicles: Vec<(i32, i64)> = ctx
                    .scene
                    .as_deref()
                    .expect("checked")
                    .entities
                    .iter()
                    .filter(|s| match tv_type {
                        "Appointed" if appointed_vid > 0 => s.config.config_id == appointed_vid,
                        _ => s.vehicle.is_some_and(|v| v.occupied),
                    })
                    .map(|s| (s.config.config_id, s.net_id))
                    .collect();
                let target_nids: Vec<i64> =
                    target_vehicles.iter().map(|&(_, nid)| nid).collect();
                let yaw_opt = rot_opt.map(|r| r[2]);
                for (cfg_id, net_id) in target_vehicles {
                    if let Some(scene) = ctx.scene.as_deref_mut() {
                        let _ = scene.set_entity_position(net_id, pos, yaw_opt);
                    }
                    persist_quest_entity_position(ctx, cfg_id, net_id, pos)?;
                    push_entity_moved(ctx.sink, ctx.scene.as_deref(), net_id, pos, yaw_opt);
                }
                if !target_nids.is_empty()
                    && let Some(scene) = ctx.scene.as_deref_mut()
                {
                    for ent in &mut scene.entities {
                        if ent
                            .npc_drive_vehicle
                            .is_some_and(|nd| target_nids.contains(&nd.vehicle_entity_id))
                            && let Some(pos_comp) = ent.position.as_mut()
                        {
                            pos_comp.location = pos;
                            if let Some(rot) = rot_opt {
                                pos_comp.rotation = rot;
                            }
                        }
                    }
                }
                let inst_id = ctx.scene.as_deref().expect("checked").instance_id;
                let map_id = ctx.assets.resolve_map_config_id(inst_id);
                let transition_option = parse_transition_option_pb(params.get("TransitionOption"));
                push_teleport_notify(
                    ctx,
                    &TeleportNotify {
                        MapId: map_id,
                        Pos: Some(Vector {
                            X: pos[0],
                            Y: pos[1],
                            Z: pos[2],
                        }),
                        Rot: rot_opt.map(|r| Vector {
                            X: r[0],
                            Y: r[1],
                            Z: r[2],
                        }),
                        Reason: Some(TeleportReason::Action),
                        TransitionOption: transition_option,
                        ..Default::default()
                    },
                );
            }
        }
        "VehicleMoveWithPathLine" => {
            let Some(control) = params.get("ControlType").and_then(|v| v.as_object()) else {
                return Ok(());
            };
            let Some(control_type) = json_str(control.get("Type")) else {
                return Ok(());
            };
            let Some(target) = params.get("TargetVehicle").and_then(|v| v.as_object()) else {
                return Ok(());
            };
            let Some(target_type) = json_str(target.get("Type")) else {
                return Ok(());
            };
            let vehicle_cfg_id = match target_type {
                "Appointed" => json_int(target.get("VehicleId")).unwrap_or(0),
                "Current" => {
                    let Some(pc) = ctx.progress_comp.as_deref() else {
                        return Ok(());
                    };
                    pc.info.get_key_int("vehicle:cur") as i32
                }
                _ => 0,
            };
            if vehicle_cfg_id <= 0 {
                return Ok(());
            }
            let spline_id = json_int(params.get("SplineEntityId")).unwrap_or(0);
            let is_entering = control_type == "EnterPathMoving";
            let move_spline_config = move_spline_config_from_action(params);
            let inst_id = ctx.scene.as_deref().map_or(0, |s| s.instance_id);
            if let Some(pc) = ctx.progress_comp.as_deref_mut() {
                let vid = i64::from(vehicle_cfg_id);
                crate::helpers::entity_motion::set_scoped_progress_int(
                    &mut pc.info,
                    Some(ctx.assets),
                    inst_id,
                    "vehicle:spline",
                    vid,
                    "",
                    if is_entering { i64::from(spline_id) } else { 0 },
                );
                crate::helpers::entity_motion::set_scoped_progress_int(
                    &mut pc.info,
                    Some(ctx.assets),
                    inst_id,
                    "vehicle:spline_active",
                    vid,
                    "",
                    i64::from(is_entering),
                );
                crate::helpers::entity_motion::set_scoped_progress_int(
                    &mut pc.info,
                    Some(ctx.assets),
                    inst_id,
                    "scene_item_spline_active",
                    vid,
                    "",
                    0,
                );
                crate::helpers::entity_motion::set_scoped_progress_int(
                    &mut pc.info,
                    Some(ctx.assets),
                    inst_id,
                    "quest_spline_active",
                    vid,
                    "",
                    0,
                );
                if is_entering {
                    crate::helpers::entity_motion::clear_scoped_world_pos(
                        &mut pc.info,
                        Some(ctx.assets),
                        inst_id,
                        vid,
                    );
                    spline_state::persist_move_spline_config_scoped(
                        &mut pc.info,
                        Some(ctx.assets),
                        inst_id,
                        vehicle_cfg_id,
                        move_spline_config.as_ref(),
                    );
                }
                pc.save(ctx.fs)?;
            }
            ensure_quest_entity_spawned(ctx, vehicle_cfg_id);
            if let Some(scene) = ctx.scene.as_deref_mut()
                && let Some(net_id) = scene.find_entity_net_id_by_config_id(vehicle_cfg_id)
            {
                if let Some(storage) = scene.entity_mut(net_id) {
                    storage.world_item.move_spline = if is_entering {
                        Some(MoveSplineComponent {
                            move_status: Some(MoveStatus::Moving),
                            spline_entity_id: spline_id,
                            runtime_data: None,
                            move_spline_config: move_spline_config.clone(),
                        })
                    } else {
                        None
                    };
                }
                push_spline_status(
                    ctx.sink,
                    net_id,
                    if is_entering {
                        MoveStatus::Moving
                    } else {
                        MoveStatus::Stop
                    },
                    spline_id,
                    None,
                    move_spline_config,
                );
            }
        }
        "StopNewMoveWithSpline" => {
            let Some(stop_target) = params.get("StopTarget").and_then(|v| v.as_object()) else {
                return Ok(());
            };
            let Some(stop_type) = json_str(stop_target.get("Type")) else {
                return Ok(());
            };
            let target_cfg_id = if stop_type == "Vehicle" {
                let Some(target) = stop_target.get("TargetVehicle").and_then(|v| v.as_object()) else {
                    return Ok(());
                };
                match json_str(target.get("Type")) {
                    Some("Appointed") => json_int(target.get("VehicleId")).unwrap_or(0),
                    Some("Current") => {
                        let Some(pc) = ctx.progress_comp.as_deref() else {
                            return Ok(());
                        };
                        pc.info.get_key_int("vehicle:cur") as i32
                    }
                    _ => 0,
                }
            } else if matches!(stop_type, "SceneItem" | "Entity") {
                json_int(stop_target.get("EntityId"))
                    .filter(|&id| id > 0)
                    .or_else(fallback_self_cfg_id)
                    .unwrap_or(0)
            } else {
                0
            };
            if target_cfg_id <= 0 {
                return Ok(());
            }

            let inst_id = ctx.scene.as_deref().map_or(0, |s| s.instance_id);
            let mut spline_id = ctx.progress_comp.as_deref().map_or(0, |progress| {
                let tid = i64::from(target_cfg_id);
                let vsp = crate::helpers::entity_motion::get_scoped_progress_int(
                    &progress.info,
                    Some(ctx.assets),
                    inst_id,
                    "vehicle:spline",
                    tid,
                    "",
                )
                .unwrap_or(0);
                let qsp = crate::helpers::entity_motion::get_scoped_progress_int(
                    &progress.info,
                    Some(ctx.assets),
                    inst_id,
                    "quest_spline",
                    tid,
                    "",
                )
                .unwrap_or(0);
                let isp = crate::helpers::entity_motion::get_scoped_progress_int(
                    &progress.info,
                    Some(ctx.assets),
                    inst_id,
                    "scene_item_spline",
                    tid,
                    "",
                )
                .unwrap_or(0);
                let chosen = if vsp != 0 {
                    vsp
                } else if qsp != 0 {
                    qsp
                } else {
                    isp
                };
                i32::try_from(chosen).unwrap_or(0)
            });

            if let Some(pc) = ctx.progress_comp.as_deref_mut() {
                let tid = i64::from(target_cfg_id);
                crate::helpers::entity_motion::set_scoped_progress_int(
                    &mut pc.info,
                    Some(ctx.assets),
                    inst_id,
                    "vehicle:spline_active",
                    tid,
                    "",
                    0,
                );
                crate::helpers::entity_motion::set_scoped_progress_int(
                    &mut pc.info,
                    Some(ctx.assets),
                    inst_id,
                    "quest_spline_active",
                    tid,
                    "",
                    0,
                );
                crate::helpers::entity_motion::set_scoped_progress_int(
                    &mut pc.info,
                    Some(ctx.assets),
                    inst_id,
                    "scene_item_spline_active",
                    tid,
                    "",
                    0,
                );
                ctx.save_progress_dirty()?;
            }

            let stop_at_end = params
                .get("StopType")
                .and_then(|v| v.as_object())
                .and_then(|st| json_str(st.get("Type")))
                == Some("StopAtEndPoint");

            let scene_info = ctx.scene.as_deref_mut().and_then(|scene| {
                let inst_id = scene.instance_id;
                let net_id = scene.find_entity_net_id_by_config_id(target_cfg_id)?;
                scene.movement.cancel(net_id);
                if let Some(storage) = scene.entity_mut(net_id) {
                    if spline_id == 0
                        && let Some(ms) = &storage.world_item.move_spline
                    {
                        spline_id = ms.spline_entity_id;
                    }
                    storage.world_item.move_spline = None;
                }
                Some((inst_id, net_id))
            });
            if let Some((inst_id, net_id)) = scene_info {
                if stop_at_end
                    && spline_id > 0
                    && let Some(end_pos) =
                        resolve_quest_spline_end_pos(ctx.assets, inst_id, i64::from(spline_id))
                {
                    persist_quest_entity_position(ctx, target_cfg_id, net_id, end_pos)?;
                    push_entity_moved(ctx.sink, ctx.scene.as_deref(), net_id, end_pos, None);
                }
                push_spline_status(ctx.sink, net_id, MoveStatus::Stop, spline_id, None, None);
            }
        }
        _ => {}
    }
    Ok(())
}

fn record_vehicle_npc_link<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    npc_config_id: i64,
    vehicle_config_id: i64,
    seat: i32,
) -> io::Result<()> {
    let Some(progress) = ctx.progress_comp.as_deref_mut() else {
        return Ok(());
    };
    progress
        .info
        .set_key_int(&format!("vehicle:npc:{npc_config_id}"), vehicle_config_id);
    progress
        .info
        .set_key_int(&format!("vehicle:npc_seat:{npc_config_id}"), i64::from(seat));
    ctx.save_progress_dirty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sonoro_common::fs::FileSystem;
    use sonoro_gamesv_fs::quest_info::append_unique_int;
    use crate::component::player::{
        PlayerBasicComponent, PlayerEchoComponent, PlayerInventoryComponent, PlayerMapComponent,
        PlayerProgressComponent, PlayerQuestComponent, PlayerWeaponComponent,
    };
    use crate::event_queue::EventQueue;
    use crate::helpers::quest_types::QuestContext;
    use sonoro_gamesv_fs::scene_instance::SceneInstance;
    use crate::scene::Scene;
    use crate::sink::VecPushSink;
    use sonoro_proto::PbMessage;
    use std::path::PathBuf;

    fn test_temp_dir(name: &str) -> (PathBuf, FileSystem) {
        let path = std::env::temp_dir().join(format!(
            "sonoro_quest_actions_{name}_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        let fs = FileSystem::open(path.to_str().unwrap()).unwrap();
        (path, fs)
    }

    fn test_empty_assets() -> Assets {
        Assets::default()
    }

    #[test]
    fn quest_info_data_layer_sub_level_area_state_and_var_transitions_consistent() {
        let mut info = QuestInfo::default();
        info.set_var_int("调查", 2);
        assert_eq!(info.get_var_int("调查"), 2);

        append_unique_int(&mut info.world.loaded_datalayers, 3);
        append_unique_int(&mut info.world.unloaded_datalayers, 2);
        remove_int_value(&mut info.world.loaded_datalayers, 2);
        assert!(info.world.loaded_datalayers.contains(&3));
        assert!(!info.world.loaded_datalayers.contains(&2));

        append_unique_str(&mut info.world.loaded_sublevels, "/Game/A");
        assert!(info.world.loaded_sublevels.iter().any(|s| s == "/Game/A"));
        assert!(remove_str_value(&mut info.world.loaded_sublevels, "/Game/A"));
        assert!(!info.world.loaded_sublevels.iter().any(|s| s == "/Game/A"));
    }

    #[test]
    fn execute_action_handles_run_actions_random_var_sheriff_wuyinqu_and_vehicle() {
        let (path, fs) = test_temp_dir("run_actions");
        let assets = test_empty_assets();
        let mut sink = VecPushSink::default();
        let mut events = EventQueue::new();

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

        let mut ctx = QuestContext {
            assets: &assets,
            fs: &fs,
            sink: &mut sink,
            scene: None,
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

        fn trace_current_quest<S: PushSink + ?Sized>(
            action_ctx: &mut QuestContext<'_, S>,
            quest_id: i32,
        ) -> io::Result<()> {
            let progress = action_ctx
                .progress_comp
                .as_deref_mut()
                .ok_or_else(|| io::Error::other("MissingProgress"))?;
            progress
                .info
                .set_key_int("test:trace_current_quest", i64::from(quest_id));
            Ok(())
        }
        let mut callbacks = ActionCallbacks {
            on_trace_current_quest: Some(trace_current_quest),
            ..Default::default()
        };

        let act: Value = serde_json::from_str(
            r#"{"Name":"RunActions","Params":{"ActionList":[
              {"Name":"RandomVar","Params":{"Result":{"Name":"roll_res"},"RightVar":{"Value":5}}},
              {"Name":"SheriffUnlockClue","Params":{"ClueId":42}},
              {"Name":"SetWuYinQuState","Params":{"WuYinQuName":"zone_alpha","State":2}},
              {"Name":"TraceCurrentQuest","Params":{}},
              {"Name":"SetPlayerOperationRestriction","Params":{"Type":"DisableAll"}},
              {"Name":"VehicleEnter","Params":{"VehicleEntityId":8001}}
            ]}}"#,
        )
        .unwrap();
        execute_action(&mut ctx, &mut callbacks, 100, 1, &act).unwrap();

        let roll = ctx.quest_comp.info.get_var_int("roll_res");
        assert!((0..5).contains(&roll));
        let p = ctx.progress_comp.as_deref().unwrap();
        assert!(p.info.has_claim("sheriff_clue:42"));
        assert_eq!(p.info.get_key_int("wuyinqu:zone_alpha"), 2);
        assert_eq!(p.info.get_key_int("test:trace_current_quest"), 100);
        assert_eq!(p.info.get_key_int("vehicle:cur"), 8001);

        let exit_act: Value =
            serde_json::from_str(r#"{"Name":"VehicleExitPlayer","Params":{}}"#).unwrap();
        let mut default_cbs = ActionCallbacks::default();
        execute_action(&mut ctx, &mut default_cbs, 100, 2, &exit_act).unwrap();
        assert_eq!(
            ctx.progress_comp.as_deref().unwrap().info.get_key_int("vehicle:cur"),
            0
        );

        let _ = std::fs::remove_dir_all(path);
    }

    #[test]
    fn execute_action_handles_3_8_11_role_tower_rover_rogue_sheriff_and_phantom_formation() {
        let (path, fs) = test_temp_dir("3811_actions");
        let assets = test_empty_assets();
        let mut sink = VecPushSink::default();
        let mut events = EventQueue::new();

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

        let mut ctx = QuestContext {
            assets: &assets,
            fs: &fs,
            sink: &mut sink,
            scene: None,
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

        let act: Value = serde_json::from_str(
            r#"{"Name":"RunActions","Params":{"ActionList":[
              {"Name":"RoleTowerGotoNextFloor","Params":{}},
              {"Name":"RoverRogueRoomFinish","Params":{}},
              {"Name":"SheriffUnlockProgress","Params":{"ProgressId":9}},
              {"Name":"ChangePhantomFormation","Params":{"FormationId":3}}
            ]}}"#,
        )
        .unwrap();
        let mut callbacks = ActionCallbacks::default();
        execute_action(&mut ctx, &mut callbacks, 101, 1, &act).unwrap();

        let p = ctx.progress_comp.as_deref().unwrap();
        assert_eq!(p.info.get_key_int("role_tower:stage"), 1);
        assert_eq!(p.info.get_key_int("rover_rogue:layer"), 1);
        assert!(p.info.has_claim("sheriff_prog:9"));
        assert_eq!(p.info.get_key_int("phantom:formation_id"), 3);

        let restore_act: Value =
            serde_json::from_str(r#"{"Name":"RestorePhantomFormation","Params":{}}"#).unwrap();
        execute_action(&mut ctx, &mut callbacks, 101, 2, &restore_act).unwrap();
        assert_eq!(
            ctx.progress_comp
                .as_deref()
                .unwrap()
                .info
                .get_key_int("phantom:formation_id"),
            0
        );

        let _ = std::fs::remove_dir_all(path);
    }

    #[test]
    fn execute_action_set_player_pos_attaches_flow_action_ctx_when_inside_active_flow() {
        let (path, fs) = test_temp_dir("flow_action_ctx");
        let assets = test_empty_assets();
        let mut sink = VecPushSink::default();
        let mut events = EventQueue::new();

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

        let mut inst = SceneInstance {
            owner_id: 1,
            ..Default::default()
        };
        inst.players.push(Default::default());
        inst.players[0].id = 1;
        let mut scene = Scene::from_parts(
            1,
            8,
            inst,
            Default::default(),
            Default::default(),
        );
        scene.set_active_flow(1, 139000025, 21, "剧情_新主线_CE版_序章", 1, 12);

        let mut ctx = QuestContext {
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

        let act: Value = serde_json::from_str(
            r#"{"Name":"SetPlayerPos","ActionId":5000073,"Params":{"TelePortConfig":{"Type":0,"TargetPos":{"X":-114682,"Y":71774,"Z":13457,"A":30}}}}"#,
        )
        .unwrap();

        let mut non_flow_cbs = ActionCallbacks {
            is_flow_action: false,
            ..Default::default()
        };
        execute_action(&mut ctx, &mut non_flow_cbs, 139000025, 21, &act).unwrap();
        let nf_pkt = ctx
            .sink
            .packets
            .iter()
            .find(|p| p.msg_id == TeleportNotify::MSG_ID)
            .expect("non-flow TeleportNotify");
        let notify_nf = TeleportNotify::decode(&nf_pkt.payload).unwrap();
        assert_eq!(notify_nf.Reason, Some(TeleportReason::Action));
        assert!(notify_nf.GameCtx.is_none());

        ctx.sink.packets.clear();
        let mut flow_cbs = ActionCallbacks {
            is_flow_action: true,
            ..Default::default()
        };
        execute_action(&mut ctx, &mut flow_cbs, 139000025, 21, &act).unwrap();
        let fl_pkt = ctx
            .sink
            .packets
            .iter()
            .find(|p| p.msg_id == TeleportNotify::MSG_ID)
            .expect("flow TeleportNotify");
        let notify = TeleportNotify::decode(&fl_pkt.payload).unwrap();
        assert_eq!(notify.Reason, Some(TeleportReason::FlowAction));
        let gctx = notify.GameCtx.unwrap();
        assert_eq!(gctx.CtxType, Some(GameCtxType::FlowActionCtx));
        let Some(GameCtxPbCtxInfoOneof::FlowAction(flow_ctx)) = gctx.CtxInfo else {
            panic!("expected FlowAction");
        };
        assert_eq!(
            String::from_utf8_lossy(&flow_ctx.FlowListName),
            "剧情_新主线_CE版_序章"
        );
        assert_eq!(flow_ctx.FlowId, 1);
        assert_eq!(flow_ctx.StateId, 12);
        assert_eq!(flow_ctx.ActionId, 5000073);

        let _ = std::fs::remove_dir_all(path);
    }

    #[test]
    fn vehicle_enter_initializes_none_vehicle_occupied_and_switch_datalayers_before_teleport_suppresses_notify() {
        let (path, fs) = test_temp_dir("vehicle_and_dl");
        let assets = test_empty_assets();
        let mut sink = VecPushSink::default();
        let mut events = EventQueue::new();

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

        let mut inst = SceneInstance {
            owner_id: 1,
            ..Default::default()
        };
        inst.players.push(Default::default());
        inst.players[0].id = 1;
        let mut scene = Scene::from_parts(1, 903, inst, Default::default(), Default::default());
        scene.scene_loading_finished = true;
        scene.deferred_join_sync_pending = false;

        let boat = crate::component::entity::EntityComponentStorage::new(
            0,
            crate::component::entity::small::ConfigComponent {
                camp: 0,
                config_id: 8801,
                config_type: crate::component::entity::small::ConfigType::Level,
                entity_type: crate::component::entity::small::EntityType::SceneItem,
                state: crate::component::entity::small::EntityState::Default,
            },
        );
        assert!(boat.vehicle.is_none());
        let boat_handle = scene.spawn(boat);

        let mut ctx = QuestContext {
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
        let mut cbs = ActionCallbacks::default();

        let enter_act: Value = serde_json::from_str(
            r#"{"Name":"VehicleEnter","Params":{"VehicleEntityId":8801,"Seat":0}}"#,
        )
        .unwrap();
        execute_action(&mut ctx, &mut cbs, 100, 1, &enter_act).unwrap();
        assert!(
            ctx.scene
                .as_deref()
                .unwrap()
                .entity(boat_handle.net_id)
                .unwrap()
                .vehicle
                .is_some_and(|v| v.occupied),
            "VehicleEnter must initialize vehicle.occupied = true even when entity had no initial VehicleComponent"
        );
        assert!(
            ctx.sink
                .packets
                .iter()
                .any(|p| p.msg_id == VehicleUpdateNotify::MSG_ID),
            "VehicleEnter must emit VehicleUpdateNotify"
        );

        ctx.sink.packets.clear();
        let seq_acts: Vec<Value> = serde_json::from_str(
            r#"[
              {"Name":"SwitchDataLayers","Params":{"LoadDataLayers":[777001],"UnloadDataLayers":[]}},
              {"Name":"TeleportDungeon","Params":{}}
            ]"#,
        )
        .unwrap();
        execute_action_list(&mut ctx, &mut cbs, 100, 2, &seq_acts).unwrap();
        assert!(
            ctx.quest_comp
                .info
                .world
                .loaded_datalayers
                .contains(&777_001),
            "SwitchDataLayers must still persist loaded_datalayers before TeleportDungeon"
        );
        assert!(
            !ctx.sink
                .packets
                .iter()
                .any(|p| p.msg_id == SceneChangeDataLayerNotify::MSG_ID),
            "SwitchDataLayers followed by TeleportDungeon must suppress SceneChangeDataLayerNotify"
        );

        let _ = std::fs::remove_dir_all(path);
    }

    #[test]
    fn sync_world_state_restores_op_restriction_trial_tp_and_enable_functions() {
        let dir = std::env::temp_dir().join(format!(
            "wuwa_sync_restore_test_{}_{}",
            std::process::id(),
            crate::scene::now_millis()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fs = sonoro_common::fs::FileSystem::open(dir.to_str().unwrap()).unwrap();
        let assets = Assets::default();
        let mut sink = VecPushSink::default();
        let mut events = crate::event_queue::EventQueue::default();
        let mut basic = PlayerBasicComponent::default();
        let mut inv = crate::component::player::PlayerInventoryComponent::default();
        let mut wep = crate::component::player::PlayerWeaponComponent::default();
        let mut echo = crate::component::player::PlayerEchoComponent::default();
        let mut map = crate::component::player::PlayerMapComponent::default();
        let mut quest = crate::component::player::PlayerQuestComponent::default();
        let mut prog = crate::component::player::PlayerProgressComponent::default();
        let mut scene = crate::scene::Scene::from_parts(
            1,
            8,
            sonoro_gamesv_fs::scene_instance::SceneInstance::default(),
            sonoro_gamesv_fs::formation_info::FormationInfo::default(),
            sonoro_gamesv_fs::explore_tools_info::ExploreToolsInfo::default(),
        );

        quest.info.get_or_add_active_quest(125_000_126);
        quest.info.env.op_restriction_active = true;
        quest.info.env.op_restriction_owner_quest = 125_000_126;
        quest.info.env.op_restriction_params_json =
            r#"{"Type":"DisableModule","ShowMiniMap":false}"#.to_string();
        quest.info.env.trial_roles = vec![14091005];
        quest.info.env.trial_enable_map_and_tp = false;
        prog.info.set_key_int("func:tp_dungeon_all", 0);
        prog.info.set_key_int("func:interactive_items", 0);

        {
            let mut ctx = QuestContext {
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
            sync_world_state_on_join(&mut ctx).unwrap();
        }

        assert!(scene.operation_restriction_active);
        assert_eq!(scene.operation_restriction_owner_quest, 125_000_126);

        let op_notifies: Vec<OperationRestrictionNotify> = sink
            .packets
            .iter()
            .filter(|p| p.msg_id == OperationRestrictionNotify::MSG_ID)
            .map(|p| <OperationRestrictionNotify as PbMessage>::decode(&p.payload).unwrap())
            .collect();
        assert_eq!(op_notifies.len(), 1);
        assert!(!op_notifies[0].IsNull);
        assert_eq!(
            String::from_utf8_lossy(&op_notifies[0].Params),
            r#"{"Type":"DisableModule","ShowMiniMap":false}"#
        );

        let trial_notifies: Vec<RoleTrialOpenNotify> = sink
            .packets
            .iter()
            .filter(|p| p.msg_id == RoleTrialOpenNotify::MSG_ID)
            .map(|p| <RoleTrialOpenNotify as PbMessage>::decode(&p.payload).unwrap())
            .collect();
        assert_eq!(trial_notifies.len(), 1);
        assert!(!trial_notifies[0].EnableMapAndTeleport);

        let fn_notifies: Vec<UpdateEnableFunctionNotify> = sink
            .packets
            .iter()
            .filter(|p| p.msg_id == UpdateEnableFunctionNotify::MSG_ID)
            .map(|p| <UpdateEnableFunctionNotify as PbMessage>::decode(&p.payload).unwrap())
            .collect();
        assert_eq!(fn_notifies.len(), 1);
        assert!(fn_notifies[0].FuncInfo.iter().any(|i| {
            i.Type == Some(EnableFunctionType::TeleportDungeon) && !i.IsEnable
        }));
        assert!(fn_notifies[0].FuncInfo.iter().any(|i| {
            i.Type == Some(EnableFunctionType::IinteractiveItems) && !i.IsEnable
        }));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
