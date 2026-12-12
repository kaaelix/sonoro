use std::time::{SystemTime, UNIX_EPOCH};

use sonoro_gamesv_logic::component::entity::small::{ConfigType, EntityType};
use sonoro_gamesv_logic::event_queue::EventQueue;
use sonoro_gamesv_logic::events::{BuffAdditionEntry, Event};
use sonoro_gamesv_logic::fsm::types::wake_reason;
use sonoro_gamesv_logic::handlers::buff as buff_handlers;
use sonoro_gamesv_logic::helpers::{
    attributes::{self, AttributeChangeType, AttributeValueType},
    buff as buff_helper, damage as damage_helper, gameplay_tags,
    level_play::{self, LevelPlayContext},
    quest_engine, role as role_helper,
};
use sonoro_gamesv_logic::scene::Scene;
use sonoro_proto::enums::{EAttributeType, ErrorCode, LivingStatus};
use sonoro_proto::pb::{
    CombatCommon, CombatNotifyData, CombatNotifyDataMessageOneof, CombatReceiveData,
    CombatReceiveDataMessageOneof, DamageExecuteRequest, DamageExecuteResponse, DrownNotify,
    DrownPush, DrownRequest, DrownResponse, EntityLivingStatusNotify, FragileChangeRequest,
    FragileChangeResponse, HitEndPush, MonsterBoomPush, MonsterBoomRequest, MonsterBoomResponse,
    MonsterDrownPush, MonsterDrownRequest, MonsterDrownResponse, RoleGoDownNotify, RoleGoDownPush,
};

use super::State;

const KILLED_MONSTER_REMOVAL_DELAY_MS: i64 = 1800;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn active_player_role_entity_id(scene: &Scene, common: Option<&CombatCommon>) -> Option<i64> {
    if let Some(c) = common
        && c.EntityId != 0
    {
        return Some(c.EntityId);
    }
    let f_idx = usize::try_from(scene.formation_info.cur_formation).ok()?;
    let form = scene.formation_info.formations.get(f_idx)?;
    form.roles
        .iter()
        .flatten()
        .find(|slot| slot.role_id == form.cur_role && slot.entity_id != 0)
        .map(|slot| slot.entity_id)
}

fn persist_role_hp(
    state: &mut State,
    events: &mut EventQueue,
    entity_id: i64,
    immediate_save: bool,
) -> bool {
    let Some((config_id, cur_hp)) = state.scene.as_ref().and_then(|scene| {
        let storage = scene.entity(entity_id)?;
        if storage.config.entity_type != EntityType::Player
            || storage.config.config_type != ConfigType::Character
        {
            return None;
        }
        let attr = storage.attribute.as_ref()?;
        let life = attributes::get_attr_value(attr, EAttributeType::Life).max(0);
        Some((storage.config.config_id, life))
    }) else {
        return false;
    };

    if let Some(role_info) = state.player_components.role.role_map.get_mut(&config_id)
        && role_info.current_hp != Some(cur_hp)
    {
        role_info.current_hp = Some(cur_hp);
        events.enqueue(Event::RoleInfoModified {
            player_id: state.player_id,
            role_id: config_id,
        });
        if immediate_save
            && !state.player_components.role.is_trial_role(config_id)
        {
            state.dirty_saves.mark_role_dirty(config_id);
        }
        return true;
    }
    false
}

fn notify_or_defer_non_player_entity_killed(
    state: &mut State,
    events: &mut EventQueue,
    eid: i64,
    defer_quest_hooks: bool,
) {
    if defer_quest_hooks {
        events.enqueue(Event::CombatEntityKilled { entity_id: eid });
    } else {
        let mut qctx = state.quest_context(events);
        if let Err(err) = quest_engine::events::on_entity_killed(&mut qctx, eid, None) {
            tracing::warn!(target: "damage", "on_entity_killed failed: {err}");
        }
        if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(&mut qctx)
            && let Err(err) = level_play::on_entity_killed_with_conditions(&mut lp_ctx, eid, None)
        {
            tracing::warn!(target: "level_play", "on_entity_killed failed: {err}");
        }
    }
    if let Some(scene) = state.scene.as_mut() {
        scene.queue_killed_monster_removal_at(eid, now_ms() + KILLED_MONSTER_REMOVAL_DELAY_MS);
    }
}

