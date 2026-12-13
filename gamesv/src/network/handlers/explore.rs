use std::collections::{HashMap, HashSet};

use sonoro_gamesv_data::Assets;
use sonoro_gamesv_data::tables::blueprint_config::EntityLogic;
use sonoro_gamesv_data::tables::buff::buff_list_from_ids;
use sonoro_gamesv_logic::component::entity::{
    CharacterAttachComponent, ConfigComponent, ConfigType, EntityComponentStorage, EntityState,
    EntityType, EquipComponent, FightBuffComponent, LogicStateComponent, MonsterAiComponent,
    PositionComponent, SummonerComponent,
};
use sonoro_gamesv_logic::event_queue::EventQueue;
use sonoro_gamesv_logic::helpers::{entity_proto, phantom_projector, quest_engine};
use sonoro_gamesv_logic::sink::PushSink;
use sonoro_gamesv_logic::templates::{player_entity_templates, role_entity_templates};
use sonoro_proto::enums::{EPlayerFollower, ESummonType, ErrorCode, FollowerType, RouletteType};
use sonoro_proto::pb::{
    DetectionEntityPosInfo, EnterAreaRequest, EnterAreaResponse, EntityAccessCasketRequest,
    EntityAccessCasketResponse, EntityAddNotify, EntityRemoveInfo, EntityRemoveNotify,
    ExploreEntityTraceRequest, ExploreEntityTraceResponse, ExploreSkillRoulette,
    ExploreSkillRouletteSetRequest, ExploreSkillRouletteSetResponse,
    ExploreSkillRouletteUpdateNotify, MoralePosRequest, MoralePosResponse,
    MoraleTreasureBoxTraceRequest, MoraleTreasureBoxTraceResponse, PlayerAccessCasketRequest,
    PlayerAccessCasketResponse, PlayerFollowerNotify, PlayerFollowerPb,
    RemoveSummonEntityRequest, RemoveSummonEntityResponse, Summon3Request, Summon3Response,
    SummonRequest, SummonRequestInfo, SummonResponse, UseDetectionSkillRequest,
    UseDetectionSkillResponse, Vector, VisionExploreSkillNotify, VisionExploreSkillSetRequest,
    VisionExploreSkillSetResponse, VisionSkillChangeNotify, VisionSkillInformation,
};
use sonoro_proto::wire::PbEnum;

use super::State;

const ROULETTE_SLOT_COUNT: usize = 8;

fn roulette_skill_ids(ids: &[i32]) -> Vec<i32> {
    let mut out = vec![0i32; ROULETTE_SLOT_COUNT];
    let count = ids.len().min(ROULETTE_SLOT_COUNT);
    out[..count].copy_from_slice(&ids[..count]);
    out
}

pub fn handle_enter_area_request(
    state: &mut State,
    events: &mut EventQueue,
    req: EnterAreaRequest,
) -> Result<EnterAreaResponse, String> {
    if req.Id > 0 {
        if state.player_components.map.info.unlock_area(req.Id) {
            state.dirty_saves.mark_map_dirty();
        }
        if let Some(loc) = state
            .scene
            .as_ref()
            .and_then(|s| s.instance.players.first().map(|p| p.location))
        {
            let mut qctx = state.quest_context(events);
            if let Err(err) = quest_engine::on_player_move(&mut qctx, loc[0], loc[1], loc[2]) {
                tracing::warn!("on_player_move error: {err}");
            }
        }
    }
    Ok(EnterAreaResponse {
        ErrorCode: Some(ErrorCode::Success),
        Id: req.Id,
    })
}

