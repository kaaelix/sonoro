use sonoro_gamesv_logic::event_queue::EventQueue;
use sonoro_gamesv_logic::scene::now_millis;
use sonoro_proto::enums::ErrorCode;
use sonoro_proto::pb::{
    ANStartNotify, ActivateBuffNotify, AiHateNotify, AnimationStateChangedNotify,
    AnimationStateInitNotify,
    ApplyGameplayEffectNotify, BoneVisibleChangeNotify, BulletPatternNotify, CaughtNotify,
    ChangeStateConfirmNotify, CombatCommon, CombatNotifyData, CombatNotifyDataMessageOneof,
    CombatPushDataMessageOneof, CombatReceiveData, CombatReceiveDataMessageOneof,
    CombatReceivePackNotify, CombatRequestDataMessageOneof, CombatResponseData,
    CombatResponseDataMessageOneof, CombatSendDataMessageOneof, CombatSendPackRequest,
    CombatSendPackResponse, CreateBulletNotify, DamageShowNotify, DestroyBulletNotify,
    EndSkillNotify, EntityRemoveNotify, EntityStaticHookMoveNotify,
    EntityStaticHookMoveNotifyTargetOneof, EntityStaticHookMovePushTargetOneof,
    EntityStaticHookMoveRequestTargetOneof, GameplayCueNotify, LogicStateInitNotify,
    MaterialNotify, ModifyBulletParamsNotify, MontagePlayNotify, SkillNotify,
    SwitchLogicStateNotify, UseSkillInformation, UseSkillNotify, VisionTriggerNotify,
};

use super::{State, attach, buff, combat_envelope_handlers, damage, fsm, skill};

pub fn push_combat_notify(
    receive_data_pack: &mut Vec<CombatReceiveData>,
    common: Option<CombatCommon>,
    msg: CombatNotifyDataMessageOneof,
) {
    let mut resolved = common.unwrap_or_default();
    if resolved.MessageId == 0 {
        resolved.MessageId = -1;
    }
    if resolved.PreMessageId == 0 {
        resolved.PreMessageId = -1;
    }
    receive_data_pack.push(CombatReceiveData {
        Message: Some(CombatReceiveDataMessageOneof::CombatNotifyData(
            CombatNotifyData {
                CombatCommon: Some(resolved),
                Message: Some(msg),
            },
        )),
    });
}

fn push_combat_response(
    receive_data_pack: &mut Vec<CombatReceiveData>,
    request_id: i32,
    common: Option<CombatCommon>,
    msg: CombatResponseDataMessageOneof,
) {
    receive_data_pack.push(CombatReceiveData {
        Message: Some(CombatReceiveDataMessageOneof::CombatResponseData(
            CombatResponseData {
                Message: Some(msg),
                CombatCommon: common,
                RequestId: request_id,
            },
        )),
    });
}

pub(super) fn coop_notify_for_push(
    push: &CombatPushDataMessageOneof,
    common: Option<&CombatCommon>,
) -> Option<CombatNotifyDataMessageOneof> {
    use CombatNotifyDataMessageOneof as N;
    use CombatPushDataMessageOneof as P;
    Some(match push {
        P::EndSkillPush(p) => N::EndSkillNotify(EndSkillNotify {
            CombatCommon: p.CombatCommon.clone(),
            UseSkillInfo: Some(p.UseSkillInfo.clone().unwrap_or_else(|| {
                UseSkillInformation {
                    Id: common.map_or(0, |c| c.EntityId),
                    SkillId: i64::from(p.SkillSingleId),
                    ..Default::default()
                }
            })),
            SkillSingleId: p.SkillSingleId,
        }),
        P::ModifyBulletParamsPush(p) => N::ModifyBulletParamsNotify(ModifyBulletParamsNotify {
            ModifyBulletParams: p.ModifyBulletParams.clone(),
        }),
        P::BulletPatternPush(p) => N::BulletPatternNotify(BulletPatternNotify {
            BulletPatternHandleId: p.BulletPatternHandleId,
            BulletPatternId: p.BulletPatternId,
        }),
        P::ANStartPush(p) => N::ANStartNotify(ANStartNotify {
            SkillId: p.SkillId,
            MontageIndex: p.MontageIndex,
            AnIndex: p.AnIndex,
        }),
        P::AnimationStateInitPush(p) => N::AnimationStateInitNotify(AnimationStateInitNotify {
            CombatCommon: p.CombatCommon.clone(),
            Id: p.Id,
            States: p.States.clone(),
            TimeStamp: 0.0,
            SpecialStates: p.SpecialStates.clone(),
            ModelId: p.ModelId,
        }),
        P::AnimationStateChangedPush(p) => {
            N::AnimationStateChangedNotify(AnimationStateChangedNotify {
                CombatCommon: p.CombatCommon.clone(),
                Id: p.Id,
                States: p.States.clone(),
                TimeStamp: 0.0,
                SpecialStates: p.SpecialStates.clone(),
                ModelId: p.ModelId,
            })
        }
        P::MontagePlayPush(p) => N::MontagePlayNotify(MontagePlayNotify {
            SkillId: 0,
            MontageIndex: p.Path,
        }),
        P::BoneVisibleChangePush(p) => N::BoneVisibleChangeNotify(BoneVisibleChangeNotify {
            BoneVisibleData: p.BoneVisibleData.clone(),
        }),
        P::MaterialPush(p) => N::MaterialNotify(MaterialNotify {
            MaterialInfo: p.MaterialInfo.clone(),
            CombatCommon: p.CombatCommon.clone(),
        }),
        P::CaughtPush(p) => N::CaughtNotify(CaughtNotify {
            Info: p.Info.clone(),
        }),
        P::VisionTriggerPush(p) => N::VisionTriggerNotify(VisionTriggerNotify {
            VisionId: p.VisionId,
        }),
        P::AiHatePush(p) => N::AiHateNotify(AiHateNotify {
            HateList: p.HateList.clone(),
        }),
        P::ChangeStateConfirmPush(p) => N::ChangeStateConfirmNotify(ChangeStateConfirmNotify {
            FsmId: p.FsmId,
            State: p.State,
        }),
        P::LogicStateInitPush(p) => N::LogicStateInitNotify(LogicStateInitNotify {
            CombatCommon: p.CombatCommon.clone(),
            EntityId: p.EntityId,
            InitData: p.InitData.clone(),
        }),
        P::SwitchLogicStatePush(p) => N::SwitchLogicStateNotify(SwitchLogicStateNotify {
            States: p.States.clone(),
        }),
        P::EntityStaticHookMovePush(p) => {
            N::EntityStaticHookMoveNotify(EntityStaticHookMoveNotify {
                Target: p.Target.as_ref().map(|t| match t {
                    EntityStaticHookMovePushTargetOneof::TargetEntityId(v) => {
                        EntityStaticHookMoveNotifyTargetOneof::TargetEntityId(*v)
                    }
                    EntityStaticHookMovePushTargetOneof::TargetPos(v) => {
                        EntityStaticHookMoveNotifyTargetOneof::TargetPos(v.clone())
                    }
                }),
                EntityId: p.EntityId,
                HookMoveType: p.HookMoveType,
            })
        }
        P::ApplyGameplayEffectPush(p) => {
            let entity_id = common.map_or(0, |c| c.EntityId);
            N::ApplyGameplayEffectNotify(ApplyGameplayEffectNotify {
                Handle: if p.Handle > 0 { p.Handle } else { -2 },
                Id: p.Id,
                EntityId: entity_id,
                InstigatorId: p.InstigatorId,
                IsActive: p.IsActive,
                ..Default::default()
            })
        }
        P::ActiveBuffPush(p) => N::ActivateBuffNotify(ActivateBuffNotify {
            Handle: p.Handle,
            On: p.On,
        }),
        _ => return None,
    })
}

