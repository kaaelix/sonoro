use sonoro_gamesv_logic::component::entity::tag::TagComponent;
use sonoro_gamesv_logic::event_queue::EventQueue;
use sonoro_gamesv_logic::events::EntityHandle;
use sonoro_gamesv_logic::fsm::types::wake_reason;
use sonoro_gamesv_logic::handlers::tags as tag_handlers;
use sonoro_gamesv_logic::helpers::quest_actions;
use sonoro_proto::enums::{ErrorCode, TeleportReason};
use sonoro_proto::pb::{
    ANStartRequest, ANStartResponse, AiBlackboardCdPush, AiBlackboardCdRequest,
    AiBlackboardCdResponse, AiBlackboardsRequest, AiBlackboardsResponse,
    AnimationGameplayTagNotify, AnimationStateChangedRequest, AnimationStateChangedResponse,
    AnimationStateInitRequest, AnimationStateInitResponse, BlackboardParamValueOneof,
    BoneVisibleChangeRequest, BoneVisibleChangeResponse, BuffEffectRequest, BuffEffectResponse,
    CaughtRequest, CaughtResponse, ChangeSummonEntityStateRequest,
    ChangeSummonEntityStateResponse, ClientCurrentRoleReportRequest,
    ClientCurrentRoleReportResponse, CombatCommon, CombatNotifyData,
    CombatNotifyDataMessageOneof, CombatReceiveData, CombatReceiveDataMessageOneof,
    CombatReceivePackNotify, CommonTagData, CreateBulletRequest,
    CreateBulletResponse, DErrorResult, DestroyBulletRequest, DestroyBulletResponse,
    DrownEndTeleportPush, DrownEndTeleportPushYcuOneof, DrownEndTeleportRequest,
    DrownEndTeleportResponse, EnterViewDirectionRequest, EnterViewDirectionResponse,
    EntityBlackboardNotify, EntityCommonTagNotify, EntityStaticHookMoveRequest,
    EntityStaticHookMoveResponse, ExecuteQteNotify, ExecuteQtePush, ExecuteQteRequest,
    ExecuteQteResponse, ExitViewDirectionRequest, ExitViewDirectionResponse, GameplayCueNotify,
    GameplayCueRequest, GameplayCueResponse, GaSwitchCommonEnemyProCampRequest,
    GaSwitchCommonEnemyProCampResponse, InterruptSkillInDelayRequest, InterruptSkillInDelayResponse,
    MaterialRequest, MaterialResponse, ModifyBulletParamsRequest, ModifyBulletParamsResponse,
    MotorSummonAndRideNotify, MotorSummonAndRidePush, RTimeStopInstRequest,
    RTimeStopInstResponse, RTimeStopRequest, RTimeStopResponse, RoleTagChangePush,
    RoleTagChangeRequest, RoleTagChangeResponse, TeleportNotify,
    ToughCalcExtraRatioChangeRequest, ToughCalcExtraRatioChangeResponse, TriggerExitSkillRequest,
    TriggerExitSkillResponse, TsAnimNotifyStateAbsoluteTimeStopRequest,
    TsAnimNotifyStateAbsoluteTimeStopResponse, UseSkillFailRequest, UseSkillFailResponse, Vector,
};

use super::combat::push_combat_notify;
use super::{State, fsm};

fn resolve_qte_common(common: Option<CombatCommon>, up_entity_id: i64) -> Option<CombatCommon> {
    common.or_else(|| {
        (up_entity_id != 0).then(|| CombatCommon {
            EntityId: up_entity_id,
            ..Default::default()
        })
    })
}

pub fn handle_execute_qte_push(
    push: ExecuteQtePush,
    common: Option<CombatCommon>,
    receive_data_pack: &mut Vec<CombatReceiveData>,
) {
    push_combat_notify(
        receive_data_pack,
        resolve_qte_common(common, push.UpEntityId),
        CombatNotifyDataMessageOneof::ExecuteQteNotify(ExecuteQteNotify {
            DownEntityId: push.DownEntityId,
            UpEntityId: push.UpEntityId,
            FnvHash: push.FnvHash,
        }),
    );
}

