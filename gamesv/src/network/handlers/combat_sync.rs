use sonoro_gamesv_data::tables::entity_components::extra::{ExtraEntry, ExtraKind};
use sonoro_gamesv_data::tables::buff::FormationPolicy;
use sonoro_gamesv_logic::component::entity::small::EntityType;
use sonoro_gamesv_logic::event_queue::EventQueue;
use sonoro_gamesv_logic::events::{BuffAdditionEntry, Event};
use sonoro_gamesv_logic::fsm::types::wake_reason;
use sonoro_gamesv_logic::scene::now_millis;
use sonoro_gamesv_logic::helpers::{
    attributes::{self, AttributeChangeType, AttributeValueType},
    consume::{self, CostItem},
    destructible,
    energy, level_play::{self, LevelPlayContext},
    quest_actions, quest_engine, role as role_helper,
};
use sonoro_proto::enums::{BuffOperateType, EAttributeType, ErrorCode, LivingStatus};
use sonoro_proto::pb::{
    ANStartPush, ActivateBuffPush, ActiveBuffPush, ActorVisiblePush, AiBlackboardsPush,
    AnimationGameplayTagPush, AnimationStateChangedPush, AnimationStateChangedRequest,
    AnimationStateChangedResponse, AnimationStateInitPush, ApplyBuffS2cResponsePush,
    ApplyGameplayEffectPush, AtomicProcessAddBuffRequest, AtomicProcessAddBuffResponse,
    AtomicProcessRemoveBuffRequest, AtomicProcessRemoveBuffResponse, AtomicProcessTeleportRequest,
    AtomicProcessTeleportResponse, AvoidBlockClientInitDoneRequest,
    AvoidBlockClientInitDoneResponse, AvoidBlockSubmitOverNodeRequest,
    AvoidBlockSubmitOverNodeResponse, BeamCastHitPlayerRequest, BeamCastHitPlayerResponse,
    BeforeHitPush, BoneVisibleChangePush, BuffEffectExecutePush, BuffEffectPush, BuffItem,
    BuffItemRequest, BuffItemResponse, BuffStackCountPush, BulletPatternPush, CaughtPush,
    ChangeStateConfirmPush, ChangeStateRequest, ChangeStateResponse,
    ChangeSummonEntityStateRequest, ChangeSummonEntityStateResponse, CheckClientPush,
    CheckUseSoundBoxSkillRequest, CheckUseSoundBoxSkillResponse, ClientBasicInfoRequest,
    ClientBasicInfoResponse, ClientCurrentRoleReportPush, CombatCommon, CombatNotifyData,
    CombatNotifyDataMessageOneof, CombatPushDataMessageOneof, CombatReceiveData,
    CombatReceiveDataMessageOneof, CombatReceivePackNotify, CombatRequestDataMessageOneof,
    CombatResponseDataMessageOneof, CreateBulletPush, CreateBulletRequest, CreateBulletResponse,
    DErrorResult, DamageExecuteRequest, DamageExecuteResponse, DeadeyeShootHitRequest,
    DeadeyeShootHitResponse, DestroyBulletPush, DodgeInfoPush,
    DrownEndTeleportPush, DrownPush, EndSkillPush, EnterViewDirectionPush,
    EntityBuffProducerOperateRequest, EntityBuffProducerOperateResponse,
    EntityBuffProducerRequest, EntityBuffProducerResponse, EntityIsVisiblePush,
    EntityIsVisibleRequest, EntityIsVisibleResponse, EntityLivingStatusNotify,
    EntityRemoveInfo, EntityRemoveNotify, EntityStaticHookMovePush, EntityStaticHookMoveRequest,
    EntityStaticHookMoveResponse, ExecuteQtePush, ExecuteQteRequest, ExecuteQteResponse,
    ExitViewDirectionPush, ExploreSkillActionRequest, ExploreSkillActionResponse,
    FormationAttr, FormationAttrNotify,
    FragileChangeRequest, FragileChangeResponse, FsmConditionPassPush, FsmStateBehaviorRequest,
    FsmStateBehaviorResponse, GameplayCuePush, GameplayTagPush,
    GameplayTagRequest, GameplayTagResponse, GmEntityFsmGroupInfoRequest,
    GmEntityFsmGroupInfoResponse, GmEntityFsmMachineInfo, GmEntityFsmStateInfo, HitEndPush,
    HitInformation, HitRequest, HitResponse, InterruptSkillInDelayPush, LogicStateInitPush,
    MaterialPush,
    ModifyBulletParamsPush, MonsterBoomPush, MonsterDrownPush, NewLinkBurstPush,
    OrderApplyBuffRequest, OrderApplyBuffResponse, OrderRemoveBuffByTagsRequest,
    OrderRemoveBuffByTagsResponse, OrderRemoveBuffRequest, OrderRemoveBuffResponse,
    PassiveSkillAddPush, PassiveSkillRemovePush, QuickHackOpenPush, QuickHackRamVerifyPush,
    QuickHackSkillRequest, QuickHackSkillResponse, RTimeStopAnimPush, RTimeStopAnimRequest,
    RTimeStopAnimResponse, RTimeStopInstPush, RTimeStopPush, RefreshBuffDurationPush,
    RemoveBuffByIdS2cResponsePush, RemoveBuffS2cResponsePush, RemoveGameplayEffectPush,
    RoleGoDownPush, RoleSkinTrialUiEndPush, RoleTagChangePush, RoleTagChangeRequest,
    RoleTagChangeResponse, RoleTrialSceneRollbackPush, RoleTrialUiEndPush,
    SecFBRoundEndFlowReportRequest,
    SecFBRoundEndFlowReportResponse, SecFBRoundStartFlowRequest, SecFBRoundStartFlowResponse,
    SecRoleFightFlowRequest, SecRoleFightFlowResponse, SecWorldInfoFlowRequest,
    SecWorldInfoFlowResponse, SecWorldSEndFlowRequest, SecWorldSEndFlowResponse,
    SecWorldStartFlowRequest, SecWorldStartFlowResponse, SetClientGlobalVarRequest,
    SetClientGlobalVarResponse, SimpleCombatEntityDieRequest, SimpleCombatEntityDieResponse,
    SimpleCombatEntitySyncAttributePush, SimpleTrackReportMsg, SimpleTrackReportRequest,
    SimpleTrackReportResponse, SkillRequest, SkillResponse, SlowTimePush, SwitchLogicStatePush,
    SwitchRoleRequest, SwitchRoleResponse, TargetGearHitRequest, TargetGearHitResponse,
    ThrowDamageNotify, ThrowDamageRequest, ThrowDamageResponse, ToughCalcExtraRatioChangePush,
    TriggerExitSkillPush, TsAnimNotifyStateAbsoluteTimeStopPush,
    TsAnimNotifyStateAbsoluteTimeStopRequest, TsAnimNotifyStateAbsoluteTimeStopResponse,
    UseSkillFailPush,
    UseSkillRequest, UseSkillResponse, UseSoundBoxSkillRequest, UseSoundBoxSkillResponse,
    VarDefinePbValueOneof, VisionTriggerPush,
};
use sonoro_proto::wire::PbEnum;

use super::State;

trait CombatSuccessFallback: Default {
    fn success_fallback() -> Self {
        Self::default()
    }
}

macro_rules! impl_combat_success_error_code {
    ($($ty:ty),* $(,)?) => {
        $(
            impl CombatSuccessFallback for $ty {
                #[allow(clippy::needless_update)]
                fn success_fallback() -> Self {
                    Self {
                        ErrorCode: Some(ErrorCode::Success),
                        ..Default::default()
                    }
                }
            }
        )*
    };
}

impl CombatSuccessFallback for ChangeStateResponse {}

impl_combat_success_error_code!(
    AnimationStateChangedResponse,
    CreateBulletResponse,
    DamageExecuteResponse,
    EntityIsVisibleResponse,
    EntityStaticHookMoveResponse,
    FsmStateBehaviorResponse,
    HitResponse,
    OrderApplyBuffResponse,
    OrderRemoveBuffResponse,
    OrderRemoveBuffByTagsResponse,
    SkillResponse,
    UseSkillResponse,
    SwitchRoleResponse,
    FragileChangeResponse,
    RoleTagChangeResponse,
    TsAnimNotifyStateAbsoluteTimeStopResponse,
);

fn broadcast_combat_pack(state: &State, receive_pack: &[CombatReceiveData]) {
    if receive_pack.is_empty() {
        return;
    }
    if let Some(coop) = state.coop_service.as_ref() {
        coop.broadcast_room_except(
            state.player_id,
            CombatReceivePackNotify::MSG_ID,
            &CombatReceivePackNotify {
                Data: receive_pack.to_vec(),
            },
        );
    }
}

fn forward_combat_req<T, F>(
    state: &mut State,
    events: &mut EventQueue,
    common: Option<CombatCommon>,
    req: CombatRequestDataMessageOneof,
    extract: F,
) -> T
where
    T: CombatSuccessFallback,
    F: FnOnce(CombatResponseDataMessageOneof) -> Option<T>,
{
    let mut receive_pack = Vec::new();
    let has_coop = state
        .coop_service
        .as_ref()
        .is_some_and(|c| c.has_room_peers(state.player_id));
    let req_for_coop = has_coop.then(|| req.clone());
    let resp_msg = super::combat::dispatch_combat_request(
        state,
        events,
        common.clone(),
        req,
        &mut receive_pack,
    );
    let coop_extra = req_for_coop
        .as_ref()
        .and_then(|r| super::combat::coop_notify_for_request(r, common.as_ref(), resp_msg.as_ref()));
    if !receive_pack.is_empty() || coop_extra.is_some() {
        let mut coop_pack = receive_pack.clone();
        if let Some(n) = coop_extra {
            super::combat::push_combat_notify(&mut coop_pack, common, n);
        }
        broadcast_combat_pack(state, &coop_pack);
    }
    if !receive_pack.is_empty() {
        let _ = state.conn.push_msg(
            CombatReceivePackNotify::MSG_ID,
            &CombatReceivePackNotify { Data: receive_pack },
        );
    }
    resp_msg
        .and_then(extract)
        .unwrap_or_else(T::success_fallback)
}

fn forward_combat_push(
    state: &mut State,
    events: &mut EventQueue,
    common: Option<CombatCommon>,
    push: CombatPushDataMessageOneof,
) {
    let mut receive_pack = Vec::new();
    let has_coop = state
        .coop_service
        .as_ref()
        .is_some_and(|c| c.has_room_peers(state.player_id));
    let coop_notify = if has_coop {
        super::combat::coop_notify_for_push(&push, common.as_ref())
    } else {
        None
    };
    super::combat::dispatch_combat_push(state, events, common.clone(), push, &mut receive_pack);
    if !receive_pack.is_empty() || coop_notify.is_some() {
        let mut coop_pack = receive_pack.clone();
        if let Some(n) = coop_notify {
            super::combat::push_combat_notify(&mut coop_pack, common, n);
        }
        broadcast_combat_pack(state, &coop_pack);
    }
    if !receive_pack.is_empty() {
        let _ = state.conn.push_msg(
            CombatReceivePackNotify::MSG_ID,
            &CombatReceivePackNotify { Data: receive_pack },
        );
    }
}

pub fn handle_animation_state_changed_request(
    state: &mut State,
    events: &mut EventQueue,
    req: AnimationStateChangedRequest,
) -> Result<AnimationStateChangedResponse, String> {
    let common = req.CombatCommon.clone();
    Ok(forward_combat_req(
        state,
        events,
        common,
        CombatRequestDataMessageOneof::AnimationStateChangedRequest(req),
        |r| match r {
            CombatResponseDataMessageOneof::AnimationStateChangedResponse(v) => Some(v),
            _ => None,
        },
    ))
}

pub fn handle_create_bullet_request(
    state: &mut State,
    events: &mut EventQueue,
    req: CreateBulletRequest,
) -> Result<CreateBulletResponse, String> {
    let common = req.CombatCommon.clone();
    Ok(forward_combat_req(
        state,
        events,
        common,
        CombatRequestDataMessageOneof::CreateBulletRequest(req),
        |r| match r {
            CombatResponseDataMessageOneof::CreateBulletResponse(v) => Some(v),
            _ => None,
        },
    ))
}

pub fn handle_damage_execute_request(
    state: &mut State,
    events: &mut EventQueue,
    req: DamageExecuteRequest,
) -> Result<DamageExecuteResponse, String> {
    Ok(forward_combat_req(
        state,
        events,
        None,
        CombatRequestDataMessageOneof::DamageExecuteRequest(req),
        |r| match r {
            CombatResponseDataMessageOneof::DamageExecuteResponse(v) => Some(v),
            _ => None,
        },
    ))
}

pub fn handle_entity_is_visible_request(
    state: &mut State,
    events: &mut EventQueue,
    req: EntityIsVisibleRequest,
) -> Result<EntityIsVisibleResponse, String> {
    let common = req.CombatCommon.clone().or_else(|| {
        (req.Id != 0).then_some(CombatCommon {
            EntityId: req.Id,
            ..Default::default()
        })
    });
    Ok(forward_combat_req(
        state,
        events,
        common,
        CombatRequestDataMessageOneof::EntityIsVisibleRequest(req),
        |r| match r {
            CombatResponseDataMessageOneof::EntityIsVisibleResponse(v) => Some(v),
            _ => None,
        },
    ))
}

pub fn handle_entity_static_hook_move_request(
    state: &mut State,
    events: &mut EventQueue,
    req: EntityStaticHookMoveRequest,
) -> Result<EntityStaticHookMoveResponse, String> {
    let common = (req.EntityId != 0).then_some(CombatCommon {
        EntityId: req.EntityId,
        ..Default::default()
    });
    Ok(forward_combat_req(
        state,
        events,
        common,
        CombatRequestDataMessageOneof::EntityStaticHookMoveRequest(req),
        |r| match r {
            CombatResponseDataMessageOneof::EntityStaticHookMoveResponse(v) => Some(v),
            _ => None,
        },
    ))
}

pub fn handle_fsm_state_behavior_request(
    state: &mut State,
    events: &mut EventQueue,
    req: FsmStateBehaviorRequest,
) -> Result<FsmStateBehaviorResponse, String> {
    let common = resolve_fsm_owner_common(state, req.FsmId);
    Ok(forward_combat_req(
        state,
        events,
        common,
        CombatRequestDataMessageOneof::FsmStateBehaviorRequest(req),
        |r| match r {
            CombatResponseDataMessageOneof::FsmStateBehaviorResponse(v) => Some(v),
            _ => None,
        },
    ))
}

pub fn handle_hit_request(
    state: &mut State,
    events: &mut EventQueue,
    req: HitRequest,
) -> Result<HitResponse, String> {
    let common = req.CombatCommon.clone();
    Ok(forward_combat_req(
        state,
        events,
        common,
        CombatRequestDataMessageOneof::HitRequest(req),
        |r| match r {
            CombatResponseDataMessageOneof::HitResponse(v) => Some(v),
            _ => None,
        },
    ))
}

fn common_for_eid(entity_id: i64) -> Option<CombatCommon> {
    (entity_id != 0).then(|| CombatCommon {
        EntityId: entity_id,
        ..Default::default()
    })
}

fn resolve_active_role_common(state: &State) -> Option<CombatCommon> {
    let eid = state
        .scene
        .as_ref()
        .map(|s| s.current_role_entity_id())
        .unwrap_or(0);
    common_for_eid(eid)
}

fn resolve_active_or_entity_common(state: &State, candidate_eid: i64) -> Option<CombatCommon> {
    let scene = state.scene.as_ref()?;
    let eid = if candidate_eid != 0 && scene.net_id_map.contains_key(&candidate_eid) {
        candidate_eid
    } else {
        scene.current_role_entity_id()
    };
    common_for_eid(eid)
}