fn sync_active_explore_skill_on_roles(
    conn: &mut crate::network::connection::Connection,
    fs: &sonoro_common::fs::FileSystem,
    dirty_saves: &mut sonoro_gamesv_logic::schedulers::DirtySaveQueue,
    assets: &Assets,
    scene: &mut sonoro_gamesv_logic::scene::Scene,
    buff_timers: &mut sonoro_gamesv_logic::schedulers::BuffTimerScheduler,
    now_ms: i64,
    prev_skill: i32,
    new_skill: i32,
) -> Result<(), String> {
    let target_ids: Vec<i64> = scene
        .entities
        .iter()
        .filter_map(|s| {
            (s.config.entity_type == EntityType::Player
                && s.config.config_type == ConfigType::Character
                && s.vision_skills.is_some())
            .then_some(s.net_id)
        })
        .collect();

    for net_id in target_ids {
        let mut changed = false;
        let mut infos = Vec::new();
        if let Some(s) = scene.entity_mut(net_id)
            && let Some(vs) = s.vision_skills.as_mut()
        {
            if new_skill == 0 {
                let prev_len = vs.vision_skills.len();
                vs.vision_skills
                    .retain(|skill| skill.Index != 5 && (prev_skill == 0 || skill.SkillId != prev_skill));
                changed = vs.vision_skills.len() != prev_len;
            } else {
                let mut updated = false;
                for skill in &mut vs.vision_skills {
                    if skill.Index == 5 || (prev_skill != 0 && skill.SkillId == prev_skill) {
                        if skill.SkillId != new_skill {
                            skill.SkillId = new_skill;
                            changed = true;
                        }
                        updated = true;
                    }
                }
                if !updated {
                    vs.vision_skills.push(VisionSkillInformation {
                        SkillId: new_skill,
                        Index: 5,
                        ..Default::default()
                    });
                    changed = true;
                }
            }
            infos = vs.vision_skills.clone();
        }
        buff_timers.ensure_entity_registered(scene, assets, net_id, now_ms);
        buff_timers.sync_entity_left_durations(scene, net_id, now_ms);
        if changed {
            dirty_saves.mark_entity_dirty(net_id);
            conn.push(
                VisionSkillChangeNotify::MSG_ID,
                &VisionSkillChangeNotify {
                    EntityId: net_id,
                    VisionSkillInfos: infos,
                    PhantomSkillInfo: None,
                },
            );
        }
    }

    let aux_sync = player_entity_templates::sync_explore_auxiliary_follower(
        scene,
        fs,
        scene.player_id,
        assets,
        new_skill,
    )?;
    if let Some(removed_net_id) = aux_sync.removed_net_id {
        let filtered = scene.filter_client_entity_removes(vec![EntityRemoveInfo {
            EntityId: removed_net_id,
            Type: None,
        }]);
        if !filtered.is_empty() {
            conn.push(
                EntityRemoveNotify::MSG_ID,
                &EntityRemoveNotify {
                    IsRemove: true,
                    RemoveInfos: filtered,
                },
            );
        }
    }
    if let Some(added_net_id) = aux_sync.added_net_id {
        buff_timers.ensure_entity_registered(scene, assets, added_net_id, now_ms);
        buff_timers.sync_entity_left_durations(scene, added_net_id, now_ms);
        let pb = entity_proto::build(assets, scene, buff_timers, added_net_id, now_ms)
            .map_err(|e| e.to_string())?;
        let pbs = vec![pb];
        scene.note_client_entities_added(&pbs);
        conn.push(
            EntityAddNotify::MSG_ID,
            &EntityAddNotify {
                RemoveTagIds: false,
                EntityPbs: pbs,
            },
        );
    }
    if let Some(player_ent) = aux_sync.player_entity {
        push_player_follower_notify(conn, scene, player_ent);
    }

    conn.push(
        VisionExploreSkillNotify::MSG_ID,
        &VisionExploreSkillNotify {
            ExploreSkill: new_skill,
        },
    );
    Ok(())
}

pub fn handle_vision_explore_skill_set_request(
    state: &mut State,
    events: &mut EventQueue,
    req: VisionExploreSkillSetRequest,
) -> Result<VisionExploreSkillSetResponse, String> {
    let now_ms = quest_engine::tree::now_ms_pub();
    let roulette_type = req.RouletteType.unwrap_or(RouletteType::Explore);
    let State {
        conn,
        fs,
        dirty_saves,
        assets,
        scene: scene_opt,
        buff_timers,
        ..
    } = state;
    let Some(scene) = scene_opt.as_mut() else {
        return Err("no active scene".to_string());
    };
    {
        match roulette_type {
            RouletteType::Explore => {
                let old_skill = scene.explore_tools_info.active_explore_skill;
                scene.explore_tools_info.active_explore_skill = req.SkillId;
                sync_active_explore_skill_on_roles(
                    conn,
                    fs,
                    dirty_saves,
                    assets,
                    scene,
                    buff_timers,
                    now_ms,
                    old_skill,
                    req.SkillId,
                )?;
            }
            RouletteType::Function => {
                scene.explore_tools_info.active_function_skill = req.SkillId;
            }
            RouletteType::Motorcycle => {
                scene.explore_tools_info.active_motorcycle_skill = req.SkillId;
            }
            RouletteType::TrapDefense => {
                scene.explore_tools_info.active_trap_defense_skill = req.SkillId;
            }
        }
        dirty_saves.mark_scene_persistent_dirty();
    }

    if req.SkillId != 0 {
        let mut qctx = state.quest_context(events);
        if let Err(err) = quest_engine::on_vision_system_event(&mut qctx, "VisionSetActivated") {
            tracing::warn!("on_vision_system_event(VisionSetActivated) error: {err}");
        }
        let _ = quest_engine::on_skill_unlock(&mut qctx, req.SkillId);
    }

    Ok(VisionExploreSkillSetResponse {
        SkillId: req.SkillId,
        ErrorCode: None,
    })
}