pub fn handle_execute_qte_request(
    req: ExecuteQteRequest,
    common: Option<CombatCommon>,
    receive_data_pack: &mut Vec<CombatReceiveData>,
) -> ExecuteQteResponse {
    push_combat_notify(
        receive_data_pack,
        resolve_qte_common(common, req.UpEntityId),
        CombatNotifyDataMessageOneof::ExecuteQteNotify(ExecuteQteNotify {
            DownEntityId: req.DownEntityId,
            UpEntityId: req.UpEntityId,
            FnvHash: req.FnvHash,
        }),
    );
    ExecuteQteResponse {
        ErrorCode: Some(ErrorCode::Success),
    }
}

pub fn handle_change_summon_entity_state_request(
    state: &mut State,
    req: ChangeSummonEntityStateRequest,
) -> ChangeSummonEntityStateResponse {
    if req.SummonEntityId != 0 {
        let state_key = format!("summon_state:{}", req.SummonEntityId);
        let State {
            conn,
            dirty_saves,
            assets,
            scene: scene_opt,
            coop_service,
            player_id,
            player_components,
            ..
        } = state;
        let prev_tag_id = player_components.progress.info.get_key_int(&state_key) as i32;
        player_components
            .progress
            .info
            .set_key_int(&state_key, i64::from(req.TagId));
        dirty_saves.mark_progress(sonoro_gamesv_logic::scene::now_millis());

        if let Some(scene) = scene_opt.as_mut()
            && let Some(&idx) = scene.net_id_map.get(&req.SummonEntityId)
        {
            let mut remove_tags = Vec::new();
            let mut add_tags = Vec::new();
            if prev_tag_id != 0 && prev_tag_id != req.TagId {
                remove_tags.push(prev_tag_id);
            }
            if req.TagId != 0 {
                add_tags.push(req.TagId);
            }
            if !remove_tags.is_empty() || !add_tags.is_empty() {
                let tags = scene.entities[idx]
                    .tag
                    .get_or_insert_with(TagComponent::default);
                for &rm_tag in &remove_tags {
                    tags.set_tag_count(rm_tag, 0);
                    tags.entity_common_tags.retain(|&t| t != rm_tag);
                }
                for &add_tag in &add_tags {
                    tags.set_tag_count(add_tag, 1);
                    if !tags.entity_common_tags.contains(&add_tag) {
                        tags.entity_common_tags.push(add_tag);
                    }
                }
            }
            scene.mark_fsm_dirty(req.SummonEntityId, wake_reason::TAG);
            dirty_saves.mark_entity_dirty(req.SummonEntityId);
            if !remove_tags.is_empty() || !add_tags.is_empty() {
                let handle = EntityHandle {
                    index: idx,
                    net_id: req.SummonEntityId,
                };
                tag_handlers::update_gameplay_tags(
                    conn,
                    scene,
                    assets,
                    handle,
                    &add_tags,
                    &remove_tags,
                    true,
                );
                if let Some(coop) = coop_service.as_ref() {
                    if tag_handlers::has_client_level_tag_component(
                        scene,
                        Some(assets),
                        req.SummonEntityId,
                    ) {
                        let mut common_tags = Vec::new();
                        for &rm_tag in &remove_tags {
                            common_tags.push(CommonTagData {
                                TagId: rm_tag,
                                RemoveTagIds: false,
                            });
                        }
                        for &add_tag in &add_tags {
                            common_tags.push(CommonTagData {
                                TagId: add_tag,
                                RemoveTagIds: true,
                            });
                        }
                        coop.broadcast_room_except(
                            *player_id,
                            EntityCommonTagNotify::MSG_ID,
                            &EntityCommonTagNotify {
                                Id: req.SummonEntityId,
                                Tags: common_tags,
                            },
                        );
                    } else {
                        let combat_common = CombatCommon {
                            EntityId: req.SummonEntityId,
                            ..Default::default()
                        };
                        let mut coop_pack = Vec::new();
                        for &rm_tag in &remove_tags {
                            coop_pack.push(CombatReceiveData {
                                Message: Some(CombatReceiveDataMessageOneof::CombatNotifyData(
                                    CombatNotifyData {
                                        CombatCommon: Some(combat_common.clone()),
                                        Message: Some(
                                            CombatNotifyDataMessageOneof::AnimationGameplayTagNotify(
                                                AnimationGameplayTagNotify {
                                                    AddTagIds: rm_tag,
                                                    RemoveTagIds: false,
                                                },
                                            ),
                                        ),
                                    },
                                )),
                            });
                        }
                        for &add_tag in &add_tags {
                            coop_pack.push(CombatReceiveData {
                                Message: Some(CombatReceiveDataMessageOneof::CombatNotifyData(
                                    CombatNotifyData {
                                        CombatCommon: Some(combat_common.clone()),
                                        Message: Some(
                                            CombatNotifyDataMessageOneof::AnimationGameplayTagNotify(
                                                AnimationGameplayTagNotify {
                                                    AddTagIds: add_tag,
                                                    RemoveTagIds: true,
                                                },
                                            ),
                                        ),
                                    },
                                )),
                            });
                        }
                        coop.broadcast_room_except(
                            *player_id,
                            CombatReceivePackNotify::MSG_ID,
                            &CombatReceivePackNotify { Data: coop_pack },
                        );
                    }
                }
            }
        }
    }
    ChangeSummonEntityStateResponse {
        ErrorCode: Some(ErrorCode::Success),
    }
}