pub(super) fn coop_notify_for_request(
    req: &CombatRequestDataMessageOneof,
    common: Option<&CombatCommon>,
    resp: Option<&CombatResponseDataMessageOneof>,
) -> Option<CombatNotifyDataMessageOneof> {
    use CombatNotifyDataMessageOneof as N;
    use CombatRequestDataMessageOneof as Req;
    Some(match req {
        Req::SkillRequest(r) => N::SkillNotify(SkillNotify {
            UseSkillInfo: r.UseSkillInfo.clone(),
            SkillNodeInfos: r.SkillNodeInfos.clone(),
        }),
        Req::UseSkillRequest(r) => N::UseSkillNotify(UseSkillNotify {
            CombatCommon: r.CombatCommon.clone(),
            UseSkillInfo: r.UseSkillInfo.clone(),
            SkillSingleId: r.SkillSingleId,
        }),
        Req::EndSkillRequest(r) => N::EndSkillNotify(EndSkillNotify {
            CombatCommon: r.CombatCommon.clone(),
            UseSkillInfo: Some(r.UseSkillInfo.clone().unwrap_or_else(|| {
                UseSkillInformation {
                    Id: r.CombatCommon.as_ref().or(common).map_or(0, |c| c.EntityId),
                    SkillId: i64::from(r.SkillSingleId),
                    ..Default::default()
                }
            })),
            SkillSingleId: r.SkillSingleId,
        }),
        Req::CreateBulletRequest(r) => N::CreateBulletNotify(CreateBulletNotify {
            CombatCommon: r.CombatCommon.clone(),
            Handle: r.Handle.clone(),
            OwnerEntityId: r.OwnerEntityId,
            BulletId: r.BulletId,
            SkillId: r.SkillId,
            Location: r.Location.clone(),
            Rotation: r.Rotation.clone(),
            TargetId: r.TargetId,
            SpawnEntityId: r.SpawnEntityId,
            SpawnVelocityEntityId: r.SpawnVelocityEntityId,
            DtType: r.DtType,
            RandomPosOffset: r.RandomPosOffset.clone(),
            RandomInitSpeedOffset: r.RandomInitSpeedOffset.clone(),
            ..Default::default()
        }),
        Req::DestroyBulletRequest(r) => N::DestroyBulletNotify(DestroyBulletNotify {
            CombatCommon: r.CombatCommon.clone(),
            Handle: r.Handle.clone(),
            IsCreateSubBullet: false,
        }),
        Req::ModifyBulletParamsRequest(r) => N::ModifyBulletParamsNotify(ModifyBulletParamsNotify {
            ModifyBulletParams: r.ModifyBulletParams.clone(),
        }),
        Req::ANStartRequest(r) => N::ANStartNotify(ANStartNotify {
            SkillId: r.SkillId,
            MontageIndex: r.MontageIndex,
            AnIndex: r.AnIndex,
        }),
        Req::AnimationStateInitRequest(r) => N::AnimationStateInitNotify(AnimationStateInitNotify {
            CombatCommon: r.CombatCommon.clone(),
            Id: r.Id,
            States: r.States.clone(),
            TimeStamp: 0.0,
            SpecialStates: r.SpecialStates.clone(),
            ModelId: r.ModelId,
        }),
        Req::AnimationStateChangedRequest(r) => {
            N::AnimationStateChangedNotify(AnimationStateChangedNotify {
                CombatCommon: r.CombatCommon.clone(),
                Id: r.Id,
                States: r.States.clone(),
                TimeStamp: 0.0,
                SpecialStates: r.SpecialStates.clone(),
                ModelId: r.ModelId,
            })
        }
        Req::BoneVisibleChangeRequest(r) => N::BoneVisibleChangeNotify(BoneVisibleChangeNotify {
            BoneVisibleData: r.BoneVisibleData.clone(),
        }),
        Req::MaterialRequest(r) => N::MaterialNotify(MaterialNotify {
            MaterialInfo: r.MaterialInfo.clone(),
            CombatCommon: r.CombatCommon.clone(),
        }),
        Req::CaughtRequest(r) => N::CaughtNotify(CaughtNotify {
            Info: r.Info.clone(),
        }),
        Req::AiHateRequest(r) => N::AiHateNotify(AiHateNotify {
            HateList: r.HateList.clone(),
        }),
        Req::ChangeStateConfirmRequest(r) => N::ChangeStateConfirmNotify(ChangeStateConfirmNotify {
            FsmId: r.FsmId,
            State: r.State,
        }),
        Req::LogicStateInitRequest(r) => N::LogicStateInitNotify(LogicStateInitNotify {
            CombatCommon: r.CombatCommon.clone(),
            EntityId: r.EntityId,
            InitData: r.InitData.clone(),
        }),
        Req::SwitchLogicStateRequest(r) => N::SwitchLogicStateNotify(SwitchLogicStateNotify {
            States: r.States.clone(),
        }),
        Req::EntityStaticHookMoveRequest(r) => {
            N::EntityStaticHookMoveNotify(EntityStaticHookMoveNotify {
                Target: r.Target.as_ref().map(|t| match t {
                    EntityStaticHookMoveRequestTargetOneof::TargetEntityId(v) => {
                        EntityStaticHookMoveNotifyTargetOneof::TargetEntityId(*v)
                    }
                    EntityStaticHookMoveRequestTargetOneof::TargetPos(v) => {
                        EntityStaticHookMoveNotifyTargetOneof::TargetPos(v.clone())
                    }
                }),
                EntityId: r.EntityId,
                HookMoveType: r.HookMoveType,
            })
        }
        Req::DamageExecuteRequest(_) => return None,
        _ => return None,
    })
}