pub fn handle_explore_skill_roulette_set_request(
    state: &mut State,
    req: ExploreSkillRouletteSetRequest,
) -> Result<ExploreSkillRouletteSetResponse, String> {
    let now_ms = quest_engine::tree::now_ms_pub();
    let roulette_type = req.RouletteType.unwrap_or(RouletteType::Explore);
    let selected_roulette = req
        .SkillRoulette
        .clone()
        .or_else(|| req.SkillRoulettes.first().cloned());

    let State {
        conn,
        fs,
        dirty_saves,
        assets,
        scene: scene_opt,
        buff_timers,
        ..
    } = state;
    let scene = scene_opt.as_mut().ok_or("no active scene")?;

    if let Some(ref roulette) = selected_roulette {
        let mut explore_sync = None;
        {
            let info = &mut scene.explore_tools_info;
            match roulette_type {
                RouletteType::Explore => {
                    let old_skill = info.active_explore_skill;
                    info.roulette = roulette_skill_ids(&roulette.SkillIds);
                    info.explore_extra_item_id = roulette.ExtraItemId;
                    info.active_explore_skill = roulette.ExploreSkill;
                    explore_sync = Some((old_skill, roulette.ExploreSkill));
                }
                RouletteType::Function => {
                    info.function_roulette = roulette_skill_ids(&roulette.SkillIds);
                    info.function_extra_item_id = roulette.ExtraItemId;
                    info.active_function_skill = roulette.ExploreSkill;
                }
                RouletteType::Motorcycle => {
                    info.motorcycle_roulette = roulette_skill_ids(&roulette.SkillIds);
                    info.motorcycle_extra_item_id = roulette.ExtraItemId;
                    info.active_motorcycle_skill = roulette.ExploreSkill;
                }
                RouletteType::TrapDefense => {
                    info.trap_defense_roulette = roulette_skill_ids(&roulette.SkillIds);
                    info.trap_defense_extra_item_id = roulette.ExtraItemId;
                    info.active_trap_defense_skill = roulette.ExploreSkill;
                }
            }
        }
        if let Some((old_skill, new_skill)) = explore_sync {
            sync_active_explore_skill_on_roles(
                conn,
                fs,
                dirty_saves,
                assets,
                scene,
                buff_timers,
                now_ms,
                old_skill,
                new_skill,
            )?;
        } else {
            buff_timers.ensure_all_registered(scene, assets, now_ms);
            buff_timers.sync_all_left_durations(scene, now_ms);
        }
        dirty_saves.mark_scene_persistent_dirty();
    }

    let tools = &scene.explore_tools_info;
    let roulette_info = vec![
        ExploreSkillRoulette {
            SkillIds: roulette_skill_ids(&tools.roulette),
            ExtraItemId: tools.explore_extra_item_id,
            ExploreSkill: tools.active_explore_skill,
        },
        ExploreSkillRoulette {
            SkillIds: roulette_skill_ids(&tools.function_roulette),
            ExtraItemId: tools.function_extra_item_id,
            ExploreSkill: tools.active_function_skill,
        },
        ExploreSkillRoulette {
            SkillIds: roulette_skill_ids(&tools.trap_defense_roulette),
            ExtraItemId: tools.trap_defense_extra_item_id,
            ExploreSkill: tools.active_trap_defense_skill,
        },
        ExploreSkillRoulette {
            SkillIds: roulette_skill_ids(&tools.motorcycle_roulette),
            ExtraItemId: tools.motorcycle_extra_item_id,
            ExploreSkill: tools.active_motorcycle_skill,
        },
    ];

    conn.push(
        ExploreSkillRouletteUpdateNotify::MSG_ID,
        &ExploreSkillRouletteUpdateNotify {
            RouletteInfo: roulette_info.clone(),
        },
    );

    Ok(ExploreSkillRouletteSetResponse {
        ErrorCode: Some(ErrorCode::Success),
        SkillRoulette: selected_roulette,
        RouletteType: Some(roulette_type),
        SkillRoulettes: roulette_info,
    })
}

fn classify_summon_type(blueprint_type: &str) -> ESummonType {
    if blueprint_type.contains("PhantomRole") {
        ESummonType::ConcomitantPhantomRole
    } else if blueprint_type.starts_with("Vision") {
        ESummonType::ConcomitantVision
    } else {
        ESummonType::ConcomitantCustom
    }
}

fn follower_kind_for_summon(blueprint_type: &str) -> Option<FollowerType> {
    if blueprint_type.starts_with("Floater_") || blueprint_type.contains("Auxiliary") {
        Some(FollowerType::EPlayerFollowerAuxiliary)
    } else if blueprint_type.contains("ExploreSkill") {
        Some(FollowerType::EPlayerFollowerExploreSkill)
    } else if blueprint_type.contains("SpecialItem") {
        Some(FollowerType::EPlayerFollowerSpecialItem)
    } else {
        None
    }
}

fn push_player_follower_notify(
    conn: &mut crate::network::connection::Connection,
    scene: &sonoro_gamesv_logic::scene::Scene,
    player_scene_handle: sonoro_gamesv_logic::events::EntityHandle,
) {
    let Some(follower) = scene.entities[player_scene_handle.index].follower.as_ref() else {
        return;
    };
    let list: Vec<PlayerFollowerPb> = follower
        .list
        .iter()
        .map(|entry| PlayerFollowerPb {
            Type: Some(EPlayerFollower::from_i32_or_default(entry.kind)),
            EntityId: entry.entity_id,
        })
        .collect();
    conn.push(
        PlayerFollowerNotify::MSG_ID,
        &PlayerFollowerNotify {
            PlayerId: scene.player_id,
            ListPlayerFollowerPb: list,
        },
    );
}

fn summon_entity_type_from_blueprint(assets: &Assets, blueprint_type: &str) -> EntityType {
    let Some(bp) = assets.find_blueprint_config(blueprint_type) else {
        return EntityType::Monster;
    };
    match bp.EntityLogic {
        EntityLogic::Vision => EntityType::Vision,
        EntityLogic::Monster => EntityType::Monster,
        EntityLogic::Npc => EntityType::Npc,
        EntityLogic::Vehicle => EntityType::Vehicle,
        EntityLogic::Item => EntityType::SceneItem,
        EntityLogic::ClientOnly => EntityType::ClientOnly,
        EntityLogic::Custom => EntityType::Custom,
        _ => EntityType::Monster,
    }
}