pub fn handle_motor_summon_and_ride_push(
    state: &State,
    push: MotorSummonAndRidePush,
    common: Option<CombatCommon>,
    receive_data_pack: &mut Vec<CombatReceiveData>,
) {
    push_combat_notify(
        receive_data_pack,
        common,
        CombatNotifyDataMessageOneof::MotorSummonAndRideNotify(MotorSummonAndRideNotify {
            PlayerId: state.player_id,
            EntityId: push.EntityId,
            VehicleIncId: push.VehicleIncId,
            Transform: push.Transform,
        }),
    );
}

pub fn handle_ai_blackboard_cd_push(
    push: AiBlackboardCdPush,
    common: Option<CombatCommon>,
    receive_data_pack: &mut Vec<CombatReceiveData>,
) {
    push_combat_notify(
        receive_data_pack,
        common,
        CombatNotifyDataMessageOneof::AiBlackboardCdNotify(
            sonoro_proto::pb::AiBlackboardCdNotify {
                AiBlackboardCdDel: Vec::new(),
                AiBlackboardCdModify: push.AiBlackboardCdModify,
                AiBlackboardCdComplete: push.AiBlackboardCdComplete,
            },
        ),
    );
}

pub fn handle_drown_end_teleport_push(
    state: &mut State,
    events: &mut EventQueue,
    push: DrownEndTeleportPush,
) {
    let Some(DrownEndTeleportPushYcuOneof::TeleportPos(v)) = push.ycu else {
        return;
    };
    if !v.X.is_finite() || !v.Y.is_finite() || !v.Z.is_finite() {
        return;
    }
    let inst_id = state
        .scene
        .as_ref()
        .map_or(state.player_components.scene.last_scene_info.instance_id, |s| {
            s.instance_id
        });
    let cur_map_id = state.assets.resolve_map_config_id(inst_id);
    if cur_map_id <= 0 {
        return;
    }
    state.dismount_active_vehicle();
    let mut qctx = state.quest_context(events);
    let _ = quest_actions::update_player_scene_state(&mut qctx, [v.X, v.Y, v.Z], None);
    let _ = state.conn.push_msg(
        TeleportNotify::MSG_ID,
        &TeleportNotify {
            MapId: cur_map_id,
            Pos: Some(Vector {
                X: v.X,
                Y: v.Y,
                Z: v.Z,
            }),
            Reason: Some(TeleportReason::Drown),
            ..Default::default()
        },
    );
}