pub fn handle_damage_execute_request(
    state: &mut State,
    events: &mut EventQueue,
    receive_data_pack: &mut Vec<CombatReceiveData>,
    req: DamageExecuteRequest,
) -> DamageExecuteResponse {
    handle_damage_execute_request_with_defer(state, events, receive_data_pack, req, false)
}

pub fn handle_damage_execute_request_with_defer(
    state: &mut State,
    events: &mut EventQueue,
    receive_data_pack: &mut Vec<CombatReceiveData>,
    req: DamageExecuteRequest,
    defer_quest_hooks: bool,
) -> DamageExecuteResponse {
    if req.TargetEntityId > 0
        && state
            .scene
            .as_ref()
            .and_then(|s| s.entity(req.TargetEntityId))
            .is_some_and(|e| e.attribute.is_none())
    {
        super::combat_sync::maybe_apply_combat_damage_to_puzzle_target(
            state,
            events,
            req.TargetEntityId,
            req.DamageId,
        );
    }
    let Some(damage) = state
        .assets
        .tables
        .damage
        .get_data_by_id(&req.DamageId)
        .map(|d| d.into_owned())
    else {
        return DamageExecuteResponse {
            ErrorCode: Some(ErrorCode::ErrConfDamageNotFound),
            ..Default::default()
        };
    };

    let (execute_data, target_info) = {
        let Some(scene) = state.scene.as_mut() else {
            return DamageExecuteResponse {
                ErrorCode: Some(ErrorCode::InternalError),
                ..Default::default()
            };
        };
        let execute_data = damage_helper::damage_entity(
            receive_data_pack,
            &req,
            &damage,
            &state.assets,
            scene,
            Some(&mut state.buff_timers),
        );
        let target_info = scene.entity(execute_data.TargetEntityId).map(|storage| {
            let hp_ratio = storage.attribute.as_ref().map(|attr| {
                let cur_hp = attributes::get_attr_value(attr, EAttributeType::Life).max(0) as f32;
                let cur_max = attributes::get_attr_value(attr, EAttributeType::LifeMax);
                let base_max = attr
                    .attributes
                    .get(sonoro_proto::wire::PbEnum::to_i32(EAttributeType::LifeMax) as usize)
                    .map_or(1, |a| a.base);
                let max_hp = cur_max.max(base_max).max(1) as f32;
                cur_hp / max_hp
            });
            (
                storage.config.entity_type,
                storage.config.config_type,
                storage.config.config_id,
                hp_ratio,
            )
        });
        (execute_data, target_info)
    };

    apply_tune_break_buffs(state, events, &execute_data);

    if let Some((entity_type, config_type, _cfg_id, hp_ratio)) = target_info {
        let target_is_player = entity_type == EntityType::Player;
        if target_is_player && config_type == ConfigType::Character {
            let _ = persist_role_hp(
                state,
                events,
                execute_data.TargetEntityId,
                execute_data.KilledTarget,
            );
            if execute_data.KilledTarget {
                let formation_id = state
                    .scene
                    .as_ref()
                    .map_or(0, |s| s.formation_info.cur_formation);
                events.enqueue(Event::UpdateFormations {
                    player_id: state.player_id,
                    formation_id,
                    role_ids: Vec::new(),
                });
                events.enqueue(Event::PlayerCharacterKilled {
                    entity_id: execute_data.TargetEntityId,
                });
            }
        }

        if execute_data.KilledTarget && !target_is_player {
            notify_or_defer_non_player_entity_killed(
                state,
                events,
                execute_data.TargetEntityId,
                defer_quest_hooks,
            );
        } else if !execute_data.KilledTarget
            && let Some(ratio) = hp_ratio
        {
            if defer_quest_hooks {
                events.enqueue(Event::CombatEntityHit {
                    entity_id: execute_data.TargetEntityId,
                    hp_ratio: ratio,
                });
            } else {
                let mut qctx = state.quest_context(events);
                if let Err(err) = quest_engine::events::on_entity_hit(
                    &mut qctx,
                    execute_data.TargetEntityId,
                    ratio,
                ) {
                    tracing::warn!(target: "damage", "on_entity_hit failed: {err}");
                }
            }
        }
    }

    DamageExecuteResponse {
        ErrorCode: Some(ErrorCode::Success),
        AttackerEntityId: execute_data.AttackerEntityId,
        TargetEntityId: execute_data.TargetEntityId,
        Damage: execute_data.Damage,
        PartIndex: execute_data.PartIndex,
        IsCrit: execute_data.IsCrit,
        KilledTarget: execute_data.KilledTarget,
        ShieldCoverDamage: execute_data.ShieldCoverDamage,
        ImmuneType: execute_data.ImmuneType,
        ElementType: execute_data.ElementType,
        ChangeLife: execute_data.ChangeLife,
        ChangeWeakness: execute_data.ChangeWeakness,
        ..Default::default()
    }
}