pub(super) fn dispatch_combat_push(
    state: &mut State,
    events: &mut EventQueue,
    common: Option<CombatCommon>,
    push: CombatPushDataMessageOneof,
    pack: &mut Vec<CombatReceiveData>,
) {
    handle_combat_push(state, events, common, push, pack, false, false);
}

pub(super) fn dispatch_combat_request(
    state: &mut State,
    events: &mut EventQueue,
    common: Option<CombatCommon>,
    req: CombatRequestDataMessageOneof,
    pack: &mut Vec<CombatReceiveData>,
) -> Option<CombatResponseDataMessageOneof> {
    handle_combat_request_inner(state, events, common, req, pack, false, false)
}

fn handle_combat_push(
    state: &mut State,
    events: &mut EventQueue,
    common: Option<CombatCommon>,
    push: CombatPushDataMessageOneof,
    pack: &mut Vec<CombatReceiveData>,
    defer_pass_transition: bool,
    defer_quest_hooks: bool,
) {
    match push {
        CombatPushDataMessageOneof::EndSkillPush(p) => {
            skill::handle_end_skill_push(state, common, p);
        }
        CombatPushDataMessageOneof::ExecuteQtePush(p) => {
            combat_envelope_handlers::handle_execute_qte_push(p, common, pack);
        }
        CombatPushDataMessageOneof::MotorSummonAndRidePush(p) => {
            combat_envelope_handlers::handle_motor_summon_and_ride_push(state, p, common, pack);
        }
        CombatPushDataMessageOneof::AiBlackboardCdPush(p) => {
            combat_envelope_handlers::handle_ai_blackboard_cd_push(p, common, pack);
        }
        CombatPushDataMessageOneof::DrownEndTeleportPush(p) => {
            combat_envelope_handlers::handle_drown_end_teleport_push(state, events, p);
        }
        CombatPushDataMessageOneof::RTimeStopPush(p) => {
            if let Some(scene) = state.scene.as_mut() {
                let scale = if p.Duration <= 0 || p.Dilation >= 100 {
                    1.0
                } else {
                    (f64::from(p.Dilation) / 100.0).clamp(0.0, 1.0)
                };
                scene.scene_time.set_time_stop_dilation(
                    now_millis(),
                    scale,
                    i64::from(p.Duration),
                );
            }
        }
        CombatPushDataMessageOneof::ClientCurrentRoleReportPush(p) => {
            super::role::handle_client_current_role_report_push(state, p);
        }
        CombatPushDataMessageOneof::HitEndPush(p) => {
            damage::handle_hit_end_push(state, events, p);
        }
        CombatPushDataMessageOneof::DrownPush(p) => {
            damage::handle_drown_push(state, events, common.as_ref(), pack, p);
        }
        CombatPushDataMessageOneof::MonsterDrownPush(p) => {
            damage::handle_monster_drown_push_with_defer(
                state,
                events,
                common.as_ref(),
                pack,
                p,
                defer_quest_hooks,
            );
        }
        CombatPushDataMessageOneof::MonsterBoomPush(p) => {
            damage::handle_monster_boom_push_with_defer(
                state,
                events,
                common.as_ref(),
                pack,
                p,
                defer_quest_hooks,
            );
        }
        CombatPushDataMessageOneof::RoleGoDownPush(p) => {
            damage::handle_role_go_down_push_with_defer(
                state,
                events,
                common.as_ref(),
                p,
                defer_quest_hooks,
            );
        }
        CombatPushDataMessageOneof::ApplyGameplayEffectPush(p) => {
            buff::handle_apply_gameplay_effect_push(state, events, common.as_ref(), pack, p);
        }
        CombatPushDataMessageOneof::RemoveGameplayEffectPush(p) => {
            buff::handle_remove_gameplay_effect_push(state, events, common.as_ref(), pack, p);
        }
        CombatPushDataMessageOneof::ActiveBuffPush(p) => {
            buff::handle_active_buff_push(state, events, common.as_ref(), pack, p);
        }
        CombatPushDataMessageOneof::BuffStackCountPush(p) => {
            buff::handle_buff_stack_count_push(state, events, common.as_ref(), pack, p);
        }
        CombatPushDataMessageOneof::RefreshBuffDurationPush(p) => {
            buff::handle_refresh_buff_duration_push(state, events, common.as_ref(), pack, p);
        }
        CombatPushDataMessageOneof::PassiveSkillAddPush(p) => {
            buff::handle_passive_skill_add_push(state, common.as_ref(), pack, p);
        }
        CombatPushDataMessageOneof::PassiveSkillRemovePush(p) => {
            buff::handle_passive_skill_remove_push(state, common.as_ref(), pack, p);
        }
        CombatPushDataMessageOneof::SwitchCharacterStatePush(p) => {
            fsm::handle_switch_character_state_push(state, events, common.as_ref(), pack, p);
        }
        CombatPushDataMessageOneof::EntityIsVisiblePush(p) => {
            fsm::handle_entity_is_visible_push(state, common.as_ref(), pack, p);
        }
        CombatPushDataMessageOneof::ActorVisiblePush(p) => {
            fsm::handle_actor_visible_push(state, common.as_ref(), pack, p);
        }
        CombatPushDataMessageOneof::PartUpdatePush(p) => {
            fsm::handle_part_update_push(state, events, common.as_ref(), pack, p);
        }
        CombatPushDataMessageOneof::AnimationGameplayTagPush(p) => {
            fsm::handle_animation_gameplay_tag_push(state, events, common.as_ref(), pack, p);
        }
        CombatPushDataMessageOneof::MaterialPush(_) => {}
        CombatPushDataMessageOneof::GameplayCuePush(p) => {
            if p.GameplayCueId != 0 {
                push_combat_notify(
                    pack,
                    common,
                    CombatNotifyDataMessageOneof::GameplayCueNotify(GameplayCueNotify {
                        GameplayCueId: p.GameplayCueId,
                    }),
                );
            }
        }
        CombatPushDataMessageOneof::RoleTagChangePush(p) => {
            fsm::handle_role_tag_change_push(state, events, common.as_ref(), pack, p);
        }
        CombatPushDataMessageOneof::ANStartPush(p) => {
            fsm::handle_an_start_push(common.as_ref(), p);
        }
        CombatPushDataMessageOneof::MontagePlayPush(p) => {
            if let Some(eid) = common.as_ref().map(|c| c.EntityId).filter(|&id| id != 0) {
                let mname = if p.Name.is_empty() {
                    format!("hash:{}", p.Path)
                } else {
                    String::from_utf8_lossy(&p.Name).into_owned()
                };
                fsm::apply_montage_to_entity_fsm(state, events, eid, &mname, pack);
            }
            fsm::handle_montage_play_push(common.as_ref(), p);
        }
        CombatPushDataMessageOneof::FsmPlayMontagePush(p) => {
            if let Some(eid) = common.as_ref().map(|c| c.EntityId).filter(|&id| id != 0) {
                let mname = if p.MontageName.is_empty() {
                    format!("hash:{}", p.MontagePathHash)
                } else {
                    String::from_utf8_lossy(&p.MontageName).into_owned()
                };
                fsm::apply_montage_to_entity_fsm(state, events, eid, &mname, pack);
            }
            fsm::handle_fsm_play_montage_push(common.as_ref(), p);
        }
        CombatPushDataMessageOneof::FsmConditionPassPush(p) => {
            fsm::handle_fsm_condition_pass_push_with_defer(
                state,
                events,
                common.as_ref(),
                pack,
                p,
                defer_pass_transition,
            );
        }
        CombatPushDataMessageOneof::AiHatePush(p) => {
            fsm::handle_ai_hate_push_with_defer(
                state,
                events,
                common.as_ref(),
                pack,
                p,
                defer_pass_transition,
                defer_quest_hooks,
            );
        }
        CombatPushDataMessageOneof::AiInformationPush(p) => {
            fsm::handle_ai_information_push_with_defer(
                state,
                events,
                common.as_ref(),
                pack,
                p,
                defer_pass_transition,
                defer_quest_hooks,
            );
        }
        CombatPushDataMessageOneof::BattleStateChangePush(p) => {
            fsm::handle_battle_state_change_push(state, events, common.as_ref(), pack, p);
        }
        CombatPushDataMessageOneof::ChangeStateConfirmPush(p) => {
            fsm::handle_change_state_confirm_push_with_defer(
                state,
                events,
                common.as_ref(),
                pack,
                p,
                defer_quest_hooks,
            );
        }
        CombatPushDataMessageOneof::LogicStateInitPush(p) => {
            fsm::handle_logic_state_init_push(state, events, common.as_ref(), pack, p);
        }
        CombatPushDataMessageOneof::SwitchLogicStatePush(p) => {
            fsm::handle_switch_logic_state_push_with_defer(
                state,
                events,
                common.as_ref(),
                pack,
                p,
                defer_quest_hooks,
            );
        }
        CombatPushDataMessageOneof::AiBlackboardsPush(p) => {
            let eid = common.as_ref().map_or(0, |c| c.EntityId);
            combat_envelope_handlers::apply_ai_blackboard_params(state, eid, p.AiBlackboards);
        }
        CombatPushDataMessageOneof::TsAnimNotifyStateAbsoluteTimeStopPush(p) => {
            if let Some(scene) = state.scene.as_mut() {
                let dilation = if p.Duration <= 0 || p.Dilation >= 100 {
                    1.0
                } else {
                    (f64::from(p.Dilation) / 100.0).clamp(0.0, 1.0)
                };
                scene.scene_time.set_time_stop_dilation(
                    now_millis(),
                    dilation,
                    i64::from(p.Duration),
                );
            }
        }
        CombatPushDataMessageOneof::RTimeStopInstPush(p) => {
            if let Some(scene) = state.scene.as_mut() {
                let dilation = if p.Flag { 0.0 } else { 1.0 };
                scene
                    .scene_time
                    .set_time_stop_dilation(now_millis(), dilation, i64::from(p.Duration));
            }
        }
        CombatPushDataMessageOneof::TriggerExitSkillPush(p) => {
            let key = format!("skill:exit_trig:{}:{}", p.EnterEntityId, p.LeaveEntityId);
            if state.player_components.progress.info.get_key_int(&key) != 1 {
                state.player_components.progress.info.set_key_int(&key, 1);
                state.dirty_saves.mark_progress(now_millis());
            }
        }
        CombatPushDataMessageOneof::RoleTrialSceneRollbackPush(_) => {
            state.trigger_or_defer_quest_condition_changed(
                events,
                defer_quest_hooks,
                "RoleTrialSceneRollbackPush",
            );
        }
        CombatPushDataMessageOneof::ApplyBuffS2cResponsePush(p) => {
            buff::handle_apply_buff_s2c_response_push(state, events, common.as_ref(), pack, p);
        }
        CombatPushDataMessageOneof::RemoveBuffS2cResponsePush(p) => {
            buff::handle_remove_buff_s2c_response_push(common.as_ref(), p);
        }
        CombatPushDataMessageOneof::RemoveBuffByIdS2cResponsePush(p) => {
            buff::handle_remove_buff_by_id_s2c_response_push(common.as_ref(), p);
        }
        other => {
            tracing::trace!(target: "combat", "combat push passthrough: {:?}", std::mem::discriminant(&other));
        }
    }
}