pub fn handle_use_skill_fail_request(req: UseSkillFailRequest) -> UseSkillFailResponse {
    UseSkillFailResponse {
        SkillId: req.SkillId,
        Error: Some(DErrorResult {
            ErrorCode: Some(ErrorCode::Success),
            ErrorParams: Vec::new(),
        }),
    }
}

pub fn handle_an_start_request(req: ANStartRequest) -> ANStartResponse {
    ANStartResponse {
        SkillId: req.SkillId,
        MontageIndex: req.MontageIndex,
        AnIndex: req.AnIndex,
        Error: Some(DErrorResult {
            ErrorCode: Some(ErrorCode::Success),
            ErrorParams: Vec::new(),
        }),
    }
}

#[allow(dead_code)]
pub fn handle_client_current_role_report_request(
    req: ClientCurrentRoleReportRequest,
) -> ClientCurrentRoleReportResponse {
    ClientCurrentRoleReportResponse {
        ErrorCode: Some(ErrorCode::Success),
        CurrentEntityId: req.CurrentEntityId,
        PlayerId: req.PlayerId,
    }
}

pub fn handle_client_current_role_report_request_with_state(
    state: &mut State,
    req: ClientCurrentRoleReportRequest,
) -> ClientCurrentRoleReportResponse {
    let switched_role = if let Some(scene) = state.scene.as_mut()
        && let Some(role_id) = super::role::apply_reported_role_entity(scene, req.CurrentEntityId)
    {
        state
            .dirty_saves
            .mark_scene_persistent(sonoro_gamesv_logic::scene::now_millis());
        if let Some(coop) = state.coop_service.as_ref() {
            coop.update_active_role(state.player_id, role_id);
            if coop.has_room_peers(state.player_id) {
                super::role::broadcast_coop_switch_role(state, coop, state.player_id, role_id);
            }
        }
        Some(role_id)
    } else {
        None
    };
    if switched_role.is_some() {
        super::role::flush_role_condition_changed(state);
    }
    ClientCurrentRoleReportResponse {
        ErrorCode: Some(ErrorCode::Success),
        CurrentEntityId: req.CurrentEntityId,
        PlayerId: req.PlayerId,
    }
}

pub fn handle_gameplay_cue_request_with_state(
    state: &State,
    common: Option<CombatCommon>,
    pack: &mut Vec<CombatReceiveData>,
    req: GameplayCueRequest,
) -> GameplayCueResponse {
    let resolved_common = common.or_else(|| {
        state
            .scene
            .as_ref()
            .map(|s| s.current_role_entity_id())
            .filter(|&id| id != 0)
            .map(|id| CombatCommon {
                EntityId: id,
                ..Default::default()
            })
    });
    if req.GameplayCueId != 0 {
        push_combat_notify(
            pack,
            resolved_common,
            CombatNotifyDataMessageOneof::GameplayCueNotify(GameplayCueNotify {
                GameplayCueId: req.GameplayCueId,
            }),
        );
    }
    GameplayCueResponse {
        ErrorCode: Some(ErrorCode::Success),
    }
}

pub fn handle_role_tag_change_request_with_state(
    state: &mut State,
    events: &mut EventQueue,
    common: Option<&CombatCommon>,
    pack: &mut Vec<CombatReceiveData>,
    req: RoleTagChangeRequest,
) -> RoleTagChangeResponse {
    fsm::handle_role_tag_change_push(
        state,
        events,
        common,
        pack,
        RoleTagChangePush {
            TagId: req.TagId,
            TagCount: req.TagCount,
        },
    );
    RoleTagChangeResponse {
        ErrorCode: Some(ErrorCode::Success),
    }
}