fn apply_tune_break_buffs(
    state: &mut State,
    events: &mut EventQueue,
    execute_data: &sonoro_proto::pb::DamageExecuteNotify,
) {
    if execute_data.KilledTarget {
        return;
    }
    let Some(scene) = state.scene.as_mut() else {
        return;
    };
    let Some(target_handle) = scene.entity_handle(execute_data.TargetEntityId) else {
        return;
    };
    if scene.entities[target_handle.index].config.entity_type != EntityType::Monster {
        return;
    }
    let attacker_handle = scene
        .entity_handle(execute_data.AttackerEntityId)
        .unwrap_or(target_handle);

    let full_tid = gameplay_tags::id_from_name(
        &state.assets.tables.gameplay_tag_remap,
        damage_helper::TAG_WEAKNESS_FULL,
    );
    let break_tid = gameplay_tags::id_from_name(
        &state.assets.tables.gameplay_tag_remap,
        damage_helper::TAG_WEAKNESS_BREAK,
    );
    let cd_tid = gameplay_tags::id_from_name(
        &state.assets.tables.gameplay_tag_remap,
        damage_helper::TAG_WEAKNESS_CD,
    );
    let lock_tid = gameplay_tags::id_from_name(
        &state.assets.tables.gameplay_tag_remap,
        damage_helper::TAG_WEAKNESS_LOCK,
    );

    let buff_to_add = {
        let storage = &scene.entities[target_handle.index];
        if execute_data.ChangeWeakness == 1 {
            Some(damage_helper::tune_break_cooldown_buff_id(
                &state.assets,
                scene.instance_id,
                storage,
            ))
        } else {
            let has_state_tag = damage_helper::entity_has_gameplay_tag(
                storage,
                &state.assets,
                full_tid,
            ) || damage_helper::entity_has_gameplay_tag(
                storage,
                &state.assets,
                break_tid,
            ) || damage_helper::entity_has_gameplay_tag(
                storage,
                &state.assets,
                cd_tid,
            ) || damage_helper::entity_has_gameplay_tag(
                storage,
                &state.assets,
                lock_tid,
            );
            let filled = !has_state_tag
                && storage.attribute.as_ref().is_some_and(|attr| {
                    let max_w = attributes::get_attr_value(attr, EAttributeType::WeaknessBuildUpMax);
                    let cur_w = attributes::get_attr_value(attr, EAttributeType::WeaknessBuildUp);
                    max_w > 0 && cur_w >= max_w
                });
            filled.then_some(damage_helper::BUFF_AUTO_WEAKNESS)
        }
    };

    if let Some(buff_id) = buff_to_add {
        buff_handlers::add_buff_to_entity(
            &mut state.conn,
            events,
            scene,
            &mut state.buff_timers,
            &state.assets,
            target_handle,
            attacker_handle,
            &[BuffAdditionEntry {
                id: buff_id,
                is_active: true,
                stack_count: 1,
                duration_seconds: None,
                fsm_bind_source: None,
                client_handle: None,
                message_id: -1,
                skill_id: 0,
                level: 1,
                notify_client: true,
            }],
        );
    }
}

pub fn handle_hit_end_push(state: &mut State, _events: &mut EventQueue, push: HitEndPush) {
    let eid = if push.TargetId != 0 {
        push.TargetId
    } else {
        push.CombatCommon.as_ref().map_or(0, |c| c.EntityId)
    };
    if eid == 0 {
        return;
    }
    if let Some(scene) = state.scene.as_mut()
        && scene.net_id_map.contains_key(&eid)
    {
        scene.mark_fsm_dirty(eid, wake_reason::SKILL_END | wake_reason::STATE);
    }
}