fn handle_combat_request(
    state: &mut State,
    events: &mut EventQueue,
    request_id: i32,
    common: Option<CombatCommon>,
    req: CombatRequestDataMessageOneof,
    pack: &mut Vec<CombatReceiveData>,
    defer_pass_transition: bool,
    defer_quest_hooks: bool,
) -> Option<CombatResponseDataMessageOneof> {
    let resp = handle_combat_request_inner(
        state,
        events,
        common.clone(),
        req,
        pack,
        defer_pass_transition,
        defer_quest_hooks,
    );
    if let Some(ref resp_msg) = resp {
        push_combat_response(pack, request_id, common, resp_msg.clone());
    }
    resp
}

fn handle_combat_request_inner(
    state: &mut State,
    events: &mut EventQueue,
    common: Option<CombatCommon>,
    req: CombatRequestDataMessageOneof,
    pack: &mut Vec<CombatReceiveData>,
    defer_pass_transition: bool,
    defer_quest_hooks: bool,
) -> Option<CombatResponseDataMessageOneof> {
    use CombatRequestDataMessageOneof as Req;
    use CombatResponseDataMessageOneof as Resp;

    let resp: CombatResponseDataMessageOneof = match req {
        Req::SkillRequest(r) => Resp::SkillResponse(skill::handle_skill_request(r)),
        Req::UseSkillRequest(r) => Resp::UseSkillResponse(skill::handle_use_skill_request(
            state,
            events,
            common.clone(),
            r,
        )),
        Req::EndSkillRequest(r) => {
            Resp::EndSkillResponse(skill::handle_end_skill_request(state, common.clone(), r))
        }
        Req::CharacterAttachRequest(r) => Resp::CharacterAttachResponse(
            attach::handle_character_attach_request(state, common.clone(), r, pack),
        ),
        Req::CharacterDetachRequest(r) => Resp::CharacterDetachResponse(
            attach::handle_character_detach_request(state, common.clone(), r, pack),
        ),
        Req::ExecuteQteRequest(r) => Resp::ExecuteQteResponse(
            combat_envelope_handlers::handle_execute_qte_request(r, common.clone(), pack),
        ),
        Req::ChangeSummonEntityStateRequest(r) => Resp::ChangeSummonEntityStateResponse(
            combat_envelope_handlers::handle_change_summon_entity_state_request(state, r),
        ),
        Req::GameplayCueRequest(r) => Resp::GameplayCueResponse(
            combat_envelope_handlers::handle_gameplay_cue_request_with_state(
                state,
                common.clone(),
                pack,
                r,
            ),
        ),
        Req::CaughtRequest(r) => {
            Resp::CaughtResponse(combat_envelope_handlers::handle_caught_request(r))
        }
        Req::MaterialRequest(r) => {
            Resp::MaterialResponse(combat_envelope_handlers::handle_material_request(r))
        }
        Req::BoneVisibleChangeRequest(r) => Resp::BoneVisibleChangeResponse(
            combat_envelope_handlers::handle_bone_visible_change_request(r),
        ),
        Req::ModifyBulletParamsRequest(r) => Resp::ModifyBulletParamsResponse(
            combat_envelope_handlers::handle_modify_bullet_params_request(r),
        ),
        Req::AnimationStateChangedRequest(r) => Resp::AnimationStateChangedResponse(
            combat_envelope_handlers::handle_animation_state_changed_request(r),
        ),
        Req::AnimationStateInitRequest(r) => Resp::AnimationStateInitResponse(
            combat_envelope_handlers::handle_animation_state_init_request(r),
        ),
        Req::EntityStaticHookMoveRequest(r) => Resp::EntityStaticHookMoveResponse(
            combat_envelope_handlers::handle_entity_static_hook_move_request(r),
        ),
        Req::AiBlackboardsRequest(r) => Resp::AiBlackboardsResponse(
            combat_envelope_handlers::handle_ai_blackboards_request_with_state(
                state,
                common.as_ref(),
                r,
            ),
        ),
        Req::AiBlackboardCdRequest(r) => Resp::AiBlackboardCdResponse(
            combat_envelope_handlers::handle_ai_blackboard_cd_request_with_pack(
                common.clone(),
                pack,
                r,
            ),
        ),
        Req::ToughCalcExtraRatioChangeRequest(r) => Resp::ToughCalcExtraRatioChangeResponse(
            combat_envelope_handlers::handle_tough_calc_extra_ratio_change_request(r),
        ),
        Req::UseSkillFailRequest(r) => {
            Resp::UseSkillFailResponse(combat_envelope_handlers::handle_use_skill_fail_request(r))
        }
        Req::EnterViewDirectionRequest(r) => Resp::EnterViewDirectionResponse(
            combat_envelope_handlers::handle_enter_view_direction_request(r),
        ),
        Req::ExitViewDirectionRequest(r) => Resp::ExitViewDirectionResponse(
            combat_envelope_handlers::handle_exit_view_direction_request(r),
        ),
        Req::InterruptSkillInDelayRequest(r) => Resp::InterruptSkillInDelayResponse(
            combat_envelope_handlers::handle_interrupt_skill_in_delay_request(r),
        ),
        Req::TriggerExitSkillRequest(r) => Resp::TriggerExitSkillResponse(
            combat_envelope_handlers::handle_trigger_exit_skill_request(r),
        ),
        Req::BuffEffectRequest(r) => {
            Resp::BuffEffectResponse(combat_envelope_handlers::handle_buff_effect_request(r))
        }
        Req::DrownEndTeleportRequest(_r) => {
            state.dismount_active_vehicle();
            Resp::DrownEndTeleportResponse(
                combat_envelope_handlers::handle_drown_end_teleport_request(_r),
            )
        }
        Req::RTimeStopRequest(r) => Resp::RTimeStopResponse(
            combat_envelope_handlers::handle_r_time_stop_request_with_state(state, r),
        ),
        Req::RTimeStopInstRequest(r) => Resp::RTimeStopInstResponse(
            combat_envelope_handlers::handle_r_time_stop_inst_request_with_state(state, r),
        ),
        Req::TsAnimNotifyStateAbsoluteTimeStopRequest(r) => {
            Resp::TsAnimNotifyStateAbsoluteTimeStopResponse(
                combat_envelope_handlers::handle_ts_anim_stop_request_with_state(state, r),
            )
        }
        Req::RoleTagChangeRequest(r) => Resp::RoleTagChangeResponse(
            combat_envelope_handlers::handle_role_tag_change_request_with_state(
                state,
                events,
                common.as_ref(),
                pack,
                r,
            ),
        ),
        Req::CreateBulletRequest(r) => {
            Resp::CreateBulletResponse(combat_envelope_handlers::handle_create_bullet_request(r))
        }
        Req::DestroyBulletRequest(r) => {
            Resp::DestroyBulletResponse(combat_envelope_handlers::handle_destroy_bullet_request(r))
        }
        Req::ANStartRequest(r) => {
            Resp::ANStartResponse(combat_envelope_handlers::handle_an_start_request(r))
        }
        Req::ClientCurrentRoleReportRequest(r) => Resp::ClientCurrentRoleReportResponse(
            combat_envelope_handlers::handle_client_current_role_report_request_with_state(
                state, r,
            ),
        ),
        Req::GaSwitchCommonEnemyProCampRequest(r) => Resp::GaSwitchCommonEnemyProCampResponse(
            combat_envelope_handlers::handle_ga_switch_enemy_camp_request(r),
        ),
        Req::SwitchRoleRequest(r) => {
            Resp::SwitchRoleResponse(super::role::handle_switch_role_request(state, r))
        }
        Req::DamageExecuteRequest(r) => Resp::DamageExecuteResponse(
            damage::handle_damage_execute_request_with_defer(
                state,
                events,
                pack,
                r,
                defer_quest_hooks,
            ),
        ),
        Req::FragileChangeRequest(r) => Resp::FragileChangeResponse(
            damage::handle_fragile_change_request(state, common.as_ref(), pack, r),
        ),
        Req::DrownRequest(r) => {
            Resp::DrownResponse(damage::handle_drown_request(state, events, common.as_ref(), pack, r))
        }
        Req::MonsterDrownRequest(r) => Resp::MonsterDrownResponse(
            damage::handle_monster_drown_request_with_defer(
                state,
                events,
                common.as_ref(),
                pack,
                r,
                defer_quest_hooks,
            ),
        ),
        Req::MonsterBoomRequest(r) => Resp::MonsterBoomResponse(
            damage::handle_monster_boom_request_with_defer(
                state,
                events,
                common.as_ref(),
                pack,
                r,
                defer_quest_hooks,
            ),
        ),
        Req::OrderApplyBuffRequest(r) => Resp::OrderApplyBuffResponse(
            buff::handle_order_apply_buff_request(state, events, common.as_ref(), pack, r),
        ),
        Req::ApplyGameplayEffectRequest(r) => Resp::ApplyGameplayEffectResponse(
            buff::handle_apply_gameplay_effect_request(state, events, common.as_ref(), pack, r),
        ),
        Req::OrderRemoveBuffRequest(r) => Resp::OrderRemoveBuffResponse(
            buff::handle_order_remove_buff_request(state, events, common.as_ref(), pack, r),
        ),
        Req::OrderRemoveBuffByTagsRequest(r) => Resp::OrderRemoveBuffByTagsResponse(
            buff::handle_order_remove_buff_by_tags_request(state, events, common.as_ref(), pack, r),
        ),
        Req::RemoveGameplayEffectRequest(r) => Resp::RemoveGameplayEffectResponse(
            buff::handle_remove_gameplay_effect_request(state, events, common.as_ref(), pack, r),
        ),
        Req::ActivateBuffRequest(r) => Resp::ActivateBuffResponse(
            buff::handle_activate_buff_request(state, events, common.as_ref(), pack, r),
        ),
        Req::BuffStackCountRequest(r) => Resp::BuffStackCountResponse(
            buff::handle_buff_stack_count_request(state, events, common.as_ref(), pack, r),
        ),
        Req::PassiveSkillAddRequest(r) => Resp::PassiveSkillAddResponse(
            buff::handle_passive_skill_add_request(state, common.as_ref(), pack, r),
        ),
        Req::PassiveSkillRemoveRequest(r) => Resp::PassiveSkillRemoveResponse(
            buff::handle_passive_skill_remove_request(state, common.as_ref(), pack, r),
        ),
        Req::HitRequest(r) => {
            let common_eid = common.as_ref().map(|c| c.EntityId).filter(|&id| id != 0);
            if let Some(eid) = common_eid {
                fsm::apply_hit_to_entity_fsm(state, events, eid, pack, r.HitInfo.as_ref());
            }
            let hit_info = r.HitInfo.clone();
            let resp = fsm::handle_hit_request(common.as_ref(), pack, r);
            super::combat_sync::maybe_apply_hit_info_to_puzzle_target(
                state,
                events,
                common_eid.unwrap_or(0),
                hit_info.as_ref(),
            );
            Resp::HitResponse(resp)
        }
        Req::HitEndRequest(r) => {
            Resp::HitEndResponse(fsm::handle_hit_end_request(state, events, r))
        }
        Req::SwitchCharacterStateRequest(r) => Resp::SwitchCharacterStateResponse(
            fsm::handle_switch_character_state_request(state, events, common.as_ref(), pack, r),
        ),
        Req::EntityIsVisibleRequest(r) => Resp::EntityIsVisibleResponse(
            fsm::handle_entity_is_visible_request(state, common.as_ref(), pack, r),
        ),
        Req::ActorVisibleRequest(r) => Resp::ActorVisibleResponse(
            fsm::handle_actor_visible_request(state, common.as_ref(), pack, r),
        ),
        Req::PartUpdateRequest(r) => Resp::PartUpdateResponse(fsm::handle_part_update_request(
            state,
            events,
            common.as_ref(),
            pack,
            r,
        )),
        Req::AnimationGameplayTagRequest(r) => Resp::AnimationGameplayTagResponse(
            fsm::handle_animation_gameplay_tag_request(state, events, common.as_ref(), pack, r),
        ),
        Req::ChangeStateRequest(r) => Resp::ChangeStateResponse(
            fsm::handle_change_state_request_with_defer(
                state,
                events,
                common.as_ref(),
                pack,
                r,
                defer_quest_hooks,
            ),
        ),
        Req::ChangeStateConfirmRequest(r) => Resp::ChangeStateConfirmResponse(
            fsm::handle_change_state_confirm_request_with_defer(
                state,
                events,
                common.as_ref(),
                pack,
                r,
                defer_quest_hooks,
            ),
        ),
        Req::FsmConditionPassRequest(r) => Resp::FsmConditionPassResponse(
            fsm::handle_fsm_condition_pass_request_with_defer(
                state,
                events,
                common.as_ref(),
                pack,
                r,
                defer_pass_transition,
            ),
        ),
        Req::FsmStateBehaviorRequest(r) => {
            Resp::FsmStateBehaviorResponse(fsm::handle_fsm_state_behavior_request(
                state,
                common.as_ref(),
                r,
            ))
        }
        Req::FsmPlayMontageRequest(r) => {
            if let Some(eid) = common.as_ref().map(|c| c.EntityId).filter(|&id| id != 0)
                && (!r.MontageName.is_empty() || r.MontagePathHash != 0)
            {
                let mname = if r.MontageName.is_empty() {
                    format!("hash:{}", r.MontagePathHash)
                } else {
                    String::from_utf8_lossy(&r.MontageName).into_owned()
                };
                fsm::apply_montage_to_entity_fsm(state, events, eid, &mname, pack);
            }
            Resp::FsmPlayMontageResponse(fsm::handle_fsm_play_montage_request(common.as_ref(), r))
        }
        Req::AiHateRequest(r) => Resp::AiHateResponse(fsm::handle_ai_hate_request_with_defer(
            state,
            events,
            common.as_ref(),
            pack,
            r,
            defer_pass_transition,
            defer_quest_hooks,
        )),
        Req::AiInformationRequest(r) => {
            Resp::AiInformationResponse(fsm::handle_ai_information_request_with_defer(
                state,
                events,
                common.as_ref(),
                pack,
                r,
                defer_pass_transition,
                defer_quest_hooks,
            ))
        }
        Req::LogicStateInitRequest(r) => Resp::LogicStateInitResponse(
            fsm::handle_logic_state_init_request(state, events, common.as_ref(), pack, r),
        ),
        Req::SwitchLogicStateRequest(r) => Resp::SwitchLogicStateResponse(
            fsm::handle_switch_logic_state_request_with_defer(
                state,
                events,
                common.as_ref(),
                pack,
                r,
                defer_quest_hooks,
            ),
        ),
        Req::BattleStateChangeRequest(r) => Resp::BattleStateChangeResponse(
            fsm::handle_battle_state_change_request(state, events, common.as_ref(), pack, r),
        ),
        // Protobuf sentinel variant; has no response payload (matches combat.zig:196).
        // Exhaustive match (no `_ =>`) ensures any future CombatRequest variant fails to compile
        // until explicitly handled instead of being dropped silently.
        Req::CombatMaxCaseMessageRequest(_) => return None,
    };

    Some(resp)
}