pub fn handle_ai_blackboard_cd_request_with_pack(
    common: Option<CombatCommon>,
    receive_data_pack: &mut Vec<CombatReceiveData>,
    req: AiBlackboardCdRequest,
) -> AiBlackboardCdResponse {
    push_combat_notify(
        receive_data_pack,
        common,
        CombatNotifyDataMessageOneof::AiBlackboardCdNotify(
            sonoro_proto::pb::AiBlackboardCdNotify {
                AiBlackboardCdDel: Vec::new(),
                AiBlackboardCdModify: req.AiBlackboardCdModify,
                AiBlackboardCdComplete: req.AiBlackboardCdComplete,
            },
        ),
    );
    AiBlackboardCdResponse {
        ErrorCode: Some(ErrorCode::Success),
    }
}

pub fn handle_r_time_stop_request_with_state(
    state: &mut State,
    req: RTimeStopRequest,
) -> RTimeStopResponse {
    if let Some(scene) = state.scene.as_mut() {
        let scale = if !req.IsStopCharacter || req.Duration <= 0 {
            1.0
        } else {
            0.0
        };
        scene.scene_time.set_time_stop_dilation(
            sonoro_gamesv_logic::scene::now_millis(),
            scale,
            i64::from(req.Duration),
        );
    }
    RTimeStopResponse {
        ErrorCode: Some(ErrorCode::Success),
    }
}

pub fn handle_r_time_stop_inst_request_with_state(
    state: &mut State,
    req: RTimeStopInstRequest,
) -> RTimeStopInstResponse {
    if let Some(scene) = state.scene.as_mut() {
        let dilation = if req.Flag { 0.0 } else { 1.0 };
        scene.scene_time.set_time_stop_dilation(
            sonoro_gamesv_logic::scene::now_millis(),
            dilation,
            i64::from(req.Duration),
        );
    }
    RTimeStopInstResponse {
        ErrorCode: Some(ErrorCode::Success),
    }
}

pub fn handle_ts_anim_stop_request_with_state(
    state: &mut State,
    req: TsAnimNotifyStateAbsoluteTimeStopRequest,
) -> TsAnimNotifyStateAbsoluteTimeStopResponse {
    if let Some(scene) = state.scene.as_mut() {
        let dilation = if req.Duration <= 0 || req.Dilation >= 100 {
            1.0
        } else {
            (f64::from(req.Dilation) / 100.0).clamp(0.0, 1.0)
        };
        scene.scene_time.set_time_stop_dilation(
            sonoro_gamesv_logic::scene::now_millis(),
            dilation,
            i64::from(req.Duration),
        );
    }
    TsAnimNotifyStateAbsoluteTimeStopResponse {
        ErrorCode: Some(ErrorCode::Success),
    }
}

pub(super) fn blackboard_param_value_to_i32(value: &BlackboardParamValueOneof) -> Option<i32> {
    match value {
        BlackboardParamValueOneof::IntValue(v) => Some(*v),
        BlackboardParamValueOneof::LongValue(v) => Some(*v as i32),
        BlackboardParamValueOneof::BooleanValue(v) => Some(i32::from(*v)),
        BlackboardParamValueOneof::FloatValue(v) if v.is_finite() => {
            let scaled = (*v * 1000.0).round() as i64;
            Some(scaled.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32)
        }
        _ => None,
    }
}

