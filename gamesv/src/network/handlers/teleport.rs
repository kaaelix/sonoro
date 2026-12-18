use sonoro_gamesv_data::Assets;
use sonoro_gamesv_data::asset_indexes::{entity_world_pos, entity_world_rot};
use sonoro_gamesv_data::tables::level_entity_config::LevelEntityConfig;
use sonoro_gamesv_fs::map_info::MapInfo;
use sonoro_gamesv_logic::component::comp_util;
use sonoro_gamesv_logic::event_queue::EventQueue;
use sonoro_gamesv_logic::events::Event;
use sonoro_gamesv_logic::helpers::{gravity as gravity_helper, quest_actions, quest_engine, role as role_helper};
use sonoro_proto::enums::{EPlayerTeleportState, ErrorCode, LivingStatus, TeleportReason};
use sonoro_proto::pb::{
    AddTemporaryTeleportInfoNotify, AddTemporaryTeleportRequest, AddTemporaryTeleportResponse,
    CombatReceivePackNotify, GameCtxPb, GameCtxPbCtxInfoOneof, LeaveSceneNotify,
    RemoveTemporaryTeleportNotify, RemoveTemporaryTeleportRequest,
    RemoveTemporaryTeleportResponse, TeleportDataRequest, TeleportDataResponse,
    TeleportFinishRequest, TeleportFinishResponse, TeleportNotify, TeleportToTargetRequest,
    TeleportToTargetResponse, TeleportTransferRequest, TeleportTransferResponse, TransferCtxPb,
    Vector,
};

use super::State;

#[derive(Debug, Clone, Copy)]
pub(crate) struct SpawnTransform {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub yaw: f32,
    pub gravity: [f32; 3],
    pub has_gravity_config: bool,
}

pub(crate) fn resolve_teleporter_spawn(
    is_nexus: bool,
    entity_cfg: &LevelEntityConfig,
) -> Option<SpawnTransform> {
    resolve_teleporter_spawn_with_assets(None, 0, is_nexus, entity_cfg)
}

pub(crate) fn resolve_teleporter_spawn_with_assets(
    assets: Option<&Assets>,
    map_id: i32,
    is_nexus: bool,
    entity_cfg: &LevelEntityConfig,
) -> Option<SpawnTransform> {
    let base_pos = entity_world_pos(entity_cfg)?;
    let base_rot = entity_world_rot(entity_cfg);
    let grav = if let Some(assets) = assets {
        gravity_helper::resolve_entity_gravity_with_assets(assets, map_id, entity_cfg, base_rot)
    } else {
        gravity_helper::resolve_entity_gravity(entity_cfg, base_rot)
    };

    let is_pillar_tp = is_nexus
        || (entity_cfg.BlueprintType.contains("Teleport")
            && !entity_cfg.BlueprintType.contains("TeleportPoint"));

    let mut ox = 0.0f32;
    let mut oy = if is_pillar_tp { 300.0 } else { 0.0 };
    let mut oz = 0.0f32;
    let mut yaw = base_rot[2];

    let tp_pos = entity_cfg
        .ComponentsData
        .TeleportComponent
        .as_ref()
        .filter(|tc| !tc.Disabled.unwrap_or(false))
        .and_then(|tc| tc.TeleportPos.as_ref())
        .or_else(|| {
            entity_cfg
                .ComponentsData
                .DynamicTeleportComponent
                .as_ref()
                .filter(|dt| !dt.Disabled.unwrap_or(false))
                .and_then(|dt| dt.Offset.as_ref())
        });
    if let Some(p) = tp_pos {
        let px = p.X.unwrap_or(0.0);
        let py = p.Y.unwrap_or(0.0);
        if !is_pillar_tp || (px * px + py * py >= 1.0) {
            ox = px;
            oy = py;
        }
        oz = p.Z.unwrap_or(0.0);
        yaw = base_rot[2] + p.A.unwrap_or(0.0);
    }

    let rotated = gravity_helper::rotate_local_offset_ue([ox, oy, oz], base_rot);
    let lifted = gravity_helper::offset_along_up(
        [
            base_pos[0] + rotated[0],
            base_pos[1] + rotated[1],
            base_pos[2] + rotated[2],
        ],
        base_rot,
        grav.configured.then_some(grav.dir),
        gravity_helper::PLAYER_CAPSULE_HALF_HEIGHT,
    );

    Some(SpawnTransform {
        x: lifted[0],
        y: lifted[1],
        z: lifted[2],
        yaw,
        gravity: grav.dir,
        has_gravity_config: grav.configured,
    })
}