fn resolve_buff_handle_common(
    state: &State,
    handle_id: i32,
    fallback_eid: i64,
) -> Option<CombatCommon> {
    let scene = state.scene.as_ref()?;
    if handle_id != 0
        && let Some(ent) = scene.entities.iter().find(|e| {
            e.buffs
                .as_ref()
                .is_some_and(|b| b.find_by_handle(handle_id).is_some())
        })
    {
        return common_for_eid(ent.net_id);
    }
    resolve_active_or_entity_common(state, fallback_eid)
}

fn resolve_buff_owner_common(
    state: &State,
    buff_id: i64,
    fallback_eid: i64,
) -> Option<CombatCommon> {
    let scene = state.scene.as_ref()?;
    if buff_id != 0 {
        let cur = scene.current_role_entity_id();
        if cur != 0
            && scene.entity(cur).is_some_and(|e| {
                e.buffs
                    .as_ref()
                    .is_some_and(|b| b.get_by_buff_id(buff_id).is_some())
            })
        {
            return common_for_eid(cur);
        }
        if let Some(ent) = scene.entities.iter().find(|e| {
            e.buffs
                .as_ref()
                .is_some_and(|b| b.get_by_buff_id(buff_id).is_some())
        }) {
            return common_for_eid(ent.net_id);
        }
    }
    resolve_active_or_entity_common(state, fallback_eid)
}

fn resolve_refresh_buffs_common(state: &State, buff_ids: &[i64]) -> Option<CombatCommon> {
    let scene = state.scene.as_ref()?;
    if !buff_ids.is_empty() {
        let cur = scene.current_role_entity_id();
        let has_any = |e: &sonoro_gamesv_logic::component::entity::EntityComponentStorage| {
            e.buffs
                .as_ref()
                .is_some_and(|b| buff_ids.iter().any(|&bid| b.get_by_buff_id(bid).is_some()))
        };
        if cur != 0 && scene.entity(cur).is_some_and(has_any) {
            return common_for_eid(cur);
        }
        if let Some(ent) = scene.entities.iter().find(|e| has_any(e)) {
            return common_for_eid(ent.net_id);
        }
    }
    resolve_active_role_common(state)
}

fn resolve_fsm_owner_common(state: &State, fsm_id: i32) -> Option<CombatCommon> {
    let scene = state.scene.as_ref()?;
    if fsm_id != 0 {
        let has_fsm = |e: &sonoro_gamesv_logic::component::entity::EntityComponentStorage| {
            e.fsm.as_ref().is_some_and(|f| {
                f.graph.find_node(fsm_id).is_some()
                    || f.runtime_nodes.iter().any(|n| n.fsm_id == fsm_id)
            })
        };
        let cur = scene.current_role_entity_id();
        if cur != 0 && scene.entity(cur).is_some_and(has_fsm) {
            return common_for_eid(cur);
        }
        if let Some(ent) = scene.entities.iter().find(|e| has_fsm(e)) {
            return common_for_eid(ent.net_id);
        }
    }
    resolve_active_role_common(state)
}

pub fn handle_order_apply_buff_request(
    state: &mut State,
    events: &mut EventQueue,
    req: OrderApplyBuffRequest,
) -> Result<OrderApplyBuffResponse, String> {
    let common = resolve_active_or_entity_common(state, req.InstigatorId);
    Ok(forward_combat_req(
        state,
        events,
        common,
        CombatRequestDataMessageOneof::OrderApplyBuffRequest(req),
        |r| match r {
            CombatResponseDataMessageOneof::OrderApplyBuffResponse(v) => Some(v),
            _ => None,
        },
    ))
}

pub fn handle_order_remove_buff_request(
    state: &mut State,
    events: &mut EventQueue,
    req: OrderRemoveBuffRequest,
) -> Result<OrderRemoveBuffResponse, String> {
    let common = resolve_buff_owner_common(state, req.Id, req.InstigatorId);
    Ok(forward_combat_req(
        state,
        events,
        common,
        CombatRequestDataMessageOneof::OrderRemoveBuffRequest(req),
        |r| match r {
            CombatResponseDataMessageOneof::OrderRemoveBuffResponse(v) => Some(v),
            _ => None,
        },
    ))
}

pub fn handle_order_remove_buff_by_tags_request(
    state: &mut State,
    events: &mut EventQueue,
    req: OrderRemoveBuffByTagsRequest,
) -> Result<OrderRemoveBuffByTagsResponse, String> {
    let common = resolve_active_or_entity_common(state, req.InstigatorId);
    Ok(forward_combat_req(
        state,
        events,
        common,
        CombatRequestDataMessageOneof::OrderRemoveBuffByTagsRequest(req),
        |r| match r {
            CombatResponseDataMessageOneof::OrderRemoveBuffByTagsResponse(v) => Some(v),
            _ => None,
        },
    ))
}

pub fn handle_skill_request(
    state: &mut State,
    events: &mut EventQueue,
    req: SkillRequest,
) -> Result<SkillResponse, String> {
    Ok(forward_combat_req(
        state,
        events,
        None,
        CombatRequestDataMessageOneof::SkillRequest(req),
        |r| match r {
            CombatResponseDataMessageOneof::SkillResponse(v) => Some(v),
            _ => None,
        },
    ))
}

pub fn handle_use_skill_request(
    state: &mut State,
    events: &mut EventQueue,
    req: UseSkillRequest,
) -> Result<UseSkillResponse, String> {
    let mut skill_ids = Vec::new();
    if req.SkillSingleId > 0 {
        skill_ids.push(i64::from(req.SkillSingleId));
    }
    if let Some(info) = req.UseSkillInfo.as_ref()
        && info.SkillId > 0
    {
        skill_ids.push(info.SkillId);
    }
    let common = req.CombatCommon.clone();
    let resp = forward_combat_req(
        state,
        events,
        common,
        CombatRequestDataMessageOneof::UseSkillRequest(req),
        |r| match r {
            CombatResponseDataMessageOneof::UseSkillResponse(v) => Some(v),
            _ => None,
        },
    );
    if !skill_ids.is_empty() {
        let mut dirty = false;
        for sid in skill_ids {
            if state
                .player_components
                .progress
                .info
                .mark_claim(&format!("skill:used:{sid}"))
            {
                dirty = true;
            }
        }
        if dirty {
            state.dirty_saves.mark_progress_dirty();
        }
        if state.scene.is_some() {
            let mut qctx = state.quest_context(events);
            let _ = quest_engine::events::on_condition_state_changed(&mut qctx);
        }
    }
    Ok(resp)
}

pub fn handle_change_state_request(
    state: &mut State,
    events: &mut EventQueue,
    req: ChangeStateRequest,
) -> Result<ChangeStateResponse, String> {
    let common = resolve_fsm_owner_common(state, req.FsmId);
    Ok(forward_combat_req(
        state,
        events,
        common,
        CombatRequestDataMessageOneof::ChangeStateRequest(req),
        |r| match r {
            CombatResponseDataMessageOneof::ChangeStateResponse(v) => Some(v),
            _ => None,
        },
    ))
}

pub fn handle_switch_role_request(
    state: &mut State,
    events: &mut EventQueue,
    req: SwitchRoleRequest,
) -> Result<SwitchRoleResponse, String> {
    Ok(forward_combat_req(
        state,
        events,
        None,
        CombatRequestDataMessageOneof::SwitchRoleRequest(req),
        |r| match r {
            CombatResponseDataMessageOneof::SwitchRoleResponse(v) => Some(v),
            _ => None,
        },
    ))
}

pub fn handle_fragile_change_request(
    state: &mut State,
    events: &mut EventQueue,
    req: FragileChangeRequest,
) -> Result<FragileChangeResponse, String> {
    let common = (req.EntityId != 0).then_some(CombatCommon {
        EntityId: req.EntityId,
        ..Default::default()
    });
    Ok(forward_combat_req(
        state,
        events,
        common,
        CombatRequestDataMessageOneof::FragileChangeRequest(req),
        |r| match r {
            CombatResponseDataMessageOneof::FragileChangeResponse(v) => Some(v),
            _ => None,
        },
    ))
}

pub fn handle_change_summon_entity_state_request(
    state: &mut State,
    req: ChangeSummonEntityStateRequest,
) -> Result<ChangeSummonEntityStateResponse, String> {
    Ok(
        super::combat_envelope_handlers::handle_change_summon_entity_state_request(state, req),
    )
}

macro_rules! fwd_push {
    ($fn_name:ident, $push_ty:ty, $variant:ident) => {
        pub fn $fn_name(state: &mut State, events: &mut EventQueue, msg: $push_ty) -> Result<(), String> {
            forward_combat_push(state, events, None, CombatPushDataMessageOneof::$variant(msg));
            Ok(())
        }
    };
}

macro_rules! fwd_push_common {
    ($fn_name:ident, $push_ty:ty, $variant:ident) => {
        pub fn $fn_name(state: &mut State, events: &mut EventQueue, msg: $push_ty) -> Result<(), String> {
            let common = msg.CombatCommon.clone();
            forward_combat_push(state, events, common, CombatPushDataMessageOneof::$variant(msg));
            Ok(())
        }
    };
}

fwd_push!(handle_an_start_push, ANStartPush, ANStartPush);
pub fn handle_activate_buff_push(
    state: &mut State,
    events: &mut EventQueue,
    msg: ActivateBuffPush,
) -> Result<(), String> {
    let common = resolve_buff_handle_common(state, msg.Handle, 0);
    forward_combat_push(
        state,
        events,
        common,
        CombatPushDataMessageOneof::ActiveBuffPush(ActiveBuffPush {
            Handle: msg.Handle,
            On: msg.On,
        }),
    );
    Ok(())
}
pub fn handle_animation_gameplay_tag_push(
    state: &mut State,
    events: &mut EventQueue,
    msg: AnimationGameplayTagPush,
) -> Result<(), String> {
    let common = resolve_active_role_common(state);
    forward_combat_push(
        state,
        events,
        common,
        CombatPushDataMessageOneof::AnimationGameplayTagPush(msg),
    );
    Ok(())
}
fwd_push_common!(handle_animation_state_changed_push, AnimationStateChangedPush, AnimationStateChangedPush);
fwd_push_common!(handle_animation_state_init_push, AnimationStateInitPush, AnimationStateInitPush);
fwd_push!(handle_apply_buff_s2c_response_push, ApplyBuffS2cResponsePush, ApplyBuffS2cResponsePush);
pub fn handle_apply_gameplay_effect_push(
    state: &mut State,
    events: &mut EventQueue,
    msg: ApplyGameplayEffectPush,
) -> Result<(), String> {
    let common = resolve_active_or_entity_common(state, msg.InstigatorId);
    forward_combat_push(
        state,
        events,
        common,
        CombatPushDataMessageOneof::ApplyGameplayEffectPush(msg),
    );
    Ok(())
}
fwd_push!(handle_buff_effect_execute_push, BuffEffectExecutePush, BuffEffectExecutePush);
fwd_push!(handle_buff_effect_push, BuffEffectPush, BuffEffectPush);
pub fn handle_buff_stack_count_push(
    state: &mut State,
    events: &mut EventQueue,
    msg: BuffStackCountPush,
) -> Result<(), String> {
    let common = resolve_buff_handle_common(state, msg.HandleId, msg.InstigatorId);
    forward_combat_push(
        state,
        events,
        common,
        CombatPushDataMessageOneof::BuffStackCountPush(msg),
    );
    Ok(())
}
fwd_push!(handle_bullet_pattern_push, BulletPatternPush, BulletPatternPush);
fwd_push!(handle_client_current_role_report_push, ClientCurrentRoleReportPush, ClientCurrentRoleReportPush);
fwd_push!(handle_dodge_info_push, DodgeInfoPush, DodgeInfoPush);
fwd_push_common!(handle_end_skill_push, EndSkillPush, EndSkillPush);
pub fn handle_fsm_condition_pass_push(
    state: &mut State,
    events: &mut EventQueue,
    msg: FsmConditionPassPush,
) -> Result<(), String> {
    let common = resolve_fsm_owner_common(state, msg.FsmId);
    forward_combat_push(
        state,
        events,
        common,
        CombatPushDataMessageOneof::FsmConditionPassPush(msg),
    );
    Ok(())
}
pub fn handle_gameplay_cue_push(
    state: &mut State,
    events: &mut EventQueue,
    msg: GameplayCuePush,
) -> Result<(), String> {
    let common = resolve_active_role_common(state);
    forward_combat_push(
        state,
        events,
        common,
        CombatPushDataMessageOneof::GameplayCuePush(msg),
    );
    Ok(())
}
fwd_push_common!(handle_hit_end_push, HitEndPush, HitEndPush);
fwd_push!(handle_interrupt_skill_in_delay_push, InterruptSkillInDelayPush, InterruptSkillInDelayPush);
pub fn handle_logic_state_init_push(
    state: &mut State,
    events: &mut EventQueue,
    msg: LogicStateInitPush,
) -> Result<(), String> {
    let common = msg.CombatCommon.clone().or_else(|| {
        (msg.EntityId != 0).then_some(CombatCommon {
            EntityId: msg.EntityId,
            ..Default::default()
        })
    });
    forward_combat_push(
        state,
        events,
        common,
        CombatPushDataMessageOneof::LogicStateInitPush(msg),
    );
    Ok(())
}
fwd_push!(handle_modify_bullet_params_push, ModifyBulletParamsPush, ModifyBulletParamsPush);
pub fn handle_passive_skill_add_push(
    state: &mut State,
    events: &mut EventQueue,
    msg: PassiveSkillAddPush,
) -> Result<(), String> {
    let common = resolve_active_or_entity_common(state, msg.TargetEntityId);
    forward_combat_push(
        state,
        events,
        common,
        CombatPushDataMessageOneof::PassiveSkillAddPush(msg),
    );
    Ok(())
}
pub fn handle_passive_skill_remove_push(
    state: &mut State,
    events: &mut EventQueue,
    msg: PassiveSkillRemovePush,
) -> Result<(), String> {
    let common = resolve_active_or_entity_common(state, msg.TargetEntityId);
    forward_combat_push(
        state,
        events,
        common,
        CombatPushDataMessageOneof::PassiveSkillRemovePush(msg),
    );
    Ok(())
}
fwd_push!(handle_quick_hack_open_push, QuickHackOpenPush, QuickHackOpenPush);
fwd_push!(handle_quick_hack_ram_verify_push, QuickHackRamVerifyPush, QuickHackRamVerifyPush);
fwd_push!(handle_r_time_stop_push, RTimeStopPush, RTimeStopPush);
pub fn handle_refresh_buff_duration_push(
    state: &mut State,
    events: &mut EventQueue,
    msg: RefreshBuffDurationPush,
) -> Result<(), String> {
    let common = resolve_refresh_buffs_common(state, &msg.BuffIds);
    forward_combat_push(
        state,
        events,
        common,
        CombatPushDataMessageOneof::RefreshBuffDurationPush(msg),
    );
    Ok(())
}
fwd_push!(handle_remove_buff_by_id_s2c_response_push, RemoveBuffByIdS2cResponsePush, RemoveBuffByIdS2cResponsePush);
fwd_push!(handle_remove_buff_s2c_response_push, RemoveBuffS2cResponsePush, RemoveBuffS2cResponsePush);
pub fn handle_remove_gameplay_effect_push(
    state: &mut State,
    events: &mut EventQueue,
    msg: RemoveGameplayEffectPush,
) -> Result<(), String> {
    let common = (msg.EntityId != 0).then_some(CombatCommon {
        EntityId: msg.EntityId,
        ..Default::default()
    });
    forward_combat_push(
        state,
        events,
        common,
        CombatPushDataMessageOneof::RemoveGameplayEffectPush(msg),
    );
    Ok(())
}
pub fn handle_role_go_down_push(
    state: &mut State,
    events: &mut EventQueue,
    msg: RoleGoDownPush,
) -> Result<(), String> {
    let common = resolve_active_role_common(state);
    forward_combat_push(
        state,
        events,
        common,
        CombatPushDataMessageOneof::RoleGoDownPush(msg),
    );
    Ok(())
}
pub fn handle_switch_logic_state_push(
    state: &mut State,
    events: &mut EventQueue,
    msg: SwitchLogicStatePush,
) -> Result<(), String> {
    let common = resolve_active_or_entity_common(state, msg.ClientEntityId);
    forward_combat_push(
        state,
        events,
        common,
        CombatPushDataMessageOneof::SwitchLogicStatePush(msg),
    );
    Ok(())
}
fwd_push!(handle_tough_calc_extra_ratio_change_push, ToughCalcExtraRatioChangePush, ToughCalcExtraRatioChangePush);
fwd_push!(handle_use_skill_fail_push, UseSkillFailPush, UseSkillFailPush);
pub fn handle_change_state_confirm_push(
    state: &mut State,
    events: &mut EventQueue,
    msg: ChangeStateConfirmPush,
) -> Result<(), String> {
    let common = resolve_fsm_owner_common(state, msg.FsmId);
    forward_combat_push(
        state,
        events,
        common,
        CombatPushDataMessageOneof::ChangeStateConfirmPush(msg),
    );
    Ok(())
}
pub fn handle_actor_visible_push(
    state: &mut State,
    events: &mut EventQueue,
    msg: ActorVisiblePush,
) -> Result<(), String> {
    let common = (msg.Id != 0).then_some(CombatCommon {
        EntityId: msg.Id,
        ..Default::default()
    });
    forward_combat_push(state, events, common, CombatPushDataMessageOneof::ActorVisiblePush(msg));
    Ok(())
}
pub fn handle_entity_is_visible_push(
    state: &mut State,
    events: &mut EventQueue,
    msg: EntityIsVisiblePush,
) -> Result<(), String> {
    let common = msg.CombatCommon.clone().or_else(|| {
        (msg.Id != 0).then_some(CombatCommon {
            EntityId: msg.Id,
            ..Default::default()
        })
    });
    forward_combat_push(
        state,
        events,
        common,
        CombatPushDataMessageOneof::EntityIsVisiblePush(msg),
    );
    Ok(())
}
fwd_push!(handle_bone_visible_change_push, BoneVisibleChangePush, BoneVisibleChangePush);
fwd_push!(handle_caught_push, CaughtPush, CaughtPush);
fwd_push!(handle_drown_end_teleport_push, DrownEndTeleportPush, DrownEndTeleportPush);
pub fn handle_drown_push(
    state: &mut State,
    events: &mut EventQueue,
    msg: DrownPush,
) -> Result<(), String> {
    let common = resolve_active_role_common(state);
    forward_combat_push(
        state,
        events,
        common,
        CombatPushDataMessageOneof::DrownPush(msg),
    );
    Ok(())
}
fwd_push!(handle_enter_view_direction_push, EnterViewDirectionPush, EnterViewDirectionPush);
fwd_push!(handle_exit_view_direction_push, ExitViewDirectionPush, ExitViewDirectionPush);
pub fn handle_entity_static_hook_move_push(
    state: &mut State,
    events: &mut EventQueue,
    msg: EntityStaticHookMovePush,
) -> Result<(), String> {
    let common = (msg.EntityId != 0).then_some(CombatCommon {
        EntityId: msg.EntityId,
        ..Default::default()
    });
    forward_combat_push(
        state,
        events,
        common,
        CombatPushDataMessageOneof::EntityStaticHookMovePush(msg),
    );
    Ok(())
}
fwd_push!(handle_material_push, MaterialPush, MaterialPush);
fwd_push!(handle_monster_boom_push, MonsterBoomPush, MonsterBoomPush);
fwd_push!(handle_monster_drown_push, MonsterDrownPush, MonsterDrownPush);
fwd_push!(handle_new_link_burst_push, NewLinkBurstPush, NewLinkBurstPush);
fwd_push!(handle_vision_trigger_push, VisionTriggerPush, VisionTriggerPush);