pub fn apply_ai_blackboard_params(
    state: &mut State,
    eid: i64,
    params: Vec<sonoro_proto::pb::BlackboardParam>,
) {
    let cfg_id = if eid != 0 {
        state
            .scene
            .as_ref()
            .and_then(|sc| sc.find_config_id_by_net_id(eid))
            .map_or(eid, i64::from)
    } else {
        0
    };
    let mut dirty = false;
    let mut fsm_dirty = false;
    for param in &params {
        if param.Key.is_empty() {
            continue;
        }
        let pkey = String::from_utf8_lossy(&param.Key);
        let full_k = format!("ent_bb:{cfg_id}:{pkey}");
        let mut fsm_val: Option<i32> = None;
        let info = &mut state.player_components.progress.info;
        match &param.Value {
            Some(BlackboardParamValueOneof::IntValue(v)) => {
                let next = i64::from(*v);
                if info.get_key_int(&full_k) != next {
                    info.set_key_int(&full_k, next);
                    dirty = true;
                }
                fsm_val = Some(*v);
            }
            Some(BlackboardParamValueOneof::LongValue(v)) => {
                if info.get_key_int(&full_k) != *v {
                    info.set_key_int(&full_k, *v);
                    dirty = true;
                }
                fsm_val = Some((*v).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32);
            }
            Some(BlackboardParamValueOneof::BooleanValue(v)) => {
                let next = i64::from(*v);
                if info.get_key_int(&full_k) != next {
                    info.set_key_int(&full_k, next);
                    dirty = true;
                }
                fsm_val = Some(i32::from(*v));
            }
            Some(BlackboardParamValueOneof::StringValue(s)) => {
                let next = String::from_utf8_lossy(s);
                if info.get_key_str(&full_k) != next.as_ref() {
                    info.set_key_str(&full_k, &next);
                    dirty = true;
                }
            }
            Some(BlackboardParamValueOneof::FloatValue(f)) if f.is_finite() => {
                let next = (*f * 1000.0).round() as i64;
                if info.get_key_int(&full_k) != next {
                    info.set_key_int(&full_k, next);
                    dirty = true;
                }
                fsm_val = param.Value.as_ref().and_then(blackboard_param_value_to_i32);
            }
            _ => {}
        }
        if let Some(iv) = fsm_val
            && eid != 0
            && let Some(scene) = state.scene.as_mut()
            && let Some(ent) = scene.entity_mut(eid)
            && let Some(fsm) = ent.fsm.as_mut()
        {
            fsm.set_custom_blackboard_int(&pkey, iv);
            fsm_dirty = true;
        }
    }
    if fsm_dirty
        && eid != 0
        && let Some(scene) = state.scene.as_mut()
    {
        scene.mark_fsm_dirty(eid, wake_reason::BLACKBOARD);
    }
    if dirty {
        state
            .dirty_saves
            .mark_progress(sonoro_gamesv_logic::scene::now_millis());
    }
    if let Some(coop) = state.coop_service.as_ref()
        && !params.is_empty()
    {
        coop.broadcast_room_except(
            state.player_id,
            EntityBlackboardNotify::MSG_ID,
            &EntityBlackboardNotify {
                EntityId: eid,
                Params: params,
            },
        );
    }
}

pub fn handle_ai_blackboards_request_with_state(
    state: &mut State,
    common: Option<&CombatCommon>,
    req: AiBlackboardsRequest,
) -> AiBlackboardsResponse {
    let eid = common
        .map(|c| c.EntityId)
        .filter(|&id| id != 0)
        .or_else(|| {
            state
                .scene
                .as_ref()
                .map(|s| s.current_role_entity_id())
                .filter(|&id| id != 0)
        })
        .unwrap_or(0);
    apply_ai_blackboard_params(state, eid, req.AiBlackboards);
    AiBlackboardsResponse {
        ErrorCode: Some(ErrorCode::Success),
    }
}

macro_rules! simple_success_fn {
    ($fn_name:ident, $req:ty, $resp:ty) => {
        pub fn $fn_name(_req: $req) -> $resp {
            <$resp>::default_with_success()
        }
    };
}

trait WithSuccess {
    fn default_with_success() -> Self;
}

macro_rules! impl_with_success {
    ($($t:ty),* $(,)?) => {
        $(
            impl WithSuccess for $t {
                #[allow(clippy::needless_update)]
                fn default_with_success() -> Self {
                    Self {
                        ErrorCode: Some(ErrorCode::Success),
                        ..Default::default()
                    }
                }
            }
        )*
    };
}