pub fn handle_fragile_change_request(
    state: &mut State,
    common: Option<&CombatCommon>,
    receive_data_pack: &mut Vec<CombatReceiveData>,
    req: FragileChangeRequest,
) -> FragileChangeResponse {
    let eid = if req.EntityId != 0 {
        req.EntityId
    } else {
        common.map_or(0, |c| c.EntityId)
    };
    if eid != 0
        && let Some(scene) = state.scene.as_mut()
    {
        let changed = if let Some(&idx) = scene.net_id_map.get(&eid)
            && let Some(attr) = scene.entities[idx].attribute.as_mut()
        {
            let target_val = if req.Flag {
                0
            } else {
                attributes::get_attr_value(attr, EAttributeType::ToughMax).max(0)
            };
            let cur_tough = attributes::get_attr_value(attr, EAttributeType::Tough);
            if (req.Flag && cur_tough > 0) || (!req.Flag && cur_tough <= 0 && target_val > 0) {
                let ch = attributes::change_attr(
                    attr,
                    EAttributeType::Tough,
                    AttributeChangeType::Override,
                    AttributeValueType::Current,
                    target_val,
                );
                if !ch.is_empty() {
                    attributes::generate_attr_messages(receive_data_pack, eid, attr, &ch);
                    true
                } else {
                    false
                }
            } else {
                false
            }
        } else {
            false
        };
        if changed {
            scene.mark_fsm_dirty(eid, wake_reason::ATTRIBUTE);
            state.dirty_saves.mark_entity_dirty(eid);
        }
    }
    FragileChangeResponse {
        ErrorCode: Some(ErrorCode::Success),
    }
}

fn handle_drown_impl(
    state: &mut State,
    events: &mut EventQueue,
    common: Option<&CombatCommon>,
    receive_data_pack: &mut Vec<CombatReceiveData>,
) {
    let (eid, killed) = {
        let Some(scene) = state.scene.as_mut() else {
            return;
        };
        let Some(eid) = active_player_role_entity_id(scene, common) else {
            return;
        };
        let Some(&idx) = scene.net_id_map.get(&eid) else {
            return;
        };
        let Some(after_hp) = scene.entities[idx].attribute.as_mut().and_then(|attr| {
            let max_hp = attributes::get_attr_value(attr, EAttributeType::LifeMax).max(1);
            let cur_hp = attributes::get_attr_value(attr, EAttributeType::Life);
            if cur_hp <= 0 {
                return None;
            }
            let drown_dmg = (max_hp / 10).max(1);
            let change = attributes::change_attr(
                attr,
                EAttributeType::Life,
                AttributeChangeType::Delta,
                AttributeValueType::Current,
                -drown_dmg,
            );
            attributes::generate_attr_messages(receive_data_pack, eid, attr, &change);
            Some(attributes::get_attr_value(attr, EAttributeType::Life))
        }) else {
            return;
        };

        scene.mark_fsm_dirty(eid, wake_reason::ATTRIBUTE);
        let killed = after_hp <= 0;
        if killed {
            if scene.entities[idx].buffs.is_some() {
                let removed = buff_helper::handle_entity_death(
                    receive_data_pack,
                    scene,
                    &state.assets,
                    eid,
                );
                for hid in removed {
                    state.buff_timers.cancel_handle(eid, hid);
                }
            } else {
                scene.entities[idx].dead_notified = true;
                scene.set_battle_entity_active(eid, false);
                receive_data_pack.push(CombatReceiveData {
                    Message: Some(CombatReceiveDataMessageOneof::CombatNotifyData(
                        CombatNotifyData {
                            CombatCommon: Some(CombatCommon {
                                EntityId: eid,
                                ..Default::default()
                            }),
                            Message: Some(CombatNotifyDataMessageOneof::EntityLivingStatusNotify(
                                EntityLivingStatusNotify {
                                    Id: eid,
                                    LivingStatus: Some(LivingStatus::Dead),
                                    ..Default::default()
                                },
                            )),
                        },
                    )),
                });
            }
            let _ = scene.append_battle_state_notify(receive_data_pack);
        }
        receive_data_pack.push(CombatReceiveData {
            Message: Some(CombatReceiveDataMessageOneof::CombatNotifyData(
                CombatNotifyData {
                    CombatCommon: Some(CombatCommon {
                        EntityId: eid,
                        ..Default::default()
                    }),
                    Message: Some(CombatNotifyDataMessageOneof::DrownNotify(DrownNotify {})),
                },
            )),
        });
        (eid, killed)
    };

    persist_role_hp(state, events, eid, killed);
    if killed {
        let formation_id = state
            .scene
            .as_ref()
            .map_or(0, |s| s.formation_info.cur_formation);
        events.enqueue(Event::UpdateFormations {
            player_id: state.player_id,
            formation_id,
            role_ids: Vec::new(),
        });
        events.enqueue(Event::PlayerCharacterKilled { entity_id: eid });
    }
}