pub fn handle_before_hit_push(
    state: &mut State,
    _events: &mut EventQueue,
    _msg: BeforeHitPush,
) -> Result<(), String> {
    if let Some(scene) = state.scene.as_mut() {
        let nid = scene.current_role_entity_id();
        if nid > 0 {
            scene.mark_fsm_dirty(nid, wake_reason::EVENT);
        }
    }
    Ok(())
}

pub fn handle_create_bullet_push(
    state: &mut State,
    _events: &mut EventQueue,
    msg: CreateBulletPush,
) -> Result<(), String> {
    if let Some(scene) = state.scene.as_mut() {
        if msg.TargetId > 0 {
            scene.mark_fsm_dirty(msg.TargetId, wake_reason::EVENT);
        }
        if let Some(cc) = msg.CombatCommon.as_ref()
            && cc.EntityId > 0
        {
            scene.mark_fsm_dirty(cc.EntityId, wake_reason::EVENT);
        }
    }
    if state
        .coop_service
        .as_ref()
        .is_some_and(|c| c.has_room_peers(state.player_id))
    {
        let common = msg.CombatCommon.clone();
        let notify = CombatNotifyDataMessageOneof::CreateBulletNotify(
            sonoro_proto::pb::CreateBulletNotify {
                CombatCommon: msg.CombatCommon,
                Handle: msg.Handle,
                OwnerEntityId: msg.OwnerEntityId,
                BulletId: msg.BulletId,
                SkillId: msg.SkillId,
                Location: msg.Location,
                Rotation: msg.Rotation,
                TargetId: msg.TargetId,
                SpawnEntityId: msg.SpawnEntityId,
                SpawnVelocityEntityId: msg.SpawnVelocityEntityId,
                DtType: msg.DtType,
                RandomPosOffset: msg.RandomInitPosOffset,
                RandomInitSpeedOffset: msg.RandomInitSpeed,
                ..Default::default()
            },
        );
        let mut pack = Vec::new();
        super::combat::push_combat_notify(&mut pack, common, notify);
        broadcast_combat_pack(state, &pack);
    }
    Ok(())
}

pub fn handle_destroy_bullet_push(
    state: &mut State,
    _events: &mut EventQueue,
    msg: DestroyBulletPush,
) -> Result<(), String> {
    if let Some(scene) = state.scene.as_mut()
        && let Some(cc) = msg.CombatCommon.as_ref()
        && cc.EntityId > 0
    {
        scene.mark_fsm_dirty(cc.EntityId, wake_reason::SKILL_END);
    }
    if state
        .coop_service
        .as_ref()
        .is_some_and(|c| c.has_room_peers(state.player_id))
    {
        let common = msg.CombatCommon.clone();
        let notify = CombatNotifyDataMessageOneof::DestroyBulletNotify(
            sonoro_proto::pb::DestroyBulletNotify {
                CombatCommon: msg.CombatCommon,
                Handle: msg.Handle,
                IsCreateSubBullet: false,
            },
        );
        let mut pack = Vec::new();
        super::combat::push_combat_notify(&mut pack, common, notify);
        broadcast_combat_pack(state, &pack);
    }
    Ok(())
}

pub fn handle_gameplay_tag_push(
    state: &mut State,
    events: &mut EventQueue,
    msg: GameplayTagPush,
) -> Result<(), String> {
    let common = resolve_active_role_common(state);
    forward_combat_push(
        state,
        events,
        common,
        CombatPushDataMessageOneof::RoleTagChangePush(RoleTagChangePush {
            TagId: msg.TagId,
            TagCount: msg.TagCount,
        }),
    );
    Ok(())
}

pub fn handle_r_time_stop_anim_push(
    state: &mut State,
    events: &mut EventQueue,
    msg: RTimeStopAnimPush,
) -> Result<(), String> {
    forward_combat_push(
        state,
        events,
        None,
        CombatPushDataMessageOneof::TsAnimNotifyStateAbsoluteTimeStopPush(
            TsAnimNotifyStateAbsoluteTimeStopPush {
                Duration: msg.Duration,
                Dilation: msg.Dilation,
            },
        ),
    );
    Ok(())
}

pub fn handle_gameplay_tag_request(
    state: &mut State,
    events: &mut EventQueue,
    req: GameplayTagRequest,
) -> Result<GameplayTagResponse, String> {
    let common = resolve_active_role_common(state);
    let resp: RoleTagChangeResponse = forward_combat_req(
        state,
        events,
        common,
        CombatRequestDataMessageOneof::RoleTagChangeRequest(RoleTagChangeRequest {
            TagId: req.TagId,
            TagCount: req.TagCount,
        }),
        |r| match r {
            CombatResponseDataMessageOneof::RoleTagChangeResponse(v) => Some(v),
            _ => None,
        },
    );
    Ok(GameplayTagResponse {
        ErrorCode: resp.ErrorCode,
    })
}

pub fn handle_r_time_stop_anim_request(
    state: &mut State,
    events: &mut EventQueue,
    req: RTimeStopAnimRequest,
) -> Result<RTimeStopAnimResponse, String> {
    let resp: TsAnimNotifyStateAbsoluteTimeStopResponse = forward_combat_req(
        state,
        events,
        None,
        CombatRequestDataMessageOneof::TsAnimNotifyStateAbsoluteTimeStopRequest(
            TsAnimNotifyStateAbsoluteTimeStopRequest {
                Duration: req.Duration,
                Dilation: req.Dilation,
            },
        ),
        |r| match r {
            CombatResponseDataMessageOneof::TsAnimNotifyStateAbsoluteTimeStopResponse(v) => Some(v),
            _ => None,
        },
    );
    Ok(RTimeStopAnimResponse {
        ErrorCode: resp.ErrorCode,
    })
}

pub fn handle_ai_blackboards_push(
    state: &mut State,
    events: &mut EventQueue,
    msg: AiBlackboardsPush,
) -> Result<(), String> {
    forward_combat_push(
        state,
        events,
        None,
        CombatPushDataMessageOneof::AiBlackboardsPush(msg),
    );
    Ok(())
}

pub fn handle_trigger_exit_skill_push(
    state: &mut State,
    events: &mut EventQueue,
    msg: TriggerExitSkillPush,
) -> Result<(), String> {
    forward_combat_push(
        state,
        events,
        None,
        CombatPushDataMessageOneof::TriggerExitSkillPush(msg),
    );
    Ok(())
}

pub fn handle_r_time_stop_inst_push(
    state: &mut State,
    events: &mut EventQueue,
    msg: RTimeStopInstPush,
) -> Result<(), String> {
    forward_combat_push(
        state,
        events,
        None,
        CombatPushDataMessageOneof::RTimeStopInstPush(msg),
    );
    Ok(())
}

pub fn handle_role_trial_scene_rollback_push(
    state: &mut State,
    events: &mut EventQueue,
    msg: RoleTrialSceneRollbackPush,
) -> Result<(), String> {
    forward_combat_push(
        state,
        events,
        None,
        CombatPushDataMessageOneof::RoleTrialSceneRollbackPush(msg),
    );
    Ok(())
}

pub fn handle_slow_time_push(
    state: &mut State,
    _events: &mut EventQueue,
    msg: SlowTimePush,
) -> Result<(), String> {
    if let Some(scene) = state.scene.as_mut() {
        let dilation = if !msg.Flag {
            1.0
        } else if msg.Dilation > 0.0 && msg.Dilation.is_finite() {
            f64::from(msg.Dilation).clamp(0.0, 1.0)
        } else {
            0.0
        };
        scene.scene_time.set_time_stop_dilation(
            now_millis(),
            dilation,
            i64::from(msg.Duration),
        );
    }
    Ok(())
}

pub fn handle_role_trial_ui_end_push(
    state: &mut State,
    events: &mut EventQueue,
    _msg: RoleTrialUiEndPush,
) -> Result<(), String> {
    let mut qctx = state.quest_context(events);
    let _ = quest_engine::events::on_condition_state_changed(&mut qctx);
    Ok(())
}

pub fn handle_role_skin_trial_ui_end_push(
    state: &mut State,
    events: &mut EventQueue,
    _msg: RoleSkinTrialUiEndPush,
) -> Result<(), String> {
    let mut qctx = state.quest_context(events);
    let _ = quest_engine::events::on_condition_state_changed(&mut qctx);
    Ok(())
}

pub fn handle_check_client_push(
    _state: &mut State,
    _events: &mut EventQueue,
    _msg: CheckClientPush,
) -> Result<(), String> {
    Ok(())
}

fn push_execute_qte_notify(
    state: &mut State,
    down_entity_id: i64,
    up_entity_id: i64,
    fnv_hash: i32,
) {
    let data = vec![CombatReceiveData {
        Message: Some(CombatReceiveDataMessageOneof::CombatNotifyData(
            CombatNotifyData {
                CombatCommon: Some(CombatCommon {
                    EntityId: up_entity_id,
                    ..Default::default()
                }),
                Message: Some(CombatNotifyDataMessageOneof::ExecuteQteNotify(
                    sonoro_proto::pb::ExecuteQteNotify {
                        DownEntityId: down_entity_id,
                        UpEntityId: up_entity_id,
                        FnvHash: fnv_hash,
                    },
                )),
            },
        )),
    }];
    broadcast_combat_pack(state, &data);
    let _ = state.conn.push_msg(
        CombatReceivePackNotify::MSG_ID,
        &CombatReceivePackNotify { Data: data },
    );
}

pub fn handle_execute_qte_push(
    state: &mut State,
    _events: &mut EventQueue,
    msg: ExecuteQtePush,
) -> Result<(), String> {
    push_execute_qte_notify(state, msg.DownEntityId, msg.UpEntityId, msg.FnvHash);
    Ok(())
}