impl_with_success!(
    GameplayCueResponse,
    CaughtResponse,
    MaterialResponse,
    BoneVisibleChangeResponse,
    ModifyBulletParamsResponse,
    AnimationStateChangedResponse,
    AnimationStateInitResponse,
    EntityStaticHookMoveResponse,
    AiBlackboardsResponse,
    AiBlackboardCdResponse,
    ToughCalcExtraRatioChangeResponse,
    EnterViewDirectionResponse,
    ExitViewDirectionResponse,
    InterruptSkillInDelayResponse,
    TriggerExitSkillResponse,
    BuffEffectResponse,
    DrownEndTeleportResponse,
    RTimeStopResponse,
    RTimeStopInstResponse,
    TsAnimNotifyStateAbsoluteTimeStopResponse,
    RoleTagChangeResponse,
    CreateBulletResponse,
    DestroyBulletResponse,
    GaSwitchCommonEnemyProCampResponse,
);

#[allow(dead_code)]
fn _unused_placeholder_marker() {}
#[allow(dead_code)]
simple_success_fn!(handle_gameplay_cue_request, GameplayCueRequest, GameplayCueResponse);
simple_success_fn!(handle_caught_request, CaughtRequest, CaughtResponse);
simple_success_fn!(handle_material_request, MaterialRequest, MaterialResponse);
simple_success_fn!(handle_bone_visible_change_request, BoneVisibleChangeRequest, BoneVisibleChangeResponse);
simple_success_fn!(handle_modify_bullet_params_request, ModifyBulletParamsRequest, ModifyBulletParamsResponse);
simple_success_fn!(handle_animation_state_changed_request, AnimationStateChangedRequest, AnimationStateChangedResponse);
simple_success_fn!(handle_animation_state_init_request, AnimationStateInitRequest, AnimationStateInitResponse);
simple_success_fn!(handle_entity_static_hook_move_request, EntityStaticHookMoveRequest, EntityStaticHookMoveResponse);
#[allow(dead_code)]
simple_success_fn!(handle_ai_blackboards_request, AiBlackboardsRequest, AiBlackboardsResponse);
simple_success_fn!(handle_ai_blackboard_cd_request, AiBlackboardCdRequest, AiBlackboardCdResponse);
simple_success_fn!(handle_tough_calc_extra_ratio_change_request, ToughCalcExtraRatioChangeRequest, ToughCalcExtraRatioChangeResponse);
simple_success_fn!(handle_enter_view_direction_request, EnterViewDirectionRequest, EnterViewDirectionResponse);
simple_success_fn!(handle_exit_view_direction_request, ExitViewDirectionRequest, ExitViewDirectionResponse);
simple_success_fn!(handle_interrupt_skill_in_delay_request, InterruptSkillInDelayRequest, InterruptSkillInDelayResponse);
simple_success_fn!(handle_trigger_exit_skill_request, TriggerExitSkillRequest, TriggerExitSkillResponse);
simple_success_fn!(handle_buff_effect_request, BuffEffectRequest, BuffEffectResponse);
simple_success_fn!(handle_drown_end_teleport_request, DrownEndTeleportRequest, DrownEndTeleportResponse);
simple_success_fn!(handle_r_time_stop_request, RTimeStopRequest, RTimeStopResponse);
simple_success_fn!(handle_r_time_stop_inst_request, RTimeStopInstRequest, RTimeStopInstResponse);
simple_success_fn!(handle_ts_anim_stop_request, TsAnimNotifyStateAbsoluteTimeStopRequest, TsAnimNotifyStateAbsoluteTimeStopResponse);
#[allow(dead_code)]
simple_success_fn!(handle_role_tag_change_request, RoleTagChangeRequest, RoleTagChangeResponse);
simple_success_fn!(handle_create_bullet_request, CreateBulletRequest, CreateBulletResponse);
simple_success_fn!(handle_destroy_bullet_request, DestroyBulletRequest, DestroyBulletResponse);
simple_success_fn!(handle_ga_switch_enemy_camp_request, GaSwitchCommonEnemyProCampRequest, GaSwitchCommonEnemyProCampResponse);