fn kill_entity_direct(
    state: &mut State,
    events: &mut EventQueue,
    eid: i64,
    receive_data_pack: &mut Vec<CombatReceiveData>,
    defer_quest_hooks: bool,
) {
    let cfg_opt = {
        let Some(scene) = state.scene.as_mut() else {
            return;
        };
        let Some(&idx) = scene.net_id_map.get(&eid) else {
            return;
        };
        if scene.entities[idx].dead_notified
            || scene.entities[idx]
                .attribute
                .as_ref()
                .is_some_and(|attr| attributes::get_attr_value(attr, EAttributeType::Life) <= 0)
        {
            return;
        }
        let cfg = scene.entities[idx].config;
        if let Some(attr) = scene.entities[idx].attribute.as_mut() {
            let _ = attributes::set_life_unconditional(attr, 0);
            attributes::generate_attr_messages(
                receive_data_pack,
                eid,
                attr,
                &[EAttributeType::Life],
            );
        }
        if scene.entities[idx].buffs.is_some() {
            let removed =
                buff_helper::handle_entity_death(receive_data_pack, scene, &state.assets, eid);
            for hid in removed {
                state.buff_timers.cancel_handle(eid, hid);
            }
        } else {
            scene.entities[idx].dead_notified = true;
            scene.set_battle_entity_active(eid, false);
            receive_data_pack.push(CombatReceiveData {
                Message: Some(CombatReceiveDataMessageOneof::CombatNotifyData(
                    CombatNotifyData {
                        CombatCommon: Some(CombatCommon {
                            EntityId: eid,
                            ..Default::default()
                        }),
                        Message: Some(CombatNotifyDataMessageOneof::EntityLivingStatusNotify(
                            EntityLivingStatusNotify {
                                Id: eid,
                                LivingStatus: Some(LivingStatus::Dead),
                                ..Default::default()
                            },
                        )),
                    },
                )),
            });
        }
        let _ = scene.append_battle_state_notify(receive_data_pack);
        Some(cfg)
    };

    let Some(cfg) = cfg_opt else {
        return;
    };
    if cfg.entity_type == EntityType::Player && cfg.config_type == ConfigType::Character {
        persist_role_hp(state, events, eid, true);
        let formation_id = state
            .scene
            .as_ref()
            .map_or(0, |s| s.formation_info.cur_formation);
        events.enqueue(Event::UpdateFormations {
            player_id: state.player_id,
            formation_id,
            role_ids: Vec::new(),
        });
        events.enqueue(Event::PlayerCharacterKilled { entity_id: eid });
    } else if cfg.entity_type != EntityType::Player {
        notify_or_defer_non_player_entity_killed(state, events, eid, defer_quest_hooks);
    }
}

pub fn handle_drown_request(
    state: &mut State,
    events: &mut EventQueue,
    common: Option<&CombatCommon>,
    receive_data_pack: &mut Vec<CombatReceiveData>,
    _req: DrownRequest,
) -> DrownResponse {
    handle_drown_impl(state, events, common, receive_data_pack);
    DrownResponse {
        ErrorCode: Some(ErrorCode::Success),
    }
}

pub fn handle_drown_push(
    state: &mut State,
    events: &mut EventQueue,
    common: Option<&CombatCommon>,
    receive_data_pack: &mut Vec<CombatReceiveData>,
    _push: DrownPush,
) {
    handle_drown_impl(state, events, common, receive_data_pack);
}

pub fn handle_monster_drown_request(
    state: &mut State,
    events: &mut EventQueue,
    common: Option<&CombatCommon>,
    receive_data_pack: &mut Vec<CombatReceiveData>,
    req: MonsterDrownRequest,
) -> MonsterDrownResponse {
    handle_monster_drown_request_with_defer(state, events, common, receive_data_pack, req, false)
}

