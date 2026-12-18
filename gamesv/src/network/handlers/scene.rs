use sonoro_gamesv_data::asset_indexes::{entity_world_pos, entity_world_rot};
use sonoro_gamesv_logic::commands::entity as entity_cmd;
use sonoro_gamesv_logic::component::comp_util;
use sonoro_gamesv_logic::component::entity::small::{ConfigComponent, ConfigType, EntityState, EntityType, PositionComponent, VehicleComponent};
use sonoro_gamesv_logic::component::entity::EntityComponentStorage;
use sonoro_gamesv_logic::event_queue::EventQueue;
use sonoro_gamesv_logic::events::Event;
use sonoro_gamesv_logic::helpers::{
    entity_proto,
    level_play::{self, LevelPlayContext},
    map as map_helper, quest_actions, quest_engine, role as role_helper,
};
use sonoro_gamesv_logic::scene::{DynamicInteractKind, now_millis};
use sonoro_proto::enums::{BtType, ERemoveEntityType, ErrorCode, ExitVehicleType, VehicleSource};
use sonoro_proto::pb::{
    AnimalDestroyRequest, AnimalDestroyResponse, AnimalDieRequest, AnimalDieResponse,
    AnimalDropRequest, AnimalDropResponse, ApplySceneClientEntityIncIdRequest,
    ApplySceneClientEntityIncIdResponse, AwakeItemVehicleRequest, AwakeItemVehicleResponse,
    ChangeWeatherRequest, ChangeWeatherResponse, ClientEntityInfoPb,
    ClientEntityInfoPbDOLLARFyOneof, ClientEntityInfoPbWFyOneof, EntityActiveRequest,
    EntityActiveResponse, EntityDynamicInteractRequest, EntityDynamicInteractResponse,
    EntityEnterVehicleRequest, EntityEnterVehicleRequestExitOneof, EntityEnterVehicleResponse,
    EntityInteractRequest, EntityInteractResponse, EntityPosAbnormalRequest,
    EntityPosAbnormalResponse, EntityPosResetNotify, EntityPositionRequest,
    EntityPositionResponse, EntityRemoveInfo, EntityRemoveNotify, FlowStartNotify,
    GetRewardTreasureBoxRequest, GetRewardTreasureBoxResponse, JoinSceneNotifyConfirmRequest,
    JoinSceneNotifyConfirmResponse, MovePackageNotify, MovePackagePush,
    PlayerMotionRequest, PlayerMotionResponse, Rotator,
    SceneLoadingFinishNotify, SceneLoadingFinishRequest, SceneLoadingFinishResponse, TeleportUpdateNotify,
    UpdateSceneDateRequest, UpdateSceneDateResponse, Vector, VehicleChangePassengerRequest, VehicleChangePassengerResponse, VehicleEnterSharingRequest,
    VehicleEnterSharingResponse, VehicleFinishRequest, VehicleFinishResponse,
    VehiclePassengerUpdateNotify, VehicleRemovePassengerRequest, VehicleRemovePassengerResponse,
    VehicleRequest, VehicleResponse, VehicleUpdateEntityNotify,
    VehicleUpdateNotify,
};

use super::State;

pub fn handle_join_scene_notify_confirm_request(
    state: &mut State,
    events: &mut EventQueue,
    req: JoinSceneNotifyConfirmRequest,
) -> Result<JoinSceneNotifyConfirmResponse, String> {
    if state.scene.is_some() && req.SceneTraceId > 0 {
        let mut qctx = state.quest_context(events);
        if let Err(err) = quest_engine::on_scene_trace(&mut qctx, req.SceneTraceId) {
            tracing::warn!(target: "scene", "on_scene_trace failed: {err}");
        }
    }
    let key = format!("scene:join_confirm:{}", req.SceneTraceId);
    state.player_components.progress.info.mark_claim(&key);
    state.dirty_saves.mark_progress_dirty();
    Ok(JoinSceneNotifyConfirmResponse {})
}

pub fn handle_update_scene_date_request(
    state: &mut State,
    events: &mut EventQueue,
    req: UpdateSceneDateRequest,
) -> Result<UpdateSceneDateResponse, String> {
    let is_ambient_tick = matches!(
        req.Reason,
        None | Some(sonoro_proto::enums::SceneDateUpdateReason::TimeFlowAuto)
    );
    let clock_locked_for_ambient = is_ambient_tick
        && (state.player_components.quest.info.env.time_locked
            || !sonoro_gamesv_logic::helpers::condition::is_function_open(
                &state.eval_context(),
                10018,
            ));
    if clock_locked_for_ambient && req.AddDays == 0 {
        let day = state
            .scene
            .as_ref()
            .map_or(1u32, |s| s.instance.map_time.day);
        return Ok(UpdateSceneDateResponse {
            ErrorCode: Some(ErrorCode::Success),
            CurrDate: day,
        });
    }
    let hour = req.Hour;
    let minute = req.Minute;
    let mut day = 1u32;
    if let Some(s) = state.scene.as_mut() {
        if req.AddDays != 0 {
            s.instance.map_time.day = s.instance.map_time.day.saturating_add(req.AddDays);
        }
        day = s.instance.map_time.day;
    }
    {
        let mut qctx = state.quest_context(events);
        quest_engine::set_scene_time(&mut qctx, hour, minute, false).map_err(|e| e.to_string())?;
    }
    if state.scene.is_some() {
        state.dirty_saves.mark_scene_instance_dirty();
    }
    Ok(UpdateSceneDateResponse {
        ErrorCode: Some(ErrorCode::Success),
        CurrDate: day,
    })
}