pub(crate) fn enqueue_scene_transfer(
    state: &mut State,
    events: &mut EventQueue,
    target_inst_id: i32,
    location: [f32; 3],
    yaw: f32,
    gravity: Option<[f32; 3]>,
) -> Result<(), String> {
    state
        .player_components
        .scene
        .last_scene_info
        .instance_id = target_inst_id;
    let _ = sonoro_gamesv_logic::helpers::level_play::leave_off_map_level_plays(
        &state.assets,
        &state.fs,
        &mut state.conn,
        state.scene.as_mut(),
        &mut state.player_components.quest,
        Some(&mut state.dirty_saves),
        target_inst_id,
    );
    let _ = state.conn.push_msg(
        LeaveSceneNotify::MSG_ID,
        &LeaveSceneNotify {
            PlayerId: state.player_id,
            SceneId: Vec::new(),
            TransitionOption: Some(Default::default()),
        },
    );
    if let Some(scene) = state.scene.as_mut() {
        scene.pending_transition_gravity = gravity;
    }
    state.dirty_saves.mark_last_scene_dirty();
    events.enqueue(Event::InitialSceneJoin {
        player_id: state.player_id,
        map_config_id: state.assets.resolve_map_config_id(target_inst_id),
        instance_id: target_inst_id,
        location: Some(location),
        rotation: Some([0.0, 0.0, yaw]),
        pending_flow: None,
        transition_option: None,
    });
    Ok(())
}

pub fn handle_teleport_data_request(
    state: &mut State,
    _req: TeleportDataRequest,
) -> Result<TeleportDataResponse, String> {
    let pre_4_0 = sonoro_gamesv_logic::helpers::client_compat::is_player_pre_4_0(state.player_id);
    let mut ids = state.player_components.map.info.unlocked_teleporters.clone();
    for tp in &state.assets.tables.teleporter.items {
        if tp.Type == 3
            && !(pre_4_0 && sonoro_gamesv_logic::helpers::client_compat::is_v4_only_teleporter(tp.Id))
            && !ids.contains(&tp.Id)
        {
            ids.push(tp.Id);
        }
    }
    Ok(TeleportDataResponse {
        ErrorCode: Some(ErrorCode::Success),
        Ids: ids,
    })
}