fn collect_followup_change_requests(
    data: &[sonoro_proto::pb::CombatSendData],
) -> Vec<(usize, i64, i32)> {
    data.iter()
        .enumerate()
        .filter_map(|(idx, send_data)| {
            let Some(CombatSendDataMessageOneof::Request(sub_req)) = &send_data.Message else {
                return None;
            };
            let Some(CombatRequestDataMessageOneof::ChangeStateRequest(chg)) = &sub_req.Message else {
                return None;
            };
            let eid = sub_req.CombatCommon.as_ref().map_or(0, |c| c.EntityId);
            (eid != 0).then_some((idx, eid, chg.FsmId))
        })
        .collect()
}

fn collect_followup_pass_updates(
    data: &[sonoro_proto::pb::CombatSendData],
) -> Vec<(usize, i64, i32)> {
    data.iter()
        .enumerate()
        .filter_map(|(idx, send_data)| match &send_data.Message {
            Some(CombatSendDataMessageOneof::Push(push)) => {
                let Some(CombatPushDataMessageOneof::FsmConditionPassPush(p)) = &push.Message
                else {
                    return None;
                };
                let eid = push.CombatCommon.as_ref().map_or(0, |c| c.EntityId);
                (eid != 0).then_some((idx, eid, p.FsmId))
            }
            Some(CombatSendDataMessageOneof::Request(sub_req)) => {
                let Some(CombatRequestDataMessageOneof::FsmConditionPassRequest(r)) =
                    &sub_req.Message
                else {
                    return None;
                };
                let eid = sub_req.CombatCommon.as_ref().map_or(0, |c| c.EntityId);
                (eid != 0).then_some((idx, eid, r.FsmId))
            }
            None => None,
        })
        .collect()
}