pub(crate) fn spawn_custom_summon_entity(
    state: &mut State,
    summoner_id: i64,
    info: SummonRequestInfo,
) -> Result<ErrorCode, String> {
    let now_ms = quest_engine::tree::now_ms_pub();
    if info.SummonEntityId <= 0 {
        return Ok(ErrorCode::ErrSummonAddEntityFail);
    }
    let State {
        conn,
        assets,
        scene: scene_opt,
        buff_timers,
        ..
    } = state;
    let scene = scene_opt.as_mut().ok_or("no active scene")?;

    if scene.net_id_map.contains_key(&info.SummonEntityId) {
        return Ok(ErrorCode::ErrSummonEntityIdAlreadyExist);
    }
    let Some(summon_cfg) = assets
        .tables
        .summon_cfg
        .get_data_by_id(&info.SummonConfigId)
        .map(|r| r.into_owned())
    else {
        return Ok(ErrorCode::ErrSummonCfgNotFound);
    };

    let template_config = if !summon_cfg.BlueprintType.is_empty() {
        assets.find_template_config(&summon_cfg.BlueprintType)
    } else {
        None
    };
    let cfg_id = template_config.as_ref().map_or(summon_cfg.Id, |tc| tc.Id);
    let ent_type = if !summon_cfg.BlueprintType.is_empty() {
        summon_entity_type_from_blueprint(assets, &summon_cfg.BlueprintType)
    } else {
        EntityType::Monster
    };

    let attr_comp = player_entity_templates::resolve_summon_attribute_component(
        assets,
        &summon_cfg,
        template_config.as_deref(),
        scene
            .entity(summoner_id)
            .and_then(|s| s.attribute.as_ref()),
    );
    let pos = info.Pos.unwrap_or_default();
    let rot = info.Rot.unwrap_or_default();

    let mut storage = EntityComponentStorage::new(
        info.SummonEntityId,
        ConfigComponent {
            camp: 0,
            state: EntityState::Default,
            entity_type: ent_type,
            config_type: if template_config.is_some() {
                ConfigType::Template
            } else {
                ConfigType::OldEntity
            },
            config_id: cfg_id,
        },
    );
    storage.player_id = Some(scene.player_id);
    storage.position = Some(PositionComponent {
        location: [pos.X, pos.Y, pos.Z],
        rotation: [rot.Roll, rot.Pitch, rot.Yaw],
    });
    storage.actor_visible = info.IsVisible;
    storage.attribute = Some(attr_comp);
    let summon_type = classify_summon_type(&summon_cfg.BlueprintType);
    let follower_kind = follower_kind_for_summon(&summon_cfg.BlueprintType);
    storage.summoner = Some(SummonerComponent {
        player_id: scene.player_id,
        summon_cfg_id: summon_cfg.Id,
        summon_skill_id: info.SkillId,
        summon_type,
        summoner_id,
    });
    storage.logic_state = Some(LogicStateComponent::default());
    storage.monster_ai = Some(MonsterAiComponent {
        ai_team_init_id: 0,
        combat_message_id: 1,
        hatred_group_id: 0,
        weapon_id: 0,
        ..Default::default()
    });
    storage.equip = Some(EquipComponent::default());
    storage.character_attach = Some(CharacterAttachComponent::default());
    player_entity_templates::populate_summon_follow_shooter_and_skills(
        assets,
        scene,
        scene.player_id,
        &mut storage,
        &summon_cfg,
        template_config.as_deref(),
    );

    let born_buffs: Vec<sonoro_gamesv_logic::events::BuffAdditionEntry> =
        buff_list_from_ids(&summon_cfg.BornBuffId)
            .into_iter()
            .map(|b| sonoro_gamesv_logic::events::BuffAdditionEntry {
                id: b.id,
                stack_count: b.stack_count,
                is_active: b.is_active,
                ..Default::default()
            })
            .collect();
    let mut buffs_comp = FightBuffComponent::default();
    if !born_buffs.is_empty() {
        buffs_comp.buffs = scene.build_fight_buff_infos(&born_buffs, info.SummonEntityId);
    }
    storage.buffs = Some(buffs_comp);

    let entity = match scene.spawn_with_net_id(info.SummonEntityId, storage) {
        Ok(e) => e,
        Err("EntityIdAlreadyExists") => {
            return Ok(ErrorCode::ErrSummonEntityIdAlreadyExist);
        }
        Err(err) => return Err(err.to_string()),
    };

    if let Some(concom) = scene
        .entity_mut(summoner_id)
        .and_then(|s| s.concomitant.as_mut())
    {
        match summon_type {
            ESummonType::ConcomitantPhantomRole => concom.phantom_role_id = entity.net_id,
            _ if summon_cfg.BlueprintType.contains("BossRush") => {
                concom.boss_rush_id = entity.net_id;
            }
            _ => {}
        }
    }

    let updated_follower_owner = follower_kind.and_then(|fk| {
        let player_ent = player_entity_templates::find_player_scene_entity(scene, scene.player_id)?;
        let kind_i32 = fk.to_i32();
        let follower = scene.entities[player_ent.index].follower.as_mut()?;
        if let Some(entry) = follower.list.iter_mut().find(|e| e.kind == kind_i32) {
            entry.entity_id = entity.net_id;
        }
        Some(player_ent)
    });

    let pb = entity_proto::build(assets, scene, buff_timers, entity.net_id, now_ms)
        .map_err(|e| e.to_string())?;
    let pbs = vec![pb];
    scene.note_client_entities_added(&pbs);
    conn.push(
        EntityAddNotify::MSG_ID,
        &EntityAddNotify {
            RemoveTagIds: false,
            EntityPbs: pbs,
        },
    );
    if let Some(player_ent) = updated_follower_owner {
        push_player_follower_notify(conn, scene, player_ent);
    }
    Ok(ErrorCode::Success)
}