pub fn handle_execute_qte_request(
    state: &mut State,
    req: ExecuteQteRequest,
) -> Result<ExecuteQteResponse, String> {
    push_execute_qte_notify(state, req.DownEntityId, req.UpEntityId, req.FnvHash);
    Ok(ExecuteQteResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_buff_item_request(
    state: &mut State,
    events: &mut EventQueue,
    req: BuffItemRequest,
) -> Result<BuffItemResponse, String> {
    let count = if req.Num > 0 { req.Num } else { 1 };
    let buff_cfg = state
        .assets
        .tables
        .buff_item
        .get_data_by_id(&req.ItemId)
        .map(|b| b.into_owned());
    let (key, cd_sec) = if let Some(ref bi) = buff_cfg
        && bi.PublicCdGroup != 0
    {
        static CD_GROUP_CACHE: std::sync::OnceLock<std::collections::HashMap<i32, i32>> =
            std::sync::OnceLock::new();
        let groups = CD_GROUP_CACHE.get_or_init(|| {
            let mut out = std::collections::HashMap::new();
            for row in state.assets.read_raw_json_array("BuffItemCdGroup") {
                if let (Some(id), Some(cd)) = (
                    row.get("Id").and_then(|v| v.as_i64()).and_then(|v| i32::try_from(v).ok()),
                    row.get("CoolDownTime")
                        .and_then(|v| v.as_i64())
                        .and_then(|v| i32::try_from(v).ok()),
                ) {
                    out.insert(id, cd);
                }
            }
            out
        });
        let grp_cd = groups.get(&bi.PublicCdGroup).copied().unwrap_or(bi.Cd).max(1);
        (format!("buff_cd_group:{}", bi.PublicCdGroup), i64::from(grp_cd))
    } else {
        (
            format!("buff_cd:{}", req.ItemId),
            i64::from(buff_cfg.as_ref().map_or(10, |bi| bi.Cd.max(1))),
        )
    };
    let now_sec = energy::now_seconds();
    let prev_cd = state.player_components.progress.info.get_key_int(&key);
    let prev_cd_sec = if prev_cd > 10_000_000_000 {
        prev_cd / 1000
    } else {
        prev_cd
    };
    if prev_cd_sec > now_sec {
        return Ok(BuffItemResponse {
            ErrorCode: Some(ErrorCode::ErrBuffItemCdLimit),
            RoleId: req.RoleId,
            ..Default::default()
        });
    }

    if req.ItemId > 0 {
        let costs = [CostItem {
            id: req.ItemId,
            count,
        }];
        let paid = consume::consume_costs(
            &mut state.conn,
            Some(&mut state.dirty_saves),
            &state.fs,
            &mut state.player_components.basic,
            &mut state.player_components.inventory,
            &costs,
        )
        .map_err(|e| e.to_string())?;
        if !paid {
            return Ok(BuffItemResponse {
                ErrorCode: Some(ErrorCode::ErrItemNotEnough),
                RoleId: req.RoleId,
                ..Default::default()
            });
        }
    }

    let cd_until_sec = now_sec + cd_sec;
    state
        .player_components
        .progress
        .info
        .set_key_int(&key, cd_until_sec);
    state.dirty_saves.mark_progress_dirty();

    if let Some(bi) = buff_cfg
        && !bi.Buffs.is_empty()
    {
        let mut pack_data = Vec::new();
        let mut any_revived = false;
        let mut modified_roles: Vec<(i32, i32)> = Vec::new();
        let mut buff_targets = Vec::new();
        let mut formation_stamina_sync: Option<(i32, i32, i32)> = None;

        if let Some(scene) = state.scene.as_mut() {
            let formation_roles: Vec<i32> = usize::try_from(scene.formation_info.cur_formation)
                .ok()
                .and_then(|f_idx| scene.formation_info.formations.get(f_idx))
                .map(|f| f.roles.iter().flatten().map(|s| s.role_id).collect())
                .unwrap_or_default();
            let primary_role = if req.RoleId > 0 {
                req.RoleId
            } else {
                usize::try_from(scene.formation_info.cur_formation)
                    .ok()
                    .and_then(|f_idx| scene.formation_info.formations.get(f_idx))
                    .map_or(0, |f| f.cur_role)
            };
            let target_roles: Vec<i32> = if bi.Share && !formation_roles.is_empty() {
                formation_roles
            } else if primary_role > 0 {
                vec![primary_role]
            } else {
                Vec::new()
            };

            for target_role in target_roles {
                let Some(idx) = scene.entities.iter().position(|e| {
                    e.config.entity_type == EntityType::Player
                        && e.config.config_type == sonoro_gamesv_logic::component::entity::small::ConfigType::Character
                        && e.config.config_id == target_role
                }) else {
                    continue;
                };
                let net_id = scene.entities[idx].net_id;
                let Some(handle) = scene.entity_handle(net_id) else {
                    continue;
                };
                let is_primary = target_role == primary_role || req.RoleId == 0;
                let is_dead = scene.entities[idx]
                    .attribute
                    .as_ref()
                    .is_some_and(|a| attributes::get_attr_value(a, EAttributeType::Life) <= 0);
                if bi.Share && is_dead && bi.Buffs.iter().all(|bid| {
                    state.assets.tables.buff.get_data_by_id(bid).is_none_or(|b| b.ExtraEffectID != 101)
                }) {
                    continue;
                }
                buff_targets.push(handle);

                for &bid in &bi.Buffs {
                    let Some(b) = state.assets.tables.buff.get_data_by_id(&bid) else {
                        continue;
                    };
                    if b.ExtraEffectID == 101 && is_primary {
                        let mut revived_ent = false;
                        if let Some(attr) = scene.entities[idx].attribute.as_mut() {
                            let life_max =
                                attributes::get_attr_value(attr, EAttributeType::LifeMax).max(1);
                            let cur_life = attributes::get_attr_value(attr, EAttributeType::Life);
                            let pct_permyriad = b
                                .ExtraEffectParameters
                                .first()
                                .and_then(|s| s.trim().parse::<i32>().ok())
                                .unwrap_or(500);
                            let flat_hp = b
                                .ExtraEffectParameters
                                .get(1)
                                .and_then(|s| s.trim().parse::<i32>().ok())
                                .unwrap_or(0);
                            let pct_hp =
                                ((i64::from(life_max) * i64::from(pct_permyriad)) / 10_000) as i32;
                            let heal_once = (flat_hp + pct_hp).max(1);
                            let total_heal = heal_once.saturating_mul(count);
                            if cur_life <= 0 {
                                let _ = attributes::revive_entity(attr, Some(heal_once));
                                if count > 1 {
                                    let _ = attributes::change_attr(
                                        attr,
                                        EAttributeType::Life,
                                        AttributeChangeType::Delta,
                                        AttributeValueType::Current,
                                        heal_once.saturating_mul(count - 1),
                                    );
                                }
                                any_revived = true;
                                revived_ent = true;
                                pack_data.push(CombatReceiveData {
                                    Message: Some(CombatReceiveDataMessageOneof::CombatNotifyData(
                                        CombatNotifyData {
                                            CombatCommon: Some(CombatCommon {
                                                EntityId: net_id,
                                                ..Default::default()
                                            }),
                                            Message: Some(
                                                CombatNotifyDataMessageOneof::EntityLivingStatusNotify(
                                                    EntityLivingStatusNotify {
                                                        Id: net_id,
                                                        LivingStatus: Some(LivingStatus::Alive),
                                                        ..Default::default()
                                                    },
                                                ),
                                            ),
                                        },
                                    )),
                                });
                                attributes::generate_attr_messages(
                                    &mut pack_data,
                                    net_id,
                                    attr,
                                    &[EAttributeType::Life],
                                );
                            } else {
                                let ch = attributes::change_attr(
                                    attr,
                                    EAttributeType::Life,
                                    AttributeChangeType::Delta,
                                    AttributeValueType::Current,
                                    total_heal,
                                );
                                attributes::generate_attr_messages(
                                    &mut pack_data,
                                    net_id,
                                    attr,
                                    &ch,
                                );
                            }
                            let final_hp =
                                attributes::get_attr_value(attr, EAttributeType::Life).max(0);
                            modified_roles.push((target_role, final_hp));
                        }
                        if revived_ent {
                            scene.entities[idx].dead_notified = false;
                        }
                        scene.mark_fsm_dirty(net_id, wake_reason::ATTRIBUTE);
                    } else if b.ExtraEffectID == 4
                        && !is_dead
                        && let Some(attr) = scene.entities[idx].attribute.as_mut()
                    {
                        let damage_id = b
                            .ExtraEffectParameters
                            .first()
                            .and_then(|s| s.trim().parse::<i64>().ok())
                            .unwrap_or(0);
                        let heal_once = if let Some(dmg_cfg) =
                            state.assets.tables.damage.get_data_by_id(&damage_id)
                        {
                            let life_max =
                                attributes::get_attr_value(attr, EAttributeType::LifeMax).max(1);
                            let rate_bp = dmg_cfg.RateLv.first().copied().unwrap_or(0);
                            let p0 = dmg_cfg.FormulaParam1.first().copied().unwrap_or(0);
                            let base_stat = attributes::get_attr_by_id(
                                attr,
                                if dmg_cfg.RelatedProperty > 0 {
                                    dmg_cfg.RelatedProperty
                                } else {
                                    EAttributeType::LifeMax.to_i32()
                                },
                            )
                            .max(0);
                            let cure_base = dmg_cfg.CureBaseValue.first().copied().unwrap_or(0);
                            let scale_bp = if p0 > 0 { p0 } else { rate_bp };
                            let pct_heal =
                                (i64::from(base_stat) * i64::from(scale_bp) / 10_000) as i32;
                            (pct_heal + cure_base.max(0)).clamp(1, life_max)
                        } else {
                            let life_max =
                                attributes::get_attr_value(attr, EAttributeType::LifeMax).max(1);
                            (life_max / 10).max(1)
                        };
                        let ch = attributes::change_attr(
                            attr,
                            EAttributeType::Life,
                            AttributeChangeType::Delta,
                            AttributeValueType::Current,
                            heal_once.saturating_mul(count),
                        );
                        attributes::generate_attr_messages(&mut pack_data, net_id, attr, &ch);
                        let final_hp =
                            attributes::get_attr_value(attr, EAttributeType::Life).max(0);
                        modified_roles.push((target_role, final_hp));
                        scene.mark_fsm_dirty(net_id, wake_reason::ATTRIBUTE);
                    } else if b.ExtraEffectID == 34
                        && matches!(
                            b.ExtraEffectParameters
                                .first()
                                .and_then(|s| s.trim().parse::<i32>().ok()),
                            Some(1) | Some(70)
                        )
                        && let Some(attr) = scene.entities[idx].attribute.as_mut()
                    {
                        let grow1 = b.ExtraEffectParametersGrow1.first().copied().unwrap_or(0);
                        let grow2 = b.ExtraEffectParametersGrow2.first().copied().unwrap_or(0);
                        let max_stamina =
                            attributes::get_attr_value(attr, EAttributeType::StrengthMax).max(0);
                        let once = ((i64::from(max_stamina) * i64::from(grow1) / 10_000
                            + i64::from(grow2)) as i32)
                            .max(1);
                        let ch = attributes::change_attr(
                            attr,
                            EAttributeType::Strength,
                            AttributeChangeType::Delta,
                            AttributeValueType::Current,
                            once.saturating_mul(count),
                        );
                        attributes::generate_attr_messages(&mut pack_data, net_id, attr, &ch);
                        let cur_stamina =
                            attributes::get_attr_value(attr, EAttributeType::Strength).max(0);
                        let rec_stamina =
                            attributes::get_attr_value(attr, EAttributeType::StrengthRecover)
                                .max(0);
                        formation_stamina_sync = Some((max_stamina, cur_stamina, rec_stamina));
                    }
                }
            }
        }

        for (target_role, final_hp) in modified_roles {
            if let Some(role_info) = state.player_components.role.role_map.get_mut(&target_role) {
                role_info.current_hp = Some(final_hp);
                events.enqueue(Event::RoleInfoModified {
                    player_id: state.player_id,
                    role_id: target_role,
                });
                state.dirty_saves.mark_role_dirty(target_role);
            }
        }
        if !pack_data.is_empty() {
            let _ = state.conn.push_msg(
                CombatReceivePackNotify::MSG_ID,
                &CombatReceivePackNotify { Data: pack_data },
            );
        }
        if let Some((max_val, cur_val, rec_val)) = formation_stamina_sync {
            let _ = state.conn.push_msg(
                FormationAttrNotify::MSG_ID,
                &FormationAttrNotify {
                    Duration: now_millis(),
                    FormationAttrs: vec![FormationAttr {
                        AttrId: 1,
                        Ratio: if rec_val > 0 { rec_val } else { 10_000 },
                        BaseMaxValue: max_val,
                        MaxValue: max_val,
                        CurrentValue: cur_val.min(max_val),
                    }],
                },
            );
        }
        if any_revived {
            let formation_id = state
                .scene
                .as_ref()
                .map_or(0, |s| s.formation_info.cur_formation);
            events.enqueue(Event::UpdateFormations {
                player_id: state.player_id,
                formation_id,
                role_ids: Vec::new(),
            });
        }
        for ent in buff_targets {
            let entries: Vec<BuffAdditionEntry> = bi
                .Buffs
                .iter()
                .map(|&bid| BuffAdditionEntry {
                    id: bid,
                    stack_count: count,
                    is_active: true,
                    ..Default::default()
                })
                .collect();
            events.enqueue(Event::BuffAddition {
                target: ent,
                instigator: ent,
                buffs: entries,
            });
        }
    }

    Ok(BuffItemResponse {
        BuffItemInfo: Some(BuffItem {
            ItemId: req.ItemId,
            CdTime: cd_until_sec,
        }),
        RoleId: req.RoleId,
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_atomic_process_add_buff_request(
    state: &mut State,
    events: &mut EventQueue,
    req: AtomicProcessAddBuffRequest,
) -> Result<AtomicProcessAddBuffResponse, String> {
    for buff_id in req.BuffIds {
        let key = format!("bt_buff:{}:{}:{buff_id}", req.TreeIncId, req.EntityId);
        state.player_components.progress.info.set_key_int(&key, 1);
    }
    state.dirty_saves.mark_progress_dirty();
    let mut qctx = state.quest_context(events);
    let _ = quest_engine::events::on_gameplay_state_changed(&mut qctx, "AtomicProcess");
    Ok(AtomicProcessAddBuffResponse {
        ErrorId: Some(ErrorCode::Success),
    })
}

pub fn handle_atomic_process_remove_buff_request(
    state: &mut State,
    events: &mut EventQueue,
    req: AtomicProcessRemoveBuffRequest,
) -> Result<AtomicProcessRemoveBuffResponse, String> {
    for buff_id in req.BuffIds {
        let key = format!("bt_buff:{}:{}:{buff_id}", req.TreeIncId, req.EntityId);
        state.player_components.progress.info.set_key_int(&key, 0);
    }
    state.dirty_saves.mark_progress_dirty();
    let mut qctx = state.quest_context(events);
    let _ = quest_engine::events::on_gameplay_state_changed(&mut qctx, "AtomicProcess");
    Ok(AtomicProcessRemoveBuffResponse {
        ErrorId: Some(ErrorCode::Success),
    })
}

pub fn handle_atomic_process_teleport_request(
    state: &mut State,
    events: &mut EventQueue,
    _req: AtomicProcessTeleportRequest,
) -> Result<AtomicProcessTeleportResponse, String> {
    let _ = state
        .player_components
        .progress
        .info
        .add_key_int("combat:atomic_tp", 1);
    state.dirty_saves.mark_progress_dirty();
    let mut qctx = state.quest_context(events);
    let _ = quest_engine::events::on_gameplay_state_changed(&mut qctx, "AtomicProcess");
    Ok(AtomicProcessTeleportResponse {
        ErrorId: Some(ErrorCode::Success),
    })
}

pub fn handle_avoid_block_client_init_done_request(
    state: &mut State,
    req: AvoidBlockClientInitDoneRequest,
) -> Result<AvoidBlockClientInitDoneResponse, String> {
    state.player_components.progress.info.set_key_int(
        &format!("avoid_block:init:{}", req.NodeId),
        req.TreeIncId,
    );
    state.dirty_saves.mark_progress_dirty();
    Ok(AvoidBlockClientInitDoneResponse {
        ErrorId: Some(ErrorCode::Success),
    })
}

pub fn handle_avoid_block_submit_over_node_request(
    state: &mut State,
    req: AvoidBlockSubmitOverNodeRequest,
) -> Result<AvoidBlockSubmitOverNodeResponse, String> {
    let key = format!("avoid_block:score:{}", req.NodeId);
    if i64::from(req.Score) > state.player_components.progress.info.get_key_int(&key) {
        state
            .player_components
            .progress
            .info
            .set_key_int(&key, i64::from(req.Score));
    }
    if req.Win {
        state
            .player_components
            .progress
            .info
            .mark_claim(&format!("avoid_block:win:{}", req.NodeId));
    }
    state.dirty_saves.mark_progress_dirty();
    Ok(AvoidBlockSubmitOverNodeResponse {
        ErrorId: Some(ErrorCode::Success),
    })
}

pub fn handle_beam_cast_hit_player_request(
    state: &mut State,
    req: BeamCastHitPlayerRequest,
) -> Result<BeamCastHitPlayerResponse, String> {
    let map_id = state
        .scene
        .as_ref()
        .map(|s| state.assets.resolve_map_config_id(s.instance_id))
        .unwrap_or(8);
    let cfg_id = state
        .scene
        .as_ref()
        .and_then(|s| s.find_config_id_by_net_id(req.EntityId))
        .or_else(|| i32::try_from(req.EntityId).ok())
        .unwrap_or(0);
    if cfg_id > 0
        && let Some(resolved) =
            level_play::resolve_entity_config(&state.assets, map_id, i64::from(cfg_id))
    {
        let (ent_bc, tpl_bc) = resolved
            .components
            .find_extra_entry_pair(ExtraKind::BeamCastComponent);
        let ent_bc = ent_bc.and_then(|e| match e {
            ExtraEntry::BeamCastComponent(b) => Some(b),
            _ => None,
        });
        let tpl_bc = tpl_bc.and_then(|e| match e {
            ExtraEntry::BeamCastComponent(b) => Some(b),
            _ => None,
        });
        let disabled = ent_bc
            .and_then(|b| b.Disabled)
            .or_else(|| tpl_bc.and_then(|b| b.Disabled));
        if disabled != Some(true)
            && let Some(actions) = ent_bc
                .map(|b| &b.TriggerActions)
                .filter(|a| !a.is_empty())
                .or_else(|| tpl_bc.map(|b| &b.TriggerActions).filter(|a| !a.is_empty()))
        {
            let mut events = EventQueue::new();
            {
                let mut qctx = state.quest_context(&mut events);
                let mut cbs = quest_engine::action_callbacks();
                cbs.self_entity_config_id = cfg_id;
                let _ = quest_actions::execute_state_actions_with_wait(
                    &mut qctx,
                    &mut cbs,
                    0,
                    0,
                    cfg_id,
                    actions,
                );
                let _ = quest_engine::events::on_condition_state_changed(&mut qctx);
            }
            super::super::connection::drain_event_queue_best_effort(&mut events, state);
        }
    }
    let _ = state
        .player_components
        .progress
        .info
        .add_key_int("combat:beam_hit", 1);
    state.dirty_saves.mark_progress_dirty();
    Ok(BeamCastHitPlayerResponse {
        Code: Some(ErrorCode::Success),
    })
}

pub fn handle_deadeye_shoot_hit_request(
    state: &mut State,
    req: DeadeyeShootHitRequest,
) -> Result<DeadeyeShootHitResponse, String> {
    let _ = state.player_components.progress.info.add_key_int(
        "deadeye:hits",
        i64::try_from(req.EntityIds.len()).unwrap_or(i64::MAX),
    );
    state.dirty_saves.mark_progress_dirty();

    let mut events = EventQueue::new();
    let inst_id = if req.InstId > 0 {
        req.InstId
    } else {
        state.scene.as_ref().map_or(8, |s| s.instance_id)
    };
    let map_id = state.assets.resolve_map_config_id(inst_id);
    let mut seen_eids = std::collections::HashSet::new();
    for &eid in &req.EntityIds {
        if !seen_eids.insert(eid) {
            continue;
        }
        let mut net_id_opt = None;
        let mut cfg_id = i32::try_from(eid).unwrap_or(0);
        let mut is_monster = false;
        let mut skip_monster = false;
        let mut monster_pack = Vec::new();
        if let Some(scene) = state.scene.as_mut() {
            if let Some(cid) = scene.find_config_id_by_net_id(eid) {
                net_id_opt = Some(eid);
                cfg_id = cid;
            } else if cfg_id > 0
                && let Some(nid) = scene.find_entity_net_id_by_config_id(cfg_id)
            {
                net_id_opt = Some(nid);
            }
            if let Some(nid) = net_id_opt
                && let Some(&idx) = scene.net_id_map.get(&nid)
                && scene.entities[idx].config.entity_type == EntityType::Monster
            {
                let already_dead = scene.entities[idx].dead_notified
                    || scene.entities[idx]
                        .attribute
                        .as_ref()
                        .is_some_and(|a| a.get_current(EAttributeType::Life) <= 0);
                if already_dead {
                    skip_monster = true;
                } else {
                    is_monster = true;
                    if let Some(attr) = scene.entities[idx].attribute.as_mut() {
                        let ch = attributes::change_attr(
                            attr,
                            EAttributeType::Life,
                            AttributeChangeType::Override,
                            AttributeValueType::Current,
                            0,
                        );
                        attributes::generate_attr_messages(&mut monster_pack, nid, attr, &ch);
                    }
                    let removed = sonoro_gamesv_logic::helpers::buff::handle_entity_death(
                        &mut monster_pack,
                        scene,
                        &state.assets,
                        nid,
                    );
                    for hid in removed {
                        state.buff_timers.cancel_handle(nid, hid);
                    }
                    let _ = scene.append_battle_state_notify(&mut monster_pack);
                    scene.queue_killed_monster_removal_at(nid, now_millis() + 1800);
                }
            }
        }
        if skip_monster {
            continue;
        }
        if is_monster && let Some(nid) = net_id_opt {
            if !monster_pack.is_empty() {
                broadcast_combat_pack(state, &monster_pack);
                let _ = state.conn.push_msg(
                    CombatReceivePackNotify::MSG_ID,
                    &CombatReceivePackNotify { Data: monster_pack },
                );
            }
            let cfg_opt = (cfg_id > 0).then_some(cfg_id);
            let mut qctx = state.quest_context(&mut events);
            let _ = quest_engine::events::on_entity_killed(&mut qctx, nid, cfg_opt);
            if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(&mut qctx) {
                let _ = level_play::on_entity_killed_with_conditions(&mut lp_ctx, nid, cfg_opt);
            }
            continue;
        }
        if cfg_id <= 0 {
            continue;
        }
        let Some(resolved) =
            level_play::resolve_entity_config(&state.assets, map_id, i64::from(cfg_id))
        else {
            continue;
        };
        if resolved
            .components
            .DestructibleItem
            .as_ref()
            .is_some_and(|di| !di.Disabled.unwrap_or(false))
        {
            let _ = apply_throw_damage_inner(state, &mut events, eid, 0, Some(i32::MAX), false);
            continue;
        }
        let (ent_tg, tpl_tg) = resolved
            .components
            .find_extra_entry_pair(ExtraKind::TargetGearComponent);
        let has_enabled_tg = (ent_tg.is_some() || tpl_tg.is_some())
            && ent_tg
                .and_then(|e| match e {
                    ExtraEntry::TargetGearComponent(t) => t.Disabled,
                    _ => None,
                })
                .or_else(|| {
                    tpl_tg.and_then(|e| match e {
                        ExtraEntry::TargetGearComponent(t) => t.Disabled,
                        _ => None,
                    })
                })
                != Some(true);
        if has_enabled_tg {
            let _ = handle_target_gear_hit_request(
                state,
                &mut events,
                TargetGearHitRequest {
                    EntityId: eid,
                    BulletTypes: vec![2],
                    ..Default::default()
                },
            );
            continue;
        }
        let target_state = if resolved
            .components
            .EntityStateComponent
            .as_ref()
            .and_then(|e| e.Type.as_deref())
            == Some("激活态")
        {
            "关卡.Common.状态.激活"
        } else {
            "关卡.Common.状态.完成"
        };
        let mut qctx = state.quest_context(&mut events);
        let mut cbs = quest_engine::action_callbacks();
        cbs.self_entity_config_id = cfg_id;
        let _ =
            quest_actions::apply_entity_state_change(&mut qctx, &cbs, cfg_id, target_state);
    }
    if !req.EntityIds.is_empty() {
        let mut qctx = state.quest_context(&mut events);
        let _ = quest_engine::events::on_condition_state_changed(&mut qctx);
    }
    super::super::connection::drain_event_queue_best_effort(&mut events, state);
    Ok(DeadeyeShootHitResponse {
        ErrCode: Some(ErrorCode::Success),
    })
}

enum TargetGearResolution {
    NoOp,
    State(String),
    Actions(Vec<serde_json::Value>),
}

fn hit_bullet_matches(hb: &serde_json::Value, bullet_types: &[i32], bullet_id: i32) -> bool {
    let expected = match hb.get("Type").and_then(|v| v.as_str()) {
        Some("OnlyDropAttack") => 0,
        Some("CrystalAttack") => 1,
        Some("PlayerAttack") => 2,
        Some("FixedBulletId") => 3,
        Some("AllCharacterAttack") => 4,
        Some("PlayerOrThrenodianAttack") => 5,
        None | Some(_) => return true,
    };
    if expected == 3 {
        if bullet_id > 0
            && hb
                .get("BulletId")
                .and_then(|v| v.as_array())
                .is_some_and(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_i64())
                        .any(|id| id == i64::from(bullet_id))
                })
        {
            return true;
        }
        if hb.get("PlayerAttack").and_then(|v| v.as_bool()) == Some(true)
            && (bullet_types.is_empty() || bullet_types.contains(&2))
        {
            return true;
        }
        if bullet_id == 0 && bullet_types.is_empty() {
            return true;
        }
        return !bullet_types.is_empty() && bullet_types.contains(&3) && bullet_id == 0;
    }
    if bullet_types.is_empty() {
        return true;
    }
    bullet_types.contains(&expected)
        || (expected == 4 && bullet_types.contains(&2))
        || (expected == 5 && bullet_types.contains(&2))
}

fn eval_target_gear_condition(
    state: &State,
    cfg_id32: i32,
    cur_state: &str,
    cond: &serde_json::Value,
) -> bool {
    if let Some(conds) = cond.get("Conditions").and_then(|v| v.as_array())
        && !conds.is_empty()
    {
        let mode = cond.get("Type").and_then(|v| v.as_i64()).unwrap_or(0);
        let check_one = |c: &serde_json::Value| -> bool {
            if c.get("Type").and_then(|v| v.as_str()) == Some("CompareEntitySelfState") {
                let want = c.get("State").and_then(|v| v.as_str()).unwrap_or("");
                let cmp = c.get("Compare").and_then(|v| v.as_str()).unwrap_or("Eq");
                return if cmp == "Ne" || cmp == "NotEq" {
                    cur_state != want
                } else {
                    cur_state == want
                };
            }
            let mut eval_ctx = state.eval_context();
            eval_ctx.self_entity_config_id = cfg_id32;
            sonoro_gamesv_logic::helpers::condition::eval_inline_condition_block(&eval_ctx, c)
        };
        if mode == 1 {
            return conds.iter().any(check_one);
        }
        return conds.iter().all(check_one);
    }
    let mut eval_ctx = state.eval_context();
    eval_ctx.self_entity_config_id = cfg_id32;
    sonoro_gamesv_logic::helpers::condition::eval_inline_condition_block(&eval_ctx, cond)
}

fn advance_target_gear_cycle(
    cur_state: &str,
    cycle: &[String],
    is_cycle: bool,
    target_state: Option<&str>,
) -> String {
    if !cycle.is_empty() {
        if let Some(idx) = cycle.iter().position(|s| s == cur_state) {
            if idx + 1 < cycle.len() {
                return cycle[idx + 1].clone();
            }
            if is_cycle {
                return cycle[0].clone();
            }
            if let Some(ts) = target_state {
                return ts.to_string();
            }
            return cur_state.to_string();
        }
        return cycle[0].clone();
    }
    if let Some(ts) = target_state {
        return ts.to_string();
    }
    "关卡.Common.状态.激活".to_string()
}

fn resolve_target_gear_hit(
    state: &State,
    map_id: i32,
    cfg_id: i64,
    multi_map: bool,
    req: &TargetGearHitRequest,
) -> TargetGearResolution {
    let mut default_state = "关卡.Common.状态.常态".to_string();
    let mut ent_tg = None;
    let mut tpl_tg = None;
    if let Some(le) = state.assets.find_level_entity(map_id, cfg_id) {
        let mut comps = le.ComponentsData.clone();
        if let Some(tpl) = state.assets.find_template_config(&le.BlueprintType) {
            tpl.ComponentsData.merge_into(&mut comps);
        }
        if let Some(init_st) = comps.EntityStateComponent.as_ref().and_then(|e| e.State.clone()) {
            default_state = init_st;
        }
        let (ent_e, tpl_e) = comps.find_extra_entry_pair(ExtraKind::TargetGearComponent);
        if let Some(ExtraEntry::TargetGearComponent(tg)) = ent_e {
            ent_tg = Some(tg.clone());
        }
        if let Some(ExtraEntry::TargetGearComponent(tg)) = tpl_e {
            tpl_tg = Some(tg.clone());
        }
    }
    let cur_state = state
        .player_components
        .quest
        .info
        .get_entity_state_in_map(map_id, cfg_id, multi_map)
        .map(str::to_string)
        .unwrap_or(default_state);
    if ent_tg.is_none() && tpl_tg.is_none() {
        return TargetGearResolution::State("关卡.Common.状态.激活".to_string());
    }
    if ent_tg
        .as_ref()
        .and_then(|t| t.Disabled)
        .or_else(|| tpl_tg.as_ref().and_then(|t| t.Disabled))
        == Some(true)
    {
        return TargetGearResolution::NoOp;
    }

    let cfg_id32 = i32::try_from(cfg_id).unwrap_or(0);
    let ent_hl = ent_tg.as_ref().and_then(|t| t.HitLogicType.as_ref());
    let tpl_hl = tpl_tg.as_ref().and_then(|t| t.HitLogicType.as_ref());
    let hl_type = ent_hl
        .and_then(|h| h.get("Type"))
        .and_then(|v| v.as_str())
        .or_else(|| tpl_hl.and_then(|h| h.get("Type")).and_then(|v| v.as_str()))
        .unwrap_or("");
    let target_state = ent_hl
        .and_then(|h| h.get("TargetState"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            tpl_hl
                .and_then(|h| h.get("TargetState"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
        });
    let cycle = ent_tg
        .as_ref()
        .and_then(|t| t.CycleStates.as_deref())
        .filter(|c| !c.is_empty())
        .or_else(|| tpl_tg.as_ref().and_then(|t| t.CycleStates.as_deref()))
        .unwrap_or(&[]);
    let is_cycle = ent_tg
        .as_ref()
        .and_then(|t| t.IsCycle)
        .or_else(|| tpl_tg.as_ref().and_then(|t| t.IsCycle))
        .unwrap_or(false);

    let hl_array = |field: &str| -> Option<&Vec<serde_json::Value>> {
        ent_hl
            .and_then(|h| h.get(field))
            .and_then(|v| v.as_array())
            .filter(|a| !a.is_empty())
            .or_else(|| {
                tpl_hl
                    .and_then(|h| h.get(field))
                    .and_then(|v| v.as_array())
                    .filter(|a| !a.is_empty())
            })
    };

    match hl_type {
        "ChangeTargetState" => {
            if let Some(cfgs) = hl_array("TargetBulletHitConfigs") {
                for entry in cfgs {
                    let bullet_ok = entry
                        .get("HitBullets")
                        .is_none_or(|hb| hit_bullet_matches(hb, &req.BulletTypes, req.BulletId));
                    let cond_ok = entry
                        .get("Conditions")
                        .or_else(|| entry.get("Condition"))
                        .is_none_or(|c| eval_target_gear_condition(state, cfg_id32, &cur_state, c));
                    if bullet_ok
                        && cond_ok
                        && let Some(st) = entry
                            .get("State")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                    {
                        return TargetGearResolution::State(st.to_string());
                    }
                }
            }
            if let Some(other_cfgs) = hl_array("OtherBulletsHitConfig") {
                for entry in other_cfgs {
                    let cond_ok = entry
                        .get("Conditions")
                        .or_else(|| entry.get("Condition"))
                        .is_none_or(|c| eval_target_gear_condition(state, cfg_id32, &cur_state, c));
                    if cond_ok
                        && let Some(st) = entry
                            .get("State")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                    {
                        return TargetGearResolution::State(st.to_string());
                    }
                }
            }
            if hl_array("TargetBulletHitConfigs").is_some()
                || hl_array("OtherBulletsHitConfig").is_some()
            {
                return TargetGearResolution::NoOp;
            }
            TargetGearResolution::State(advance_target_gear_cycle(
                &cur_state,
                cycle,
                is_cycle,
                target_state,
            ))
        }
        "ChangeNextAndLockTargetState" => {
            if target_state.is_some_and(|ts| ts == cur_state) {
                TargetGearResolution::NoOp
            } else {
                TargetGearResolution::State(advance_target_gear_cycle(
                    &cur_state,
                    cycle,
                    is_cycle,
                    target_state,
                ))
            }
        }
        "ChangeByPartHit" => {
            let mut actions = Vec::new();
            if let Some(cfgs) = hl_array("PartHitConfig") {
                let hit_parts: Vec<&str> = req
                    .HitParts
                    .iter()
                    .filter_map(|b| std::str::from_utf8(b).ok())
                    .filter(|s| !s.is_empty())
                    .collect();
                for entry in cfgs {
                    let part_name = entry
                        .get("PartName")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let part_ok = hit_parts.is_empty()
                        || (!part_name.is_empty() && hit_parts.contains(&part_name));
                    let bullet_ok = entry
                        .get("HitBullets")
                        .is_none_or(|hb| hit_bullet_matches(hb, &req.BulletTypes, req.BulletId));
                    if part_ok
                        && bullet_ok
                        && let Some(arr) = entry.get("Actions").and_then(|v| v.as_array())
                    {
                        actions.extend(arr.iter().cloned());
                    }
                }
            }
            if actions.is_empty() {
                TargetGearResolution::NoOp
            } else {
                TargetGearResolution::Actions(actions)
            }
        }
        "ActionByHitType" => {
            let mut actions = Vec::new();
            if let Some(cfgs) = hl_array("Configs") {
                for entry in cfgs {
                    let bullet_ok = entry
                        .get("HitBullets")
                        .is_none_or(|hb| hit_bullet_matches(hb, &req.BulletTypes, req.BulletId));
                    let cond_ok = entry
                        .get("Condition")
                        .or_else(|| entry.get("Conditions"))
                        .is_none_or(|c| eval_target_gear_condition(state, cfg_id32, &cur_state, c));
                    if bullet_ok
                        && cond_ok
                        && let Some(arr) = entry.get("Actions").and_then(|v| v.as_array())
                    {
                        actions.extend(arr.iter().cloned());
                    }
                }
            }
            if actions.is_empty() {
                TargetGearResolution::NoOp
            } else {
                TargetGearResolution::Actions(actions)
            }
        }
        _ => TargetGearResolution::State(advance_target_gear_cycle(
            &cur_state,
            cycle,
            is_cycle,
            target_state,
        )),
    }
}

fn resolve_target_gear_entry(
    state: &State,
    map_id: i32,
    cfg_id: i64,
) -> (
    Option<sonoro_gamesv_data::tables::entity_components::extra::TargetGearComponent>,
    Option<sonoro_gamesv_data::tables::entity_components::extra::TargetGearComponent>,
    Option<sonoro_gamesv_data::tables::entity_components::destructible_item::DestructibleItem>,
    Option<String>,
) {
    let Some(le) = state.assets.find_level_entity(map_id, cfg_id) else {
        return (None, None, None, None);
    };
    let mut comps = le.ComponentsData.clone();
    if let Some(tpl) = state.assets.find_template_config(&le.BlueprintType) {
        tpl.ComponentsData.merge_into(&mut comps);
    }
    let esc_type = comps.EntityStateComponent.as_ref().and_then(|e| e.Type.clone());
    let (ent_e, tpl_e) = comps.find_extra_entry_pair(ExtraKind::TargetGearComponent);
    let ent_tg = ent_e.and_then(|e| match e {
        ExtraEntry::TargetGearComponent(t) => Some((**t).clone()),
        _ => None,
    });
    let tpl_tg = tpl_e.and_then(|e| match e {
        ExtraEntry::TargetGearComponent(t) => Some((**t).clone()),
        _ => None,
    });
    (ent_tg, tpl_tg, comps.DestructibleItem, esc_type)
}

pub fn handle_target_gear_hit_request(
    state: &mut State,
    events: &mut EventQueue,
    req: TargetGearHitRequest,
) -> Result<TargetGearHitResponse, String> {
    apply_target_gear_hit_inner(state, events, req, false)?;
    Ok(TargetGearHitResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

fn apply_target_gear_hit_inner(
    state: &mut State,
    events: &mut EventQueue,
    req: TargetGearHitRequest,
    skip_destructible_fallback: bool,
) -> Result<(), String> {
    let mut cfg_id = req.EntityId;
    let mut net_id_opt = None;
    if let Some(scene) = state.scene.as_ref() {
        if let Some(cid) = scene.find_config_id_by_net_id(req.EntityId) {
            cfg_id = i64::from(cid);
            net_id_opt = Some(req.EntityId);
        } else if let Ok(cid32) = i32::try_from(req.EntityId)
            && let Some(nid) = scene.find_entity_net_id_by_config_id(cid32)
        {
            net_id_opt = Some(nid);
        }
    }
    let map_id = state.scene.as_ref().map_or(0, |s| s.instance_id);
    if !skip_destructible_fallback && cfg_id > 0 {
        let (ent_tg, tpl_tg, di_opt, _) = resolve_target_gear_entry(state, map_id, cfg_id);
        let has_enabled_tg = (ent_tg.is_some() || tpl_tg.is_some())
            && ent_tg
                .as_ref()
                .and_then(|t| t.Disabled)
                .or_else(|| tpl_tg.as_ref().and_then(|t| t.Disabled))
                != Some(true);
        if !has_enabled_tg
            && di_opt.as_ref().is_some_and(|di| !di.Disabled.unwrap_or(false))
        {
            let _ = apply_throw_damage_inner(
                state,
                events,
                req.EntityId,
                i64::from(req.BulletId),
                None,
                true,
            )?;
            return Ok(());
        }
    }
    let _ = state
        .player_components
        .progress
        .info
        .add_key_int(&format!("gear_hit:{cfg_id}"), 1);
    state.dirty_saves.mark_progress_dirty();
    let multi_map = cfg_id > 0 && quest_actions::is_multi_map_entity(&state.assets, cfg_id);
    let resolution = if cfg_id > 0 {
        resolve_target_gear_hit(state, map_id, cfg_id, multi_map, &req)
    } else {
        TargetGearResolution::State("关卡.Common.状态.激活".to_string())
    };
    match resolution {
        TargetGearResolution::NoOp => {}
        TargetGearResolution::State(next_state) => {
            if let (Some(scene), Some(net_id)) = (state.scene.as_mut(), net_id_opt) {
                if let Some(upd) = scene.update_entity_state_tag(
                    &state.assets.tables.gameplay_tag_remap,
                    net_id,
                    &next_state,
                ) {
                    quest_actions::emit_entity_state_tag_update_checked(
                        scene,
                        Some(&state.assets),
                        &mut state.conn,
                        net_id,
                        upd,
                    );
                }
                scene.mark_fsm_dirty(net_id, wake_reason::TAG | wake_reason::STATE);
            }
            if cfg_id > 0 {
                state.player_components.quest.info.set_entity_state_in_map(
                    map_id,
                    cfg_id,
                    &next_state,
                    multi_map,
                );
                state.dirty_saves.mark_quest_dirty();
                if let Ok(cid32) = i32::try_from(cfg_id) {
                    let mut qctx = state.quest_context(events);
                    let mut cbs = quest_engine::action_callbacks();
                    cbs.self_entity_config_id = cid32;
                    let _ =
                        quest_actions::apply_entity_state_change(&mut qctx, &cbs, cid32, &next_state);
                    let _ = quest_engine::on_condition_state_changed(&mut qctx);
                }
            }
        }
        TargetGearResolution::Actions(actions) => {
            if let Ok(cid32) = i32::try_from(cfg_id)
                && cid32 > 0
                && !actions.is_empty()
            {
                if let (Some(scene), Some(net_id)) = (state.scene.as_mut(), net_id_opt) {
                    scene.mark_fsm_dirty(net_id, wake_reason::TAG | wake_reason::STATE);
                }
                let mut qctx = state.quest_context(events);
                let mut cbs = quest_engine::action_callbacks();
                cbs.self_entity_config_id = cid32;
                let _ = quest_actions::execute_state_actions_with_wait(
                    &mut qctx,
                    &mut cbs,
                    0,
                    0,
                    cid32,
                    &actions,
                );
                let _ = quest_engine::on_condition_state_changed(&mut qctx);
            }
        }
    }
    Ok(())
}

fn current_role_weapon_kind(
    scene: &sonoro_gamesv_logic::scene::Scene,
    assets: &sonoro_gamesv_data::Assets,
) -> destructible::WeaponKind {
    let Ok(formation_idx) = usize::try_from(scene.formation_info.cur_formation) else {
        return destructible::WeaponKind::Unknown;
    };
    let Some(formation) = scene.formation_info.formations.get(formation_idx) else {
        return destructible::WeaponKind::Unknown;
    };
    let Some(role) = assets.tables.role_info.get_data_by_id(&formation.cur_role) else {
        return destructible::WeaponKind::Unknown;
    };
    destructible::weapon_kind_from_role_weapon_type(role.WeaponType)
}

pub fn handle_throw_damage_request(
    state: &mut State,
    events: &mut EventQueue,
    req: ThrowDamageRequest,
) -> Result<ThrowDamageResponse, String> {
    apply_throw_damage_inner(state, events, req.EntityId, req.CalculateId, None, false)
}

fn apply_throw_damage_inner(
    state: &mut State,
    events: &mut EventQueue,
    eid: i64,
    calculate_id: i64,
    damage_override: Option<i32>,
    skip_target_gear_fallback: bool,
) -> Result<ThrowDamageResponse, String> {
    let mut net_id = eid;
    let mut cfg_id = eid;
    let mut max_dur = 1i32;
    let mut hit_damage = damage_override.unwrap_or(1);
    let mut found_in_scene = false;
    let mut has_enabled_destructible = false;

    if let Some(scene) = state.scene.as_ref() {
        if let Some(cid) = scene.find_config_id_by_net_id(eid) {
            found_in_scene = true;
            net_id = eid;
            cfg_id = i64::from(cid);
        } else if let Ok(cid32) = i32::try_from(eid)
            && let Some(nid) = scene.find_entity_net_id_by_config_id(cid32)
        {
            found_in_scene = true;
            net_id = nid;
            cfg_id = eid;
        }
        if cfg_id > 0
            && let Some(res) = level_play::resolve_entity_config(&state.assets, scene.instance_id, cfg_id)
            && let Some(di) = res.components.DestructibleItem
            && !di.Disabled.unwrap_or(false)
        {
            has_enabled_destructible = true;
            max_dur = destructible::initial_durability(di.Durability, 0);
            if let Some(ov) = damage_override {
                hit_damage = ov;
            } else {
                let damage_type = (calculate_id > 0)
                    .then(|| {
                        state
                            .assets
                            .tables
                            .damage
                            .get_data_by_id(&calculate_id)
                            .map(|d| d.Type)
                    })
                    .flatten();
                hit_damage = destructible::hit_damage_with_skill(
                    di.WeaponDamage.as_ref(),
                    di.SkillDamage.as_ref(),
                    current_role_weapon_kind(scene, &state.assets),
                    damage_type,
                    calculate_id,
                );
            }
        }
    }

    if !skip_target_gear_fallback && !has_enabled_destructible && cfg_id > 0 {
        let map_id = state.scene.as_ref().map_or(0, |s| s.instance_id);
        let (ent_tg, tpl_tg, _, _) = resolve_target_gear_entry(state, map_id, cfg_id);
        let has_enabled_tg = (ent_tg.is_some() || tpl_tg.is_some())
            && ent_tg
                .as_ref()
                .and_then(|t| t.Disabled)
                .or_else(|| tpl_tg.as_ref().and_then(|t| t.Disabled))
                != Some(true);
        if has_enabled_tg {
            apply_target_gear_hit_inner(
                state,
                events,
                TargetGearHitRequest {
                    EntityId: net_id,
                    BulletId: i32::try_from(calculate_id).unwrap_or(0),
                    BulletTypes: vec![2],
                    ..Default::default()
                },
                true,
            )?;
            return Ok(ThrowDamageResponse {
                ErrorCode: Some(ErrorCode::Success),
            });
        }
    }

    let scene_instance_id = state.scene.as_ref().map_or(0, |s| s.instance_id);
    let map_id = state
        .scene
        .as_ref()
        .map_or(0, |s| state.assets.resolve_map_config_id(s.instance_id));
    let multi_map = cfg_id > 0 && quest_actions::is_multi_map_entity(&state.assets, cfg_id);
    let was_empty = (map_id > 0
        && state
            .player_components
            .progress
            .info
            .has_claim(&format!("durability_empty:m{map_id}:{cfg_id}")))
        || (!multi_map
            && state
                .player_components
                .progress
                .info
                .has_claim(&format!("durability_empty:{cfg_id}")));
    let cur_dur = if was_empty {
        0
    } else {
        let saved = sonoro_gamesv_logic::helpers::entity_motion::get_scoped_progress_int(
            &state.player_components.progress.info,
            Some(&state.assets),
            map_id,
            "durability",
            cfg_id,
            "",
        )
        .unwrap_or(0);
        if saved > 0 && saved <= i64::from(i32::MAX) {
            saved as i32
        } else {
            max_dur
        }
    };
    let next_dur = destructible::after_hit(cur_dur, hit_damage);
    sonoro_gamesv_logic::helpers::entity_motion::set_scoped_progress_int(
        &mut state.player_components.progress.info,
        Some(&state.assets),
        map_id,
        "durability",
        cfg_id,
        "",
        i64::from(next_dur),
    );
    if next_dur <= 0 {
        if map_id > 0 {
            let _ = state
                .player_components
                .progress
                .info
                .mark_claim(&format!("durability_empty:m{map_id}:{cfg_id}"));
        }
        if map_id <= 0 || !multi_map {
            let _ = state
                .player_components
                .progress
                .info
                .mark_claim(&format!("durability_empty:{cfg_id}"));
        }
    }
    if let Some(scene) = state.scene.as_mut()
        && let Some(storage) = scene.entity_mut(net_id)
    {
        storage.world_item.durability = next_dur;
    }
    let _ = state
        .player_components
        .progress
        .info
        .add_key_int("combat:throw_dmg", 1);

    let _ = state.conn.push_msg(
        ThrowDamageNotify::MSG_ID,
        &ThrowDamageNotify {
            EntityId: net_id,
            Durability: next_dur,
        },
    );

    let match_dur_state = |arr: &[serde_json::Value], dur: i32| -> Option<String> {
        arr.iter()
            .filter_map(|entry| {
                let d = entry.get("Durability").and_then(|v| v.as_i64())?;
                let st = entry.get("State").and_then(|v| v.as_str())?;
                (d >= i64::from(dur)).then_some((d, st))
            })
            .min_by_key(|(d, _)| *d)
            .map(|(_, st)| st.to_string())
    };
    let (non_destructable, prev_matched_state, matched_state, destruction_actions) = if cfg_id > 0
        && scene_instance_id > 0
        && let Some(res) =
            level_play::resolve_entity_config(&state.assets, scene_instance_id, cfg_id)
        && let Some(di) = res.components.DestructibleItem
    {
        let non_destructable = di
            .DurabilityStateConfig
            .get("NonDestructable")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let dur_states = di
            .DurabilityStateConfig
            .get("DurabilityStates")
            .and_then(|v| v.as_array());
        let prev_matched = dur_states.and_then(|arr| match_dur_state(arr, cur_dur));
        let mut matched = dur_states.and_then(|arr| match_dur_state(arr, next_dur));
        if matched.is_none() && next_dur <= 0 && non_destructable {
            matched = match res
                .components
                .EntityStateComponent
                .as_ref()
                .and_then(|e| e.Type.as_deref())
            {
                Some("物体阶段") => Some("物体.物体阶段.完全破坏".to_string()),
                Some("激活态") => Some("关卡.Common.状态.激活".to_string()),
                _ => None,
            };
        }
        let acts = di
            .DestructionActions
            .as_array()
            .cloned()
            .unwrap_or_default();
        (non_destructable, prev_matched, matched, acts)
    } else {
        (false, None, None, Vec::new())
    };

    if found_in_scene
        && let Ok(cid32) = i32::try_from(cfg_id)
        && cid32 > 0
        && let Some(ref target_state) = matched_state
        && ((next_dur < cur_dur && prev_matched_state.as_deref() != Some(target_state.as_str()))
            || (next_dur <= 0 && !was_empty))
    {
        let mut cbs = quest_engine::action_callbacks();
        cbs.self_entity_config_id = cid32;
        let mut qctx = state.quest_context(events);
        let _ = quest_actions::apply_entity_state_change(&mut qctx, &cbs, cid32, target_state);
    }

    if next_dur <= 0 {
        let _ = super::map::detach_entity_from_scene_ranges(state, net_id);
        state
            .player_components
            .progress
            .info
            .mark_claim(&format!("explore:durability_empty:{cfg_id}"));
        state
            .player_components
            .progress
            .info
            .set_key_int("explore:durability_empty", 1);
        if found_in_scene
            && let Ok(cid32) = i32::try_from(cfg_id)
            && cid32 > 0
        {
            if !was_empty && !destruction_actions.is_empty() {
                let mut cbs = quest_engine::action_callbacks();
                cbs.self_entity_config_id = cid32;
                let mut qctx = state.quest_context(events);
                let _ = quest_actions::execute_action_list(
                    &mut qctx,
                    &mut cbs,
                    0,
                    0,
                    &destruction_actions,
                );
            }
            if !non_destructable
                && state
                    .scene
                    .as_ref()
                    .is_some_and(|s| s.net_id_map.contains_key(&net_id))
            {
                let mut fallback_destroyed = false;
                if matched_state.is_none()
                    && let Some(scene) = state.scene.as_mut()
                    && let Some(upd) = scene.update_entity_state_tag(
                        &state.assets.tables.gameplay_tag_remap,
                        net_id,
                        "关卡.Common.状态.销毁",
                    )
                {
                    quest_actions::emit_entity_state_tag_update_checked(
                        scene,
                        Some(&state.assets),
                        &mut state.conn,
                        net_id,
                        upd,
                    );
                    fallback_destroyed = true;
                }
                let now_ms = sonoro_gamesv_logic::scene::now_millis();
                let refresh_cd_due =
                    sonoro_gamesv_logic::helpers::world_controllers::resolve_entity_refresh_due_ms(
                        &state.assets,
                        scene_instance_id,
                        cfg_id,
                        now_ms,
                        30_000,
                    )
                    .and_then(|(enabled, due_ms)| enabled.then_some(due_ms));
                if let Some(due_ms) = refresh_cd_due {
                    if let Some(scene) = state.scene.as_mut() {
                        scene.instance.set_respawn_cooldown(cid32, now_ms, due_ms);
                        state.dirty_saves.mark_scene_instance_dirty();
                    }
                } else {
                    state.player_components.quest.info.set_entity_hidden_in_map(
                        scene_instance_id,
                        cid32,
                        multi_map,
                    );
                }
                let mut remove_infos = vec![EntityRemoveInfo {
                    EntityId: net_id,
                    ..Default::default()
                }];
                if let Some(scene) = state.scene.as_mut() {
                    let _ = scene.remove(&state.fs, net_id);
                    remove_infos = scene.filter_client_entity_removes(remove_infos);
                }
                if !remove_infos.is_empty() {
                    let _ = state.conn.push_msg(
                        EntityRemoveNotify::MSG_ID,
                        &EntityRemoveNotify {
                            IsRemove: true,
                            RemoveInfos: remove_infos,
                        },
                    );
                }
                if fallback_destroyed {
                    let mut qctx = state.quest_context(events);
                    let _ = quest_engine::events::on_entity_state_changed(
                        &mut qctx,
                        cid32,
                        "关卡.Common.状态.销毁",
                    );
                }
            }
        }
    }

    if next_dur <= 0 && !non_destructable && found_in_scene
        && let Ok(cid32) = i32::try_from(cfg_id)
        && cid32 > 0
    {
        let mut qctx = state.quest_context(events);
        if let Err(err) = quest_engine::events::on_entity_killed(&mut qctx, net_id, Some(cid32)) {
            tracing::warn!(target: "combat_sync", "on_entity_killed after throw damage failed: {err}");
        }
    }

    state.dirty_saves.mark_quest_dirty();
    state.dirty_saves.mark_progress_dirty();
    let mut qctx = state.quest_context(events);
    if let Err(err) = sonoro_gamesv_logic::helpers::world_controllers::tick_world_controllers(&mut qctx) {
        tracing::warn!(target: "combat_sync", "tick_world_controllers after throw damage failed: {err}");
    }
    if let Err(err) = quest_engine::events::on_condition_state_changed(&mut qctx) {
        tracing::warn!(target: "combat_sync", "on_throw_damage failed: {err}");
    }
    Ok(ThrowDamageResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub(crate) fn maybe_apply_combat_damage_to_puzzle_target(
    state: &mut State,
    events: &mut EventQueue,
    target_id: i64,
    damage_id: i64,
) {
    if target_id <= 0 {
        return;
    }
    let Some((inst_id, cfg_id)) = state.scene.as_ref().and_then(|sc| {
        let ent = sc.entity(target_id)?;
        (ent.attribute.is_none() && ent.config.config_id > 0)
            .then_some((sc.instance_id, ent.config.config_id))
    }) else {
        return;
    };
    let (ent_tg, tpl_tg, di_opt, _) = resolve_target_gear_entry(state, inst_id, i64::from(cfg_id));
    if di_opt
        .as_ref()
        .is_some_and(|di| !di.Disabled.unwrap_or(false))
    {
        let _ = apply_throw_damage_inner(state, events, target_id, damage_id, None, true);
        return;
    }
    let has_enabled_tg = (ent_tg.is_some() || tpl_tg.is_some())
        && ent_tg
            .as_ref()
            .and_then(|t| t.Disabled)
            .or_else(|| tpl_tg.as_ref().and_then(|t| t.Disabled))
            != Some(true);
    if has_enabled_tg {
        let _ = apply_target_gear_hit_inner(
            state,
            events,
            TargetGearHitRequest {
                EntityId: target_id,
                BulletId: i32::try_from(damage_id).unwrap_or(0),
                BulletTypes: vec![2],
                ..Default::default()
            },
            true,
        );
    }
}

pub(crate) fn maybe_apply_hit_info_to_puzzle_target(
    state: &mut State,
    events: &mut EventQueue,
    fallback_target_id: i64,
    hit_info: Option<&HitInformation>,
) {
    let target_id = hit_info
        .and_then(|h| (h.TargetId != 0).then_some(h.TargetId))
        .unwrap_or(fallback_target_id);
    if target_id <= 0 {
        return;
    }
    let Some((inst_id, cfg_id, cur_dur)) = state.scene.as_ref().and_then(|sc| {
        let ent = sc.entity(target_id)?;
        (ent.attribute.is_none() && ent.config.config_id > 0).then_some((
            sc.instance_id,
            ent.config.config_id,
            ent.world_item.durability,
        ))
    }) else {
        return;
    };
    let bullet_id = hit_info
        .and_then(|h| i32::try_from(h.BulletId).ok())
        .unwrap_or(0);
    let calc_id = hit_info
        .map(|h| h.SkillId.max(h.BulletId))
        .unwrap_or(0);
    let (ent_tg, tpl_tg, di_opt, _) = resolve_target_gear_entry(state, inst_id, i64::from(cfg_id));
    let has_enabled_tg = (ent_tg.is_some() || tpl_tg.is_some())
        && ent_tg
            .as_ref()
            .and_then(|t| t.Disabled)
            .or_else(|| tpl_tg.as_ref().and_then(|t| t.Disabled))
            != Some(true);
    if has_enabled_tg && bullet_id > 0 {
        let hl_type = ent_tg
            .as_ref()
            .and_then(|t| t.HitLogicType.as_ref())
            .and_then(|h| h.get("Type"))
            .and_then(|v| v.as_str())
            .or_else(|| {
                tpl_tg
                    .as_ref()
                    .and_then(|t| t.HitLogicType.as_ref())
                    .and_then(|h| h.get("Type"))
                    .and_then(|v| v.as_str())
            })
            .unwrap_or("");
        let is_cycle = ent_tg
            .as_ref()
            .and_then(|t| t.IsCycle)
            .or_else(|| tpl_tg.as_ref().and_then(|t| t.IsCycle))
            .unwrap_or(false);
        if !is_cycle
            && matches!(
                hl_type,
                "ChangeTargetState"
                    | "ChangeNextAndLockTargetState"
                    | "ChangeByPartHit"
                    | "ActionByHitType"
            )
        {
            let hit_parts = hit_info
                .map(|h| {
                    if h.HitPart.is_empty() {
                        Vec::new()
                    } else {
                        vec![h.HitPart.clone()]
                    }
                })
                .unwrap_or_default();
            let _ = apply_target_gear_hit_inner(
                state,
                events,
                TargetGearHitRequest {
                    EntityId: target_id,
                    BulletId: bullet_id,
                    BulletTypes: vec![2],
                    HitParts: hit_parts,
                },
                true,
            );
            return;
        }
    }
    if let Some(di) = di_opt
        && !di.Disabled.unwrap_or(false)
    {
        let single_hit = destructible::initial_durability(di.Durability, i64::from(cur_dur)) <= 1;
        let explicit_fixed_bullet = bullet_id > 0
            && di.HitBullet.get("Type").and_then(|v| v.as_str()) == Some("FixedBulletId")
            && hit_bullet_matches(&di.HitBullet, &[], bullet_id);
        if (bullet_id > 0 && explicit_fixed_bullet) || (bullet_id > 0 && single_hit) {
            let _ = apply_throw_damage_inner(state, events, target_id, calc_id, None, true);
        }
    }
}

pub fn handle_explore_skill_action_request(
    state: &mut State,
    req: ExploreSkillActionRequest,
) -> Result<ExploreSkillActionResponse, String> {
    super::world_puzzle::execute_explore_skill_interact(
        state,
        req.EntityId,
        sonoro_proto::enums::GameCtxType::ExploreSkillAction,
        "explore:skill_act",
    )?;
    Ok(ExploreSkillActionResponse {
        EntityId: req.EntityId,
        Code: Some(ErrorCode::Success),
    })
}

pub fn handle_entity_buff_producer_request(
    state: &mut State,
    req: EntityBuffProducerRequest,
) -> Result<EntityBuffProducerResponse, String> {
    let _ = state
        .player_components
        .progress
        .info
        .add_key_int(&format!("buff_prod:req:{}", req.BuffConsumerId), 1);
    state.dirty_saves.mark_progress_dirty();
    let (cfg_id, map_id, has_live_consumer) = if let Some(scene) = state.scene.as_ref() {
        let cfg = scene
            .find_config_id_by_net_id(req.BuffConsumerId)
            .or_else(|| i32::try_from(req.BuffConsumerId).ok())
            .unwrap_or(0);
        let live = scene
            .entity(req.BuffConsumerId)
            .or_else(|| {
                (cfg > 0)
                    .then(|| scene.find_entity_net_id_by_config_id(cfg))
                    .flatten()
                    .and_then(|nid| scene.entity(nid))
            })
            .is_some_and(|e| e.world_item.buff_consumer_present);
        (cfg, state.assets.resolve_map_config_id(scene.instance_id), live)
    } else {
        (i32::try_from(req.BuffConsumerId).unwrap_or(0), 8, false)
    };
    if cfg_id > 0 {
        let has_comp = has_live_consumer
            || level_play::resolve_entity_config(&state.assets, map_id, i64::from(cfg_id))
                .is_some_and(|r| r.components.has_extra(ExtraKind::BuffConsumerComponent));
        if has_comp {
            let mut events = EventQueue::new();
            {
                let mut qctx = state.quest_context(&mut events);
                let mut cbs = quest_engine::action_callbacks();
                cbs.self_entity_config_id = cfg_id;
                let _ = quest_actions::apply_entity_state_change(
                    &mut qctx,
                    &cbs,
                    cfg_id,
                    "关卡.Common.状态.完成",
                );
                let _ = quest_engine::on_condition_state_changed(&mut qctx);
            }
            super::super::connection::drain_event_queue_best_effort(&mut events, state);
        }
    }
    Ok(EntityBuffProducerResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_entity_buff_producer_operate_request(
    state: &mut State,
    events: &mut EventQueue,
    req: EntityBuffProducerOperateRequest,
) -> Result<EntityBuffProducerOperateResponse, String> {
    let op_val = i64::from(req.OpType.map_or(0, |ot| ot.to_i32()));
    state
        .player_components
        .progress
        .info
        .set_key_int(&format!("buff_prod:op:{}", req.OpEntityId), op_val);
    state.dirty_saves.mark_progress_dirty();

    if let Some(scene) = state.scene.as_ref() {
        let resolved_cfg = scene
            .find_config_id_by_net_id(req.OpEntityId)
            .map_or(req.OpEntityId, i64::from);
        if let Some(resolved) =
            level_play::resolve_entity_config(&state.assets, scene.instance_id, resolved_cfg)
        {
            let (ent_bp, tpl_bp) = resolved
                .components
                .find_extra_entry_pair(ExtraKind::BuffProducerComponent);
            let ent_bp = ent_bp.and_then(|e| match e {
                ExtraEntry::BuffProducerComponent(b) => Some(b),
                _ => None,
            });
            let tpl_bp = tpl_bp.and_then(|e| match e {
                ExtraEntry::BuffProducerComponent(b) => Some(b),
                _ => None,
            });
            let bp_disabled = ent_bp
                .and_then(|b| b.Disabled)
                .or_else(|| tpl_bp.and_then(|b| b.Disabled))
                .unwrap_or(false);
            let mut buff_id = if !bp_disabled {
                ent_bp
                    .and_then(|b| b.BuffId)
                    .filter(|&id| id > 0)
                    .or_else(|| tpl_bp.and_then(|b| b.BuffId).filter(|&id| id > 0))
                    .unwrap_or(0)
            } else {
                0
            };
            if buff_id <= 0 {
                let (ent_bc, tpl_bc) = resolved
                    .components
                    .find_extra_entry_pair(ExtraKind::BuffConsumerComponent);
                let ent_bc = ent_bc.and_then(|e| match e {
                    ExtraEntry::BuffConsumerComponent(c) => Some(c),
                    _ => None,
                });
                let tpl_bc = tpl_bc.and_then(|e| match e {
                    ExtraEntry::BuffConsumerComponent(c) => Some(c),
                    _ => None,
                });
                buff_id = ent_bc
                    .and_then(|c| c.BuffId)
                    .filter(|&id| id > 0)
                    .or_else(|| tpl_bc.and_then(|c| c.BuffId).filter(|&id| id > 0))
                    .unwrap_or(0);
                if buff_id <= 0
                    && let Some(pid) = ent_bc
                        .and_then(|c| c.ProducerEntityId)
                        .or_else(|| tpl_bc.and_then(|c| c.ProducerEntityId))
                        .filter(|&id| id > 0)
                    && let Some(prod_res) =
                        level_play::resolve_entity_config(&state.assets, scene.instance_id, pid)
                {
                    let (p_ent, p_tpl) = prod_res
                        .components
                        .find_extra_entry_pair(ExtraKind::BuffProducerComponent);
                    buff_id = p_ent
                        .and_then(|e| match e {
                            ExtraEntry::BuffProducerComponent(b) => b.BuffId,
                            _ => None,
                        })
                        .filter(|&id| id > 0)
                        .or_else(|| {
                            p_tpl.and_then(|e| match e {
                                ExtraEntry::BuffProducerComponent(b) => b.BuffId,
                                _ => None,
                            })
                        })
                        .unwrap_or(0);
                }
            }
            if buff_id > 0 {
                let use_player_target = state
                    .assets
                    .tables
                    .buff
                    .get_data_by_id(&buff_id)
                    .is_some_and(|bd| {
                        matches!(
                            bd.FormationPolicy,
                            FormationPolicy::FormationBuff | FormationPolicy::SharedByFormation
                        )
                    });
                let mut target_ent = if use_player_target {
                    scene
                        .entities
                        .iter()
                        .find(|e| e.config.entity_type == EntityType::Player)
                        .and_then(|e| scene.entity_handle(e.net_id))
                } else {
                    None
                };
                if target_ent.is_none() {
                    target_ent = scene.entity_handle(scene.current_role_entity_id());
                }
                if let Some(ent) = target_ent {
                    let op_type = req.OpType.unwrap_or(BuffOperateType::AddBuff);
                    if op_type == BuffOperateType::AddBuff {
                        events.enqueue(Event::BuffAddition {
                            target: ent,
                            instigator: ent,
                            buffs: vec![BuffAdditionEntry {
                                id: buff_id,
                                stack_count: 1,
                                is_active: true,
                                ..Default::default()
                            }],
                        });
                    } else {
                        events.enqueue(Event::BuffRemovalById {
                            entity: ent,
                            buff_id,
                        });
                    }
                }
            }
        }
    }

    Ok(EntityBuffProducerOperateResponse {
        ErrorCode: Some(ErrorCode::Success),
        OpEntityId: req.OpEntityId,
        OpType: req.OpType,
    })
}

pub fn handle_quick_hack_skill_request(
    state: &mut State,
    events: &mut EventQueue,
    req: QuickHackSkillRequest,
) -> Result<QuickHackSkillResponse, String> {
    let mut cfg_id = req.EntityId;
    let mut net_id_opt = None;
    let map_id = state
        .scene
        .as_ref()
        .map(|s| state.assets.resolve_map_config_id(s.instance_id))
        .unwrap_or(8);
    if let Some(scene) = state.scene.as_ref() {
        if let Some(cid) = scene.find_config_id_by_net_id(req.EntityId) {
            cfg_id = i64::from(cid);
            net_id_opt = Some(req.EntityId);
        } else if let Ok(cid32) = i32::try_from(req.EntityId)
            && let Some(nid) = scene.find_entity_net_id_by_config_id(cid32)
        {
            net_id_opt = Some(nid);
        }
    }
    state
        .player_components
        .progress
        .info
        .set_key_int(&format!("quickhack:{cfg_id}"), i64::from(req.SkillId));
    state.dirty_saves.mark_progress_dirty();

    let mut matched_actions = None;
    let mut cur_state = state
        .player_components
        .quest
        .info
        .get_entity_state_in_map(
            map_id,
            cfg_id,
            sonoro_gamesv_logic::helpers::quest_actions::is_multi_map_entity(
                &state.assets,
                cfg_id,
            ),
        )
        .map(|s| s.to_string());
    if let Some(resolved) = level_play::resolve_entity_config(&state.assets, map_id, cfg_id) {
        if cur_state.is_none() {
            cur_state = resolved
                .components
                .EntityStateComponent
                .as_ref()
                .and_then(|e| e.State.clone());
        }
        let state_str = cur_state.as_deref().unwrap_or("关卡.Common.状态.常态");
        let (ent_qh, tpl_qh) = resolved
            .components
            .find_extra_entry_pair(ExtraKind::QuickHackComponent);
        let ent_qh = ent_qh.and_then(|e| match e {
            ExtraEntry::QuickHackComponent(q) => Some(q),
            _ => None,
        });
        let tpl_qh = tpl_qh.and_then(|e| match e {
            ExtraEntry::QuickHackComponent(q) => Some(q),
            _ => None,
        });
        let disabled = ent_qh
            .and_then(|q| q.Disabled)
            .or_else(|| tpl_qh.and_then(|q| q.Disabled));
        if disabled != Some(true) {
            for qh in ent_qh.into_iter().chain(tpl_qh.into_iter()) {
                if qh.Disabled == Some(true) {
                    continue;
                }
                if let Some(skill) = qh.Skills.iter().find(|s| s.Id == req.SkillId)
                    && let Some(content) = skill
                        .Content
                        .iter()
                        .find(|c| c.EntityState == state_str)
                        .or_else(|| {
                            skill
                                .Content
                                .iter()
                                .find(|c| c.EntityState == "关卡.Common.状态.常态")
                        })
                        .or_else(|| skill.Content.first())
                {
                    matched_actions = Some(content.Actions.clone());
                    break;
                }
            }
        }
    }

    if let Some(acts) = matched_actions {
        if !acts.is_empty() {
            let mut qctx = state.quest_context(events);
            let mut cbs = quest_engine::action_callbacks();
            let cfg_id32 = i32::try_from(cfg_id).unwrap_or(0);
            cbs.self_entity_config_id = cfg_id32;
            let _ = quest_actions::execute_state_actions_with_wait(
                &mut qctx,
                &mut cbs,
                0,
                0,
                cfg_id32,
                &acts,
            );
            let _ = quest_engine::on_condition_state_changed(&mut qctx);
        }
    } else {
        if let (Some(scene), Some(net_id)) = (state.scene.as_mut(), net_id_opt) {
            if let Some(upd) = scene.update_entity_state_tag(
                &state.assets.tables.gameplay_tag_remap,
                net_id,
                "关卡.Common.状态.激活",
            ) {
                quest_actions::emit_entity_state_tag_update_checked(
                    scene,
                    Some(&state.assets),
                    &mut state.conn,
                    net_id,
                    upd,
                );
            }
            scene.mark_fsm_dirty(net_id, wake_reason::TAG | wake_reason::STATE);
        }
        if cfg_id > 0 {
            let map_id = state.scene.as_ref().map_or(0, |s| s.instance_id);
            state.player_components.quest.info.set_entity_state_in_map(
                map_id,
                cfg_id,
                "关卡.Common.状态.激活",
                sonoro_gamesv_logic::helpers::quest_actions::is_multi_map_entity(
                    &state.assets,
                    cfg_id,
                ),
            );
            state.dirty_saves.mark_quest_dirty();
            if let Ok(cid32) = i32::try_from(cfg_id) {
                let mut qctx = state.quest_context(events);
                let _ = quest_engine::on_entity_state_changed(
                    &mut qctx,
                    cid32,
                    "关卡.Common.状态.激活",
                );
            }
        }
    }
    Ok(QuickHackSkillResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_check_use_sound_box_skill_request(
    state: &mut State,
    _req: CheckUseSoundBoxSkillRequest,
) -> Result<CheckUseSoundBoxSkillResponse, String> {
    let has_target = !super::explore::find_nearby_explore_entities(state, None, true, 300_000.0, 1)
        .is_empty();
    Ok(CheckUseSoundBoxSkillResponse {
        Code: Some(if has_target {
            ErrorCode::Success
        } else {
            ErrorCode::ErrNoSoundBox
        }),
    })
}

pub fn handle_use_sound_box_skill_request(
    state: &mut State,
    _req: UseSoundBoxSkillRequest,
) -> Result<UseSoundBoxSkillResponse, String> {
    let detected = super::explore::find_nearby_explore_entities(state, None, true, 300_000.0, 1)
        .into_iter()
        .next();
    Ok(UseSoundBoxSkillResponse {
        Code: Some(if detected.is_some() {
            ErrorCode::Success
        } else {
            ErrorCode::ErrNoSoundBox
        }),
        DetectionEntityPosInfo: detected,
    })
}

pub fn handle_gm_entity_fsm_group_info_request(
    state: &mut State,
    req: GmEntityFsmGroupInfoRequest,
) -> Result<GmEntityFsmGroupInfoResponse, String> {
    let mut machines = Vec::new();
    if let Some(scene) = state.scene.as_ref()
        && let Some(fsm) = scene.entity(req.EntityId).and_then(|e| e.fsm.as_ref())
    {
        for (i, node) in fsm.runtime_nodes.iter().enumerate() {
            machines.push(GmEntityFsmMachineInfo {
                StateIndex: i as i32,
                GmEntityFsmStateInfos: vec![GmEntityFsmStateInfo {
                    StateIndex: node.leaf().unwrap_or(0),
                    GmEntityFsmTransitionInfos: Vec::new(),
                }],
            });
        }
    }
    Ok(GmEntityFsmGroupInfoResponse {
        EntityId: req.EntityId,
        GmEntityFsmMachineInfos: machines,
    })
}

pub fn handle_simple_combat_entity_die_request(
    state: &mut State,
    events: &mut EventQueue,
    req: SimpleCombatEntityDieRequest,
) -> Result<SimpleCombatEntityDieResponse, String> {
    let has_scene = state.scene.is_some();
    for (&eid, ctx) in &req.EntityDieCtxMap {
        let _ = state
            .player_components
            .progress
            .info
            .add_key_int("simple_combat:kills", 1);
        state
            .player_components
            .progress
            .info
            .set_key_int(&format!("simple_kill:{eid}"), 1);
        if ctx.TrapDefenseGoldenCoinAbosorbedCtx.is_some()
            || ctx.SurvivorsGoldenCoinAbosorbedCtx.is_some()
        {
            let _ = state
                .player_components
                .progress
                .info
                .add_key_int("simple_combat:coins", 1);
        }
        if has_scene {
            let cfg_opt = i32::try_from(eid).ok();
            let mut qctx = state.quest_context(events);
            let _ = quest_engine::events::on_entity_killed(&mut qctx, eid, cfg_opt);
            if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(&mut qctx) {
                let _ = level_play::on_entity_killed_with_conditions(&mut lp_ctx, eid, cfg_opt);
            }
        }
    }
    state.dirty_saves.mark_progress_dirty();
    Ok(SimpleCombatEntityDieResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_simple_combat_entity_sync_attribute_push(
    state: &mut State,
    _events: &mut EventQueue,
    req: SimpleCombatEntitySyncAttributePush,
) -> Result<(), String> {
    if let Some(scene) = state.scene.as_mut() {
        for (&eid, pb_info) in &req.EntityAttributeMap {
            if let Some(attr) = scene
                .entity_mut(eid)
                .and_then(|e| e.attribute.as_mut())
            {
                for (&k, &v) in &pb_info.AttributeMap {
                    if let Ok(idx) = usize::try_from(k)
                        && let Some(slot) = attr.attributes.get_mut(idx)
                    {
                        slot.current = v;
                    }
                }
            }
        }
    }
    Ok(())
}

pub fn handle_set_client_global_var_request(
    state: &mut State,
    req: SetClientGlobalVarRequest,
) -> Result<SetClientGlobalVarResponse, String> {
    if !req.VarName.is_empty() {
        let vname = String::from_utf8_lossy(&req.VarName);
        let key = format!("var:{vname}");
        if let Some(v) = req.VarDefinePb
            && let Some(val) = v.Value
        {
            match val {
                VarDefinePbValueOneof::Boolean(b) => state
                    .player_components
                    .progress
                    .info
                    .set_key_int(&key, i64::from(b)),
                VarDefinePbValueOneof::Int(n) => {
                    state.player_components.progress.info.set_key_int(&key, n)
                }
                VarDefinePbValueOneof::Float(f) => state
                    .player_components
                    .progress
                    .info
                    .set_key_int(&key, (f * 1000.0) as i64),
                VarDefinePbValueOneof::Entity(e) => state
                    .player_components
                    .progress
                    .info
                    .set_key_int(&key, i64::from(e)),
                VarDefinePbValueOneof::Quest(q) => state
                    .player_components
                    .progress
                    .info
                    .set_key_int(&key, i64::from(q)),
                VarDefinePbValueOneof::String(s) => state
                    .player_components
                    .progress
                    .info
                    .set_key_str(&key, &String::from_utf8_lossy(&s)),
                VarDefinePbValueOneof::QuestState(qs) => state
                    .player_components
                    .progress
                    .info
                    .set_key_int(&key, i64::from(qs.to_i32())),
                _ => state.player_components.progress.info.set_key_int(&key, 1),
            }
        }
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(SetClientGlobalVarResponse {
        ErrorId: Some(ErrorCode::Success),
    })
}

pub fn handle_client_basic_info_request(
    state: &mut State,
    req: ClientBasicInfoRequest,
) -> Result<ClientBasicInfoResponse, String> {
    if let Some(info) = req.ClientBasicInfo {
        if !info.Platform.is_empty() {
            state.player_components.progress.info.set_key_str(
                "client:platform",
                &String::from_utf8_lossy(&info.Platform),
            );
            let _ = state.fs.write_file(
                &format!("player/{}/client_platform", state.player_id),
                &info.Platform,
            );
            if let Some(scene) = state.scene.as_mut() {
                scene.client_is_mobile =
                    sonoro_gamesv_logic::scene::is_mobile_platform(&info.Platform);
            }
        }
        if !info.OS.is_empty() {
            state
                .player_components
                .progress
                .info
                .set_key_str("client:os", &String::from_utf8_lossy(&info.OS));
        }
        if !info.Model.is_empty() {
            state
                .player_components
                .progress
                .info
                .set_key_str("client:model", &String::from_utf8_lossy(&info.Model));
        }
        state
            .player_components
            .progress
            .info
            .set_key_int("client:lang", i64::from(info.Language));
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(ClientBasicInfoResponse {})
}

pub fn handle_simple_track_report_request(
    state: &mut State,
    _req: SimpleTrackReportRequest,
) -> Result<SimpleTrackReportResponse, String> {
    let _ = state
        .player_components
        .progress
        .info
        .add_key_int("track:report_cnt", 1);
    state.dirty_saves.mark_progress_dirty();

    let last_inst = state.player_components.scene.last_scene_info.instance_id;
    let mut msgs = Vec::new();
    for &lp_id in &state.player_components.quest.info.completed_level_plays {
        let lp_opt = state.assets.tables.level_play_data.get_data_by_id(&lp_id);
        let inst_id = lp_opt
            .as_ref()
            .map_or(last_inst, |lp| if lp.Data.InstanceId != 0 { lp.Data.InstanceId } else { last_inst });
        let chest_cnt = lp_opt
            .as_ref()
            .and_then(|lp| lp.Data.LevelPlayRewardConfig.as_ref())
            .map_or(0, |rc| {
                if rc.RewardEntityId > 0
                    && state
                        .player_components
                        .quest
                        .info
                        .has_opened_chest(rc.RewardEntityId)
                {
                    1
                } else {
                    0
                }
            });
        msgs.push(SimpleTrackReportMsg {
            InstId: inst_id,
            LevelPlayId: lp_id,
            GainTreasureCount: chest_cnt,
        });
    }
    if msgs.is_empty() && !state.player_components.quest.info.opened_chests.is_empty() {
        msgs.push(SimpleTrackReportMsg {
            InstId: last_inst,
            LevelPlayId: 0,
            GainTreasureCount: state.player_components.quest.info.opened_chests.len() as i32,
        });
    }
    Ok(SimpleTrackReportResponse {
        ErrorCode: Some(ErrorCode::Success),
        SimpleTrackReportMsgs: msgs,
    })
}

pub fn handle_sec_fb_round_start_flow_request(
    _state: &mut State,
    req: SecFBRoundStartFlowRequest,
) -> Result<SecFBRoundStartFlowResponse, String> {
    Ok(SecFBRoundStartFlowResponse {
        ErrorCode: Some(ErrorCode::Success),
        LogId: req.LogId,
    })
}

macro_rules! sec_log_ok {
    ($fn_name:ident, $req:ty, $resp:ident, $ok_err:expr) => {
        pub fn $fn_name(_state: &mut State, req: $req) -> Result<$resp, String> {
            Ok($resp {
                Error: Some(DErrorResult {
                    ErrorCode: $ok_err,
                    ..Default::default()
                }),
                LogId: req.LogId,
            })
        }
    };
}

sec_log_ok!(
    handle_sec_fb_round_end_flow_report_request,
    SecFBRoundEndFlowReportRequest,
    SecFBRoundEndFlowReportResponse,
    Some(ErrorCode::Success)
);
sec_log_ok!(
    handle_sec_role_fight_flow_request,
    SecRoleFightFlowRequest,
    SecRoleFightFlowResponse,
    Some(ErrorCode::Success)
);
sec_log_ok!(
    handle_sec_world_start_flow_request,
    SecWorldStartFlowRequest,
    SecWorldStartFlowResponse,
    Some(ErrorCode::Success)
);
sec_log_ok!(
    handle_sec_world_info_flow_request,
    SecWorldInfoFlowRequest,
    SecWorldInfoFlowResponse,
    Some(ErrorCode::Success)
);
sec_log_ok!(
    handle_sec_world_s_end_flow_request,
    SecWorldSEndFlowRequest,
    SecWorldSEndFlowResponse,
    Some(ErrorCode::Success)
);