pub fn handle_monster_drown_request_with_defer(
    state: &mut State,
    events: &mut EventQueue,
    common: Option<&CombatCommon>,
    receive_data_pack: &mut Vec<CombatReceiveData>,
    _req: MonsterDrownRequest,
    defer_quest_hooks: bool,
) -> MonsterDrownResponse {
    if let Some(c) = common
        && c.EntityId != 0
    {
        kill_entity_direct(state, events, c.EntityId, receive_data_pack, defer_quest_hooks);
    }
    MonsterDrownResponse {
        ErrorCode: Some(ErrorCode::Success),
    }
}

pub fn handle_monster_drown_push(
    state: &mut State,
    events: &mut EventQueue,
    common: Option<&CombatCommon>,
    receive_data_pack: &mut Vec<CombatReceiveData>,
    push: MonsterDrownPush,
) {
    handle_monster_drown_push_with_defer(state, events, common, receive_data_pack, push, false);
}

pub fn handle_monster_drown_push_with_defer(
    state: &mut State,
    events: &mut EventQueue,
    common: Option<&CombatCommon>,
    receive_data_pack: &mut Vec<CombatReceiveData>,
    _push: MonsterDrownPush,
    defer_quest_hooks: bool,
) {
    if let Some(c) = common
        && c.EntityId != 0
    {
        kill_entity_direct(state, events, c.EntityId, receive_data_pack, defer_quest_hooks);
    }
}

pub fn handle_monster_boom_request(
    state: &mut State,
    events: &mut EventQueue,
    common: Option<&CombatCommon>,
    receive_data_pack: &mut Vec<CombatReceiveData>,
    req: MonsterBoomRequest,
) -> MonsterBoomResponse {
    handle_monster_boom_request_with_defer(state, events, common, receive_data_pack, req, false)
}

pub fn handle_monster_boom_request_with_defer(
    state: &mut State,
    events: &mut EventQueue,
    common: Option<&CombatCommon>,
    receive_data_pack: &mut Vec<CombatReceiveData>,
    _req: MonsterBoomRequest,
    defer_quest_hooks: bool,
) -> MonsterBoomResponse {
    if let Some(c) = common
        && c.EntityId != 0
    {
        kill_entity_direct(state, events, c.EntityId, receive_data_pack, defer_quest_hooks);
    }
    MonsterBoomResponse {
        ErrorCode: Some(ErrorCode::Success),
    }
}

pub fn handle_monster_boom_push(
    state: &mut State,
    events: &mut EventQueue,
    common: Option<&CombatCommon>,
    receive_data_pack: &mut Vec<CombatReceiveData>,
    push: MonsterBoomPush,
) {
    handle_monster_boom_push_with_defer(state, events, common, receive_data_pack, push, false);
}

pub fn handle_monster_boom_push_with_defer(
    state: &mut State,
    events: &mut EventQueue,
    common: Option<&CombatCommon>,
    receive_data_pack: &mut Vec<CombatReceiveData>,
    _push: MonsterBoomPush,
    defer_quest_hooks: bool,
) {
    if let Some(c) = common
        && c.EntityId != 0
    {
        kill_entity_direct(state, events, c.EntityId, receive_data_pack, defer_quest_hooks);
    }
}

pub fn handle_role_go_down_push(
    state: &mut State,
    events: &mut EventQueue,
    common: Option<&CombatCommon>,
    push: RoleGoDownPush,
) {
    handle_role_go_down_push_with_defer(state, events, common, push, false);
}

pub fn handle_role_go_down_push_with_defer(
    state: &mut State,
    events: &mut EventQueue,
    common: Option<&CombatCommon>,
    _push: RoleGoDownPush,
    defer_quest_hooks: bool,
) {
    let Some(eid) = state
        .scene
        .as_ref()
        .and_then(|scene| active_player_role_entity_id(scene, common))
    else {
        return;
    };
    let notify = RoleGoDownNotify { EntityId: eid };
    let _ = state.conn.push_msg(RoleGoDownNotify::MSG_ID, &notify);
    if let Some(coop) = state.coop_service.as_ref() {
        coop.broadcast_room_except(state.player_id, RoleGoDownNotify::MSG_ID, &notify);
    }
    state.trigger_or_defer_quest_condition_changed(events, defer_quest_hooks, "role_go_down");
}