pub fn handle_summon_request(
    state: &mut State,
    req: SummonRequest,
) -> Result<SummonResponse, String> {
    let Some(info) = req.SummonInfo else {
        return Ok(SummonResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
        });
    };
    let code = spawn_custom_summon_entity(state, req.SummonerEntityId, info)?;
    Ok(SummonResponse {
        ErrorCode: Some(code),
    })
}

pub fn handle_summon3_request(
    state: &mut State,
    req: Summon3Request,
) -> Result<Summon3Response, String> {
    let now_ms = quest_engine::tree::now_ms_pub();
    let Some(info) = req.SummonInfo else {
        return Ok(Summon3Response {
            ErrorCode: Some(ErrorCode::RequestParamError),
        });
    };
    if info.SummonEntityId <= 0 {
        return Ok(Summon3Response {
            ErrorCode: Some(ErrorCode::ErrSummonAddEntityFail),
        });
    }
    let State {
        conn,
        assets,
        player_components,
        scene: scene_opt,
        buff_timers,
        ..
    } = state;
    let scene = scene_opt.as_mut().ok_or("no active scene")?;

    if scene.net_id_map.contains_key(&info.SummonEntityId) {
        return Ok(Summon3Response {
            ErrorCode: Some(ErrorCode::ErrSummonEntityIdAlreadyExist),
        });
    }
    if !phantom_projector::is_unlocked_monster(
        assets,
        &player_components.echo.calabash_info,
        info.SummonConfigId,
    ) {
        return Ok(Summon3Response {
            ErrorCode: Some(ErrorCode::ErrPhantomInteractionNotUnlock),
        });
    }
    let Some(item) = phantom_projector::displayed_phantom_item(
        assets,
        &player_components.echo.calabash_info,
        info.SummonConfigId,
    ) else {
        return Ok(Summon3Response {
            ErrorCode: Some(ErrorCode::ErrPhantomInteractionConfigNotFind),
        });
    };
    let summon_id = if item.MeshId != 0 {
        item.MeshId
    } else {
        item.SkillId
    };
    if summon_id == 0 {
        return Ok(Summon3Response {
            ErrorCode: Some(ErrorCode::ErrSummonCfgNotFound),
        });
    }

    let pos = info.Pos.unwrap_or_default();
    let rot = info.Rot.unwrap_or_default();
    let entity = match role_entity_templates::create_projector_vision_entity(
        scene,
        scene.player_id,
        assets,
        summon_id,
        req.SummonerEntityId,
        info.SummonEntityId,
        [pos.X, pos.Y, pos.Z],
        [rot.Roll, rot.Pitch, rot.Yaw],
        info.IsVisible,
    ) {
        Ok(Some(e)) => e,
        Ok(None) => {
            return Ok(Summon3Response {
                ErrorCode: Some(ErrorCode::ErrSummonCfgNotFound),
            });
        }
        Err("EntityIdAlreadyExists") => {
            return Ok(Summon3Response {
                ErrorCode: Some(ErrorCode::ErrSummonEntityIdAlreadyExist),
            });
        }
        Err(err) => return Err(err.to_string()),
    };

    let pb = entity_proto::build(assets, scene, buff_timers, entity.net_id, now_ms)
        .map_err(|e| e.to_string())?;
    let pbs = vec![pb];
    scene.note_client_entities_added(&pbs);
    conn.push(
        EntityAddNotify::MSG_ID,
        &EntityAddNotify {
            RemoveTagIds: false,
            EntityPbs: pbs,
        },
    );
    Ok(Summon3Response {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_remove_summon_entity_request(
    state: &mut State,
    req: RemoveSummonEntityRequest,
) -> Result<RemoveSummonEntityResponse, String> {
    let State {
        conn,
        fs,
        scene: scene_opt,
        ..
    } = state;
    let scene = scene_opt.as_mut().ok_or("no active scene")?;

    let req_summoner_owned_by_player = scene.entity(req.SummonerId).is_some_and(|s| {
        s.player_id == Some(scene.player_id)
            && matches!(
                s.config.entity_type,
                EntityType::PlayerEntity | EntityType::Player
            )
    });
    let mut to_remove = Vec::new();
    for entity_id in req.RemoveENtityIds {
        let Some(entity) = scene.entity(entity_id) else {
            continue;
        };
        let Some(summoner) = entity.summoner else {
            continue;
        };
        let owner_matches = summoner.summoner_id == req.SummonerId
            || (summoner.player_id == scene.player_id && req_summoner_owned_by_player);
        if !owner_matches {
            continue;
        }
        let is_unconfigured_concomitant = summoner.summon_cfg_id == 0
            && matches!(
                summoner.summon_type,
                ESummonType::ConcomitantCustom | ESummonType::ConcomitantVision
            );
        let is_concomitant_of = |owner_id: i64| {
            scene
                .entity(owner_id)
                .and_then(|s| s.concomitant.as_ref())
                .is_some_and(|c| {
                    c.vision_entity_id.contains(&entity_id)
                        || c.custom_entity_ids.contains(&entity_id)
                        || c.phantom_role_id == entity_id
                        || c.boss_rush_id == entity_id
                })
        };
        if matches!(
            summoner.summon_type,
            ESummonType::ConcomitantMotorcycle
        ) || entity.config.entity_type == EntityType::Player
            || is_unconfigured_concomitant
            || is_concomitant_of(req.SummonerId)
            || is_concomitant_of(summoner.summoner_id)
        {
            continue;
        }
        to_remove.push(entity_id);
    }

    let mut remove_infos = Vec::with_capacity(to_remove.len());
    let mut cleared_follower = false;
    for entity_id in to_remove {
        scene.remove(fs, entity_id).map_err(|e| e.to_string())?;
        if let Some(player_ent) =
            player_entity_templates::find_player_scene_entity(scene, scene.player_id)
            && let Some(follower) = scene.entities[player_ent.index].follower.as_mut()
        {
            for entry in &mut follower.list {
                if entry.entity_id == entity_id {
                    entry.entity_id = 0;
                    cleared_follower = true;
                }
            }
        }
        remove_infos.push(EntityRemoveInfo {
            EntityId: entity_id,
            Type: None,
        });
    }

    if !remove_infos.is_empty() {
        let filtered = scene.filter_client_entity_removes(remove_infos);
        if !filtered.is_empty() {
            conn.push(
                EntityRemoveNotify::MSG_ID,
                &EntityRemoveNotify {
                    IsRemove: true,
                    RemoveInfos: filtered,
                },
            );
        }
        if cleared_follower
            && let Some(player_ent) =
                player_entity_templates::find_player_scene_entity(scene, scene.player_id)
        {
            push_player_follower_notify(conn, scene, player_ent);
        }
    }

    Ok(RemoveSummonEntityResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

fn trigger_casket_access_effects(state: &mut State, access_ids: &[i64], is_enter: bool) {
    use sonoro_gamesv_data::tables::entity_components::extra::{ExtraEntry, ExtraKind};
    use sonoro_gamesv_logic::helpers::{condition, level_play, quest_actions};

    for &inc_id in access_ids {
        if inc_id <= 0 {
            continue;
        }
        let (cfg_id, map_id) = match state.scene.as_ref() {
            Some(sc) => {
                let cid = sc
                    .find_config_id_by_net_id(inc_id)
                    .or_else(|| i32::try_from(inc_id).ok())
                    .unwrap_or(0);
                (cid, state.assets.resolve_map_config_id(sc.instance_id))
            }
            None => (i32::try_from(inc_id).unwrap_or(0), 8),
        };
        if cfg_id <= 0 {
            continue;
        }
        let Some(resolved) =
            level_play::resolve_entity_config(&state.assets, map_id, i64::from(cfg_id))
        else {
            continue;
        };
        let (ent_e, tpl_e) = resolved
            .components
            .find_extra_entry_pair(ExtraKind::ElementalEffectComponent);
        let ent_ee = ent_e.and_then(|e| match e {
            ExtraEntry::ElementalEffectComponent(c) => Some(c),
            _ => None,
        });
        let tpl_ee = tpl_e.and_then(|e| match e {
            ExtraEntry::ElementalEffectComponent(c) => Some(c),
            _ => None,
        });
        if ent_ee.is_none() && tpl_ee.is_none() {
            continue;
        }
        let disabled = ent_ee
            .and_then(|c| c.Disabled)
            .or_else(|| tpl_ee.and_then(|c| c.Disabled));
        if disabled == Some(true) {
            continue;
        }
        let raw_entries = if is_enter {
            ent_ee
                .map(|c| &c.OnActiveEffectActions)
                .filter(|a| !a.is_empty())
                .or_else(|| {
                    tpl_ee
                        .map(|c| &c.OnActiveEffectActions)
                        .filter(|a| !a.is_empty())
                })
        } else {
            ent_ee
                .map(|c| &c.OnLoseEffectActions)
                .filter(|a| !a.is_empty())
                .or_else(|| {
                    tpl_ee
                        .map(|c| &c.OnLoseEffectActions)
                        .filter(|a| !a.is_empty())
                })
        };
        let Some(entries) = raw_entries else {
            continue;
        };
        let mut actions_to_run = Vec::new();
        for entry in entries {
            let cond_ok = entry
                .get("Condition")
                .filter(|c| c.is_object())
                .is_none_or(|cond| {
                    let mut eval_ctx = state.eval_context();
                    eval_ctx.self_entity_config_id = cfg_id;
                    condition::eval_inline_condition_block(&eval_ctx, cond)
                });
            if !cond_ok {
                continue;
            }
            if let Some(arr) = entry.get("Actions").and_then(|v| v.as_array()) {
                actions_to_run.extend(arr.iter().cloned());
            } else if entry.get("Name").is_some() {
                actions_to_run.push(entry.clone());
            }
        }
        if !actions_to_run.is_empty() {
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
                    &actions_to_run,
                );
                let _ = quest_engine::on_condition_state_changed(&mut qctx);
            }
            super::super::connection::drain_event_queue_best_effort(&mut events, state);
        }
    }
}

pub fn handle_player_access_casket_request(
    state: &mut State,
    req: PlayerAccessCasketRequest,
) -> Result<PlayerAccessCasketResponse, String> {
    let val = if req.IsEnter { 1 } else { 0 };
    if !req.AccessEntityIncIds.is_empty() {
        for &inc_id in &req.AccessEntityIncIds {
            state
                .player_components
                .progress
                .info
                .set_key_int(&format!("casket:player:{inc_id}"), val);
        }
    } else if req.CasketEntityIncId != 0 {
        state
            .player_components
            .progress
            .info
            .set_key_int(&format!("casket:player:{}", req.CasketEntityIncId), val);
    }
    state.dirty_saves.mark_progress_dirty();

    let target_ids: Vec<i64> = if !req.AccessEntityIncIds.is_empty() {
        req.AccessEntityIncIds.clone()
    } else if req.CasketEntityIncId != 0 {
        vec![req.CasketEntityIncId]
    } else {
        Vec::new()
    };
    trigger_casket_access_effects(state, &target_ids, req.IsEnter);

    let resp_inc = req
        .AccessEntityIncIds
        .first()
        .copied()
        .unwrap_or(req.CasketEntityIncId);
    Ok(PlayerAccessCasketResponse {
        ErrorCode: Some(ErrorCode::Success),
        CasketEntityIncId: resp_inc,
    })
}

pub fn handle_entity_access_casket_request(
    state: &mut State,
    req: EntityAccessCasketRequest,
) -> Result<EntityAccessCasketResponse, String> {
    let val = if req.IsEnter { 1 } else { 0 };
    if !req.AccessEntityIncIds.is_empty() {
        for &inc_id in &req.AccessEntityIncIds {
            state.player_components.progress.info.set_key_int(
                &format!("casket:ent:{}:{inc_id}", req.EntityIncId),
                val,
            );
        }
    } else {
        state
            .player_components
            .progress
            .info
            .set_key_int(&format!("casket:ent:{}", req.EntityIncId), val);
    }
    state.dirty_saves.mark_progress_dirty();

    let target_ids: Vec<i64> = if !req.AccessEntityIncIds.is_empty() {
        req.AccessEntityIncIds.clone()
    } else if req.CasketEntityIncId != 0 {
        vec![req.CasketEntityIncId]
    } else {
        Vec::new()
    };
    trigger_casket_access_effects(state, &target_ids, req.IsEnter);

    let resp_inc = req
        .AccessEntityIncIds
        .first()
        .copied()
        .unwrap_or(req.CasketEntityIncId);
    Ok(EntityAccessCasketResponse {
        ErrorCode: Some(ErrorCode::Success),
        CasketEntityIncId: resp_inc,
    })
}

pub fn handle_explore_entity_trace_request(
    state: &mut State,
    req: ExploreEntityTraceRequest,
) -> Result<ExploreEntityTraceResponse, String> {
    state
        .player_components
        .progress
        .info
        .set_key_int("explore:trace_area", i64::from(req.AreaId));
    state.dirty_saves.mark_progress_dirty();

    let mut eids = Vec::new();
    let is_collected = |cfg_id: i32| state.player_components.quest.info.has_opened_chest(cfg_id);
    if req.ExploratoryDegree > 0 {
        if let Some(db) = state.assets.tables.assets_db() {
            let found = db
                .query_entity_ids_by_area_explore(req.AreaId, req.ExploratoryDegree)
                .map_err(|e| e.to_string())?;
            eids.extend(found.into_iter().filter(|&eid| !is_collected(eid)).take(32));
        } else {
            for lcfg in &state.assets.tables.level_entity_config.items {
                if req.AreaId != 0 && lcfg.AreaId != req.AreaId {
                    continue;
                }
                let Some(ref bi) = lcfg.ComponentsData.BaseInfoComponent else {
                    continue;
                };
                let Some(ref cat) = bi.Category else {
                    continue;
                };
                if cat.ExploratoryDegree.unwrap_or(0) != req.ExploratoryDegree {
                    continue;
                }
                if lcfg.EntityId > 0
                    && lcfg.EntityId <= i64::from(i32::MAX)
                    && !is_collected(lcfg.EntityId as i32)
                {
                    eids.push(lcfg.EntityId as i32);
                }
                if eids.len() >= 32 {
                    break;
                }
            }
        }
    }
    if eids.is_empty() && req.ExploratoryDegree == 0 {
        for m in &state.assets.tables.map_mark.items {
            if (req.AreaId == 0 || m.RelativeId == req.AreaId)
                && m.EntityConfigId > 0
                && m.EntityConfigId <= i64::from(i32::MAX)
                && !is_collected(m.EntityConfigId as i32)
            {
                eids.push(m.EntityConfigId as i32);
                if eids.len() >= 32 {
                    break;
                }
            }
        }
    }

    Ok(ExploreEntityTraceResponse {
        EntityIds: eids,
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_morale_pos_request(
    state: &mut State,
    _req: MoralePosRequest,
) -> Result<MoralePosResponse, String> {
    let pos = state
        .player_components
        .progress
        .info
        .get_key_int("morale:area_pos") as i32;
    Ok(MoralePosResponse { AreaPos: pos })
}

pub fn handle_morale_treasure_box_trace_request(
    state: &mut State,
    req: MoraleTreasureBoxTraceRequest,
) -> Result<MoraleTreasureBoxTraceResponse, String> {
    state
        .player_components
        .progress
        .info
        .set_key_int("morale:area_pos", i64::from(req.AreaPos));
    state.dirty_saves.mark_progress_dirty();

    let mut eids = Vec::new();
    for m in &state.assets.tables.map_mark.items {
        if m.EntityConfigId > 0
            && m.EntityConfigId <= i64::from(i32::MAX)
            && (req.AreaPos == 0 || m.RelativeId == req.AreaPos)
        {
            eids.push(m.EntityConfigId as i32);
            if eids.len() >= 16 {
                break;
            }
        }
    }

    Ok(MoraleTreasureBoxTraceResponse {
        ErrorCode: Some(ErrorCode::Success),
        AreaPos: req.AreaPos,
        EntityIds: eids,
    })
}

fn is_explore_detect_target(
    cfg: &sonoro_gamesv_data::tables::level_entity_config::LevelEntityConfig,
    caskets: bool,
) -> bool {
    if caskets {
        cfg.BlueprintType == "Gameplay7" || cfg.BlueprintType.contains("SoundBox")
    } else {
        cfg.BlueprintType.contains("Treasure") || cfg.ComponentsData.TreasureBoxComponent.is_some()
    }
}

pub(crate) fn find_nearby_explore_entities(
    state: &State,
    req_pos: Option<Vector>,
    caskets: bool,
    radius: f32,
    limit: usize,
) -> Vec<DetectionEntityPosInfo> {
    let Some(scene) = state.scene.as_ref() else {
        return Vec::new();
    };
    let origin = req_pos
        .filter(|p| p.X != 0.0 || p.Y != 0.0 || p.Z != 0.0)
        .map(|p| [p.X, p.Y, p.Z])
        .or_else(|| {
            let role_eid = scene.current_role_entity_id();
            (role_eid != 0)
                .then(|| scene.entity(role_eid).and_then(|e| e.position).map(|p| p.location))
                .flatten()
        })
        .or_else(|| scene.instance.players.first().map(|p| p.location));

    let map_id = state.assets.resolve_map_config_id(scene.instance_id);
    let now_ms = quest_engine::tree::now_ms_pub();
    let max_dist_sq = f64::from(radius) * f64::from(radius);

    let mut hidden_cfgs = HashSet::new();
    let mut visible_live_pos: HashMap<i32, [f32; 3]> = HashMap::new();
    for storage in &scene.entities {
        let cfg_id = storage.config.config_id;
        if cfg_id <= 0 || storage.config.entity_type == EntityType::Player {
            continue;
        }
        if storage.visible {
            if let Some(pos) = storage.position {
                visible_live_pos.insert(cfg_id, pos.location);
            }
        } else {
            hidden_cfgs.insert(cfg_id);
        }
    }

    let mut candidates: HashMap<i32, [f32; 3]> = if let Some(rows) = state
        .assets
        .tables
        .assets_db()
        .and_then(|db| db.query_explore_detect_candidates(map_id, caskets).ok())
    {
        rows.into_iter().collect()
    } else {
        state
            .assets
            .tables
            .level_entity_config
            .items
            .iter()
            .filter(|lcfg| lcfg.MapId == map_id && is_explore_detect_target(lcfg, caskets))
            .filter_map(|lcfg| {
                sonoro_gamesv_data::asset_indexes::entity_world_pos(lcfg)
                    .map(|pos| (lcfg.Id, pos))
            })
            .collect()
    };

    for (&cfg_id, &pos) in &visible_live_pos {
        if let Some(lcfg) = state.assets.find_level_entity(map_id, i64::from(cfg_id))
            && is_explore_detect_target(&lcfg, caskets)
        {
            candidates.entry(cfg_id).or_insert(pos);
        }
    }

    let mut scored: Vec<(f64, i32, [f32; 3])> = candidates
        .into_iter()
        .filter(|&(cfg_id, _)| {
            !state.player_components.quest.info.has_opened_chest(cfg_id)
                && !scene.instance.is_on_respawn_cooldown(cfg_id, now_ms)
                && !(hidden_cfgs.contains(&cfg_id) && !visible_live_pos.contains_key(&cfg_id))
        })
        .filter_map(|(cfg_id, raw_pos)| {
            let pos = visible_live_pos.get(&cfg_id).copied().unwrap_or(raw_pos);
            let dist_sq = match origin {
                Some(rp) => {
                    let dx = f64::from(pos[0]) - f64::from(rp[0]);
                    let dy = f64::from(pos[1]) - f64::from(rp[1]);
                    let dz = f64::from(pos[2]) - f64::from(rp[2]);
                    let d2 = dx * dx + dy * dy + dz * dz;
                    if d2 > max_dist_sq {
                        return None;
                    }
                    d2
                }
                None => 0.0,
            };
            Some((dist_sq, cfg_id, pos))
        })
        .collect();

    scored.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    scored
        .into_iter()
        .take(limit)
        .map(|(_, cfg_id, pos)| DetectionEntityPosInfo {
            Pos: Some(Vector {
                X: pos[0],
                Y: pos[1],
                Z: pos[2],
            }),
            ConfigId: cfg_id,
        })
        .collect()
}

pub fn handle_use_detection_skill_request(
    state: &mut State,
    req: UseDetectionSkillRequest,
) -> Result<UseDetectionSkillResponse, String> {
    let detected = find_nearby_explore_entities(state, req.Pos, false, 30_000.0, 16);
    if detected.is_empty() {
        return Ok(UseDetectionSkillResponse {
            Code: Some(ErrorCode::ErrLegalAreaNoTreasureBox),
            DetectionSlotId: 0,
            DetectionEntityPosInfo: Vec::new(),
        });
    }
    let slot_id = if req.ConfirmUseDetectionSkill {
        super::world_puzzle::alloc_treasure_box_slot(state)?
    } else {
        0
    };
    Ok(UseDetectionSkillResponse {
        Code: Some(ErrorCode::Success),
        DetectionSlotId: slot_id,
        DetectionEntityPosInfo: detected,
    })
}