pub fn handle_change_weather_request(
    state: &mut State,
    events: &mut EventQueue,
    req: ChangeWeatherRequest,
) -> Result<ChangeWeatherResponse, String> {
    let mut qctx = state.quest_context(events);
    quest_engine::change_weather(&mut qctx, req.WeatherId).map_err(|e| e.to_string())?;
    Ok(ChangeWeatherResponse {
        WeatherId: req.WeatherId,
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_entity_active_request(
    state: &mut State,
    req: EntityActiveRequest,
) -> Result<EntityActiveResponse, String> {
    let Some(scene) = state.scene.as_mut() else {
        return Ok(EntityActiveResponse {
            ErrorCode: Some(ErrorCode::ErrSceneEntityNotExist),
            IsVisible: false,
            Pos: Some(Vector::default()),
            Rot: Some(Rotator::default()),
            AiControlPlayerId: state.player_id,
            ..Default::default()
        });
    };
    let ai_ctrl_id = if scene.player_id != 0 {
        scene.player_id
    } else {
        state.player_id
    };
    if scene.net_id_map.contains_key(&req.EntityId)
        && let Ok(entity_pb) = entity_proto::build(
            &state.assets,
            scene,
            &mut state.buff_timers,
            req.EntityId,
            now_millis(),
        )
    {
        scene.mark_entity_client_activated(req.EntityId);
        return Ok(EntityActiveResponse {
            IsVisible: entity_pb.IsVisible,
            Rot: entity_pb.Rot,
            Pos: entity_pb.Pos,
            ComponentPbs: entity_pb.ComponentPbs,
            AiControlPlayerId: ai_ctrl_id,
            ..Default::default()
        });
    }

    if let Some((peer_snap, peer_role_opt)) = state
        .coop_service
        .as_ref()
        .and_then(|c| c.find_room_peer_entity(state.player_id, req.EntityId))
    {
        let (is_vis, comp_pbs) = match peer_role_opt {
            Some(peer_role) => (
                peer_role.role_id == peer_snap.cur_role_id,
                peer_role
                    .entity_pb
                    .as_ref()
                    .map_or_else(Vec::new, |e| e.ComponentPbs.clone()),
            ),
            None => (
                true,
                peer_snap
                    .player_entity_pb
                    .as_ref()
                    .map_or_else(Vec::new, |e| e.ComponentPbs.clone()),
            ),
        };
        return Ok(EntityActiveResponse {
            ErrorCode: Some(ErrorCode::Success),
            IsVisible: is_vis,
            Pos: Some(Vector {
                X: peer_snap.location[0],
                Y: peer_snap.location[1],
                Z: peer_snap.location[2],
            }),
            Rot: Some(Rotator {
                Roll: peer_snap.rotation[0],
                Pitch: peer_snap.rotation[1],
                Yaw: peer_snap.rotation[2],
            }),
            ComponentPbs: comp_pbs,
            AiControlPlayerId: peer_snap.player_id,
            ..Default::default()
        });
    }

    Ok(EntityActiveResponse {
        ErrorCode: Some(ErrorCode::ErrSceneEntityNotExist),
        IsVisible: false,
        Pos: Some(Vector::default()),
        Rot: Some(Rotator::default()),
        AiControlPlayerId: ai_ctrl_id,
        ..Default::default()
    })
}

pub fn handle_player_motion_request(
    state: &mut State,
    events: &mut EventQueue,
    req: PlayerMotionRequest,
) -> Result<PlayerMotionResponse, String> {
    if let Some(m) = req.Motion
        && let Some(scene) = state.scene.as_mut()
    {
        scene.player_motion_type = m;
        scene.has_player_motion = true;
        if quest_engine::events::has_active_motion_listener(
            &state.assets,
            &state.player_components.quest.info,
            Some(&state.player_components.progress.info),
        ) {
            let mut qctx = state.quest_context(events);
            if let Err(err) = quest_engine::events::on_condition_state_changed(&mut qctx) {
                tracing::warn!(target: "scene", "on_player_motion failed: {err}");
            }
        }
    }
    Ok(PlayerMotionResponse {
        ErrorId: Some(ErrorCode::Success),
    })
}

pub(crate) fn resolve_entity_world_position(
    state: &State,
    target_inst_or_map: i32,
    req_cfg_id: i32,
) -> Option<Vector> {
    if req_cfg_id <= 0 {
        return None;
    }
    let resolved_map_id = state.assets.resolve_map_config_id(target_inst_or_map);
    if let Some(scene) = state.scene.as_ref()
        && (scene.instance_id == target_inst_or_map
            || state.assets.resolve_map_config_id(scene.instance_id) == resolved_map_id)
        && let Some(net_id) = scene.find_entity_net_id_by_config_id(req_cfg_id)
        && let Some(pos) = scene.entity(net_id).and_then(|s| s.position)
    {
        return Some(Vector {
            X: pos.location[0],
            Y: pos.location[1],
            Z: pos.location[2],
        });
    }
    if let Some(cfg) = state
        .assets
        .find_level_entity(resolved_map_id, i64::from(req_cfg_id))
        .or_else(|| {
            state
                .assets
                .find_level_entity(target_inst_or_map, i64::from(req_cfg_id))
        })
        && let Some(pos) = entity_world_pos(&cfg)
    {
        return Some(Vector {
            X: pos[0],
            Y: pos[1],
            Z: pos[2],
        });
    }
    None
}

pub fn handle_entity_position_request(
    state: &mut State,
    req: EntityPositionRequest,
) -> Result<EntityPositionResponse, String> {
    let target_map_id = if req.DungeonInstanceId > 0 {
        req.DungeonInstanceId
    } else if let Some(scene) = state.scene.as_ref() {
        scene.instance_id
    } else {
        8
    };

    if let Some(pos) = resolve_entity_world_position(state, target_map_id, req.ConfigId) {
        return Ok(EntityPositionResponse {
            ErrorCode: Some(ErrorCode::Success),
            Pos: Some(pos),
        });
    }

    Ok(EntityPositionResponse {
        ErrorCode: Some(ErrorCode::ErrSceneEntityNotExist),
        Pos: Some(Vector::default()),
    })
}

pub struct PostLoadSyncPlan {
    pub inst_id: i32,
    pub run_world_sync: bool,
    pub skip_initial_map_push: bool,
    pub player_loc: Option<[f32; 3]>,
    pub deferred_flow: Option<sonoro_gamesv_logic::scene::DeferredJoinFlow>,
    pub deferred_teleport: Option<sonoro_proto::pb::TeleportNotify>,
}

pub fn begin_scene_loading_finish(state: &mut State) -> Option<PostLoadSyncPlan> {
    let scene = state.scene.as_mut()?;
    scene.scene_loading_finished = true;
    scene.arm_teleport_fall_immunity(sonoro_gamesv_logic::scene::now_millis(), 6_000);
    let run_deferred = scene.deferred_join_sync_pending;
    if run_deferred {
        scene.clear_active_async_blocking_flow();
    }
    scene.deferred_join_sync_pending = false;
    let already_login_synced = std::mem::take(&mut scene.login_world_synced);
    let skip_initial_map_push = std::mem::take(&mut scene.initial_login_map_synced);
    let inst_id = scene.instance_id;
    let already_instance_synced = scene.synced_world_instance_id == Some(inst_id);
    let player_loc = scene.instance.players.first().map(|p| p.location);
    if let Some(loc) = player_loc {
        scene.last_spatial_check_loc = loc;
    }
    let deferred_flow = scene.deferred_join_flow.take();
    let deferred_teleport = scene.deferred_teleport_notify.take();
    let run_world_sync = run_deferred && !already_login_synced && !already_instance_synced;

    Some(PostLoadSyncPlan {
        inst_id,
        run_world_sync,
        skip_initial_map_push,
        player_loc,
        deferred_flow,
        deferred_teleport,
    })
}

pub fn complete_scene_loading_finish(
    state: &mut State,
    events: &mut EventQueue,
    plan: PostLoadSyncPlan,
    enqueue_spatial: bool,
) -> Result<(), String> {
    if state.scene.is_some() {
        let inst_id = plan.inst_id;
        if plan.run_world_sync {
            if let Some(sc) = state.scene.as_mut() {
                sc.synced_world_instance_id = Some(inst_id);
                sc.lp_post_load_sync_pending = true;
            }
            {
                let mut qctx = state.quest_context(events);
                quest_actions::sync_world_state_on_join(&mut qctx).map_err(|e| e.to_string())?;
                quest_engine::on_scene_loading_finish(&mut qctx).map_err(|e| e.to_string())?;
                if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(&mut qctx) {
                    level_play::sync_on_login(&mut lp_ctx).map_err(|e| e.to_string())?;
                }
                if inst_id != 8 {
                    quest_engine::events::on_dungeon_event(&mut qctx, inst_id, false)
                        .map_err(|e| e.to_string())?;
                }
            }
            if inst_id == 8 && !plan.skip_initial_map_push {
                let _ = state.conn.push_msg(
                    sonoro_proto::pb::LevelPlayInfoNotify::MSG_ID,
                    &sonoro_gamesv_logic::handlers::misc::build_level_play_info_notify_with_progress(
                        &state.assets,
                        &state.player_components.basic,
                        &state.player_components.quest,
                        Some(&state.player_components.progress),
                    ),
                );
                let _ = state.conn.push_msg(
                    sonoro_proto::pb::MapMarkInfoNotify::MSG_ID,
                    &sonoro_gamesv_logic::handlers::misc::build_map_mark_info_notify_with_ctx(
                        &state.assets,
                        &state.player_components.map,
                        &state.player_components.basic,
                        &state.player_components.quest,
                        Some(&state.player_components.inventory),
                        Some(&state.player_components.progress),
                    ),
                );
                sonoro_gamesv_logic::handlers::misc::push_map_and_explore_sync(
                    &mut state.conn,
                    &state.assets,
                    &state.player_components.map,
                    &state.player_components.progress,
                    &state.player_components.quest,
                    inst_id,
                );
            }
        } else if inst_id != 8 {
            let mut qctx = state.quest_context(events);
            quest_engine::on_scene_loading_finish(&mut qctx).map_err(|e| e.to_string())?;
            if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(&mut qctx) {
                level_play::sync_dungeon_level_plays(&mut lp_ctx).map_err(|e| e.to_string())?;
            }
            quest_engine::events::on_dungeon_event(&mut qctx, inst_id, false)
                .map_err(|e| e.to_string())?;
        } else {
            let mut qctx = state.quest_context(events);
            quest_engine::on_scene_loading_finish(&mut qctx).map_err(|e| e.to_string())?;
        }
        if enqueue_spatial && plan.player_loc.is_some() {
            events.enqueue(Event::SpatialSpawnsCheck {
                player_id: state.player_id,
            });
        }
        if let Some(tp) = plan.deferred_teleport {
            if let Some(sc) = state.scene.as_mut() {
                let now_ms = sonoro_gamesv_logic::scene::now_millis();
                sc.arm_teleport_fall_immunity(now_ms, 6_000);
                sc.mark_client_teleport_in_flight(now_ms);
            }
            let _ = state
                .conn
                .push_msg(sonoro_proto::pb::TeleportNotify::MSG_ID, &tp);
        }
        if let Some(flow) = plan.deferred_flow {
            let _ = state.conn.push_msg(
                FlowStartNotify::MSG_ID,
                &FlowStartNotify {
                    FlowIncId: i64::from(flow.inc_id),
                    FlowListName: flow.namespace.into_bytes(),
                    FlowId: flow.id,
                    StateId: flow.state,
                    ..Default::default()
                },
            );
        }
    }
    super::flow::clear_client_black_screen_if_idle(state);
    Ok(())
}

pub fn run_deferred_post_load_sync(
    state: &mut State,
    events: &mut EventQueue,
    run_world_sync: bool,
    skip_initial_map_push: bool,
) -> Result<(), String> {
    let Some(scene) = state.scene.as_ref() else {
        return Ok(());
    };
    let plan = PostLoadSyncPlan {
        inst_id: scene.instance_id,
        run_world_sync,
        skip_initial_map_push,
        player_loc: scene.instance.players.first().map(|p| p.location),
        deferred_flow: None,
        deferred_teleport: None,
    };
    complete_scene_loading_finish(state, events, plan, false)
}

pub fn handle_scene_loading_finish_request(
    state: &mut State,
    events: &mut EventQueue,
    _req: SceneLoadingFinishRequest,
) -> Result<SceneLoadingFinishResponse, String> {
    let plan = begin_scene_loading_finish(state);
    super::flow::clear_client_black_screen_if_idle(state);
    if let Some(plan) = plan {
        complete_scene_loading_finish(state, events, plan, true)?;
    } else {
        super::flow::clear_client_black_screen_if_idle(state);
    }
    notify_coop_scene_loading_finished(state);
    Ok(SceneLoadingFinishResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn notify_coop_scene_loading_finished(state: &mut State) {
    if let Some(coop) = state.coop_service.as_ref() {
        let (host_id, peers) = coop.mark_scene_loading_finished(state.player_id);
        for peer_id in &peers {
            coop.enqueue_scene_event(
                *peer_id,
                sonoro_gamesv_logic::coop_service::CoopSceneEvent::PeerLoadingFinished {
                    peer_id: state.player_id,
                },
            );
        }
        if host_id > 0 {
            for peer_snap in coop.get_room_member_snapshots(host_id, state.player_id) {
                if peer_snap.scene_loading_finished {
                    let _ = state.conn.push_msg(
                        SceneLoadingFinishNotify::MSG_ID,
                        &SceneLoadingFinishNotify {
                            PlayerId: peer_snap.player_id,
                        },
                    );
                }
            }
        }
    }
}

fn apply_vehicle_transition(
    state: &mut State,
    events: &mut EventQueue,
    entity_id: i64,
    is_entering: bool,
    seat: i32,
    exit_type: Option<ExitVehicleType>,
    client_predicted: bool,
) -> Result<ErrorCode, String> {
    let cur_veh_cfg = state
        .player_components
        .progress
        .info
        .get_key_int("vehicle:cur");
    let motor_riding = state
        .player_components
        .progress
        .info
        .get_key_int("motor:riding")
        > 0;
    let motor_eid = state
        .player_components
        .progress
        .info
        .get_key_int("motor:entity_id");

    let (player_loc, veh_cfg_id, veh_net_id) = {
        let Some(scene) = state.scene.as_mut() else {
            return Ok(if is_entering {
                ErrorCode::ErrVehicleEntityNotExist
            } else {
                ErrorCode::Success
            });
        };
        let resolved_nid = if scene.net_id_map.contains_key(&entity_id) {
            Some(entity_id)
        } else {
            i32::try_from(entity_id)
                .ok()
                .filter(|&cid| cid > 0)
                .and_then(|cid| scene.find_entity_net_id_by_config_id(cid))
        };
        if !is_entering && entity_id > 0 {
            let cur_veh_nid = i32::try_from(cur_veh_cfg)
                .ok()
                .filter(|&cid| cid > 0)
                .and_then(|cid| scene.find_entity_net_id_by_config_id(cid))
                .or_else(|| {
                    scene
                        .entities
                        .iter()
                        .find(|e| {
                            e.vehicle.as_ref().is_some_and(|v| v.occupied)
                                && e.player_id.is_none_or(|pid| pid == state.player_id)
                        })
                        .map(|e| e.net_id)
                })
                .or_else(|| (motor_riding && motor_eid > 0).then_some(motor_eid));
            match resolved_nid {
                None => {
                    if cur_veh_nid.is_some() || (cur_veh_cfg == 0 && !motor_riding) {
                        return Ok(ErrorCode::Success);
                    }
                }
                Some(target_nid) => {
                    if cur_veh_nid.is_some_and(|cur_nid| cur_nid != target_nid) {
                        return Ok(ErrorCode::Success);
                    }
                    let target_occupied = scene
                        .entity(target_nid)
                        .and_then(|s| s.vehicle.as_ref())
                        .is_some_and(|v| v.occupied);
                    if cur_veh_nid.is_none()
                        && cur_veh_cfg == 0
                        && !motor_riding
                        && !target_occupied
                    {
                        return Ok(ErrorCode::Success);
                    }
                }
            }
        }
        if let Some(target_nid) = resolved_nid
            && let Some(&idx) = scene.net_id_map.get(&target_nid)
        {
            if is_entering {
                for ent in &mut scene.entities {
                    if ent.net_id != target_nid
                        && let Some(veh) = ent.vehicle.as_mut()
                    {
                        veh.occupied = false;
                    }
                }
            }
            let storage = &mut scene.entities[idx];
            if storage.vehicle.is_none() {
                storage.vehicle = Some(VehicleComponent {
                    source: Some(VehicleSource::VehicleSourceNone),
                    ..Default::default()
                });
            }
            if let Some(veh) = storage.vehicle.as_mut() {
                veh.occupied = is_entering;
            }
            let cfg_id = i64::from(storage.config.config_id);
            state.dirty_saves.mark_entity_dirty(target_nid);
            let loc = scene
                .instance
                .players
                .first()
                .map_or([0.0, 0.0, 0.0], |p| p.location);
            sonoro_gamesv_logic::helpers::role::sync_player_vehicle_position_state(scene, is_entering);
            (loc, cfg_id, target_nid)
        } else if is_entering {
            return Ok(ErrorCode::ErrVehicleEntityNotExist);
        } else {
            let loc = scene
                .instance
                .players
                .first()
                .map_or([0.0, 0.0, 0.0], |p| p.location);
            sonoro_gamesv_logic::helpers::role::sync_player_vehicle_position_state(scene, false);
            (loc, 0, entity_id)
        }
    };

    if is_entering || !client_predicted {
        let effective_exit_type = if is_entering {
            Some(ExitVehicleType::ExitVehicleTypeNormal)
        } else {
            exit_type.or(Some(ExitVehicleType::ExitVehicleTypeNormal))
        };
        let _ = state.conn.push_msg(
            VehicleUpdateNotify::MSG_ID,
            &VehicleUpdateNotify {
                EntityId: veh_net_id,
                PlayerId: state.player_id,
                SeatId: if is_entering { seat } else { -1 },
                ExitType: effective_exit_type,
                ClientPredicted: client_predicted,
            },
        );
    }

    state.player_components.progress.info.set_key_int(
        "vehicle:cur",
        if is_entering { veh_cfg_id } else { 0 },
    );
    state.player_components.progress.info.set_key_int(
        "vehicle:seat",
        if is_entering { i64::from(seat) } else { -1 },
    );
    if !is_entering {
        state
            .player_components
            .progress
            .info
            .set_key_int("vehicle:passenger_role", 0);
        state
            .player_components
            .progress
            .info
            .set_key_int("vehicle:passenger_seat", -1);
        state
            .player_components
            .progress
            .info
            .dynamic
            .ints
            .retain(|e| !e.key.starts_with("vehicle:seat_role:"));
        let motor_cfg = state.assets.get_motorcycle_config_id();
        let tracked_motor = state
            .player_components
            .progress
            .info
            .get_key_int("motor:entity_id");
        if motor_cfg.is_some_and(|mid| i64::from(mid) == veh_cfg_id)
            || (tracked_motor > 0 && veh_net_id == tracked_motor)
            || veh_cfg_id == 0
        {
            state
                .player_components
                .progress
                .info
                .set_key_int("motor:riding", 0);
            state
                .player_components
                .progress
                .info
                .set_key_int("motor:entity_id", 0);
        }
    }
    state.dirty_saves.mark_progress_dirty();

    let mut qctx = state.quest_context(events);
    if let Err(err) =
        quest_engine::events::on_player_move(&mut qctx, player_loc[0], player_loc[1], player_loc[2])
    {
        tracing::warn!(target: "scene", "on_player_move failed: {err}");
    }
    if let Err(err) = quest_engine::events::on_condition_state_changed(&mut qctx) {
        tracing::warn!(target: "scene", "on_condition_state_changed failed: {err}");
    }
    Ok(ErrorCode::Success)
}

pub fn handle_vehicle_request(
    state: &mut State,
    events: &mut EventQueue,
    req: VehicleRequest,
) -> Result<VehicleResponse, String> {
    let code = apply_vehicle_transition(
        state,
        events,
        req.EntityId,
        req.IsGetOn,
        req.SeatId,
        req.ExitType,
        req.ClientPredicted,
    )?;
    Ok(VehicleResponse {
        ErrorCode: Some(code),
    })
}

fn resolve_active_vehicle_entity_id(state: &State) -> i64 {
    let Some(scene) = state.scene.as_ref() else {
        return 0;
    };
    if let Some(found) = scene.entities.iter().find(|e| {
        e.vehicle.as_ref().is_some_and(|v| v.occupied)
            && e.player_id.is_none_or(|pid| pid == state.player_id)
    }) {
        return found.net_id;
    }
    let cur_cfg = state
        .player_components
        .progress
        .info
        .get_key_int("vehicle:cur");
    i32::try_from(cur_cfg)
        .ok()
        .filter(|&cid| cid > 0)
        .and_then(|cid| scene.find_entity_net_id_by_config_id(cid))
        .unwrap_or(0)
}

pub fn handle_vehicle_finish_request(
    _state: &mut State,
    _req: VehicleFinishRequest,
) -> Result<VehicleFinishResponse, String> {
    Ok(VehicleFinishResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_vehicle_change_passenger_request(
    state: &mut State,
    req: VehicleChangePassengerRequest,
) -> Result<VehicleChangePassengerResponse, String> {
    if req.RoleId <= 0 || !state.player_components.role.role_map.contains_key(&req.RoleId) {
        return Ok(VehicleChangePassengerResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
        });
    }
    let veh_entity_id = resolve_active_vehicle_entity_id(state);
    {
        let info = &mut state.player_components.progress.info;
        info.set_key_int("vehicle:passenger_role", i64::from(req.RoleId));
        info.set_key_int("vehicle:passenger_seat", i64::from(req.SeatId));
        info.set_key_int(
            &format!("vehicle:seat_role:{}", req.SeatId),
            i64::from(req.RoleId),
        );
    }
    state.dirty_saves.mark_progress_dirty();
    let _ = state.conn.push_msg(
        VehiclePassengerUpdateNotify::MSG_ID,
        &VehiclePassengerUpdateNotify {
            PlayerId: state.player_id,
            RoleId: req.RoleId,
            EntityId: veh_entity_id,
            SeatId: req.SeatId,
        },
    );
    Ok(VehicleChangePassengerResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_vehicle_remove_passenger_request(
    state: &mut State,
    req: VehicleRemovePassengerRequest,
) -> Result<VehicleRemovePassengerResponse, String> {
    let veh_entity_id = resolve_active_vehicle_entity_id(state);
    {
        let info = &mut state.player_components.progress.info;
        let cur_role = info.get_key_int("vehicle:passenger_role");
        let cur_seat = info.get_key_int("vehicle:passenger_seat");
        if req.RoleId == 0 || cur_role == i64::from(req.RoleId) {
            info.set_key_int("vehicle:passenger_role", 0);
            info.set_key_int("vehicle:passenger_seat", -1);
            if cur_seat >= 0 {
                info.set_key_int(&format!("vehicle:seat_role:{cur_seat}"), 0);
            }
        }
        for kv in &mut info.dynamic.ints {
            if kv.key.starts_with("vehicle:seat_role:") && kv.val == i64::from(req.RoleId) {
                kv.val = 0;
            }
        }
    }
    state.dirty_saves.mark_progress_dirty();
    let _ = state.conn.push_msg(
        VehiclePassengerUpdateNotify::MSG_ID,
        &VehiclePassengerUpdateNotify {
            PlayerId: state.player_id,
            RoleId: req.RoleId,
            EntityId: veh_entity_id,
            SeatId: -1,
        },
    );
    Ok(VehicleRemovePassengerResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_vehicle_enter_sharing_request(
    state: &mut State,
    req: VehicleEnterSharingRequest,
) -> Result<VehicleEnterSharingResponse, String> {
    state
        .player_components
        .progress
        .info
        .set_key_int("vehicle:sharing", if req.IsEnter { 1 } else { 0 });
    state.dirty_saves.mark_progress_dirty();
    Ok(VehicleEnterSharingResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_awake_item_vehicle_request(
    state: &mut State,
    events: &mut EventQueue,
    req: AwakeItemVehicleRequest,
) -> Result<AwakeItemVehicleResponse, String> {
    state.player_components.progress.info.set_key_int(
        &format!("vehicle:awake:{}", req.ItemID),
        i64::from(req.PosEntityId),
    );
    let target_transform: Option<([f32; 3], [f32; 3])> = state.scene.as_ref().and_then(|scene| {
        if req.PosEntityId > 0
            && let Some(cfg) = state
                .assets
                .find_level_entity(scene.instance_id, i64::from(req.PosEntityId))
            && let Some(pos) = entity_world_pos(&cfg)
        {
            return Some((pos, entity_world_rot(&cfg)));
        }
        scene
            .instance
            .players
            .first()
            .map(|p| (p.location, p.rotation))
    });
    if let Some((pos, rot)) = target_transform {
        let map_id = state.scene.as_ref().map_or(0, |s| s.instance_id);
        for (field, val) in ["x", "y", "z"]
            .into_iter()
            .zip(pos)
            .chain(["roll", "pitch", "yaw"].into_iter().zip(rot))
        {
            sonoro_gamesv_logic::helpers::entity_motion::set_scoped_progress_int(
                &mut state.player_components.progress.info,
                Some(&state.assets),
                map_id,
                "world_pos",
                i64::from(req.ItemID),
                &format!(":{field}"),
                i64::from(val.to_bits()),
            );
        }
    }
    let cur_veh_cfg = state
        .player_components
        .progress
        .info
        .get_key_int("vehicle:cur");
    if let Some(scene) = state.scene.as_mut() {
        let stale_summon_nids: Vec<i64> = scene
            .entities
            .iter()
            .filter(|s| {
                s.vehicle.as_ref().is_some_and(|v| {
                    v.source == Some(VehicleSource::VehicleSourceGongduolaSummon)
                        && (!v.occupied || cur_veh_cfg != i64::from(s.config.config_id))
                })
            })
            .map(|s| s.net_id)
            .collect();
        let mut remove_infos = Vec::new();
        for nid in stale_summon_nids {
            if scene.remove(&state.fs, nid).is_ok() {
                remove_infos.push(EntityRemoveInfo {
                    EntityId: nid,
                    Type: Some(ERemoveEntityType::RemoveTypeNormal),
                });
            }
        }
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
    let resolved_tpl_bp = state
        .assets
        .find_template_config_by_id(req.ItemID)
        .map_or_else(
            || "branch2.2_14_Gameplay628".to_string(),
            |tpl| tpl.BlueprintType.clone(),
        );
    {
        let mut qctx = state.quest_context(events);
        quest_actions::ensure_quest_entity_spawned(&mut qctx, req.ItemID);
        if req.ItemID > 0
            && let Some((pos, rot)) = target_transform
            && let Some(scene) = qctx.scene.as_deref_mut()
            && scene.find_entity_net_id_by_config_id(req.ItemID).is_none()
        {
            let _ = entity_cmd::spawn_synthetic_template_entity(
                scene,
                qctx.fs,
                qctx.assets,
                qctx.sink,
                qctx.basic_comp,
                &resolved_tpl_bp,
                i64::from(req.ItemID),
                pos,
                rot,
            );
        }
    }
    if let Some(scene) = state.scene.as_mut()
        && let Some(veh_nid) = scene.find_entity_net_id_by_config_id(req.ItemID)
    {
        if let Some((pos, rot)) = target_transform {
            let fallback_role_grav = (req.PosEntityId <= 0)
                .then(|| {
                    scene
                        .entity(scene.current_role_entity_id())
                        .and_then(|e| e.world_item.gravity.map(|g| g.location))
                })
                .flatten();
            let moved = scene.set_entity_position(veh_nid, pos, Some(rot[2]));
            if let Some(storage) = scene.entity_mut(veh_nid) {
                if let Some(p) = storage.position.as_mut() {
                    p.location = pos;
                    p.rotation = rot;
                }
                storage.world_item.gravity =
                    sonoro_gamesv_logic::helpers::gravity::gravity_from_rotation(rot)
                        .or(fallback_role_grav)
                        .map(|dir| {
                            sonoro_gamesv_logic::component::entity::small::GravityComponent {
                                location: dir,
                            }
                        });
            }
            if moved
                && sonoro_gamesv_logic::helpers::entity_motion::entity_supports_move_package(
                    Some(scene),
                    veh_nid,
                )
            {
                let notify = sonoro_gamesv_logic::helpers::entity_motion::build_move_package_notify(
                    veh_nid,
                    pos,
                    Some(rot),
                    sonoro_gamesv_logic::scene::now_millis(),
                    true,
                );
                let _ = state.conn.push_msg(MovePackageNotify::MSG_ID, &notify);
            }
        }
        if let Some(storage) = scene.entity_mut(veh_nid) {
            let veh = storage.vehicle.get_or_insert_with(VehicleComponent::default);
            veh.source = Some(VehicleSource::VehicleSourceGongduolaSummon);
        }
        state.dirty_saves.mark_entity_dirty(veh_nid);
    }
    state.dirty_saves.mark_progress_dirty();
    let mut qctx = state.quest_context(events);
    quest_engine::events::on_condition_state_changed(&mut qctx).map_err(|e| e.to_string())?;
    Ok(AwakeItemVehicleResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_entity_enter_vehicle_request(
    state: &mut State,
    req: EntityEnterVehicleRequest,
) -> Result<EntityEnterVehicleResponse, String> {
    let Some(scene) = state.scene.as_mut() else {
        return Ok(EntityEnterVehicleResponse {
            ErrorCode: Some(ErrorCode::ErrVehicleEntityNotExist),
        });
    };
    let resolved_veh_nid = if scene.net_id_map.contains_key(&req.VehicleCreatureId) {
        Some(req.VehicleCreatureId)
    } else if !req.IsEntering {
        scene
            .entity(req.EntityId)
            .and_then(|e| e.npc_drive_vehicle.map(|nd| nd.vehicle_entity_id))
            .filter(|&vid| scene.net_id_map.contains_key(&vid))
    } else {
        i32::try_from(req.VehicleCreatureId)
            .ok()
            .filter(|&cid| cid > 0)
            .and_then(|cid| scene.find_entity_net_id_by_config_id(cid))
    };
    let Some(veh_nid) = resolved_veh_nid else {
        if !req.IsEntering {
            if let Some(npc_storage) = scene.entity_mut(req.EntityId) {
                let npc_cfg = npc_storage.config.config_id;
                npc_storage.npc_drive_vehicle = None;
                if npc_cfg > 0 {
                    state
                        .player_components
                        .progress
                        .info
                        .set_key_int(&format!("vehicle:npc:{npc_cfg}"), 0);
                    state
                        .player_components
                        .progress
                        .info
                        .set_key_int(&format!("vehicle:npc_seat:{npc_cfg}"), -1);
                    state.dirty_saves.mark_progress_dirty();
                }
            }
            return Ok(EntityEnterVehicleResponse {
                ErrorCode: Some(ErrorCode::Success),
            });
        }
        return Ok(EntityEnterVehicleResponse {
            ErrorCode: Some(ErrorCode::ErrVehicleEntityNotExist),
        });
    };
    let npc_cfg = scene
        .entity(req.EntityId)
        .map(|s| s.config.config_id)
        .unwrap_or(0);
    let veh_cfg = scene
        .entity(veh_nid)
        .map(|s| s.config.config_id)
        .unwrap_or(0);
    if let Some(npc_storage) = scene.entity_mut(req.EntityId) {
        npc_storage.npc_drive_vehicle = if req.IsEntering {
            Some(
                sonoro_gamesv_logic::component::entity::small::NpcDriveVehicleComponent {
                    vehicle_entity_id: veh_nid,
                    seat: req.Seat,
                },
            )
        } else {
            None
        };
    }
    if npc_cfg > 0 {
        state.player_components.progress.info.set_key_int(
            &format!("vehicle:npc:{npc_cfg}"),
            if req.IsEntering { i64::from(veh_cfg) } else { 0 },
        );
        state.player_components.progress.info.set_key_int(
            &format!("vehicle:npc_seat:{npc_cfg}"),
            if req.IsEntering { i64::from(req.Seat) } else { -1 },
        );
        state.dirty_saves.mark_progress_dirty();
    }
    let player_driving = veh_cfg > 0
        && state
            .player_components
            .progress
            .info
            .get_key_int("vehicle:cur")
            == i64::from(veh_cfg);
    if let Some(&idx) = scene.net_id_map.get(&veh_nid) {
        let storage = &mut scene.entities[idx];
        if storage.vehicle.is_none() {
            storage.vehicle = Some(VehicleComponent {
                source: Some(VehicleSource::VehicleSourceNone),
                ..Default::default()
            });
        }
        if let Some(veh) = storage.vehicle.as_mut() {
            veh.occupied = player_driving;
        }
        state.dirty_saves.mark_entity_dirty(veh_nid);
    }

    let exit_type = if req.IsEntering {
        None
    } else if let Some(EntityEnterVehicleRequestExitOneof::ExitType(et)) = req.Exit {
        Some(et)
    } else {
        None
    };
    let _ = state.conn.push_msg(
        VehicleUpdateEntityNotify::MSG_ID,
        &VehicleUpdateEntityNotify {
            EntityId: req.EntityId,
            VehicleCreatureId: veh_nid,
            Seat: if req.IsEntering { req.Seat } else { -1 },
            IsEntering: req.IsEntering,
            ExitType: exit_type,
            ClientPredicted: req.ClientPredicted,
        },
    );
    Ok(EntityEnterVehicleResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_move_package_push(
    state: &mut State,
    events: &mut EventQueue,
    req: MovePackagePush,
) -> Result<(), String> {
    let sender_id = state.player_id;
    let cur_veh_cid = state
        .player_components
        .progress
        .info
        .get_key_int("vehicle:cur");
    let moving_entities = req.MovingEntities;
    let mut non_player_moved_cfg_ids: Vec<i32> = Vec::new();
    for data in &moving_entities {
        let Some(last_move_replay) = data.MoveInfos.last() else {
            continue;
        };
        let Some(location) = last_move_replay.Location.as_ref() else {
            continue;
        };
        let next_location = [location.X, location.Y, location.Z];
        if !next_location.iter().all(|v| v.is_finite()) {
            continue;
        }
        if let Some(rotation) = last_move_replay.Rotation.as_ref()
            && (!rotation.Roll.is_finite()
                || !rotation.Pitch.is_finite()
                || !rotation.Yaw.is_finite())
        {
            continue;
        }

        let (controlled_by_player, move_quest_pos, mode_changed, next_rot) = {
            let Some(scene) = state.scene.as_mut() else {
                continue;
            };
            let Some(&eidx) = scene.net_id_map.get(&data.EntityId) else {
                continue;
            };
            if scene.entities[eidx].position.is_none() {
                continue;
            }
            let is_direct_control = scene.entities[eidx].direct_control;
            let is_occupied_player_vehicle = (scene.entities[eidx]
                .vehicle
                .as_ref()
                .is_some_and(|v| v.occupied)
                || (cur_veh_cid > 0
                    && i64::from(scene.entities[eidx].config.config_id) == cur_veh_cid))
                && scene.entities[eidx]
                    .player_id
                    .is_none_or(|pid| pid == sender_id);
            let controlled = is_direct_control || is_occupied_player_vehicle;
            if controlled
                && scene.is_stale_pre_teleport_move(
                    eidx,
                    sender_id,
                    next_location,
                    sonoro_gamesv_logic::scene::now_millis(),
                )
            {
                continue;
            }

            let mut move_quest_pos = None;
            let mut mode_changed = false;
            if controlled {
                mode_changed = scene.player_movement_mode != last_move_replay.MovementMode;
                scene.player_movement_mode = last_move_replay.MovementMode;
                scene.has_player_movement_mode = true;
                for player in &mut scene.instance.players {
                    if player.id != sender_id {
                        continue;
                    }
                    player.location = next_location;
                    let dx = player.location[0] - scene.last_spatial_check_loc[0];
                    let dy = player.location[1] - scene.last_spatial_check_loc[1];
                    let dz = player.location[2] - scene.last_spatial_check_loc[2];
                    if dx * dx + dy * dy + dz * dz >= 1200.0 * 1200.0 {
                        scene.last_spatial_check_loc = player.location;
                        events.enqueue(Event::SpatialSpawnsCheck {
                            player_id: sender_id,
                        });
                    }
                    let mdx = player.location[0] - scene.last_quest_move_loc[0];
                    let mdy = player.location[1] - scene.last_quest_move_loc[1];
                    let mdz = player.location[2] - scene.last_quest_move_loc[2];
                    if !scene.has_quest_move_loc || mdx * mdx + mdy * mdy + mdz * mdz >= 50.0 * 50.0
                    {
                        move_quest_pos = Some(player.location);
                    }
                }
            }

            let next_rot_opt = last_move_replay
                .Rotation
                .as_ref()
                .map(|rot| [rot.Roll, rot.Pitch, rot.Yaw]);
            if let Some(pos_comp) = scene.entities[eidx].position.as_mut() {
                pos_comp.location = next_location;
                if let Some(r) = next_rot_opt {
                    pos_comp.rotation = r;
                    if controlled {
                        for player in &mut scene.instance.players {
                            if player.id == sender_id {
                                player.rotation = r;
                            }
                        }
                    }
                }
            }
            if controlled {
                let mut moved_veh_nids: Vec<i64> = Vec::new();
                if is_occupied_player_vehicle {
                    moved_veh_nids.push(data.EntityId);
                }
                if is_direct_control {
                    for (vidx, ent) in scene.entities.iter_mut().enumerate() {
                        if vidx == eidx {
                            continue;
                        }
                        let matches_veh = (ent.vehicle.as_ref().is_some_and(|v| v.occupied)
                            || (cur_veh_cid > 0
                                && i64::from(ent.config.config_id) == cur_veh_cid))
                            && ent.player_id.is_none_or(|pid| pid == sender_id);
                        if matches_veh {
                            moved_veh_nids.push(ent.net_id);
                            if !moving_entities.iter().any(|m| m.EntityId == ent.net_id)
                                && let Some(vpos) = ent.position.as_mut()
                            {
                                vpos.location = next_location;
                                if let Some(r) = next_rot_opt {
                                    vpos.rotation = r;
                                }
                            }
                        }
                    }
                }
                if is_occupied_player_vehicle {
                    for (pidx, ent) in scene.entities.iter_mut().enumerate() {
                        if pidx == eidx {
                            continue;
                        }
                        if ent.direct_control
                            && ent.player_id == Some(sender_id)
                            && !moving_entities.iter().any(|m| m.EntityId == ent.net_id)
                            && let Some(ppos) = ent.position.as_mut()
                        {
                            ppos.location = next_location;
                            if let Some(r) = next_rot_opt {
                                ppos.rotation = r;
                            }
                        }
                    }
                }
                if !moved_veh_nids.is_empty() {
                    for ent in &mut scene.entities {
                        if ent
                            .npc_drive_vehicle
                            .is_some_and(|nd| moved_veh_nids.contains(&nd.vehicle_entity_id))
                            && !moving_entities.iter().any(|m| m.EntityId == ent.net_id)
                            && let Some(npos) = ent.position.as_mut()
                        {
                            npos.location = next_location;
                            if let Some(r) = next_rot_opt {
                                npos.rotation = r;
                            }
                        }
                    }
                }
            }
            if !controlled {
                let cfg_id = scene.entities[eidx].config.config_id;
                if cfg_id > 0 && !non_player_moved_cfg_ids.contains(&cfg_id) {
                    non_player_moved_cfg_ids.push(cfg_id);
                }
            }
            let final_rot = scene.entities[eidx]
                .position
                .map_or([0.0, 0.0, 0.0], |p| p.rotation);
            (controlled, move_quest_pos, mode_changed, final_rot)
        };

        events.enqueue(Event::EntityMovement {
            player_id: sender_id,
            entity_net_id: data.EntityId,
            pos: next_location,
            rot: next_rot,
        });

        if controlled_by_player {
            let mut scene = state.scene.take();
            if let Some(sc) = scene.as_mut() {
                role_helper::heal_formation_if_near_nexus(
                    &mut state.conn,
                    sc,
                    &state.assets,
                    &mut state.player_components.role,
                    events,
                    &state.fs,
                    next_location,
                );
            }
            state.scene = scene;
        }

        if let Some(pos) = move_quest_pos {
            if let Some(scene) = state.scene.as_mut() {
                scene.last_quest_move_loc = pos;
                scene.has_quest_move_loc = true;
            }
            let mut qctx = state.quest_context(events);
            quest_engine::events::on_player_move(&mut qctx, pos[0], pos[1], pos[2])
                .map_err(|e| e.to_string())?;
        }
        if mode_changed {
            let mut qctx = state.quest_context(events);
            if let Err(err) = quest_engine::events::on_condition_state_changed(&mut qctx) {
                tracing::warn!(target: "scene", "on_move_mode failed: {err}");
            }
        }
    }

    if !non_player_moved_cfg_ids.is_empty() {
        let mut qctx = state.quest_context(events);
        quest_engine::events::on_non_player_entity_moves(&mut qctx, &non_player_moved_cfg_ids)
            .map_err(|e| e.to_string())?;
    }

    if let Some(coop) = state.coop_service.as_ref() {
        if let Some(sc) = state.scene.as_ref()
            && let Some(p0) = sc.instance.players.first()
        {
            coop.update_player_scene_location(sender_id, p0.location, p0.rotation, None);
        }
        coop.broadcast_move_except(sender_id, moving_entities);
    }
    Ok(())
}

pub fn handle_apply_scene_client_entity_inc_id_request(
    state: &mut State,
    req: ApplySceneClientEntityIncIdRequest,
) -> Result<ApplySceneClientEntityIncIdResponse, String> {
    let Some(scene) = state.scene.as_mut() else {
        return Ok(ApplySceneClientEntityIncIdResponse::default());
    };
    let sender_id = state.player_id;
    let mut infos = Vec::with_capacity(req.EntityConfigId.len());
    for cfg_id in req.EntityConfigId {
        let found = scene.find_entity_net_id_by_config_id(cfg_id);
        let net_id = match found {
            Some(nid) => nid,
            None => {
                let net_id = scene.alloc_next_entity_id();
                let mut storage = EntityComponentStorage::new(
                    net_id,
                    ConfigComponent {
                        camp: 0,
                        state: EntityState::Default,
                        entity_type: EntityType::SceneEntity,
                        config_type: ConfigType::Template,
                        config_id: cfg_id,
                    },
                );
                storage.position = Some(PositionComponent {
                    location: [-10_000.0, -10_000.0, -10_000.0],
                    rotation: [0.0, 0.0, 0.0],
                });
                storage.player_id = Some(sender_id);
                storage.actor_visible = true;
                storage.world_item.client_data = Some((true, i64::from(sender_id), 0));
                if let Err(err) = scene.spawn_with_net_id(net_id, storage) {
                    tracing::warn!("ApplySceneClientEntityIncId spawn failed for {cfg_id}: {err}");
                }
                net_id
            }
        };
        infos.push(ClientEntityInfoPb {
            EntityConfigId: cfg_id,
            IsClientEntityConfig: true,
            DOLLARFy: Some(ClientEntityInfoPbDOLLARFyOneof::IncId(net_id)),
            WFy: Some(ClientEntityInfoPbWFyOneof::ServerRealExist(found.is_some())),
        });
    }
    Ok(ApplySceneClientEntityIncIdResponse {
        ErrorCode: 0,
        InstId: scene.instance_id,
        ClientEntityInfo: infos,
    })
}

fn normal_interact_request_error(
    state: &State,
    entity_net_id: i64,
    option_index: i32,
) -> Option<ErrorCode> {
    if option_index < 0 {
        return Some(ErrorCode::ErrInteractOptionGuidInvalid);
    }
    let scene = state.scene.as_ref()?;
    let config_id = match scene.find_config_id_by_net_id(entity_net_id) {
        Some(cid) => cid,
        None => return Some(ErrorCode::ErrSceneEntityNotExist),
    };
    let level_entity = state
        .assets
        .find_level_entity(scene.instance_id, i64::from(config_id))?;
    let mut components = level_entity.ComponentsData.clone();
    if let Some(tpl) = state.assets.find_template_config(&level_entity.BlueprintType) {
        tpl.ComponentsData.merge_into(&mut components);
    }
    let has_wuwago = option_index == 0 && has_wuwago_interact_config(&components);
    let Some(ot) = components.InteractComponent.as_ref() else {
        return (!has_wuwago).then_some(ErrorCode::ErrInteractComponentNotExist);
    };
    if ot.Disabled.unwrap_or(false) {
        return (!has_wuwago).then_some(ErrorCode::ErrInteractComponentNotExist);
    }
    let idx = usize::try_from(option_index).ok()?;
    if idx >= ot.Options.len() {
        let has_dyn = scene.dynamic_interact_options.iter().any(|o| {
            o.entity_net_id == entity_net_id || (config_id > 0 && o.entity_config_id == config_id)
        });
        if !has_dyn && !has_wuwago {
            return Some(ErrorCode::ErrInteractOptionGuidInvalid);
        }
    }
    None
}

fn has_wuwago_interact_config(
    comps: &sonoro_gamesv_data::tables::entity_components::Components,
) -> bool {
    comps
        .extra
        .iter()
        .chain(comps.template_extra.iter())
        .any(|e| match e {
            sonoro_gamesv_data::tables::entity_components::extra::ExtraEntry::WuWaGoComponent(w) => {
                w.WuWaGoEntity
                    .as_ref()
                    .and_then(|v| v.get("InteractConfig"))
                    .and_then(|v| v.as_array())
                    .is_some_and(|arr| !arr.is_empty())
            }
            _ => false,
        })
}

fn try_unlock_teleporter_for_interaction(state: &mut State, entity_id: i64) -> Result<bool, String> {
    let Some(scene) = state.scene.as_mut() else {
        return Ok(false);
    };
    let mut is_nexus_interaction = false;
    let target_config_id = scene.find_config_id_by_net_id(entity_id);
    if let Some(cid) = target_config_id
        && role_helper::is_resonance_nexus_config(&state.assets, i64::from(cid))
    {
        is_nexus_interaction = true;
    }

    let player_loc = scene.instance.players.first().map(|p| p.location);
    let map_id = state.assets.resolve_map_config_id(scene.instance_id);
    let mut changed = false;
    let mut newly_unlocked_tps = Vec::new();
    let mut quest_dirty = false;

    for &tp_idx in state.assets.indexes.teleporter_indices_for_map(map_id) {
        let tp = &state.assets.tables.teleporter.items[tp_idx as usize];
        let mut matched = target_config_id.is_some_and(|cid| i64::from(cid) == tp.TeleportEntityConfigId)
            || entity_id == tp.TeleportEntityConfigId;
        if !matched
            && target_config_id.is_none()
            && let Some(loc) = player_loc
            && let Some(cfg) = state
                .assets
                .find_level_entity(tp.MapId, tp.TeleportEntityConfigId)
            && let Some(tp_pos) = entity_world_pos(&cfg)
        {
            let dx = tp_pos[0] - loc[0];
            let dy = tp_pos[1] - loc[1];
            let dz = tp_pos[2] - loc[2];
            if dx * dx + dy * dy + dz * dz <= 800.0 * 800.0 {
                matched = true;
            }
        }
        if !matched {
            continue;
        }
        if role_helper::is_resonance_nexus_config(&state.assets, tp.TeleportEntityConfigId)
            || tp.Type == 1
        {
            is_nexus_interaction = true;
        }
        if state.player_components.map.info.unlock_teleporter(tp.Id) {
            changed = true;
            newly_unlocked_tps.push(tp.Id);
            if let Ok(cfg_id32) = i32::try_from(tp.TeleportEntityConfigId)
                && cfg_id32 > 0
            {
                state.player_components.quest.info.set_entity_state_in_map(
                    scene.instance_id,
                    tp.TeleportEntityConfigId,
                    "关卡.Common.状态.激活",
                    quest_actions::is_multi_map_entity(&state.assets, tp.TeleportEntityConfigId),
                );
                quest_dirty = true;
                if let Some(nid) = scene.find_entity_net_id_by_config_id(cfg_id32)
                    && let Some(upd) = scene.update_entity_state_tag(
                        &state.assets.tables.gameplay_tag_remap,
                        nid,
                        "关卡.Common.状态.激活",
                    )
                {
                    quest_actions::emit_entity_state_tag_update_checked(
                        scene,
                        Some(&state.assets),
                        &mut state.conn,
                        nid,
                        upd,
                    );
                }
            }
        }
        if tp.Type == 1
            && tp.FogId > 0
            && map_helper::unlock_fog_and_siblings(
                &mut state.conn,
                &state.assets,
                &mut state.player_components.map,
                tp.FogId,
            )
        {
            changed = true;
        }
    }

    if quest_dirty {
        state.dirty_saves.mark_quest_dirty();
    }
    if changed {
        state.dirty_saves.mark_map_dirty();
        if !newly_unlocked_tps.is_empty() {
            let _ = state.conn.push_msg(
                TeleportUpdateNotify::MSG_ID,
                &TeleportUpdateNotify {
                    Ids: newly_unlocked_tps,
                },
            );
        }
    }

    Ok(is_nexus_interaction)
}

pub fn handle_entity_interact_request(
    state: &mut State,
    events: &mut EventQueue,
    req: EntityInteractRequest,
) -> Result<EntityInteractResponse, String> {
    if let Some(err_code) = normal_interact_request_error(state, req.EntityId, req.OptionIndex) {
        if err_code == ErrorCode::ErrSceneEntityNotExist
            && state.scene.as_ref().is_some_and(|s| {
                s.was_recently_consumed_interact_entity(
                    req.EntityId,
                    sonoro_gamesv_logic::scene::now_millis(),
                )
            })
        {
            return Ok(EntityInteractResponse {
                ErrorCode: Some(ErrorCode::Success),
                Interacting: false,
            });
        }
        return Ok(EntityInteractResponse {
            ErrorCode: Some(err_code),
            Interacting: false,
        });
    }
    if let Some(sc) = state.scene.as_ref() {
        let cfg_id = sc
            .find_config_id_by_net_id(req.EntityId)
            .unwrap_or_else(|| i32::try_from(req.EntityId).unwrap_or(0));
        if cfg_id > 0 {
            let eval_ctx = state.eval_context();
            if sonoro_gamesv_logic::handlers::misc::is_entity_blocked_by_locked_level_play(
                &eval_ctx,
                sc.instance_id,
                cfg_id,
            ) {
                return Ok(EntityInteractResponse {
                    ErrorCode: Some(ErrorCode::ErrLevelPlayNotCreate),
                    Interacting: false,
                });
            }
        }
    }
    if try_unlock_teleporter_for_interaction(state, req.EntityId)? {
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

    let existed_before = state
        .scene
        .as_ref()
        .is_some_and(|s| s.entity(req.EntityId).is_some());
    {
        let mut qctx = state.quest_context(events);
        let handled = quest_engine::events::on_interact_handled(&mut qctx, req.EntityId, req.OptionIndex)
            .map_err(|e| e.to_string())?;
        if !handled && let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(&mut qctx) {
            let _ = level_play::on_entity_interact_fallback(&mut lp_ctx, req.EntityId)
                .map_err(|e| e.to_string())?;
        }
    }
    if existed_before
        && let Some(sc) = state.scene.as_mut()
        && sc.entity(req.EntityId).is_none()
    {
        sc.record_consumed_interact_entity(
            req.EntityId,
            sonoro_gamesv_logic::scene::now_millis(),
        );
    }

    Ok(EntityInteractResponse {
        ErrorCode: Some(ErrorCode::Success),
        Interacting: false,
    })
}

pub fn handle_get_reward_treasure_box_request(
    state: &mut State,
    events: &mut EventQueue,
    req: GetRewardTreasureBoxRequest,
) -> Result<GetRewardTreasureBoxResponse, String> {
    let mut qctx = state.quest_context(events);
    if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(&mut qctx) {
        level_play::on_get_reward_treasure_box(&mut lp_ctx, req.EntityId)
            .map_err(|e| e.to_string())?;
    }
    Ok(GetRewardTreasureBoxResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_animal_drop_request(
    state: &mut State,
    events: &mut EventQueue,
    req: AnimalDropRequest,
) -> Result<AnimalDropResponse, String> {
    let mut qctx = state.quest_context(events);
    if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(&mut qctx) {
        level_play::on_animal_drop(&mut lp_ctx, req.EntityId).map_err(|e| e.to_string())?;
    }
    Ok(AnimalDropResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_animal_die_request(
    state: &mut State,
    events: &mut EventQueue,
    req: AnimalDieRequest,
) -> Result<AnimalDieResponse, String> {
    let mut qctx = state.quest_context(events);
    if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(&mut qctx) {
        level_play::on_animal_drop(&mut lp_ctx, req.EntityId).map_err(|e| e.to_string())?;
    }
    Ok(AnimalDieResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_animal_destroy_request(
    state: &mut State,
    events: &mut EventQueue,
    req: AnimalDestroyRequest,
) -> Result<AnimalDestroyResponse, String> {
    let mut qctx = state.quest_context(events);
    if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(&mut qctx) {
        level_play::on_animal_destroy(&mut lp_ctx, req.EntityId).map_err(|e| e.to_string())?;
    }
    Ok(AnimalDestroyResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_entity_dynamic_interact_request(
    state: &mut State,
    events: &mut EventQueue,
    req: EntityDynamicInteractRequest,
) -> Result<EntityDynamicInteractResponse, String> {
    let guid = String::from_utf8_lossy(&req.OptionGuid).into_owned();
    let dynamic_option = state
        .scene
        .as_ref()
        .and_then(|s| s.find_dynamic_interact_option(&guid).cloned());
    let Some(opt) = dynamic_option else {
        return Ok(EntityDynamicInteractResponse {
            ErrorCode: Some(ErrorCode::ErrInteractOptionGuidInvalid),
            Interacting: false,
        });
    };
    if opt.entity_net_id != req.EntityId || opt.kind == DynamicInteractKind::None {
        return Ok(EntityDynamicInteractResponse {
            ErrorCode: Some(ErrorCode::ErrInteractOptionGuidInvalid),
            Interacting: false,
        });
    }

    if try_unlock_teleporter_for_interaction(state, req.EntityId)? {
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

    let mut qctx = state.quest_context(events);
    let target_entity_id = if req.EntityId != 0 {
        req.EntityId
    } else {
        opt.entity_net_id
    };
    let mut handled = false;
    if opt.bt_type == BtType::BtTypeLevelPlay {
        handled = quest_engine::events::execute_level_play_dynamic_interact(
            &mut qctx,
            &opt,
            target_entity_id,
        )
        .map_err(|e| e.to_string())?;
    } else {
        match opt.kind {
            DynamicInteractKind::Flow => {
                if !opt.flow_list_name.is_empty() && opt.flow_id > 0 {
                    quest_engine::triggers::start_flow_params_bt(
                        &mut qctx,
                        opt.quest_id,
                        opt.node_id,
                        opt.bt_type,
                        &opt.flow_list_name,
                        opt.flow_id,
                        opt.state_id,
                        true,
                        false,
                    )
                    .map_err(|e| e.to_string())?;
                    if let Some(sc) = qctx.scene.as_deref_mut()
                        && sc.is_flow_active_for_node(opt.bt_type, opt.quest_id, opt.node_id)
                    {
                        sc.active_flow_owner_entity_id = target_entity_id;
                    }
                    handled = true;
                }
            }
            DynamicInteractKind::Actions => {
                if let Ok(acts) = serde_json::from_str::<Vec<serde_json::Value>>(&opt.actions_json)
                    && !acts.is_empty()
                {
                    quest_engine::triggers::push_dynamic_interact_client_actions(
                        &mut qctx,
                        target_entity_id,
                        &acts,
                    );
                    let prev_owner = if let Some(sc) = qctx.scene.as_deref_mut() {
                        let prev = sc.active_flow_owner_entity_id;
                        sc.active_flow_owner_entity_id = target_entity_id;
                        prev
                    } else {
                        0
                    };
                    let mut cbs = quest_engine::action_callbacks();
                    cbs.bt_type = opt.bt_type;
                    let res = quest_actions::execute_action_list(
                        &mut qctx,
                        &mut cbs,
                        opt.quest_id,
                        opt.node_id,
                        &acts,
                    );
                    if let Some(sc) = qctx.scene.as_deref_mut() {
                        sc.active_flow_owner_entity_id = prev_owner;
                    }
                    res.map_err(|e| e.to_string())?;
                    if let Some(sc) = qctx.scene.as_deref_mut()
                        && sc.has_pending_or_deferred_flow_for_bt_node(
                            opt.bt_type,
                            opt.quest_id,
                            opt.node_id,
                        )
                    {
                        if sc.is_flow_active_for_node(opt.bt_type, opt.quest_id, opt.node_id) {
                            sc.active_flow_owner_entity_id = target_entity_id;
                        }
                        handled = true;
                    }
                }
                if !handled && opt.quest_id > 0 && opt.node_id > 0 {
                    if !quest_engine::triggers::complete_do_interact_from_dynamic_option(
                        &mut qctx,
                        opt.quest_id,
                        opt.node_id,
                        target_entity_id,
                        &guid,
                    )
                    .map_err(|e| e.to_string())?
                    {
                        let _ = quest_engine::events::on_submit_node(
                            &mut qctx,
                            opt.quest_id,
                            i64::from(opt.quest_id),
                            opt.node_id,
                        )
                        .map_err(|e| e.to_string())?;
                    }
                    handled = true;
                }
            }
            DynamicInteractKind::None => {}
        }
    }

    if !handled {
        let _ = quest_engine::events::on_interact_handled(&mut qctx, target_entity_id, 0)
            .map_err(|e| e.to_string())?;
    }

    Ok(EntityDynamicInteractResponse {
        ErrorCode: Some(ErrorCode::Success),
        Interacting: false,
    })
}

pub fn handle_entity_pos_abnormal_request(
    state: &mut State,
    req: EntityPosAbnormalRequest,
) -> Result<EntityPosAbnormalResponse, String> {
    if req.IsAbnormal
        && let Some(scene) = state.scene.as_mut()
        && let Some(cfg_id) = scene.find_config_id_by_net_id(req.EntityId)
        && cfg_id > 0
        && let Some(cfg) = state
            .assets
            .find_level_entity(scene.instance_id, i64::from(cfg_id))
        && let Some(pos) = entity_world_pos(&cfg)
    {
        let rot = sonoro_gamesv_data::asset_indexes::entity_world_rot(&cfg);
        let _ = scene.set_entity_position(req.EntityId, pos, Some(rot[2]));
        if let Some(st) = scene.entity_mut(req.EntityId)
            && let Some(p) = st.position.as_mut()
        {
            p.rotation = rot;
        }
        let info = &mut state.player_components.progress.info;
        let map_id = scene.instance_id;
        for (axis, val) in [
            ("x", pos[0]),
            ("y", pos[1]),
            ("z", pos[2]),
            ("roll", rot[0]),
            ("pitch", rot[1]),
            ("yaw", rot[2]),
        ] {
            sonoro_gamesv_logic::helpers::entity_motion::set_scoped_progress_int(
                info,
                Some(&state.assets),
                map_id,
                "world_pos",
                i64::from(cfg_id),
                &format!(":{axis}"),
                i64::from(val.to_bits()),
            );
        }
        state.dirty_saves.mark_progress_dirty();
        let _ = state.conn.push_msg(
            EntityPosResetNotify::MSG_ID,
            &EntityPosResetNotify { EntityId: cfg_id },
        );
    }
    Ok(EntityPosAbnormalResponse {
        Code: Some(ErrorCode::Success),
    })
}