fn has_followup_change_for(
    state: &State,
    followups: &[(usize, i64, i32)],
    idx: usize,
    common: Option<&CombatCommon>,
    fsm_id: i32,
) -> bool {
    let Some(target_id) = common.map(|c| c.EntityId).filter(|&id| id != 0) else {
        return false;
    };
    let canonical_req = state
        .scene
        .as_ref()
        .and_then(|s| s.entity(target_id))
        .and_then(|st| st.fsm.as_ref())
        .map_or(fsm_id, |f| f.graph.canonical_state(fsm_id));
    followups.iter().any(|&(chg_idx, chg_eid, chg_fsm)| {
        if chg_idx <= idx || chg_eid != target_id {
            return false;
        }
        if chg_fsm == fsm_id {
            return true;
        }
        state
            .scene
            .as_ref()
            .and_then(|s| s.entity(target_id))
            .and_then(|st| st.fsm.as_ref())
            .is_some_and(|f| f.graph.canonical_state(chg_fsm) == canonical_req)
    })
}

fn has_any_followup_change_for_entity(
    followups: &[(usize, i64, i32)],
    idx: usize,
    common: Option<&CombatCommon>,
) -> bool {
    let Some(target_id) = common.map(|c| c.EntityId).filter(|&id| id != 0) else {
        return false;
    };
    followups
        .iter()
        .any(|&(chg_idx, chg_eid, _)| chg_idx > idx && chg_eid == target_id)
}