pub fn handle_teleport_finish_request(
    state: &mut State,
    events: &mut EventQueue,
    _req: TeleportFinishRequest,
) -> Result<TeleportFinishResponse, String> {
    let (has_post_tp, teleported_loc) = if let Some(scene) = state.scene.as_mut() {
        scene.arm_teleport_fall_immunity(sonoro_gamesv_logic::scene::now_millis(), 6_000);
        let loc_opt = scene
            .instance
            .players
            .iter()
            .find(|p| p.id == state.player_id)
            .or_else(|| scene.instance.players.first())
            .map(|p| p.location);
        if let Some(loc) = loc_opt {
            scene.last_spatial_check_loc = loc;
            events.enqueue(Event::SpatialSpawnsCheck {
                player_id: state.player_id,
            });
        }
        (scene.mark_due_teleport_actions(), loc_opt)
    } else {
        (false, None)
    };
    super::flow::clear_client_black_screen_if_idle(state);
    if let Some(coop) = state.coop_service.as_ref()
        && coop.has_room_peers(state.player_id)
        && let Some(scene) = state.scene.as_ref()
    {
        let role_nid = scene.current_role_entity_id();
        let (pos, rot) = scene
            .instance
            .players
            .iter()
            .find(|p| p.id == state.player_id)
            .or_else(|| scene.instance.players.first())
            .map_or(([0.0; 3], [0.0; 3]), |p| (p.location, p.rotation));
        coop.update_player_scene_location(state.player_id, pos, rot, None);
        coop.notify_teleport_state(
            state.player_id,
            EPlayerTeleportState::Default,
            role_nid,
            pos,
            rot,
        );
    }
    if has_post_tp || teleported_loc.is_some() {
        let now_ms = sonoro_gamesv_logic::scene::now_millis();
        let mut qctx = state.quest_context(events);
        if has_post_tp {
            let _ = quest_engine::tree::on_timers_due(&mut qctx, now_ms);
            let _ = quest_engine::tree::finalize_progression(&mut qctx);
        }
        if let Some(loc) = teleported_loc {
            let _ = quest_engine::events::on_teleport_finish(&mut qctx, loc);
        }
    }
    Ok(TeleportFinishResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub(crate) fn teleport_player_to_spawn(
    state: &mut State,
    events: &mut EventQueue,
    target_inst_id: i32,
    target_map_id: i32,
    spawn: SpawnTransform,
    reason: TeleportReason,
    game_ctx: Option<GameCtxPb>,
) -> Result<(), String> {
    let cur_inst_id = state.player_components.scene.last_scene_info.instance_id;
    let cur_map_id = state.assets.resolve_map_config_id(cur_inst_id);
    {
        let mut qctx = state.quest_context(events);
        let _ = quest_actions::clear_active_air_passages(&mut qctx, None);
        if let Err(err) = quest_engine::events::on_player_transfer_or_leave_inst(
            &mut qctx,
            cur_map_id != 8 && target_map_id == 8,
        ) {
            tracing::warn!(target: "teleport", "on_player_transfer_or_leave_inst failed: {err}");
        }
    }

    let target_pos = [spawn.x, spawn.y, spawn.z];
    state.dismount_active_vehicle();
    if cur_inst_id == target_inst_id {
        let mut need_gravity_notify = spawn.has_gravity_config;
        if let Some(scene) = state.scene.as_mut() {
            scene.login_rollback_gravity = None;
            scene.player_reported_range_state.clear();
            scene.arm_teleport_fall_immunity(sonoro_gamesv_logic::scene::now_millis(), 6_000);
            let prev_grav = scene
                .entity(scene.current_role_entity_id())
                .and_then(|e| e.world_item.gravity)
                .map(|g| g.location)
                .unwrap_or([0.0, 0.0, -1.0]);
            let grav_changed = (prev_grav[0] - spawn.gravity[0]).abs() > 0.01
                || (prev_grav[1] - spawn.gravity[1]).abs() > 0.01
                || (prev_grav[2] - spawn.gravity[2]).abs() > 0.01;
            if spawn.has_gravity_config || grav_changed {
                scene.set_current_role_gravity(spawn.gravity);
                need_gravity_notify = true;
            }
            scene.flow_teleported_player = true;
            scene.force_battle_state(false);
            let mut battle_data = Vec::new();
            if scene.append_battle_state_notify(&mut battle_data) {
                let _ = state.conn.push_msg(
                    CombatReceivePackNotify::MSG_ID,
                    &CombatReceivePackNotify { Data: battle_data },
                );
            }
        }
        {
            let mut qctx = state.quest_context(events);
            quest_actions::update_player_scene_state(
                &mut qctx,
                target_pos,
                Some([0.0, 0.0, spawn.yaw]),
            )
            .map_err(|e| e.to_string())?;
        }
        let _ = state.conn.push_msg(
            TeleportNotify::MSG_ID,
            &TeleportNotify {
                MapId: target_map_id,
                Pos: Some(Vector {
                    X: spawn.x,
                    Y: spawn.y,
                    Z: spawn.z,
                }),
                Rot: Some(Vector {
                    X: 0.0,
                    Y: 0.0,
                    Z: spawn.yaw,
                }),
                Gravity: need_gravity_notify.then_some(Vector {
                    X: spawn.gravity[0],
                    Y: spawn.gravity[1],
                    Z: spawn.gravity[2],
                }),
                Reason: Some(reason),
                GameCtx: game_ctx,
                ..Default::default()
            },
        );
        if let Some(coop) = state.coop_service.as_ref() {
            let role_nid = state
                .scene
                .as_ref()
                .map_or(0, |s| s.current_role_entity_id());
            coop.notify_teleport_state(
                state.player_id,
                EPlayerTeleportState::Default,
                role_nid,
                target_pos,
                [0.0, 0.0, spawn.yaw],
            );
        }
    } else {
        if let Some(coop) = state.coop_service.as_ref() {
            coop.notify_teleport_state(
                state.player_id,
                EPlayerTeleportState::Teleporting,
                0,
                target_pos,
                [0.0, 0.0, spawn.yaw],
            );
        }
        enqueue_scene_transfer(
            state,
            events,
            target_inst_id,
            target_pos,
            spawn.yaw,
            Some(spawn.gravity),
        )?;
    }
    Ok(())
}

pub fn handle_teleport_transfer_request(
    state: &mut State,
    events: &mut EventQueue,
    req: TeleportTransferRequest,
) -> Result<TeleportTransferResponse, String> {
    let Some(teleporter) = state
        .assets
        .tables
        .teleporter
        .get_data_by_id(&req.Id)
        .map(|t| t.into_owned())
    else {
        return Ok(TeleportTransferResponse {
            ErrorCode: Some(ErrorCode::ErrTeleportIdNotExist),
            ..Default::default()
        });
    };

    let Some(entity_cfg) = state
        .assets
        .find_level_entity(teleporter.MapId, teleporter.TeleportEntityConfigId)
        .map(|c| c.into_owned())
    else {
        return Ok(TeleportTransferResponse {
            ErrorCode: Some(ErrorCode::ErrTeleportCreatureIdNotExist),
            ..Default::default()
        });
    };

    let is_nexus = role_helper::is_resonance_nexus_config(
        &state.assets,
        teleporter.TeleportEntityConfigId,
    );
    let Some(spawn) = resolve_teleporter_spawn_with_assets(
        Some(&state.assets),
        teleporter.MapId,
        is_nexus,
        &entity_cfg,
    ) else {
        return Ok(TeleportTransferResponse {
            ErrorCode: Some(ErrorCode::ErrTeleportCreatureIdNotExist),
            ..Default::default()
        });
    };

    let is_wiped = state.scene.as_ref().is_some_and(|scene| {
        usize::try_from(scene.formation_info.cur_formation)
            .ok()
            .and_then(|f_idx| scene.formation_info.formations.get(f_idx))
            .is_some_and(|form| role_helper::formation_living_status(scene, form) == LivingStatus::Dead)
    });
    if is_nexus || is_wiped {
        let mut scene = state.scene.take();
        if let Some(sc) = scene.as_mut() {
            role_helper::revive_and_heal_formation_with_dirty(
                &mut state.conn,
                sc,
                &mut state.player_components.role,
                events,
                &state.fs,
                Some(&mut state.dirty_saves),
            );
        }
        state.scene = scene;
    }

    let target_inst_id = state.assets.resolve_instance_id_for_map(teleporter.MapId);
    let game_ctx = Some(GameCtxPb {
        CtxInfo: Some(GameCtxPbCtxInfoOneof::Transfer(TransferCtxPb {
            TeleportId: teleporter.Id,
        })),
        ..Default::default()
    });
    teleport_player_to_spawn(
        state,
        events,
        target_inst_id,
        teleporter.MapId,
        spawn,
        TeleportReason::Transfer,
        game_ctx,
    )?;

    Ok(TeleportTransferResponse {
        ErrorCode: Some(ErrorCode::Success),
        MapId: teleporter.MapId,
        PosX: spawn.x,
        PosY: spawn.y,
        PosZ: spawn.z,
        ..Default::default()
    })
}

pub fn handle_add_temporary_teleport_request(
    state: &mut State,
    req: AddTemporaryTeleportRequest,
) -> Result<AddTemporaryTeleportResponse, String> {
    let pos = req.Pos.unwrap_or_default();
    let rot = req.Rot.unwrap_or_default();
    let inst_id = state.scene.as_ref().map_or(8, |s| s.instance_id);
    let map_id = state.assets.resolve_map_config_id(inst_id);
    let mut tp = state
        .player_components
        .map
        .info
        .add_temp_teleport(map_id, req.Area, &pos, &rot);
    if let Some(last) = state.player_components.map.info.temp_teleports.last_mut() {
        last.inst_id = inst_id;
        tp.inst_id = inst_id;
    }
    state.dirty_saves.mark_map_dirty();

    let _ = state.conn.push_msg(
        AddTemporaryTeleportInfoNotify::MSG_ID,
        &AddTemporaryTeleportInfoNotify {
            TemporaryTeleportInfo: Some(tp.to_pb()),
        },
    );
    Ok(AddTemporaryTeleportResponse {
        TemporaryTeleportId: tp.id,
        Code: Some(ErrorCode::Success),
    })
}

pub fn handle_remove_temporary_teleport_request(
    state: &mut State,
    req: RemoveTemporaryTeleportRequest,
) -> Result<RemoveTemporaryTeleportResponse, String> {
    let removed = state
        .player_components
        .map
        .info
        .remove_temp_teleport(req.TemporaryTeleportId);
    if removed {
        state.dirty_saves.mark_map_dirty();
        let _ = state.conn.push_msg(
            RemoveTemporaryTeleportNotify::MSG_ID,
            &RemoveTemporaryTeleportNotify {
                TemporaryTeleportId: req.TemporaryTeleportId,
            },
        );
    }
    Ok(RemoveTemporaryTeleportResponse {
        ErrCode: Some(if removed {
            ErrorCode::Success
        } else {
            ErrorCode::ErrTeleportIdNotExist
        }),
    })
}

pub fn handle_teleport_to_target_request(
    state: &mut State,
    events: &mut EventQueue,
    req: TeleportToTargetRequest,
) -> Result<TeleportToTargetResponse, String> {
    let Some(tp) = state
        .player_components
        .map
        .info
        .find_temp_teleport(req.TemporaryTeleportId)
    else {
        return Ok(TeleportToTargetResponse {
            ErrCode: Some(ErrorCode::ErrTeleportIdNotExist),
        });
    };

    let yaw = req.Rot.map_or(tp.rot_yaw, |r| r.Yaw);
    let cur_inst_id = state.player_components.scene.last_scene_info.instance_id;
    let cur_map_id = state.assets.resolve_map_config_id(cur_inst_id);
    let tp_map_id = if tp.map_id > 0 {
        tp.map_id
    } else {
        state.assets.resolve_map_config_id(tp.map_id)
    };
    {
        let mut qctx = state.quest_context(events);
        let _ = quest_actions::clear_active_air_passages(&mut qctx, None);
        if let Err(err) = quest_engine::events::on_player_transfer_or_leave_inst(
            &mut qctx,
            cur_map_id != 8 && tp_map_id == 8,
        ) {
            tracing::warn!(target: "teleport", "on_teleport_to_target failed: {err}");
        }
    }

    let target_pos = [tp.pos_x, tp.pos_y, tp.pos_z];
    state.dismount_active_vehicle();
    let cur_inst_id = state.scene.as_ref().map_or(0, |s| s.instance_id);
    let target_inst_id = if tp.inst_id > 0
        && state
            .assets
            .tables
            .instance_dungeon
            .get_data_by_id(&tp.inst_id)
            .is_some()
    {
        tp.inst_id
    } else {
        state.assets.resolve_instance_id_for_map(tp_map_id)
    };

    if cur_inst_id == target_inst_id {
        let mut need_gravity_notify = false;
        if let Some(scene) = state.scene.as_mut() {
            scene.player_reported_range_state.clear();
            scene.arm_teleport_fall_immunity(sonoro_gamesv_logic::scene::now_millis(), 6_000);
            let default_grav = [0.0f32, 0.0, -1.0];
            let prev_grav = scene
                .entity(scene.current_role_entity_id())
                .and_then(|e| e.world_item.gravity)
                .map(|g| g.location)
                .unwrap_or(default_grav);
            if (prev_grav[0] - default_grav[0]).abs() > 0.01
                || (prev_grav[1] - default_grav[1]).abs() > 0.01
                || (prev_grav[2] - default_grav[2]).abs() > 0.01
            {
                scene.set_current_role_gravity(default_grav);
                scene.login_rollback_gravity = None;
                need_gravity_notify = true;
            }
            scene.force_battle_state(false);
            let mut battle_data = Vec::new();
            if scene.append_battle_state_notify(&mut battle_data) {
                let _ = state.conn.push_msg(
                    CombatReceivePackNotify::MSG_ID,
                    &CombatReceivePackNotify { Data: battle_data },
                );
            }
        }
        let mut qctx = state.quest_context(events);
        quest_actions::update_player_scene_state(&mut qctx, target_pos, Some([0.0, 0.0, yaw]))
            .map_err(|e| e.to_string())?;
        let _ = state.conn.push_msg(
            TeleportNotify::MSG_ID,
            &TeleportNotify {
                MapId: tp_map_id,
                Pos: Some(Vector {
                    X: target_pos[0],
                    Y: target_pos[1],
                    Z: target_pos[2],
                }),
                Rot: Some(Vector {
                    X: 0.0,
                    Y: 0.0,
                    Z: yaw,
                }),
                Gravity: need_gravity_notify.then_some(Vector {
                    X: 0.0,
                    Y: 0.0,
                    Z: -1.0,
                }),
                Reason: Some(TeleportReason::TemporaryTransfer),
                ..Default::default()
            },
        );
        if let Some(coop) = state.coop_service.as_ref() {
            let role_nid = state
                .scene
                .as_ref()
                .map_or(0, |s| s.current_role_entity_id());
            coop.notify_teleport_state(
                state.player_id,
                EPlayerTeleportState::Default,
                role_nid,
                target_pos,
                [0.0, 0.0, yaw],
            );
        }
    } else {
        if let Some(coop) = state.coop_service.as_ref() {
            coop.notify_teleport_state(
                state.player_id,
                EPlayerTeleportState::Teleporting,
                0,
                target_pos,
                [0.0, 0.0, yaw],
            );
        }
        enqueue_scene_transfer(
            state,
            events,
            target_inst_id,
            target_pos,
            yaw,
            Some([0.0, 0.0, -1.0]),
        )?;
    }

    Ok(TeleportToTargetResponse {
        ErrCode: Some(ErrorCode::Success),
    })
}

pub fn gm_teleport_to_teleporter(
    state: &mut State,
    events: &mut EventQueue,
    tp_id: i32,
) -> Result<String, String> {
    let resp = handle_teleport_transfer_request(
        state,
        events,
        TeleportTransferRequest { Id: tp_id },
    )?;
    if resp.ErrorCode != Some(ErrorCode::Success) {
        return Err(format!(
            "teleport failed ({:?}) for teleporter {tp_id}",
            resp.ErrorCode.unwrap_or(ErrorCode::RequestParamError)
        ));
    }
    Ok(format!(
        "Teleported to Tp #{tp_id} (Map {}, {:.0}, {:.0}, {:.0})",
        resp.MapId, resp.PosX, resp.PosY, resp.PosZ
    ))
}

pub fn gm_teleport_to_coords(
    state: &mut State,
    events: &mut EventQueue,
    x: f32,
    y: f32,
    z: f32,
) -> Result<String, String> {
    if !x.is_finite() || !y.is_finite() || !z.is_finite() {
        return Err("teleport coordinates must be finite numbers".to_string());
    }
    let cur_inst_id = state.player_components.scene.last_scene_info.instance_id;
    let cur_map_id = state.assets.resolve_map_config_id(cur_inst_id);
    let yaw = state
        .scene
        .as_ref()
        .and_then(|s| s.entity(s.current_role_entity_id()))
        .and_then(|e| e.position.as_ref())
        .map_or(0.0, |p| p.rotation[2]);
    let spawn = SpawnTransform {
        x,
        y,
        z,
        yaw,
        gravity: [0.0, 0.0, -1.0],
        has_gravity_config: false,
    };
    teleport_player_to_spawn(
        state,
        events,
        cur_inst_id,
        cur_map_id,
        spawn,
        TeleportReason::Transfer,
        None,
    )?;
    Ok(format!(
        "Teleported on Map {cur_map_id} to ({x:.1}, {y:.1}, {z:.1})"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sonoro_gamesv_data::tables::entity_components::base_info::{
        BaseInfoComponent, GravityConfigData, GravityDirection,
    };
    use sonoro_gamesv_data::tables::entity_components::components::Components;
    use sonoro_gamesv_data::tables::entity_components::teleport::{Pos, TeleportComponent};
    use sonoro_gamesv_data::tables::level_entity_config::Vector as CfgVector;

    #[test]
    fn resolve_teleporter_spawn_applies_offset_capsule_lift_gravity_and_pillar_fallback() {
        let transform_90 = vec![
            CfgVector {
                X: 100_000.0,
                Y: 200_000.0,
                Z: 30_000.0,
            },
            CfgVector {
                X: 0.0,
                Y: 0.0,
                Z: 9_000.0,
            },
            CfgVector {
                X: 100.0,
                Y: 100.0,
                Z: 100.0,
            },
        ];

        let cfg_with_pos = LevelEntityConfig {
            Id: 1,
            EntityId: 113_003_404,
            BlueprintType: "Teleport001".to_string(),
            InSleep: false,
            IsHidden: false,
            MapId: 8,
            AreaId: 1101,
            Transform: transform_90.clone(),
            ComponentsData: Components {
                TeleportComponent: Some(TeleportComponent {
                    Disabled: None,
                    TeleporterId: Some(300_011),
                    TeleportPos: Some(Pos {
                        X: Some(100.0),
                        Y: Some(200.0),
                        Z: Some(117.25),
                        A: Some(-45.0),
                    }),
                }),
                ..Default::default()
            },
            ..Default::default()
        };
        let s1 = resolve_teleporter_spawn(false, &cfg_with_pos).unwrap();
        assert!((s1.x - 800.0).abs() < 0.01);
        assert!((s1.y - 2100.0).abs() < 0.01);
        assert!((s1.z - 502.25).abs() < 0.01);
        assert!((s1.yaw - 45.0).abs() < 0.01);
        assert!(!s1.has_gravity_config);

        let cfg_null_z = LevelEntityConfig {
            Id: 2,
            EntityId: 113_003_404,
            BlueprintType: "branch2.0_TeleportPoint".to_string(),
            InSleep: false,
            IsHidden: false,
            MapId: 8,
            AreaId: 1101,
            Transform: transform_90.clone(),
            ComponentsData: Components {
                TeleportComponent: Some(TeleportComponent {
                    Disabled: None,
                    TeleporterId: Some(300_011),
                    TeleportPos: Some(Pos {
                        X: None,
                        Y: None,
                        Z: None,
                        A: Some(-10.0),
                    }),
                }),
                ..Default::default()
            },
            ..Default::default()
        };
        let s2 = resolve_teleporter_spawn(false, &cfg_null_z).unwrap();
        assert!((s2.x - 1000.0).abs() < 0.01);
        assert!((s2.y - 2000.0).abs() < 0.01);
        assert!((s2.z - 385.0).abs() < 0.01);
        assert!((s2.yaw - 80.0).abs() < 0.01);

        let cfg_pillar_fallback = LevelEntityConfig {
            Id: 3,
            EntityId: 113_003_404,
            BlueprintType: "Teleport3".to_string(),
            InSleep: false,
            IsHidden: false,
            MapId: 8,
            AreaId: 1101,
            Transform: transform_90,
            ComponentsData: Components::default(),
            ..Default::default()
        };
        let s3 = resolve_teleporter_spawn(false, &cfg_pillar_fallback).unwrap();
        assert!((s3.x - 700.0).abs() < 0.01);
        assert!((s3.y - 2000.0).abs() < 0.01);
        assert!((s3.z - 385.0).abs() < 0.01);

        let transform_inverted = vec![
            CfgVector {
                X: 100_000.0,
                Y: 200_000.0,
                Z: 30_000.0,
            },
            CfgVector {
                X: 18_000.0,
                Y: 0.0,
                Z: 0.0,
            },
            CfgVector {
                X: 100.0,
                Y: 100.0,
                Z: 100.0,
            },
        ];
        let cfg_inverted = LevelEntityConfig {
            Id: 4,
            EntityId: 169_750_416,
            BlueprintType: "Teleport2".to_string(),
            InSleep: false,
            IsHidden: false,
            MapId: 903,
            AreaId: 1,
            Transform: transform_inverted,
            ComponentsData: Components {
                BaseInfoComponent: Some(BaseInfoComponent {
                    GravityConfig: Some(GravityConfigData {
                        GravityDirection: Some(GravityDirection {
                            Type: Some("WorldAxis".to_string()),
                            WorldAxis: Some("PositiveZ".to_string()),
                            Direction: None,
                        }),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                TeleportComponent: Some(TeleportComponent {
                    Disabled: None,
                    TeleporterId: Some(390_302),
                    TeleportPos: Some(Pos {
                        X: Some(100.0),
                        Y: Some(200.0),
                        Z: None,
                        A: Some(90.0),
                    }),
                }),
                ..Default::default()
            },
            ..Default::default()
        };
        let s4 = resolve_teleporter_spawn(false, &cfg_inverted).unwrap();
        assert!((s4.x - 1100.0).abs() < 0.01);
        assert!((s4.y - 1800.0).abs() < 0.01);
        assert!((s4.z - 215.0).abs() < 0.01);
        assert!(s4.has_gravity_config);
        assert!((s4.gravity[2] - 1.0).abs() < 0.01);
    }
}