pub fn handle_combat_send_pack_request(
    state: &mut State,
    events: &mut EventQueue,
    req: CombatSendPackRequest,
) -> Result<CombatSendPackResponse, String> {
    let mut receive_data_pack = Vec::new();
    let has_coop_peers = state
        .coop_service
        .as_ref()
        .is_some_and(|c| c.has_room_peers(state.player_id));
    let mut coop_extra_pack = Vec::new();
    let followup_changes = collect_followup_change_requests(&req.Data);
    let followup_passes = collect_followup_pass_updates(&req.Data);
    for (idx, send_data) in req.Data.into_iter().enumerate() {
        match send_data.Message {
            Some(CombatSendDataMessageOneof::Push(push)) => {
                if let Some(msg) = push.Message {
                    let coop_notify = if has_coop_peers {
                        coop_notify_for_push(&msg, push.CombatCommon.as_ref())
                    } else {
                        None
                    };
                    let defer = match &msg {
                        CombatPushDataMessageOneof::FsmConditionPassPush(p) => {
                            has_followup_change_for(
                                state,
                                &followup_changes,
                                idx,
                                push.CombatCommon.as_ref(),
                                p.FsmId,
                            ) || has_followup_change_for(
                                state,
                                &followup_passes,
                                idx,
                                push.CombatCommon.as_ref(),
                                p.FsmId,
                            )
                        }
                        CombatPushDataMessageOneof::AiHatePush(_)
                        | CombatPushDataMessageOneof::AiInformationPush(_) => {
                            has_any_followup_change_for_entity(
                                &followup_changes,
                                idx,
                                push.CombatCommon.as_ref(),
                            )
                        }
                        _ => false,
                    };
                    handle_combat_push(
                        state,
                        events,
                        push.CombatCommon.clone(),
                        msg,
                        &mut receive_data_pack,
                        defer,
                        true,
                    );
                    if let Some(n) = coop_notify {
                        push_combat_notify(&mut coop_extra_pack, push.CombatCommon, n);
                    }
                }
            }
            Some(CombatSendDataMessageOneof::Request(sub_req)) => {
                if let Some(msg) = sub_req.Message {
                    let defer = match &msg {
                        CombatRequestDataMessageOneof::FsmConditionPassRequest(r) => {
                            has_followup_change_for(
                                state,
                                &followup_changes,
                                idx,
                                sub_req.CombatCommon.as_ref(),
                                r.FsmId,
                            ) || has_followup_change_for(
                                state,
                                &followup_passes,
                                idx,
                                sub_req.CombatCommon.as_ref(),
                                r.FsmId,
                            )
                        }
                        CombatRequestDataMessageOneof::AiHateRequest(_)
                        | CombatRequestDataMessageOneof::AiInformationRequest(_) => {
                            has_any_followup_change_for_entity(
                                &followup_changes,
                                idx,
                                sub_req.CombatCommon.as_ref(),
                            )
                        }
                        _ => false,
                    };
                    let common_for_coop = sub_req.CombatCommon.clone();
                    let req_for_coop = has_coop_peers.then(|| msg.clone());
                    let resp = handle_combat_request(
                        state,
                        events,
                        sub_req.RequestId,
                        sub_req.CombatCommon,
                        msg,
                        &mut receive_data_pack,
                        defer,
                        true,
                    );
                    if let Some(ref req_ref) = req_for_coop
                        && let Some(n) = coop_notify_for_request(
                            req_ref,
                            common_for_coop.as_ref(),
                            resp.as_ref(),
                        )
                    {
                        push_combat_notify(&mut coop_extra_pack, common_for_coop, n);
                    }
                }
            }
            None => {}
        }
    }

    if let Some(coop) = state.coop_service.as_ref() {
        let mut coop_data: Vec<CombatReceiveData> = receive_data_pack
            .iter()
            .filter(|d| {
                matches!(
                    d.Message,
                    Some(CombatReceiveDataMessageOneof::CombatNotifyData(_))
                )
            })
            .cloned()
            .collect();
        coop_data.extend(coop_extra_pack);
        if !coop_data.is_empty() {
            coop.broadcast_room_except(
                state.player_id,
                CombatReceivePackNotify::MSG_ID,
                &CombatReceivePackNotify { Data: coop_data },
            );
        }
    }
    let resp = Ok(CombatSendPackResponse {
        ErrorCode: Some(ErrorCode::Success),
        ReceivePackNotify: Some(CombatReceivePackNotify {
            Data: receive_data_pack,
        }),
    });
    if let Some(scene) = state.scene.as_mut()
        && !scene.pending_killed_removals.is_empty()
    {
        let mut remove_infos = Vec::new();
        scene.flush_due_killed_removals(&state.fs, now_millis(), &mut remove_infos);
        let filtered = scene.filter_client_entity_removes(remove_infos);
        if !filtered.is_empty() {
            let _ = state.conn.push_msg(
                EntityRemoveNotify::MSG_ID,
                &EntityRemoveNotify {
                    IsRemove: true,
                    RemoveInfos: filtered,
                },
            );
        }
    }
    resp
}
