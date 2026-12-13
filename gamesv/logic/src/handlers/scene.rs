use std::collections::HashSet;
use std::io;

use crate::coop_service::{
    COOP_ENTITY_SLOT_STRIDE, CoopSceneEvent, CoopScenePlayerSnapshot, CoopSceneRoleSnapshot,
    CoopService,
};

use sonoro_common::fs::FileSystem;
use sonoro_gamesv_data::Assets;
use sonoro_gamesv_data::asset_indexes::{
    self, CellRange, entity_world_pos, entity_world_rot, is_spawnable_blueprint_and_template,
};
use sonoro_gamesv_data::tables::blueprint_config::{EntityLogic, EntityType as BpEntityType};
use sonoro_gamesv_data::tables::entity_components::components::gravity_flip_from_default;
use sonoro_gamesv_data::tables::entity_components::extra::{ExtraEntry, ExtraKind};
use sonoro_gamesv_data::tables::entity_components::interact::InteractComponent as InteractConfig;
use sonoro_gamesv_data::tables::level_entity_config::LevelEntityConfig;
use sonoro_gamesv_fs::formation_info::FormationRole;
use sonoro_gamesv_fs::progress_info::ProgressInfo;
use sonoro_gamesv_fs::quest_info::QuestInfo;
use sonoro_gamesv_fs::scene_instance::ScenePlayer;
use sonoro_proto::enums::{
    EAttributeType, ERemoveEntityType, InfrStatusPb, MoveStatus, SceneMode,
};
use sonoro_proto::pb::{
    AfterJoinSceneNotify, ElevatorMoveNotify, EntityRemoveInfo,
    EntityRemoveNotify, ExploreSkillRoulette, ExploreSkillRouletteUpdateNotify,
    ExploreToolAllNotify, ExploreToolAuthorizationNotify,
    FightFormationNotifyInfo, FightRoleInfo, FightRoleInfos, FlowStartNotify, FormationAttr,
    FormationAttrNotify, FormationRoleInfo, InfrOneRoad, InfrRoadPb,
    InfrRoadUpdateNotify, JoinSceneNotify, MovePackageNotify,
    MoveSplineStatusNotify, PlayerFightFormations, PlayerSceneAoiData, Rotator, SceneAreaState,
    SceneInformation, SceneItemMoveTargetInfo, SceneItemMoveTargetNotify,
    SceneItemSplineRuntimeData, ScenePlayerInformation, SceneRoadSyncNotify, SwitchBattleModeNotify,
    TimeCheckNotify, TransitionOptionPb, UpdateFormationNotify, Vector, VisionExploreSkillNotify,
};
use sonoro_proto::wire::PbEnum;

use crate::commands::entity as entity_cmd;
use crate::component::entity::small::{
    ConfigType, EntityType, LiftComponent, MoveSplineComponent, MoveToPointComponent,
    SceneItemComponent,
};
use crate::component::entity::{EntityComponentStorage, InteractStateComponent};
use crate::component::player::{
    PlayerBasicComponent, PlayerEchoComponent, PlayerGuideComponent, PlayerInventoryComponent,
    PlayerMailComponent, PlayerMapComponent, PlayerMotorComponent, PlayerProgressComponent,
    PlayerQuestComponent, PlayerRoleComponent, PlayerSceneComponent, PlayerWeaponComponent,
};
use crate::event_queue::EventQueue;
use crate::events::{Event, PendingFlow};
use crate::helpers::condition::EvalContext;
use crate::helpers::level_play::{self, LevelPlayContext};
use crate::helpers::quest_types::{ActivityNotifyFn, QuestContext};
use crate::helpers::{
    attributes, autopilot, condition, quest_actions, quest_engine, role as role_helper,
    spline_state, trial_roles,
};
use crate::scene::{DeferredJoinFlow, Scene, now_millis};
use crate::schedulers::{BuffTimerScheduler, DirtySaveQueue};
use crate::sink::PushSink;
use crate::templates::{player_entity_templates, role_entity_templates};

const LAHAI_ROI_DUNGEON_ID: i32 = 906;
const ROULETTE_SLOT_COUNT: usize = 8;
/// Most entities the world spawner keeps in a scene.
const SCENE_ENTITY_CAP: usize = 320;
/// Headroom reserved above `SCENE_ENTITY_CAP` for priority world entities (beacons, chests, NPCs, puzzles).
const SCENE_PRIORITY_CAP: usize = 420;
/// Distance beyond which kept-but-respawnable level scene items are evicted so they never starve the scene cap.
const OVERWORLD_KEPT_EVICT_RADIUS: f32 = 35_000.0;
/// Distance beyond which kept-but-respawnable gravity characters (monsters/NPCs/animals) are evicted
/// so they never fall through unloaded UE World Partition terrain after teleports or long travel.
const KEPT_CHARACTER_EVICT_RADIUS: f32 = 28_000.0;

fn ensure_valid_formation(
    formation_info: &mut sonoro_gamesv_fs::formation_info::FormationInfo,
    basic_comp: &PlayerBasicComponent,
) {
    let cur = &mut formation_info.formations[0];
    let is_empty = cur.roles.iter().all(|r| r.is_none());
    if is_empty {
        let rover_id = if basic_comp.info.attributes.sex == 1 {
            1501
        } else {
            1502
        };
        let starter_roles = [rover_id, 1402, 1202];
        cur.cur_role = starter_roles[0];
        for (i, &role_id) in starter_roles.iter().enumerate() {
            cur.roles[i] = Some(FormationRole {
                role_id,
                entity_id: -1,
                on_stage_without_control: false,
            });
        }
        formation_info.cur_formation = 0;
    } else if formation_info.cur_formation < 0 || formation_info.cur_formation >= 20 {
        formation_info.cur_formation = 0;
    }
}

fn roulette_skill_ids(ids: &[i32]) -> Vec<i32> {
    let mut out = vec![0; ROULETTE_SLOT_COUNT];
    let count = ids.len().min(ROULETTE_SLOT_COUNT);
    out[..count].copy_from_slice(&ids[..count]);
    out
}

fn notify_transport_roadways<S: PushSink + ?Sized>(
    fs: &FileSystem,
    scene: &Scene,
    sink: &mut S,
    assets: &Assets,
) {
    let Some(instance_dungeon) = assets
        .tables
        .instance_dungeon
        .get_data_by_id(&scene.instance_id)
    else {
        return;
    };
    let Ok(roads) = autopilot::road_ids_for_map(assets, fs, instance_dungeon.MapConfigId) else {
        return;
    };
    if roads.is_empty() {
        return;
    }
    sink.push(
        SceneRoadSyncNotify::MSG_ID,
        &SceneRoadSyncNotify {
            InstanceId: scene.instance_id,
            EnabledRoads: roads,
            ..Default::default()
        },
    );
}

fn is_infr_road_completed(progress_info: &ProgressInfo, road_id: i32) -> bool {
    let key = format!("infr:road:{road_id}");
    progress_info.has_claim(&key) || opt_key_int(progress_info, &key).is_some_and(|v| v > 0)
}

fn notify_infrastructure_road_data<S: PushSink + ?Sized>(
    sink: &mut S,
    assets: &Assets,
    progress_info: Option<&ProgressInfo>,
) {
    let roads: Vec<InfrOneRoad> = assets
        .tables
        .infr_road_build
        .items
        .iter()
        .filter(|cfg| cfg.DungeonId == LAHAI_ROI_DUNGEON_ID)
        .map(|cfg| {
            let completed = progress_info.is_some_and(|p| is_infr_road_completed(p, cfg.Id));
            InfrOneRoad {
                RoadId: cfg.Id,
                status: Some(if completed {
                    InfrStatusPb::InfrStatusComplete
                } else {
                    InfrStatusPb::InfrStatusProgress
                }),
                CompleteTime: 0,
                TotalGiftCount: 0,
                LastGiftTime: 0,
            }
        })
        .collect();
    sink.push(
        InfrRoadUpdateNotify::MSG_ID,
        &InfrRoadUpdateNotify {
            RoadInfo: Some(InfrRoadPb {
                Roads: roads,
                ManualTraceRoad: progress_info
                    .and_then(|p| opt_key_int(p, "infr:trace_road"))
                    .unwrap_or(0)
                    .max(0) as i32,
                ..Default::default()
            }),
        },
    );
}

fn opt_key_int(info: &ProgressInfo, key: &str) -> Option<i64> {
    info.dynamic.ints.iter().find(|e| e.key == key).map(|e| e.val)
}

fn stored_world_float(
    info: &ProgressInfo,
    assets: &Assets,
    map_id: i32,
    config_id: i32,
    field: &str,
) -> Option<f32> {
    let raw = crate::helpers::entity_motion::get_scoped_progress_int(
        info,
        Some(assets),
        map_id,
        "world_pos",
        i64::from(config_id),
        &format!(":{field}"),
    )?;
    let bits = u32::try_from(raw).ok()?;
    let value = f32::from_bits(bits);
    value.is_finite().then_some(value)
}

fn stored_world_location(
    info: &ProgressInfo,
    assets: &Assets,
    map_id: i32,
    config_id: i32,
) -> Option<[f32; 3]> {
    Some([
        stored_world_float(info, assets, map_id, config_id, "x")?,
        stored_world_float(info, assets, map_id, config_id, "y")?,
        stored_world_float(info, assets, map_id, config_id, "z")?,
    ])
}

fn push_stored_world_transform<S: PushSink + ?Sized>(
    scene: &Scene,
    assets: &Assets,
    map_id: i32,
    sink: &mut S,
    progress_info: &ProgressInfo,
    config_id: i32,
    net_id: i64,
) {
    if !crate::helpers::entity_motion::entity_supports_move_package(Some(scene), net_id) {
        return;
    }
    if stored_world_float(progress_info, assets, map_id, config_id, "roll").is_none()
        && stored_world_float(progress_info, assets, map_id, config_id, "pitch").is_none()
        && stored_world_float(progress_info, assets, map_id, config_id, "yaw").is_none()
    {
        return;
    }
    let Some(position) = scene.entity(net_id).and_then(|s| s.position) else {
        return;
    };
    let notify = crate::helpers::entity_motion::build_move_package_notify(
        net_id,
        position.location,
        Some(position.rotation),
        now_millis(),
        true,
    );
    sink.push(MovePackageNotify::MSG_ID, &notify);
}

fn lift_stay_pos_matches_spawn(
    assets: &Assets,
    map_id: i32,
    cfg_id: i32,
    floor: i32,
    spawn_pos: [f32; 3],
) -> bool {
    if floor <= 0 {
        return true;
    }
    let Some(cfg) = assets.find_level_entity(map_id, i64::from(cfg_id)) else {
        return true;
    };
    let mut comps = cfg.ComponentsData.clone();
    if let Some(tpl) = assets.find_template_config(&cfg.BlueprintType) {
        tpl.ComponentsData.merge_into(&mut comps);
    }
    let Some(lc) = comps.LiftComponent else {
        return true;
    };
    let Some(arr) = lc.StayPositions.as_array() else {
        return true;
    };
    let Some(entry) = arr.get((floor - 1) as usize).and_then(|v| v.as_object()) else {
        return true;
    };
    let fx = entry.get("X").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
    let fy = entry.get("Y").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
    let fz = entry.get("Z").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
    let init_pos = entity_world_pos(&cfg).unwrap_or([0.0, 0.0, 0.0]);
    let dx = spawn_pos[0] - (init_pos[0] + fx);
    let dy = spawn_pos[1] - (init_pos[1] + fy);
    let dz = spawn_pos[2] - (init_pos[2] + fz);
    dx * dx + dy * dy + dz * dz <= 25.0 * 25.0
}

fn push_stored_elevator_state<S: PushSink + ?Sized>(
    sink: &mut S,
    assets: &Assets,
    map_id: i32,
    progress_info: &ProgressInfo,
    storage: &mut crate::component::entity::EntityComponentStorage,
) {
    let config_id = storage.config.config_id;
    let Some(current_lift) = storage.world_item.lift else {
        return;
    };
    if config_id <= 0 {
        return;
    }
    let Some(raw) = crate::helpers::entity_motion::get_scoped_progress_int(
        progress_info,
        Some(assets),
        map_id,
        "elevator",
        i64::from(config_id),
        "",
    ) else {
        return;
    };
    let Ok(floor) = i32::try_from(raw) else {
        return;
    };
    let _ = lift_stay_pos_matches_spawn;
    // Avoid re-sending ElevatorMoveNotify when the elevator is already at `floor`
    // (`StartPosition == EndPosition` divides by zero -> NaN in `ElevatorNormalMoveStrategy`).
    if floor <= 0 || current_lift.location == floor {
        return;
    }
    storage.world_item.lift = Some(LiftComponent { location: floor });
    sink.push(
        ElevatorMoveNotify::MSG_ID,
        &ElevatorMoveNotify {
            EntityId: storage.net_id,
            Location: floor,
            MoveType: None,
        },
    );
}

fn entity_interact_config(
    assets: &Assets,
    scene: &Scene,
    config_id: i32,
) -> Option<InteractConfig> {
    let config = assets.find_level_entity(scene.instance_id, i64::from(config_id))?;
    let mut components = config.ComponentsData.clone();
    if let Some(tpl) = assets.find_template_config(&config.BlueprintType) {
        tpl.ComponentsData.merge_into(&mut components);
    }
    components.InteractComponent
}

fn apply_stored_world_entity_overrides(
    scene: &mut Scene,
    assets: &Assets,
    fs: &FileSystem,
    progress_comp: &PlayerProgressComponent,
    mut dirty_saves: Option<&mut DirtySaveQueue>,
    config_id: i32,
    net_id: i64,
) -> io::Result<()> {
    if config_id <= 0 || scene.entity(net_id).is_none() {
        return Ok(());
    }
    let info = &progress_comp.info;
    let map_id = assets.resolve_map_config_id(scene.instance_id);
    let mut changed = false;
    let has_explicit_roll = stored_world_float(info, assets, map_id, config_id, "roll").is_some();

    if let (Some(x), Some(y), Some(z)) = (
        stored_world_float(info, assets, map_id, config_id, "x"),
        stored_world_float(info, assets, map_id, config_id, "y"),
        stored_world_float(info, assets, map_id, config_id, "z"),
    ) && let Some(storage) = scene.entity_mut(net_id)
    {
        let mut position = storage.position.unwrap_or_default();
        position.location = [x, y, z];
        if let Some(roll) = stored_world_float(info, assets, map_id, config_id, "roll") {
            position.rotation[0] = roll;
        }
        if let Some(pitch) = stored_world_float(info, assets, map_id, config_id, "pitch") {
            position.rotation[1] = pitch;
        }
        if let Some(yaw) = stored_world_float(info, assets, map_id, config_id, "yaw") {
            position.rotation[2] = yaw;
        }
        storage.position = Some(position);
        changed = true;
    }

    if let Some(raw_camp) = crate::helpers::entity_motion::get_scoped_progress_int(
        info,
        Some(assets),
        map_id,
        "world_camp",
        i64::from(config_id),
        "",
    ) && let Ok(camp32) = i32::try_from(raw_camp)
        && let Some(storage) = scene.entity_mut(net_id)
    {
        storage.config.camp = camp32;
        changed = true;
    }

    if let Some(raw_lift) = crate::helpers::entity_motion::get_scoped_progress_int(
        info,
        Some(assets),
        map_id,
        "lift_target",
        i64::from(config_id),
        "",
    ) && let Ok(lift_loc) = i32::try_from(raw_lift)
        && let Some(storage) = scene.entity_mut(net_id)
    {
        storage.world_item.lift = Some(LiftComponent { location: lift_loc });
        changed = true;
    }

    let mut resolved_grav_flip = None;
    if let Some(raw) = crate::helpers::entity_motion::get_scoped_progress_int(
        info,
        Some(assets),
        map_id,
        "gravity",
        i64::from(config_id),
        "",
    ) {
        if (0..=3).contains(&raw) {
            let gv = raw as i32;
            resolved_grav_flip = Some(gv);
            if let Some(storage) = scene.entity_mut(net_id) {
                storage.world_item.gravity_flip = Some(gv);
            }
            changed = true;
        }
    } else if let Some(lcfg) = assets.find_level_entity(scene.instance_id, i64::from(config_id)) {
        let mut merged_grav = lcfg.ComponentsData.clone();
        if let Some(tpl) = assets.find_template_config(&lcfg.BlueprintType) {
            tpl.ComponentsData.merge_into(&mut merged_grav);
        }
        if let Some(dg) = merged_grav
            .GravityFlipComponent
            .as_ref()
            .and_then(|gfc| gfc.DefaultGravity)
            && let Some(gv) = gravity_flip_from_default(dg)
            && let Some(storage) = scene.entity_mut(net_id)
        {
            resolved_grav_flip = Some(gv);
            storage.world_item.gravity_flip = Some(gv);
        }
    }
    if !has_explicit_roll
        && let Some(gv) = resolved_grav_flip
        && let Some(lcfg) = assets.find_level_entity(scene.instance_id, i64::from(config_id))
        && let Some(storage) = scene.entity_mut(net_id)
        && let Some(pos) = storage.position.as_mut()
    {
        pos.rotation = crate::helpers::gravity::gravity_flip_world_rot(
            entity_world_rot(&lcfg),
            gv,
        );
    }

    if let Some(lcfg) = assets.find_level_entity(scene.instance_id, i64::from(config_id)) {
        let mut merged = lcfg.ComponentsData.clone();
        if let Some(tpl) = assets.find_template_config(&lcfg.BlueprintType) {
            tpl.ComponentsData.merge_into(&mut merged);
        }
        let mut fan_turns_val = None;
        let mut has_hook = false;
        let mut hook_disable_create: Option<bool> = None;
        let mut hook_disabled_flag: Option<bool> = None;
        let mut hook_disabled_val = None;
        let mut scene_item_attrs_val: Option<Vec<i32>> = None;
        let mut clear_scene_item_attrs = false;
        let mut timeline_track_val = None;
        let mut clear_timeline_track = false;
        let mut road_network_val = None;
        let mut has_buff_producer = false;
        let mut has_buff_consumer = false;
        let mut has_pulling_foundation = false;
        for extra_slice in [&merged.template_extra, &merged.extra] {
            for entry in extra_slice {
                match entry {
                    ExtraEntry::BuffProducerComponent(_) => has_buff_producer = true,
                    ExtraEntry::BuffConsumerComponent(_) => has_buff_consumer = true,
                    ExtraEntry::PullingObjectFoundation(_) => has_pulling_foundation = true,
                    ExtraEntry::FanComponent(fc) => {
                        let stored = opt_key_int(info, &format!("fan_turns:{net_id}"))
                            .or_else(|| opt_key_int(info, &format!("fan_turns:{config_id}")));
                        if stored.is_some() || fc.InitCircle.is_some() || fan_turns_val.is_none() {
                            let turns = stored
                                .and_then(|v| i32::try_from(v).ok())
                                .or_else(|| fc.InitCircle.and_then(|ic| i32::try_from(ic).ok()))
                                .unwrap_or(0);
                            fan_turns_val = Some(turns);
                        }
                    }
                    ExtraEntry::HookLockPoint(hlp) => {
                        has_hook = true;
                        if let Some(v) = hlp.DisableAtCreateStage {
                            hook_disable_create = Some(v);
                        }
                        if let Some(v) = hlp.Disabled {
                            hook_disabled_flag = Some(v);
                        }
                    }
                    ExtraEntry::SceneItemAttributeComponent(sa) => {
                        if sa.Disabled == Some(true) {
                            scene_item_attrs_val = None;
                            clear_scene_item_attrs = true;
                        } else if let Some(ids) =
                            crate::component::entity::resolve_scene_item_attribute_ids(sa)
                        {
                            scene_item_attrs_val = Some(ids);
                            clear_scene_item_attrs = false;
                        }
                    }
                    ExtraEntry::TimelineTrackControlComponent(ttc) => {
                        if ttc.Disabled == Some(true) {
                            timeline_track_val = None;
                            clear_timeline_track = true;
                        } else if let Some(tt) =
                            crate::component::entity::resolve_timeline_track_pb_state(
                                ttc,
                                Some(info),
                                net_id,
                                i64::from(config_id),
                            )
                        {
                            timeline_track_val = Some(tt);
                            clear_timeline_track = false;
                        }
                    }
                    ExtraEntry::RoadNetworkNavigationComponent(_) => {
                        let road = opt_key_int(info, &format!("road:cur:{net_id}"))
                            .or_else(|| opt_key_int(info, &format!("road:cur:{config_id}")))
                            .unwrap_or(0) as i32;
                        let ridx = opt_key_int(info, &format!("road:idx:{net_id}"))
                            .or_else(|| opt_key_int(info, &format!("road:idx:{config_id}")))
                            .unwrap_or(0) as i32;
                        road_network_val = Some((road, ridx, road, ridx));
                    }
                    _ => {}
                }
            }
        }
        if has_hook {
            let is_disabled = opt_key_int(info, &format!("hook_point:disabled:{net_id}"))
                .or_else(|| opt_key_int(info, &format!("hook_point:disabled:{config_id}")))
                == Some(1);
            let is_active = opt_key_int(info, &format!("hook_point:active:{net_id}"))
                .or_else(|| opt_key_int(info, &format!("hook_point:active:{config_id}")))
                == Some(1);
            let default_disabled =
                hook_disable_create.unwrap_or(false) || hook_disabled_flag.unwrap_or(false);
            hook_disabled_val = Some(if is_disabled {
                true
            } else if is_active {
                false
            } else {
                default_disabled
            });
        }
        let has_reward_comp =
            merged.RewardComponent.is_some() || merged.TreasureBoxComponent.is_some();
        let reward_claimed = info.has_claim(&format!("reward_claimed:{config_id}"));
        let bubble_guids = scene.play_bubble_guids_for_entity(config_id);
        let has_tc2 = merged.TeleControl2.is_some();
        let ctrl_rel_id = info.get_key_int(&format!("controlled_foundation:{config_id}")) as i32;
        let ctrl_match_idx = if ctrl_rel_id > 0 {
            let midx =
                info.get_key_int(&format!("controlled_foundation_match_idx:{config_id}")) as i32;
            if midx > 0 { midx } else { 1 }
        } else {
            0
        };
        let pull_set = info.has_claim(&format!("pull_foundation_set:{config_id}"));
        let pull_rel = if pull_set {
            Some(info.get_key_int(&format!("pull_foundation_rel:{config_id}")) as i32)
        } else {
            None
        };
        let pull_idx = if pull_set {
            let rel = pull_rel.unwrap_or(0);
            if rel > 0 {
                Some((info.get_key_int(&format!("pull_foundation_idx:{config_id}")) as i32).max(1))
            } else {
                Some(0)
            }
        } else {
            None
        };
        if let Some(storage) = scene.entity_mut(net_id) {
            if let Some(t) = fan_turns_val {
                storage.world_item.fan_turns = Some(t);
            }
            if let Some(hd) = hook_disabled_val {
                storage.world_item.hook_disabled = Some(hd);
            }
            if let Some(attrs) = scene_item_attrs_val {
                storage.world_item.scene_item_attributes = Some(attrs);
            } else if clear_scene_item_attrs {
                storage.world_item.scene_item_attributes = None;
            }
            if let Some(tt) = timeline_track_val {
                storage.world_item.timeline_track = Some(tt);
            } else if clear_timeline_track {
                storage.world_item.timeline_track = None;
            }
            if let Some(rn) = road_network_val {
                storage.world_item.road_network = Some(rn);
            }
            if has_reward_comp {
                storage.world_item.reward_count = Some(i32::from(!reward_claimed));
            }
            if !bubble_guids.is_empty() {
                storage.world_item.bubble_guids = bubble_guids;
            }
            storage.world_item.be_controlled_present = has_tc2;
            if has_tc2 {
                storage.world_item.be_controlled_constate_id = i64::from(config_id);
            }
            storage.world_item.be_controlled_relation_id = ctrl_rel_id.max(0);
            storage.world_item.be_controlled_match_index = ctrl_match_idx;
            if has_buff_producer {
                storage.world_item.buff_producer_present = true;
                storage.world_item.buff_producer_constate_id = i64::from(config_id);
            }
            if has_buff_consumer {
                storage.world_item.buff_consumer_present = true;
                storage.world_item.buff_consumer_constate_id = i64::from(config_id);
            }
            if has_pulling_foundation {
                storage.world_item.pulling_foundation_present = true;
            }
            if let (Some(rel), Some(idx)) = (pull_rel, pull_idx) {
                storage.world_item.pulling_relation_id = rel.max(0);
                storage.world_item.pulling_match_index = idx;
            }
        }
    }

    if let Some(storage) = scene.entity_mut(net_id) {
        entity_cmd::apply_persisted_entity_attribute_tags(info, config_id, storage);
    }

    let pdir_opt = opt_key_int(info, &format!("patrol:dir:{net_id}"))
        .or_else(|| {
            crate::helpers::entity_motion::get_scoped_progress_int(
                info,
                Some(assets),
                map_id,
                "patrol:dir",
                i64::from(config_id),
                "",
            )
        })
        .map(|v| v != 0);
    if let Some(pdir) = pdir_opt
        && let Some(storage) = scene.entity_mut(net_id)
    {
        storage.world_item.patrol_dir = Some(pdir);
    }

    let bc_active = opt_key_int(info, &format!("be_ctrl:active:{net_id}"))
        .or_else(|| opt_key_int(info, &format!("be_ctrl:active:{config_id}")))
        .is_some_and(|v| v != 0);
    let bc_show = opt_key_int(info, &format!("be_ctrl:show:{net_id}"))
        .or_else(|| opt_key_int(info, &format!("be_ctrl:show:{config_id}")))
        .is_some_and(|v| v != 0);
    if bc_active || bc_show {
        let cur_eid = scene.current_role_entity_id();
        if let Some(storage) = scene.entity_mut(net_id) {
            storage.world_item.be_controlled_player_id = bc_active.then_some(cur_eid);
            storage.world_item.be_controlled_show = bc_show;
        }
    }

    let mut spline_entity_id = 0i32;
    let mut spline_active = false;
    let stored_status = crate::helpers::entity_motion::get_scoped_progress_int(
        info,
        Some(assets),
        map_id,
        "scene_item_spline_status",
        i64::from(config_id),
        "",
    )
    .unwrap_or(0);
    if crate::helpers::entity_motion::get_scoped_progress_int(
        info,
        Some(assets),
        map_id,
        "scene_item_spline_active",
        i64::from(config_id),
        "",
    ) == Some(1)
        && (stored_status == i64::from(MoveStatus::Moving.to_i32())
            || stored_status == i64::from(MoveStatus::Switch.to_i32()))
    {
        spline_entity_id = crate::helpers::entity_motion::get_scoped_progress_int(
            info,
            Some(assets),
            map_id,
            "scene_item_spline_cfg",
            i64::from(config_id),
            "",
        )
        .and_then(|v| i32::try_from(v).ok())
        .unwrap_or(0);
        spline_active = spline_entity_id > 0;
    }
    if !spline_active
        && crate::helpers::entity_motion::get_scoped_progress_int(
            info,
            Some(assets),
            map_id,
            "quest_spline_active",
            i64::from(config_id),
            "",
        ) == Some(1)
    {
        spline_entity_id = crate::helpers::entity_motion::get_scoped_progress_int(
            info,
            Some(assets),
            map_id,
            "quest_spline",
            i64::from(config_id),
            "",
        )
        .and_then(|v| i32::try_from(v).ok())
        .unwrap_or(0);
        spline_active = spline_entity_id > 0;
    }
    if !spline_active
        && crate::helpers::entity_motion::get_scoped_progress_int(
            info,
            Some(assets),
            map_id,
            "vehicle:spline_active",
            i64::from(config_id),
            "",
        ) == Some(1)
    {
        spline_entity_id = crate::helpers::entity_motion::get_scoped_progress_int(
            info,
            Some(assets),
            map_id,
            "vehicle:spline",
            i64::from(config_id),
            "",
        )
        .and_then(|v| i32::try_from(v).ok())
        .unwrap_or(0);
        spline_active = spline_entity_id > 0;
    }

    if spline_active
        && assets.is_cross_map_level_entity(scene.instance_id, i64::from(spline_entity_id))
    {
        spline_active = false;
    }

    let target_fields = [
        "x",
        "y",
        "z",
        "move_time",
        "stay_time",
        "max_speed",
        "acceleration",
        "is_exact",
    ];
    let mut target_values = [None; 8];
    for (i, field) in target_fields.iter().enumerate() {
        target_values[i] = crate::helpers::entity_motion::get_scoped_progress_int(
            info,
            Some(assets),
            map_id,
            "scene_item_move_target",
            i64::from(config_id),
            &format!(":{field}"),
        )
        .and_then(|raw| u32::try_from(raw).ok())
        .map(f32::from_bits)
        .filter(|v| v.is_finite());
    }
    let move_target_active = crate::helpers::entity_motion::get_scoped_progress_int(
        info,
        Some(assets),
        map_id,
        "scene_item_move_target_active",
        i64::from(config_id),
        "",
    ) == Some(1);

    let interact_cfg = entity_interact_config(assets, scene, config_id);
    let has_batch_bullet = assets
        .find_level_entity(scene.instance_id, i64::from(config_id))
        .is_some_and(|lvl_cfg| {
            let mut merged_bbc = lvl_cfg.ComponentsData.clone();
            if let Some(tpl) = assets.find_template_config(&lvl_cfg.BlueprintType) {
                tpl.ComponentsData.merge_into(&mut merged_bbc);
            }
            merged_bbc.has_extra(ExtraKind::BatchBulletCasterComponent)
        });

    let player_id = scene.player_id;
    let instance_id = scene.instance_id;
    if let Some(storage) = scene.entity_mut(net_id) {
        storage.world_item.move_spline = if spline_active {
            let pos = storage.position.unwrap_or_default();
            Some(MoveSplineComponent {
                move_status: Some(MoveStatus::Moving),
                spline_entity_id,
                runtime_data: Some(SceneItemSplineRuntimeData {
                    CurPos: Some(Vector {
                        X: pos.location[0],
                        Y: pos.location[1],
                        Z: pos.location[2],
                    }),
                    ..Default::default()
                }),
                move_spline_config: spline_state::restore_move_spline_config_scoped(
                    info,
                    Some(assets),
                    map_id,
                    config_id,
                ),
            })
        } else {
            None
        };

        storage.world_item.move_to_point = if move_target_active
            && let (Some(tx), Some(ty), Some(tz)) =
                (target_values[0], target_values[1], target_values[2])
        {
            Some(MoveToPointComponent {
                target_pos: [tx, ty, tz],
                move_type: 0,
                is_exact: target_values[7]
                    .map_or(target_values[3].unwrap_or(0.0) > 0.0, |v| v != 0.0),
                move_time: target_values[3].unwrap_or(0.0),
                stay_time: target_values[4].unwrap_or(0.0),
                max_speed: target_values[5].unwrap_or(0.0),
                acceleration: target_values[6].unwrap_or(0.0),
            })
        } else {
            None
        };

        storage.world_item.scene_item = if storage.config.entity_type == EntityType::SceneItem {
            Some(SceneItemComponent::from_progress(info, player_id, config_id))
        } else {
            None
        };

        storage.world_item.batch_bullet_cast_present = has_batch_bullet;
        storage.world_item.interact = interact_cfg
            .filter(|ic| !ic.Disabled.unwrap_or(false))
            .map(|ic| InteractStateComponent::from_config(&ic, player_id, instance_id, config_id));
    }

    if changed {
        if let Some(ds) = dirty_saves.as_deref_mut() {
            ds.mark_entity_dirty(net_id);
        } else {
            scene.save_entity_by_net_id(fs, net_id)?;
        }
    }
    Ok(())
}

fn append_unique_i32(items: &mut Vec<i32>, value: i32) {
    if !items.contains(&value) {
        items.push(value);
    }
}

fn append_completed_road_data_layers(
    scene_info: &mut SceneInformation,
    assets: &Assets,
    progress_info: &ProgressInfo,
) {
    let mut repaired_layers = Vec::new();
    let mut unrepaired_layers = Vec::new();
    for cfg in &assets.tables.infr_road_build.items {
        if cfg.DungeonId != LAHAI_ROI_DUNGEON_ID || !is_infr_road_completed(progress_info, cfg.Id) {
            continue;
        }
        for &layer in &cfg.LoadDataLayers {
            append_unique_i32(&mut repaired_layers, layer);
        }
        for &layer in &cfg.UnloadDataLayers {
            append_unique_i32(&mut unrepaired_layers, layer);
        }
    }

    let mut data_layers = Vec::new();
    for &layer in &scene_info.DataLayers {
        if !unrepaired_layers.contains(&layer) {
            append_unique_i32(&mut data_layers, layer);
        }
    }
    for layer in repaired_layers {
        append_unique_i32(&mut data_layers, layer);
    }
    scene_info.DataLayers = data_layers;
}

pub fn handle_scene_pending_updates<S: PushSink + ?Sized>(
    now_ms: i64,
    scene: &mut Scene,
    fs: &FileSystem,
    sink: &mut S,
) {
    let mut data = Vec::new();
    let _ = scene.append_battle_state_notify(&mut data);
    let combine_detaches = std::mem::take(&mut scene.pending_combine_detaches);
    for detach in &combine_detaches {
        data.push(Scene::remove_combine_notify(*detach));
    }
    if !data.is_empty() {
        scene.push_combat_receive_pack(sink, data);
        for detach in &combine_detaches {
            scene.signal_fsm_dissolve_combine(detach.combine_entity_id);
        }
    }

    let mut remove_infos = Vec::new();
    scene.flush_due_killed_removals(fs, now_ms, &mut remove_infos);
    scene.push_entity_remove(sink, remove_infos, true);
}

pub fn explore_skill_notify<S: PushSink + ?Sized>(scene: &Scene, sink: &mut S) {
    let roulette_info = vec![
        ExploreSkillRoulette {
            SkillIds: roulette_skill_ids(&scene.explore_tools_info.roulette),
            ExtraItemId: scene.explore_tools_info.explore_extra_item_id,
            ExploreSkill: scene.explore_tools_info.active_explore_skill,
        },
        ExploreSkillRoulette {
            SkillIds: roulette_skill_ids(&scene.explore_tools_info.function_roulette),
            ExtraItemId: scene.explore_tools_info.function_extra_item_id,
            ExploreSkill: scene.explore_tools_info.active_function_skill,
        },
        ExploreSkillRoulette {
            SkillIds: roulette_skill_ids(&scene.explore_tools_info.trap_defense_roulette),
            ExtraItemId: scene.explore_tools_info.trap_defense_extra_item_id,
            ExploreSkill: scene.explore_tools_info.active_trap_defense_skill,
        },
        ExploreSkillRoulette {
            SkillIds: roulette_skill_ids(&scene.explore_tools_info.motorcycle_roulette),
            ExtraItemId: scene.explore_tools_info.motorcycle_extra_item_id,
            ExploreSkill: scene.explore_tools_info.active_motorcycle_skill,
        },
    ];

    let active_explore = if scene.explore_tools_info.active_explore_skill > 0 {
        scene.explore_tools_info.active_explore_skill
    } else {
        1001
    };

    sink.push(
        ExploreToolAllNotify::MSG_ID,
        &ExploreToolAllNotify {
            ExploreSkill: active_explore,
            SkillList: scene.explore_tools_info.unlocked_explore_skills.clone(),
            ..Default::default()
        },
    );
    sink.push(
        ExploreSkillRouletteUpdateNotify::MSG_ID,
        &ExploreSkillRouletteUpdateNotify {
            RouletteInfo: roulette_info,
        },
    );
    sink.push(
        VisionExploreSkillNotify::MSG_ID,
        &VisionExploreSkillNotify {
            ExploreSkill: active_explore,
        },
    );
}

fn has_scene_data(fs: &FileSystem, player_id: i32) -> bool {
    matches!(
        fs.read_dir(&format!("player/{player_id}/scene")),
        Ok(Some(entries)) if entries.iter().any(|e| e.is_dir)
    )
}

fn apply_save_block_pos_rollback(
    scene: &mut Scene,
    assets: &Assets,
    rollback: crate::helpers::save_block::PosRollback,
) -> bool {
    if scene.instance.players.is_empty() {
        return false;
    }
    let player_loc = scene.instance.players[0].location;
    let inside = if rollback.range_entity_id <= 0 {
        true
    } else {
        let Some(range_cfg) =
            assets.find_level_entity(scene.instance_id, i64::from(rollback.range_entity_id))
        else {
            return false;
        };
        let Some(center) = entity_world_pos(&range_cfg) else {
            return false;
        };
        let Some(shape) = assets.merged_entity_range_shape(&range_cfg) else {
            return false;
        };
        let shape = &shape;
        if shape.Type.as_deref().is_some_and(|t| !t.is_empty())
            || shape.Size.is_some()
            || shape.CombinationShapes.is_some()
        {
            crate::helpers::condition::is_pos_inside_range_shape(
                player_loc,
                center,
                entity_world_rot(&range_cfg),
                shape,
                0.0,
                0.0,
            )
        } else if let Some(radius) = shape.Radius {
            let dx = player_loc[0] - center[0];
            let dy = player_loc[1] - center[1];
            let dz = player_loc[2] - center[2];
            dx * dx + dy * dy + dz * dz <= radius * radius
        } else {
            false
        }
    };
    if !inside {
        return false;
    }

    let Some(position_cfg) =
        assets.find_level_entity(scene.instance_id, i64::from(rollback.position_entity_id))
    else {
        return false;
    };
    let Some(target) = entity_world_pos(&position_cfg) else {
        return false;
    };
    let target_rot = entity_world_rot(&position_cfg);
    let resolved_grav = crate::helpers::gravity::resolve_rollback_gravity_with_assets(
        assets,
        scene.instance_id,
        &position_cfg,
        target_rot,
        rollback.gravity_flip,
    );
    let lifted_target = crate::helpers::gravity::offset_along_up(
        target,
        target_rot,
        resolved_grav.or(Some([0.0, 0.0, -1.0])),
        crate::helpers::gravity::PLAYER_CAPSULE_HALF_HEIGHT,
    );
    tracing::info!(
        target: "initial_scene_join",
        "login restore: moving player to save block position entity {}",
        rollback.position_entity_id
    );
    scene.instance.players[0].location = lifted_target;
    scene.login_pos_rolled_back = true;
    scene.instance.players[0].rotation = target_rot;
    if rollback.gravity_flip {
        scene.login_rollback_gravity = resolved_grav;
        if let Some(grav) = resolved_grav {
            for entity in &mut scene.entities {
                if entity.player_id.is_some()
                    && matches!(
                        entity.config.entity_type,
                        EntityType::Player | EntityType::PlayerEntity
                    )
                {
                    entity.world_item.gravity =
                        Some(crate::component::entity::small::GravityComponent { location: grav });
                }
            }
        }
    } else {
        scene.login_rollback_gravity = None;
    }
    true
}

#[allow(clippy::too_many_arguments)]
pub fn on_initial_scene_join(
    target_instance_id: Option<i32>,
    location: Option<[f32; 3]>,
    rotation: Option<[f32; 3]>,
    pending_flow: Option<PendingFlow>,
    events: &mut EventQueue,
    fs: &FileSystem,
    player_id: i32,
    assets: &Assets,
    scene_comp: &mut PlayerSceneComponent,
    basic_comp: &PlayerBasicComponent,
    role_comp: &mut PlayerRoleComponent,
    weapon_comp: &mut PlayerWeaponComponent,
    echo_comp: &mut PlayerEchoComponent,
    quest_comp: &PlayerQuestComponent,
    cur_scene: &mut Option<Scene>,
    buff_timers: &mut BuffTimerScheduler,
    dirty_saves: &mut DirtySaveQueue,
) -> io::Result<()> {
    on_initial_scene_join_with_transition(
        target_instance_id,
        location,
        rotation,
        pending_flow,
        None,
        events,
        fs,
        player_id,
        assets,
        scene_comp,
        basic_comp,
        role_comp,
        weapon_comp,
        echo_comp,
        quest_comp,
        cur_scene,
        buff_timers,
        dirty_saves,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn on_initial_scene_join_with_transition(
    target_instance_id: Option<i32>,
    location: Option<[f32; 3]>,
    rotation: Option<[f32; 3]>,
    pending_flow: Option<PendingFlow>,
    transition_option: Option<TransitionOptionPb>,
    events: &mut EventQueue,
    fs: &FileSystem,
    player_id: i32,
    assets: &Assets,
    scene_comp: &mut PlayerSceneComponent,
    basic_comp: &PlayerBasicComponent,
    role_comp: &mut PlayerRoleComponent,
    weapon_comp: &mut PlayerWeaponComponent,
    echo_comp: &mut PlayerEchoComponent,
    quest_comp: &PlayerQuestComponent,
    cur_scene: &mut Option<Scene>,
    buff_timers: &mut BuffTimerScheduler,
    dirty_saves: &mut DirtySaveQueue,
) -> io::Result<()> {
    let no_scene_data = !has_scene_data(fs, scene_comp.player_id);
    let now_ms = now_millis();

    if let Some(active_scene) = cur_scene.as_mut() {
        DirtySaveQueue::save_all_buffs(fs, active_scene, buff_timers, assets, now_ms)?;
    }
    dirty_saves.flush(
        fs,
        role_comp,
        weapon_comp,
        cur_scene.as_mut(),
        buff_timers,
        assets,
        now_ms,
    )?;

    let preserve_client_black_screen = cur_scene
        .as_ref()
        .is_some_and(|scene| scene.client_black_screen_open);
    let preserve_black_screen_opened_ms = cur_scene
        .as_ref()
        .map_or(0, |scene| scene.client_black_screen_opened_ms);
    let preserve_black_screen_auto_clearable = cur_scene
        .as_ref()
        .is_some_and(|scene| scene.client_black_screen_auto_clearable);
    let preserve_black_screen_keep_end = cur_scene
        .as_ref()
        .is_some_and(|scene| scene.client_black_screen_keep_after_tree_end);
    let preserve_black_screen_keep_rollback = cur_scene
        .as_ref()
        .is_some_and(|scene| scene.client_black_screen_keep_after_tree_rollback);
    let preserve_black_screen_min_hold_ms = cur_scene
        .as_ref()
        .map_or(0, |scene| scene.client_black_screen_min_hold_until_ms);
    let preserve_client_tracks_entity_active = cur_scene
        .as_ref()
        .is_some_and(|scene| scene.client_tracks_entity_active);
    let preserve_transition_gravity = cur_scene
        .as_ref()
        .and_then(|scene| scene.pending_transition_gravity);
    let preserve_ban_map_sound = cur_scene
        .as_ref()
        .is_some_and(|scene| scene.ban_map_sound_on_join);
    let is_fresh_login = cur_scene.is_none();
    if let Some(scene) = cur_scene.take()
        && !scene.coop_guest_mode
    {
        scene.save_persistent(fs)?;
    }
    buff_timers.reset();

    let requested_inst_id = target_instance_id.unwrap_or(scene_comp.last_scene_info.instance_id);
    let instance_dungeon = match assets
        .tables
        .instance_dungeon
        .get_data_by_id(&requested_inst_id)
    {
        Some(d) => d,
        None => {
            tracing::error!(
                "player({player_id}) last scene instance id {requested_inst_id} doesn't exist; falling back to 8"
            );
            scene_comp.last_scene_info.instance_id = 8;
            let Some(d8) = assets.tables.instance_dungeon.get_data_by_id(&8) else {
                return Ok(());
            };
            d8
        }
    };
    let sync_last_scene = scene_comp.last_scene_info.instance_id != instance_dungeon.Id;
    if sync_last_scene {
        scene_comp.last_scene_info.instance_id = instance_dungeon.Id;
    }

    let mut scene = Scene::init(fs, player_id, instance_dungeon.Id)?;
    scene.client_is_mobile = fs
        .read_file(&format!("player/{player_id}/client_platform"))
        .ok()
        .flatten()
        .is_some_and(|p| crate::scene::is_mobile_platform(&p));
    scene.client_black_screen_open = preserve_client_black_screen;
    scene.client_black_screen_opened_ms = preserve_black_screen_opened_ms;
    scene.client_black_screen_auto_clearable = preserve_black_screen_auto_clearable;
    scene.client_black_screen_keep_after_tree_end = preserve_black_screen_keep_end;
    scene.client_black_screen_keep_after_tree_rollback = preserve_black_screen_keep_rollback;
    scene.client_black_screen_min_hold_until_ms = preserve_black_screen_min_hold_ms;
    scene.client_tracks_entity_active = preserve_client_tracks_entity_active;
    scene.ban_map_sound_on_join = preserve_ban_map_sound;
    if let Some(grav) = preserve_transition_gravity {
        scene.login_rollback_gravity = Some(grav);
    }
    scene.initial_login_map_synced = is_fresh_login && instance_dungeon.Id == 8;
    if sync_last_scene {
        dirty_saves.mark_last_scene_dirty();
    }

    if scene.instance.players.is_empty() {
        // Official Gorges of Spirits Prologue Spawn for Map 8 (matches 139000025_23 ServerSetPlayerPos)
        let default_born_loc = if instance_dungeon.Id == 8 {
            [-139333.3, 66243.8, 7550.0]
        } else {
            [
                instance_dungeon.BornPosition[0] as f32,
                instance_dungeon.BornPosition[1] as f32,
                instance_dungeon.BornPosition[2] as f32,
            ]
        };
        let default_born_rot = if instance_dungeon.Id == 8 {
            [0.0, 0.0, 30.0]
        } else {
            [
                instance_dungeon.BornRotation[0] as f32,
                instance_dungeon.BornRotation[1] as f32,
                instance_dungeon.BornRotation[2] as f32,
            ]
        };
        scene.instance.players.push(ScenePlayer {
            id: player_id,
            group_type: 1,
            location: location.unwrap_or(default_born_loc),
            rotation: rotation.unwrap_or(default_born_rot),
        });
    } else if let Some(loc) = location {
        scene.instance.players[0] = ScenePlayer {
            id: player_id,
            group_type: scene.instance.players[0].group_type,
            location: loc,
            rotation: rotation.unwrap_or([
                instance_dungeon.BornRotation[0] as f32,
                instance_dungeon.BornRotation[1] as f32,
                instance_dungeon.BornRotation[2] as f32,
            ]),
        };
    }

    scene.login_pos_rolled_back = false;
    scene.login_prepositioned_pos = None;
    if is_fresh_login || location.is_none() {
        let candidates = &quest_comp.login_restore.pos_rollback_candidates;
        let mut rolled_back = if !candidates.is_empty() {
            candidates
                .iter()
                .any(|&rb| apply_save_block_pos_rollback(&mut scene, assets, rb))
        } else if let Some(rollback) = quest_comp.login_restore.pos_rollback {
            apply_save_block_pos_rollback(&mut scene, assets, rollback)
        } else {
            false
        };
        if !rolled_back
            && let Some((exp_inst, pos, rot_opt)) = quest_comp.login_restore.pos_rollback_fallback
            && (exp_inst == scene.instance_id
                || assets.resolve_map_config_id(exp_inst)
                    == assets.resolve_map_config_id(scene.instance_id))
            && let Some(p0) = scene.instance.players.first_mut()
        {
            tracing::info!(
                target: "initial_scene_join",
                "login restore: moving player to save block fallback position ({:.1}, {:.1}, {:.1}) (expected_inst={}, scene={})",
                pos[0],
                pos[1],
                pos[2],
                exp_inst,
                scene.instance_id
            );
            p0.location = pos;
            if let Some(rot) = rot_opt {
                p0.rotation = rot;
            }
            scene.login_pos_rolled_back = true;
            scene.login_prepositioned_pos = Some(pos);
            rolled_back = true;
        }
        if rolled_back {
            dirty_saves.mark_scene_instance_dirty();
        }
    }

    if no_scene_data {
        scene.explore_tools_info.unlocked_explore_skills = assets
            .tables
            .explore_tools
            .items
            .iter()
            .filter(|tool| {
                !(6000..7000).contains(&tool.PhantomSkillId)
                    && (tool.Authorization.is_empty() || tool.PhantomSkillId == 1015)
            })
            .map(|tool| tool.PhantomSkillId)
            .collect();

        let mut roulette = vec![1001, 1003, 1004, 1007];
        for tool in &assets.tables.explore_tools.items {
            if tool.PhantomSkillId == 1009 && !roulette.contains(&1009) {
                roulette.push(1009);
            }
        }
        roulette.resize(ROULETTE_SLOT_COUNT, 0);
        scene.explore_tools_info.roulette = roulette;
        scene.explore_tools_info.active_explore_skill = 1001;
        scene.explore_tools_info.active_function_skill = 0;
        scene.explore_tools_info.motorcycle_roulette = vec![0; ROULETTE_SLOT_COUNT];
        scene.explore_tools_info.active_motorcycle_skill = 0;
    }

    if !scene
        .explore_tools_info
        .unlocked_explore_skills
        .contains(&1015)
    {
        scene.explore_tools_info.unlocked_explore_skills.push(1015);
    }

    trial_roles::materialize_active_trial_roles(
        assets,
        role_comp,
        weapon_comp,
        echo_comp,
        &quest_comp.info.env.trial_roles,
    );
    trial_roles::sanitize_formation_for_login(
        assets,
        &mut scene.formation_info,
        role_comp,
        basic_comp,
        &quest_comp.info.env.trial_roles,
    );
    scene.set_trial_roles(&quest_comp.info.env.trial_roles);
    trial_roles::ensure_prologue_yangyang_in_formation_login(
        fs,
        assets,
        &mut scene.formation_info,
        role_comp,
        weapon_comp,
        quest_comp,
    );
    ensure_valid_formation(&mut scene.formation_info, basic_comp);

    let new_now_ms = now_millis();
    buff_timers.ensure_all_registered(&scene, assets, new_now_ms);
    buff_timers.sync_all_left_durations(&mut scene, new_now_ms);
    dirty_saves.mark_scene_persistent_dirty();

    scene.pending_join_transition_option = transition_option;
    let p0 = &scene.instance.players[0];
    events.enqueue(Event::SceneSwitch {
        player_id,
        instance_id: instance_dungeon.Id,
        x: p0.location[0],
        y: p0.location[1],
        z: p0.location[2],
        yaw: p0.rotation[2],
        keep_team: true,
        pending_flow,
    });
    *cur_scene = Some(scene);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_arguments)]
pub fn notify_join_scene<S: PushSink + ?Sized>(
    pending_flow: Option<PendingFlow>,
    events: &mut EventQueue,
    fs: &FileSystem,
    assets: &Assets,
    sink: &mut S,
    player_id: i32,
    scene_comp: &mut PlayerSceneComponent,
    basic_comp: &PlayerBasicComponent,
    role_comp: &mut PlayerRoleComponent,
    weapon_comp: &mut PlayerWeaponComponent,
    motor_comp: &PlayerMotorComponent,
    echo_comp: &mut PlayerEchoComponent,
    inventory_comp: &PlayerInventoryComponent,
    map_comp: &PlayerMapComponent,
    quest_comp: &PlayerQuestComponent,
    progress_comp: &PlayerProgressComponent,
    scene: &mut Scene,
    buff_timers: &mut BuffTimerScheduler,
) -> io::Result<()> {
    notify_join_scene_with_dirty(
        pending_flow,
        events,
        fs,
        assets,
        sink,
        player_id,
        scene_comp,
        basic_comp,
        role_comp,
        weapon_comp,
        motor_comp,
        echo_comp,
        inventory_comp,
        map_comp,
        quest_comp,
        progress_comp,
        scene,
        buff_timers,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn notify_join_scene_with_dirty<S: PushSink + ?Sized>(
    pending_flow: Option<PendingFlow>,
    events: &mut EventQueue,
    fs: &FileSystem,
    assets: &Assets,
    sink: &mut S,
    player_id: i32,
    scene_comp: &mut PlayerSceneComponent,
    basic_comp: &PlayerBasicComponent,
    role_comp: &mut PlayerRoleComponent,
    weapon_comp: &mut PlayerWeaponComponent,
    motor_comp: &PlayerMotorComponent,
    echo_comp: &mut PlayerEchoComponent,
    inventory_comp: &PlayerInventoryComponent,
    map_comp: &PlayerMapComponent,
    quest_comp: &PlayerQuestComponent,
    progress_comp: &PlayerProgressComponent,
    scene: &mut Scene,
    buff_timers: &mut BuffTimerScheduler,
    dirty_saves: Option<&mut DirtySaveQueue>,
) -> io::Result<()> {
    notify_join_scene_with_coop(
        pending_flow,
        events,
        fs,
        assets,
        sink,
        player_id,
        scene_comp,
        basic_comp,
        role_comp,
        weapon_comp,
        motor_comp,
        echo_comp,
        inventory_comp,
        map_comp,
        quest_comp,
        progress_comp,
        scene,
        buff_timers,
        dirty_saves,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn notify_join_scene_with_coop<S: PushSink + ?Sized>(
    pending_flow: Option<PendingFlow>,
    events: &mut EventQueue,
    fs: &FileSystem,
    assets: &Assets,
    sink: &mut S,
    player_id: i32,
    scene_comp: &mut PlayerSceneComponent,
    basic_comp: &PlayerBasicComponent,
    role_comp: &mut PlayerRoleComponent,
    weapon_comp: &mut PlayerWeaponComponent,
    motor_comp: &PlayerMotorComponent,
    echo_comp: &mut PlayerEchoComponent,
    inventory_comp: &PlayerInventoryComponent,
    map_comp: &PlayerMapComponent,
    quest_comp: &PlayerQuestComponent,
    progress_comp: &PlayerProgressComponent,
    scene: &mut Scene,
    buff_timers: &mut BuffTimerScheduler,
    mut dirty_saves: Option<&mut DirtySaveQueue>,
    coop: Option<&CoopService>,
) -> io::Result<()> {
    let (room_host_id, room_slot) = coop.map_or((0, 0), |c| c.get_room_host_and_slot(player_id));
    let is_coop_guest = room_host_id > 0 && room_host_id != player_id;
    let peer_snaps = if room_host_id > 0 {
        coop.map(|c| c.get_room_member_snapshots(room_host_id, player_id))
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let is_multi = is_coop_guest || !peer_snaps.is_empty();
    scene.coop_guest_mode = is_coop_guest;
    scene.coop_is_multi = is_multi;
    if is_coop_guest && room_slot > 0 {
        let role_base = COOP_ENTITY_SLOT_STRIDE * i64::from(room_slot) + 1;
        scene.coop_role_entity_base = role_base;
        scene.ensure_next_entity_id_at_least(role_base);
    } else {
        scene.coop_role_entity_base = 0;
    }

    explore_skill_notify(scene, sink);
    let mut auth_items: Vec<i32> = assets
        .tables
        .explore_tools
        .items
        .iter()
        .flat_map(|t| t.Authorization.values().copied())
        .filter(|&id| id > 0)
        .collect();
    auth_items.sort_unstable();
    auth_items.dedup();
    if !auth_items.is_empty() {
        sink.push(
            ExploreToolAuthorizationNotify::MSG_ID,
            &ExploreToolAuthorizationNotify {
                AuthorizationItems: auth_items,
            },
        );
    }

    let env_info = &quest_comp.info.env;
    let mut scene_info = SceneInformation {
        InstanceId: scene.instance_id,
        OwnerId: if room_host_id > 0 {
            room_host_id
        } else {
            scene.instance.owner_id
        },
        CurContextId: i64::from(player_id),
        Mode: Some(if is_multi {
            SceneMode::Multi
        } else {
            SceneMode::Single
        }),
        SceneBulletOwnerId: 0,
        TimeInfo: Some(sonoro_proto::pb::SceneTimeInfo {
            Hour: if env_info.time_locked {
                env_info.time_lock_hour
            } else {
                scene.instance.map_time.hour
            },
            Minute: if env_info.time_locked {
                env_info.time_lock_minute
            } else {
                scene.instance.map_time.minute
            },
            OwnerTimeClockTimeSpan: scene.instance.map_time.owner_clock_time_span,
        }),
        ..Default::default()
    };

    let instance_dungeon = match assets
        .tables
        .instance_dungeon
        .get_data_by_id(&scene_comp.last_scene_info.instance_id)
    {
        Some(d) => d.into_owned(),
        None => {
            tracing::error!(
                "player({player_id}) last scene instance id {} doesn't exist; falling back to 8",
                scene_comp.last_scene_info.instance_id
            );
            scene_comp.last_scene_info.instance_id = 8;
            let Some(d8) = assets.tables.instance_dungeon.get_data_by_id(&8) else {
                return Ok(());
            };
            d8.into_owned()
        }
    };

    let pre_4_0 = crate::helpers::client_compat::is_player_pre_4_0(basic_comp.player_id);
    let join_map_id = assets.resolve_map_config_id(instance_dungeon.Id);
    for dl_cfg in &assets.tables.data_layer_config.items {
        if dl_cfg.InitLoad
            && !dl_cfg.DataLayer.is_empty()
            && (dl_cfg.LevelId == instance_dungeon.Id || dl_cfg.LevelId == join_map_id)
            && !quest_comp.info.world.unloaded_datalayers.contains(&dl_cfg.Id)
            && (!pre_4_0 || !crate::helpers::client_compat::is_v4_only_data_layer(dl_cfg.Id))
        {
            append_unique_i32(&mut scene_info.DataLayers, dl_cfg.Id);
        }
    }
    for &dl in &quest_comp.info.world.loaded_datalayers {
        if dl > 0
            && !quest_comp.info.world.unloaded_datalayers.contains(&dl)
            && (!pre_4_0 || !crate::helpers::client_compat::is_v4_only_data_layer(dl))
            && let Some(dl_cfg) = assets.tables.data_layer_config.get_data_by_id(&dl)
            && !dl_cfg.DataLayer.is_empty()
            && (dl_cfg.LevelId == 0
                || dl_cfg.LevelId == instance_dungeon.Id
                || dl_cfg.LevelId == join_map_id)
        {
            append_unique_i32(&mut scene_info.DataLayers, dl);
        }
    }
    if instance_dungeon.Id == LAHAI_ROI_DUNGEON_ID {
        append_completed_road_data_layers(&mut scene_info, assets, &progress_comp.info);
    }
    if pre_4_0 {
        scene_info
            .DataLayers
            .retain(|&id| !crate::helpers::client_compat::is_v4_only_data_layer(id));
    }
    let mut filtered_loaded = crate::helpers::quest_actions::filter_sublevels_for_instance(
        Some(&instance_dungeon),
        &quest_comp.info.world.loaded_sublevels,
        &[],
    );
    if !filtered_loaded.is_empty()
        && instance_dungeon.InstType != 1
        && !instance_dungeon.SubLevels.is_empty()
    {
        let mut loaded_for_scene = quest_comp.info.world.loaded_sublevels.clone();
        if crate::helpers::quest_actions::ensure_persistent_instance_sublevels(
            &instance_dungeon,
            &mut loaded_for_scene,
            &[],
        ) {
            filtered_loaded = crate::helpers::quest_actions::filter_sublevels_for_instance(
                Some(&instance_dungeon),
                &loaded_for_scene,
                &[],
            );
        }
    }
    scene_info.LoadedSubLevels = filtered_loaded;
    scene_info.HideSubLevels = crate::helpers::quest_actions::filter_sublevels_for_instance(
        Some(&instance_dungeon),
        &quest_comp.info.world.hidden_sublevels,
        &[],
    );
    scene_info.AreaStates = env_info
        .area_states
        .iter()
        .map(|a| SceneAreaState {
            AreaId: a.area_id,
            State: a.state,
        })
        .collect();

    let player_entry = scene
        .instance
        .players
        .iter()
        .find(|p| p.id == player_id)
        .cloned()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "PlayerNotFoundInScene"))?;

    let motorcycle_entity =
        player_entity_templates::create_motorcycle_entity(scene, player_id, assets, motor_comp)
            .map_err(io::Error::other)?;
    let player_scene_entity = player_entity_templates::create_player_scene_entity(
        scene,
        player_id,
        assets,
        motorcycle_entity.net_id,
    );
    let _ = player_entity_templates::ensure_motorcycle_companion_entity(
        scene,
        player_id,
        assets,
        motorcycle_entity,
        player_scene_entity,
    )
    .map_err(io::Error::other)?;
    let _ = player_entity_templates::sync_explore_auxiliary_follower(
        scene,
        fs,
        player_id,
        assets,
        scene.explore_tools_info.active_explore_skill,
    )
    .map_err(io::Error::other)?;
    let scene_battle_entity =
        player_entity_templates::create_scene_battle_entity(scene, player_id, assets);
    scene_info.SceneBulletOwnerId = scene_battle_entity.net_id;

    let form_idx = usize::try_from(scene.formation_info.cur_formation).unwrap_or(0);
    let slot_role_ids: Vec<(usize, i32, bool)> = scene
        .formation_info
        .formations
        .get(form_idx)
        .map(|f| {
            f.roles
                .iter()
                .enumerate()
                .filter_map(|(slot_idx, r)| {
                    r.as_ref()
                        .map(|fr| (slot_idx, fr.role_id, fr.on_stage_without_control))
                })
                .collect()
        })
        .unwrap_or_default();

    scene.stashed_role_entities.clear();
    let mut fight_role_infos_vec = Vec::with_capacity(slot_role_ids.len());
    for (slot_idx, role_id, on_stage_without_control) in slot_role_ids {
        let entity = role_entity_templates::create_role_entity(
            fs,
            scene,
            player_id,
            assets,
            role_comp,
            weapon_comp,
            echo_comp,
            &instance_dungeon,
            role_id,
        )
        .map_err(io::Error::other)?;
        if let Some(slot) = scene.formation_info.formations[form_idx].roles[slot_idx].as_mut() {
            slot.entity_id = entity.net_id;
        }
        fight_role_infos_vec.push(FightRoleInfo {
            RoleId: role_id,
            EntityId: entity.net_id,
            OnStageWithoutControl: on_stage_without_control,
        });
    }
    let _ = role_helper::ensure_alive_cur_role(scene, form_idx);
    let formation_snap = scene.formation_info.formations[form_idx].clone();
    let infos = FightRoleInfos {
        GroupType: player_entry.group_type,
        CurRole: formation_snap.cur_role,
        LivingStatus: Some(role_helper::formation_living_status(scene, &formation_snap)),
        FightRoleInfos: fight_role_infos_vec,
        IsFixedLocation: false,
    };

    let player_gravity = scene
        .login_rollback_gravity
        .or_else(|| crate::helpers::gravity::gravity_from_rotation(player_entry.rotation))
        .map(|g| Vector {
            X: g[0],
            Y: g[1],
            Z: g[2],
        })
        .unwrap_or(Vector {
            X: 0.0,
            Y: 0.0,
            Z: -1.0,
        });

    let pos_rolled_back = std::mem::take(&mut scene.login_pos_rolled_back);
    let vehicle_player_data = {
        let mut veh_cid = progress_comp.info.get_key_int("vehicle:cur");
        let seat_id = i32::try_from(progress_comp.info.get_key_int("vehicle:seat")).unwrap_or(0);
        let mut veh_net_id = i32::try_from(veh_cid)
            .ok()
            .filter(|&cid| cid > 0)
            .and_then(|cid| scene.find_entity_net_id_by_config_id(cid))
            .unwrap_or(0);
        let vehicle_far_from_player = if veh_cid > 0 {
            let veh_loc = if veh_net_id > 0 {
                scene.entity(veh_net_id).and_then(|s| s.position.map(|p| p.location))
            } else {
                assets
                    .find_level_entity(scene.instance_id, veh_cid)
                    .and_then(|cfg| entity_world_pos(&cfg))
            };
            match veh_loc {
                Some(vloc) => {
                    let dx = vloc[0] - player_entry.location[0];
                    let dy = vloc[1] - player_entry.location[1];
                    dx * dx + dy * dy > 400.0 * 400.0
                }
                None => true,
            }
        } else {
            false
        };
        // Dismount on SaveBlock position rollback (or when player spawns away from vehicle) so
        // Unreal does not yank/clip a docked Gondola into the player's on-foot respawn point.
        if veh_cid > 0 && (pos_rolled_back || vehicle_far_from_player) {
            scene.login_dismounted_vehicle = true;
            for ent in &mut scene.entities {
                if let Some(veh) = ent.vehicle.as_mut() {
                    veh.occupied = false;
                }
            }
            role_helper::sync_player_vehicle_position_state(scene, false);
            veh_cid = 0;
            veh_net_id = 0;
        }
        sonoro_proto::pb::VehiclePlayerData {
            EntityId: veh_net_id,
            Seat: if veh_cid > 0 && veh_net_id != 0 {
                seat_id.max(0)
            } else {
                0
            },
        }
    };

    scene_info.PlayerInfos.push(ScenePlayerInformation {
        PlayerId: player_id,
        PlayerName: basic_comp.info.attributes.name.as_bytes().to_vec(),
        Level: basic_comp.info.attributes.level,
        GroupType: player_entry.group_type,
        Location: Some(Vector {
            X: player_entry.location[0],
            Y: player_entry.location[1],
            Z: player_entry.location[2],
        }),
        Rotation: Some(sonoro_proto::pb::Rotator {
            Roll: player_entry.rotation[0],
            Pitch: player_entry.rotation[1],
            Yaw: player_entry.rotation[2],
        }),
        FightRoleInfos: vec![infos],
        CurRole: formation_snap.cur_role,
        VehiclePlayerData: Some(vehicle_player_data),
        PlayerPrefix: 1,
        PlayerGEIncHandle: 0,
        Gravity: Some(player_gravity),
        ..Default::default()
    });

    let now_ms = now_millis();
    buff_timers.ensure_all_registered(scene, assets, now_ms);
    buff_timers.sync_all_left_durations(scene, now_ms);
    let _ = scene.init_fsm_runtimes(now_ms);
    if let Some(ds) = dirty_saves.as_deref_mut() {
        ds.mark_scene_all_dirty();
    } else {
        scene.save(fs)?;
    }

    let mut active_quest_targets = HashSet::new();
    collect_active_target_entity_ids(
        assets,
        quest_comp,
        Some(progress_comp),
        scene.instance_id,
        &mut active_quest_targets,
    );

    let entity_snap: Vec<(i64, i32, EntityType)> = scene
        .entities
        .iter()
        .map(|s| (s.net_id, s.config.config_id, s.config.entity_type))
        .collect();

    let map_id = assets.resolve_map_config_id(scene.instance_id);
    for &(net_id, config_id, entity_type) in &entity_snap {
        if entity_type != EntityType::Player && entity_type != EntityType::PlayerEntity {
            let _ = apply_stored_world_entity_overrides(
                scene,
                assets,
                fs,
                progress_comp,
                dirty_saves.as_deref_mut(),
                config_id,
                net_id,
            )?;
            if config_id > 0
                && let Some(state_name) = saved_spawn_state(
                    assets,
                    quest_comp,
                    map_comp,
                    map_id,
                    i64::from(config_id),
                )
            {
                let _ = scene.update_entity_state_tag(
                    &assets.tables.gameplay_tag_remap,
                    net_id,
                    state_name,
                );
            }
            if config_id > 0
                && let Some(storage) = scene.entity_mut(net_id)
            {
                crate::component::entity::apply_quest_info_entity_vars(
                    storage,
                    &quest_comp.info,
                    Some(&progress_comp.info),
                );
                quest_actions::sync_entity_lock_tag(
                    assets,
                    &quest_comp.info,
                    map_id,
                    config_id,
                    storage,
                );
            }
        }
    }

    let mut join_eval_ctx =
        EvalContext::new(basic_comp, echo_comp, inventory_comp, map_comp, quest_comp);
    join_eval_ctx.assets = Some(assets);
    join_eval_ctx.role_comp = Some(role_comp);
    join_eval_ctx.weapon_comp = Some(weapon_comp);
    join_eval_ctx.progress_comp = Some(progress_comp);
    join_eval_ctx.scene = Some(scene);

    let mut stale_net_ids = Vec::new();
    let mut force_hidden_ids = HashSet::new();

    for &(net_id, config_id, entity_type) in &entity_snap {
        if entity_type != EntityType::Player && entity_type != EntityType::PlayerEntity {
            let is_quest_target = active_quest_targets.contains(&config_id);
            let multi_map =
                config_id > 0 && quest_actions::is_multi_map_entity(assets, i64::from(config_id));
            let explicitly_shown = config_id > 0
                && quest_comp.info.is_entity_shown_in_map(
                    scene.instance_id,
                    config_id,
                    multi_map,
                );
            let mut should_remove = quest_engine::should_hide_world_entity_in_map(
                assets,
                scene.instance_id,
                &quest_comp.info,
                &active_quest_targets,
                config_id,
            );
            if !should_remove
                && let Some(lcfg) = assets.find_level_entity(scene.instance_id, i64::from(config_id))
                && ((scene.instance_id == 8
                    && crate::helpers::client_compat::is_player_pre_4_0(scene.player_id)
                    && crate::helpers::client_compat::is_v4_only_map8_entity(
                        lcfg.AreaId,
                        &lcfg.BlueprintType,
                    ))
                    || is_blocked_world_entity_config(
                    assets,
                    &quest_comp.info,
                    scene.instance_id,
                    &lcfg,
                    is_quest_target,
                    explicitly_shown,
                ) || !passes_entity_visible_conditions(
                    assets,
                    &join_eval_ctx,
                    &lcfg,
                    None,
                    is_quest_target,
                    explicitly_shown,
                ) || is_destructible_already_destroyed(
                    assets,
                    scene.instance_id,
                    join_eval_ctx.progress_comp.map(|p| &p.info),
                    &lcfg,
                    None,
                ))
            {
                should_remove = true;
            }
            if !should_remove && config_id > 0 && scene.is_any_lp_entity_killed(config_id) {
                should_remove = true;
            }
            if !should_remove
                && entity_type == EntityType::Monster
                && config_id > 0
                && let Some(storage) = scene.entity(net_id)
                && storage.config.config_type == ConfigType::Level
                && let Some(pos) = storage.position
                && (is_quest_target
                    || assets
                        .indexes
                        .is_spawnable_level_entity(map_id, i64::from(config_id)))
                && let Some(lcfg) =
                    assets.find_level_entity(scene.instance_id, i64::from(config_id))
                && let Some(spawn_pos) = entity_world_pos(&lcfg)
            {
                let dx = pos.location[0] - spawn_pos[0];
                let dy = pos.location[1] - spawn_pos[1];
                let dz = pos.location[2] - spawn_pos[2];
                if dx * dx + dy * dy + dz * dz > 15_000.0 * 15_000.0 {
                    should_remove = true;
                }
            }
            if !should_remove && config_id > 0 && !is_quest_target {
                if quest_comp.info.has_opened_chest(config_id)
                    || scene.instance.is_on_respawn_cooldown(config_id, now_ms)
                {
                    should_remove = true;
                } else if !explicitly_shown
                    && let Some(lcfg) =
                        assets.find_level_entity(scene.instance_id, i64::from(config_id))
                    && (lcfg.InSleep || lcfg.IsHidden)
                {
                    if quest_actions::is_trigger_or_qte_entity(assets, &lcfg) {
                        should_remove = true;
                    } else {
                        force_hidden_ids.insert(net_id);
                    }
                }
            }
            if should_remove {
                stale_net_ids.push(net_id);
            }
        }
    }

    for &nid in &force_hidden_ids {
        if let Some(storage) = scene.entity_mut(nid) {
            storage.visible = false;
            storage.actor_visible = false;
        }
    }

    for &(net_id, config_id, entity_type) in &entity_snap {
        if entity_type != EntityType::Player
            && entity_type != EntityType::PlayerEntity
            && config_id > 0
            && !stale_net_ids.contains(&net_id)
        {
            let _ = quest_engine::register_dynamic_interact_options_for_entity(
                scene,
                assets,
                &quest_comp.info,
                Some(progress_comp),
                i64::from(config_id),
            );
        }
    }

    for nid in &stale_net_ids {
        if let Err(err) = scene.remove(fs, *nid) {
            tracing::warn!(target: "scene", "failed to remove stale net_id {nid}: {err}");
        }
    }

    let mut noop_sink = crate::sink::NoopSink;
    let spawned_members = spawn_nearby_world_entities(
        events,
        scene,
        fs,
        assets,
        &mut noop_sink,
        basic_comp,
        inventory_comp,
        weapon_comp,
        echo_comp,
        map_comp,
        quest_comp,
        progress_comp,
        role_comp,
        dirty_saves.as_deref_mut(),
        player_entry.location,
        20000.0,
        48,
        now_ms,
    )?;
    for cfg_id in spawned_members {
        let _ = quest_engine::register_dynamic_interact_options_for_entity(
            scene,
            assets,
            &quest_comp.info,
            Some(progress_comp),
            i64::from(cfg_id),
        );
    }

    let mut aoi_entities = Vec::with_capacity(scene.entities.len() + 8);
    for storage in &scene.entities {
        if scene.client_is_mobile && storage.pc_only && storage.player_id.is_none() {
            continue;
        }
        let mut pb_ent = storage.to_proto_for_player(assets, now_ms, scene.player_id);
        entity_cmd::attach_dynamic_interact_infos(scene, &mut pb_ent);
        if force_hidden_ids.contains(&storage.net_id) {
            pb_ent.IsVisible = false;
            pb_ent.IsActorVisible = false;
        }
        aoi_entities.push(pb_ent);
    }

    if let Some(coop_svc) = coop {
        let player_entity_pb = aoi_entities
            .iter()
            .find(|e| e.Id == player_scene_entity.net_id)
            .cloned();
        let mut self_roles = Vec::new();
        for role_slot in formation_snap.roles.iter().flatten() {
            let role_pb = aoi_entities.iter().find(|e| e.Id == role_slot.entity_id).cloned();
            let role_info = role_comp.role_map.get(&role_slot.role_id);
            let role_level = role_info.map_or(1, |r| r.level.max(1));
            let role_skin_id = role_info
                .map(|r| r.role_skin_id)
                .filter(|&s| s > 0)
                .unwrap_or_else(|| {
                    assets
                        .tables
                        .role_info
                        .get_data_by_id(&role_slot.role_id)
                        .map_or(0, |r| r.SkinId)
                });
            self_roles.push(CoopSceneRoleSnapshot {
                role_id: role_slot.role_id,
                role_level,
                role_skin_id,
                entity_id: role_slot.entity_id,
                on_stage_without_control: role_slot.on_stage_without_control,
                entity_pb: role_pb,
            });
        }
        let my_snap = CoopScenePlayerSnapshot {
            player_id,
            player_name: basic_comp.info.attributes.name.clone(),
            head_id: basic_comp.info.attributes.head_photo,
            level: basic_comp.info.attributes.level,
            instance_id: scene.instance_id,
            map_id,
            area_id: basic_comp.info.attributes.area_id,
            location: player_entry.location,
            rotation: player_entry.rotation,
            gravity: [
                scene_info.PlayerInfos[0].Gravity.as_ref().map_or(0.0, |g| g.X),
                scene_info.PlayerInfos[0].Gravity.as_ref().map_or(0.0, |g| g.Y),
                scene_info.PlayerInfos[0].Gravity.as_ref().map_or(-1.0, |g| g.Z),
            ],
            group_type: player_entry.group_type,
            cur_role_id: formation_snap.cur_role,
            player_entity_pb,
            roles: self_roles,
            scene_id_bytes: scene_info.SceneId.clone(),
            scene_loading_finished: false,
        };
        coop_svc.update_scene_snapshot(my_snap);

        let room_member_count = peer_snaps.len() + 1;
        if let Some(self_snap) = coop_svc.get_player_snapshot(player_id)
            && is_multi
            && let Some(p0) = scene_info.PlayerInfos.first_mut()
        {
            *p0 = CoopService::to_scene_player_information_with_cap(
                &self_snap,
                room_host_id,
                room_member_count,
            );
        }
        for peer in &peer_snaps {
            scene_info.PlayerInfos.push(
                CoopService::to_scene_player_information_with_cap(
                    peer,
                    room_host_id,
                    room_member_count,
                ),
            );
            if let Some(mut pepb) = peer.player_entity_pb.clone() {
                pepb.PlayerId = peer.player_id;
                pepb.Pos = Some(Vector {
                    X: peer.location[0],
                    Y: peer.location[1],
                    Z: peer.location[2],
                });
                pepb.Rot = Some(sonoro_proto::pb::Rotator {
                    Roll: peer.rotation[0],
                    Pitch: peer.rotation[1],
                    Yaw: peer.rotation[2],
                });
                aoi_entities.push(pepb);
            }
            for pr in CoopService::effective_roles_for_room(peer, room_host_id, room_member_count) {
                if let Some(mut epb) = pr.entity_pb.clone() {
                    epb.PlayerId = peer.player_id;
                    epb.Pos = Some(Vector {
                        X: peer.location[0],
                        Y: peer.location[1],
                        Z: peer.location[2],
                    });
                    epb.Rot = Some(sonoro_proto::pb::Rotator {
                        Roll: peer.rotation[0],
                        Pitch: peer.rotation[1],
                        Yaw: peer.rotation[2],
                    });
                    let is_cur = pr.role_id == peer.cur_role_id;
                    epb.IsVisible = is_cur;
                    epb.IsActorVisible = is_cur;
                    aoi_entities.push(epb);
                }
            }
            if is_coop_guest {
                coop_svc.enqueue_scene_event(
                    peer.player_id,
                    CoopSceneEvent::PeerEnteredScene { peer_id: player_id },
                );
            }
        }
    }

    scene.reset_client_aoi(aoi_entities.iter().map(|e| e.Id));
    scene_info.AoiData = Some(PlayerSceneAoiData {
        Entities: aoi_entities,
        ..Default::default()
    });

    let join_transition_option = scene.pending_join_transition_option.take();
    sink.push(
        JoinSceneNotify::MSG_ID,
        &JoinSceneNotify {
            MaxEntityId: 0,
            SceneInfo: Some(scene_info),
            TransitionOption: Some(join_transition_option.unwrap_or_default()),
        },
    );
    scene.last_spatial_check_loc = player_entry.location;
    scene.player_reported_range_state.clear();
    scene.join_scene_pushed = true;
    scene.scene_loading_finished = false;
    scene.deferred_join_sync_pending = true;
    scene.clear_deferred_join_flow();

    for storage in &scene.entities {
        if let Some(move_spline) = &storage.world_item.move_spline
            && !assets.is_cross_map_level_entity(
                scene.instance_id,
                i64::from(move_spline.spline_entity_id),
            )
        {
            sink.push(
                MoveSplineStatusNotify::MSG_ID,
                &MoveSplineStatusNotify {
                    SceneItemRuntimeData: move_spline.runtime_data.clone(),
                    MoveStatus: move_spline.move_status,
                    EntityId: storage.net_id,
                    SplineEntityId: move_spline.spline_entity_id,
                    MoveSplineConfig: move_spline.move_spline_config.clone(),
                },
            );
        }
        if let Some(move_to) = storage.world_item.move_to_point {
            sink.push(
                SceneItemMoveTargetNotify::MSG_ID,
                &SceneItemMoveTargetNotify {
                    MoveInfo: Some(SceneItemMoveTargetInfo {
                        EntityId: storage.net_id,
                        Location: Some(Vector {
                            X: move_to.target_pos[0],
                            Y: move_to.target_pos[1],
                            Z: move_to.target_pos[2],
                        }),
                        MoveTime: move_to.move_time,
                        StayTime: move_to.stay_time,
                        MaxSpeed: move_to.max_speed,
                        Acceleration: move_to.acceleration,
                    }),
                },
            );
        }
    }

    events.enqueue(Event::AfterSceneJoin {
        player_id,
        instance_id: scene.instance_id,
        reason: String::new(),
        pending_flow,
        suppress_area_events: false,
    });
    Ok(())
}

pub fn formation_update_notify<S: PushSink + ?Sized>(
    sink: &mut S,
    scene: &Scene,
    role_comp: &PlayerRoleComponent,
    weapon_comp: &PlayerWeaponComponent,
) {
    let Some(main_scene_player) = scene.instance.players.first() else {
        return;
    };
    let mut formations = Vec::new();
    let life_max_idx = EAttributeType::LifeMax.to_i32() as usize;
    let life_idx = EAttributeType::Life.to_i32() as usize;
    let lv_idx = EAttributeType::Lv.to_i32() as usize;

    for (i, formation) in scene.formation_info.formations.iter().enumerate() {
        if formation.roles.iter().all(|r| r.is_none()) {
            continue;
        }
        let id = (i + 1) as i32;
        let mut role_infos = Vec::new();
        for role in formation.roles.iter().flatten() {
            let Some(role_info) = role_comp.role_map.get(&role.role_id) else {
                tracing::warn!(target: "update_formations", "role {} not found, skipping", role.role_id);
                continue;
            };
            let Some(weapon_info) = weapon_comp.weapon_map.get(&role_info.weapon) else {
                tracing::warn!(
                    target: "update_formations",
                    "weapon {} not found for role {}, skipping",
                    role_info.weapon,
                    role.role_id
                );
                continue;
            };
            let dress_list: Vec<i32> = role_info
                .ornaments
                .iter()
                .filter(|o| o.role_skin_id == role_info.role_skin_id)
                .map(|o| o.ornament_id)
                .collect();

            if role.entity_id != -1
                && let Some(attr) = scene
                    .entity(role.entity_id)
                    .and_then(|s| s.attribute.as_ref())
            {
                role_infos.push(FormationRoleInfo {
                    roleId: role.role_id,
                    MaxHp: attr.attributes[life_max_idx].current,
                    CurHp: attr.attributes[life_idx].current,
                    Level: attr.attributes[lv_idx].current,
                    SkillBranchId: role_info.skill_branch,
                    RoleSkinId: role_info.role_skin_id,
                    WeaponBreachLevel: weapon_info.breach,
                    WeaponId: weapon_info.id,
                    WeaponSkinId: role_info.weapon_skin_id,
                    DressList: dress_list,
                });
                continue;
            }

            role_infos.push(FormationRoleInfo {
                roleId: role.role_id,
                MaxHp: role_info.base_prop.get(life_max_idx).copied().unwrap_or(0),
                CurHp: role_info.base_prop.get(life_idx).copied().unwrap_or(0),
                Level: role_info.level,
                SkillBranchId: role_info.skill_branch,
                RoleSkinId: role_info.role_skin_id,
                WeaponBreachLevel: weapon_info.breach,
                WeaponId: weapon_info.id,
                WeaponSkinId: role_info.weapon_skin_id,
                DressList: dress_list,
            });
        }

        formations.push(FightFormationNotifyInfo {
            FormationId: id,
            Name: formation
                .name
                .as_deref()
                .unwrap_or("")
                .as_bytes()
                .to_vec(),
            CurRole: formation.cur_role,
            RoleInfos: role_infos,
            IsCurrent: usize::try_from(scene.formation_info.cur_formation).ok() == Some(i),
        });
    }

    sink.push(
        UpdateFormationNotify::MSG_ID,
        &UpdateFormationNotify {
            PlayersFormations: vec![PlayerFightFormations {
                Formations: formations,
                PlayerId: main_scene_player.id,
            }],
        },
    );
}

fn formation_property_defaults(assets: &Assets) -> &'static [(i32, i32, i32, i32)] {
    static DEFAULTS: std::sync::OnceLock<Vec<(i32, i32, i32, i32)>> = std::sync::OnceLock::new();
    DEFAULTS.get_or_init(|| {
        let mut out = Vec::new();
        let rows = assets.read_raw_json_array("FormationProperty");
        for target_id in [1, 10, 14] {
            if let Some(row) = rows
                .iter()
                .find(|r| r.get("Id").and_then(serde_json::Value::as_i64) == Some(i64::from(target_id)))
            {
                let init_val = row
                    .get("InitValue")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(0) as i32;
                let init_max = row
                    .get("InitMax")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(i64::from(init_val)) as i32;
                let init_ratio = row
                    .get("InitRecoveryRate")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(0) as i32;
                out.push((target_id, init_val, init_max, init_ratio));
            }
        }
        if out.len() != 3 {
            out = vec![
                (1, 14000, 14000, 2400),
                (10, 7000, 7000, 2400),
                (14, 10000, 10000, 2000),
            ];
        }
        out
    })
}

fn build_formation_attr_notify(
    assets: &Assets,
    scene: Option<&Scene>,
    role_comp: Option<&PlayerRoleComponent>,
) -> FormationAttrNotify {
    let active_role_attr = scene.and_then(|sc| {
        let eid = sc.current_role_entity_id();
        (eid != 0)
            .then(|| sc.entity(eid).and_then(|s| s.attribute.as_ref()))
            .flatten()
    });
    let fallback_role_bp = if active_role_attr.is_none() {
        scene
            .and_then(|sc| {
                let idx = usize::try_from(sc.formation_info.cur_formation).ok()?;
                let role_id = sc.formation_info.formations.get(idx)?.cur_role;
                let ri = role_comp?.role_map.get(&role_id)?;
                Some(role_id * 1000 + ri.level.max(1))
            })
            .and_then(|bp_id| assets.tables.base_property.get_data_by_id(&bp_id))
    } else {
        None
    };

    let attrs = formation_property_defaults(assets)
        .iter()
        .map(|&(attr_id, init_val, init_max, init_ratio)| {
            if attr_id == 1 {
                let role_max = active_role_attr
                    .map(|a| attributes::get_attr_value(a, EAttributeType::StrengthMax))
                    .or_else(|| fallback_role_bp.as_ref().map(|bp| bp.StrengthMax))
                    .unwrap_or(0);
                let role_cur = active_role_attr
                    .map(|a| attributes::get_attr_value(a, EAttributeType::Strength))
                    .unwrap_or(0);
                let role_rec = active_role_attr
                    .map(|a| attributes::get_attr_value(a, EAttributeType::StrengthRecover))
                    .unwrap_or(0);
                let max_val = role_max.max(init_max);
                let cur_val = if role_cur > 0 {
                    role_cur.min(max_val)
                } else {
                    init_val.min(max_val)
                };
                FormationAttr {
                    AttrId: attr_id,
                    Ratio: if role_rec > 0 { role_rec } else { init_ratio },
                    BaseMaxValue: init_max,
                    MaxValue: max_val,
                    CurrentValue: cur_val,
                }
            } else {
                FormationAttr {
                    AttrId: attr_id,
                    Ratio: init_ratio,
                    BaseMaxValue: init_max,
                    MaxValue: init_max,
                    CurrentValue: init_val.min(init_max),
                }
            }
        })
        .collect();

    FormationAttrNotify {
        Duration: now_millis(),
        FormationAttrs: attrs,
    }
}

pub fn after_scene_join<S: PushSink + ?Sized>(
    pending_flow: Option<&PendingFlow>,
    events: &mut EventQueue,
    fs: &FileSystem,
    qctx: &mut QuestContext<'_, S>,
    player_id: i32,
) -> io::Result<()> {
    qctx.sink
        .push(AfterJoinSceneNotify::MSG_ID, &AfterJoinSceneNotify::default());
    if let Some(progress) = qctx.progress_comp.as_deref()
        && let Some(scene) = qctx.scene.as_deref_mut()
    {
        let map_id = qctx.assets.resolve_map_config_id(scene.instance_id);
        for storage in &mut scene.entities {
            if storage.config.entity_type == EntityType::SceneItem {
                push_stored_elevator_state(qctx.sink, qctx.assets, map_id, &progress.info, storage);
            }
        }
    }
    qctx.sink.push(
        SwitchBattleModeNotify::MSG_ID,
        &SwitchBattleModeNotify::default(),
    );
    if let Some(scene) = qctx.scene.as_deref() {
        notify_transport_roadways(fs, scene, qctx.sink, qctx.assets);
    }
    notify_infrastructure_road_data(
        qctx.sink,
        qctx.assets,
        qctx.progress_comp.as_deref().map(|p| &p.info),
    );
    quest_engine::triggers::push_ready_quest_list(qctx);

    let loading_finished = qctx
        .scene
        .as_deref()
        .is_some_and(|s| s.scene_loading_finished);
    if loading_finished {
        if let Some(scene) = qctx.scene.as_deref_mut() {
            scene.deferred_join_sync_pending = false;
        }
        quest_actions::sync_world_state_on_join(qctx)?;
        if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(qctx) {
            level_play::sync_on_login(&mut lp_ctx)?;
        }
    } else if let Some(scene) = qctx.scene.as_deref_mut() {
        scene.deferred_join_sync_pending = true;
    }

    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    let monotonic_now = now_millis();

    let flow_ts = if let Some(scene) = qctx.scene.as_deref_mut() {
        scene.scene_time.reset(now_ms, monotonic_now);
        let _ = scene.init_fsm_runtimes(monotonic_now);
        for storage in &scene.entities {
            if let Some(move_to) = storage.world_item.move_to_point {
                qctx.sink.push(
                    SceneItemMoveTargetNotify::MSG_ID,
                    &SceneItemMoveTargetNotify {
                        MoveInfo: Some(SceneItemMoveTargetInfo {
                            EntityId: storage.net_id,
                            Location: Some(Vector {
                                X: move_to.target_pos[0],
                                Y: move_to.target_pos[1],
                                Z: move_to.target_pos[2],
                            }),
                            MoveTime: move_to.move_time,
                            StayTime: move_to.stay_time,
                            MaxSpeed: move_to.max_speed,
                            Acceleration: move_to.acceleration,
                        }),
                    },
                );
            }
        }
        scene.scene_time.current_flow_timestamp(monotonic_now)
    } else {
        0
    };

    qctx.sink.push(
        TimeCheckNotify::MSG_ID,
        &TimeCheckNotify {
            ClientTime: 0,
            ServerTime: now_ms,
            ServerCombatTime: now_ms,
            ServerStopTime: now_ms,
            ServerFlowTimestamp: flow_ts,
        },
    );
    events.enqueue(Event::UpdateFormations {
        player_id,
        formation_id: 0,
        role_ids: Vec::new(),
    });

    qctx.sink.push(
        FormationAttrNotify::MSG_ID,
        &build_formation_attr_notify(qctx.assets, qctx.scene.as_deref(), qctx.role_comp.as_deref()),
    );

    let ready_flow = if let Some(scene) = qctx.scene.as_deref_mut() {
        if let Some(p0) = scene.instance.players.first() {
            scene.last_spatial_check_loc = p0.location;
        }
        if let Some(flow) = pending_flow {
            if scene.scene_loading_finished {
                Some(flow)
            } else {
                scene.deferred_join_flow = Some(DeferredJoinFlow {
                    inc_id: flow.start_action_id,
                    namespace: flow.flow_list_name.clone(),
                    id: flow.flow_id,
                    state: flow.state_id,
                });
                None
            }
        } else {
            None
        }
    } else {
        None
    };
    if let Some(flow) = ready_flow {
        quest_engine::triggers::prepare_flow_state_entities(
            qctx,
            &flow.flow_list_name,
            flow.flow_id,
            flow.state_id,
        );
        qctx.sink.push(
            FlowStartNotify::MSG_ID,
            &FlowStartNotify {
                FlowIncId: i64::from(flow.start_action_id),
                FlowListName: flow.flow_list_name.as_bytes().to_vec(),
                FlowId: flow.flow_id,
                StateId: flow.state_id,
                ..Default::default()
            },
        );
    }
    let (init_hour, init_min) = qctx
        .scene
        .as_deref()
        .map_or((0, 0), |s| (s.instance.map_time.hour, s.instance.map_time.minute));
    crate::helpers::world_controllers::tick_time_schedules(qctx, init_hour, init_min)?;
    crate::helpers::level_ai::evaluate_spawned_level_ai_entities(qctx)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn handle_spatial_spawns_check<S: PushSink + ?Sized>(
    loc: [f32; 3],
    events: &mut EventQueue,
    scene: &mut Scene,
    mut scene_comp: Option<&mut PlayerSceneComponent>,
    fs: &FileSystem,
    assets: &Assets,
    sink: &mut S,
    basic_comp: &mut PlayerBasicComponent,
    inventory_comp: &mut PlayerInventoryComponent,
    weapon_comp: &mut PlayerWeaponComponent,
    echo_comp: &mut PlayerEchoComponent,
    map_comp: &mut PlayerMapComponent,
    quest_comp: &mut PlayerQuestComponent,
    mut guide_comp: Option<&mut PlayerGuideComponent>,
    mut mail_comp: Option<&mut PlayerMailComponent>,
    progress_comp: &mut PlayerProgressComponent,
    role_comp: &mut PlayerRoleComponent,
    dirty_saves: &mut DirtySaveQueue,
    activity_notify: Option<ActivityNotifyFn<S>>,
) -> io::Result<()> {
    {
        let mut lp_ctx = LevelPlayContext {
            assets,
            fs,
            sink,
            scene,
            scene_comp: scene_comp.as_deref_mut(),
            events,
            basic_comp,
            inventory_comp,
            weapon_comp,
            echo_comp,
            map_comp,
            quest_comp,
            role_comp: Some(role_comp),
            guide_comp: guide_comp.as_deref_mut(),
            mail_comp: mail_comp.as_deref_mut(),
            progress_comp: Some(progress_comp),
            dirty_saves: Some(&mut *dirty_saves),
            activity_notify,
        };
        level_play::on_player_move(&mut lp_ctx, loc[0], loc[1], loc[2])?;
    }

    let spawned_members = spawn_nearby_world_entities(
        events,
        scene,
        fs,
        assets,
        sink,
        basic_comp,
        inventory_comp,
        weapon_comp,
        echo_comp,
        map_comp,
        quest_comp,
        progress_comp,
        role_comp,
        Some(dirty_saves),
        loc,
        20000.0,
        64,
        now_millis(),
    )?;
    if !spawned_members.is_empty() {
        let mut qctx = QuestContext {
            assets,
            fs,
            sink,
            scene: Some(scene),
            scene_comp,
            events,
            basic_comp,
            inventory_comp,
            weapon_comp,
            echo_comp,
            map_comp,
            quest_comp,
            role_comp: Some(role_comp),
            guide_comp,
            mail_comp,
            progress_comp: Some(progress_comp),
            dirty_saves: Some(dirty_saves),
            activity_notify,
        };
        for member_cfg_id in spawned_members {
            quest_actions::ensure_slash_hook_phantom_preloaded_for_entity(
                &mut qctx,
                i64::from(member_cfg_id),
            );
            let _ = quest_engine::events::evaluate_entity_group_triggers_for_member(
                &mut qctx,
                member_cfg_id,
            )?;
            let _ = quest_engine::events::evaluate_target_gear_groups_for_member(
                &mut qctx,
                member_cfg_id,
            )?;
        }
        let _ = crate::helpers::quest_engine::triggers::reevaluate_condition_listeners(&mut qctx)?;
        crate::helpers::world_controllers::tick_world_controllers(&mut qctx)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn evict_distant_ambient_entities<S: PushSink + ?Sized>(
    scene: &mut Scene,
    fs: &FileSystem,
    assets: &Assets,
    sink: &mut S,
    quest_info: &QuestInfo,
    active_quest_targets: &HashSet<i32>,
    player_loc: [f32; 3],
    evict_radius: f32,
    skip_priority: bool,
) {
    let evict_r2 = evict_radius * evict_radius;
    let kept_r = evict_radius.max(OVERWORLD_KEPT_EVICT_RADIUS);
    let kept_r2 = kept_r * kept_r;
    let kept_char_r = evict_radius.max(KEPT_CHARACTER_EVICT_RADIUS);
    let kept_char_r2 = kept_char_r * kept_char_r;
    let map_id = assets.resolve_map_config_id(scene.instance_id);
    let mut victim_ids = Vec::new();
    for s in &scene.entities {
        if is_permanently_pinned_world_entity(s) {
            continue;
        }
        let in_active_battle = scene.active_battle_entities.contains(&s.net_id);
        let kept = is_kept_world_entity(s, scene, assets, quest_info, active_quest_targets);
        if !kept
            && !in_active_battle
            && skip_priority
            && s.config.config_id > 0
            && let Some(raw_cfg) =
                assets.find_level_entity(scene.instance_id, i64::from(s.config.config_id))
            && is_priority_world_entity(assets, &raw_cfg)
        {
            continue;
        }

        let Some(pos) = s.position else {
            continue;
        };
        let dx = pos.location[0] - player_loc[0];
        let dy = pos.location[1] - player_loc[1];
        let dz = pos.location[2] - player_loc[2];
        let dist2 = dx * dx + dy * dy + dz * dz;
        if in_active_battle && dist2 <= kept_char_r2 {
            continue;
        }
        if s.config.config_id > 0
            && let Some(raw_cfg) =
                assets.find_level_entity(scene.instance_id, i64::from(s.config.config_id))
            && is_large_aoi_barrier_or_scene_ref(assets, &raw_cfg)
        {
            let (aoi_xy, aoi_z) = client_aoi_radii(assets, &raw_cfg);
            if dx * dx + dy * dy <= aoi_xy * aoi_xy && within_client_aoi_z(aoi_z, dz) {
                continue;
            }
        }
        if kept || in_active_battle {
            if s.config.config_type != ConfigType::Level || s.config.config_id <= 0 {
                continue;
            }
            let cfg_id64 = i64::from(s.config.config_id);
            if !active_quest_targets.contains(&s.config.config_id)
                && !assets.indexes.is_spawnable_level_entity(map_id, cfg_id64)
            {
                continue;
            }
            let r2 = if matches!(
                s.config.entity_type,
                EntityType::Monster | EntityType::Npc | EntityType::Animal
            ) {
                kept_char_r2
            } else {
                kept_r2
            };
            if dist2 <= r2 {
                continue;
            }
        } else if dist2 <= evict_r2 {
            continue;
        }
        victim_ids.push(s.net_id);
    }
    remove_evicted_entities(scene, assets, fs, sink, victim_ids);
}

fn is_large_aoi_barrier_or_scene_ref(assets: &Assets, cfg: &LevelEntityConfig) -> bool {
    let tpl_opt = assets.find_template_config(&cfg.BlueprintType);
    let has_ref_or_wall = cfg
        .ComponentsData
        .has_extra(ExtraKind::SceneActorRefComponent)
        || cfg
            .ComponentsData
            .has_extra(ExtraKind::AirWallSpawnerComponent)
        || assets
            .indexes
            .find_blueprint_config(&assets.tables, &cfg.BlueprintType)
            .is_some_and(|bp| {
                matches!(
                    bp.EntityType,
                    BpEntityType::SceneAura | BpEntityType::AirWallEffectTrigger
                )
            })
        || tpl_opt.as_deref().is_some_and(|t| {
            t.ComponentsData
                .has_extra(ExtraKind::SceneActorRefComponent)
                || t.ComponentsData
                    .has_extra(ExtraKind::AirWallSpawnerComponent)
        });
    has_ref_or_wall && client_aoi_radii(assets, cfg).0 > 20000.0
}

fn has_active_saved_barrier_state(
    quest_info: &QuestInfo,
    instance_id: i32,
    cfg_id32: i32,
    multi_map: bool,
) -> bool {
    cfg_id32 > 0
        && quest_info
            .get_entity_state_in_map(instance_id, i64::from(cfg_id32), multi_map)
            .is_some_and(|st| {
                !st.contains("休眠") && !st.contains("未激活") && !st.contains("隐藏")
            })
}

/// Entities that can never be evicted in any scene regardless of distance: players, followers,
/// summons, NPC passengers riding a vehicle, occupied or non-level vehicles, and dynamic
/// non-level entities.
fn is_permanently_pinned_world_entity(s: &EntityComponentStorage) -> bool {
    if s.player_id.is_some()
        || s.follower.is_some()
        || s.summoner.is_some()
        || s.concomitant.is_some()
        || s.npc_drive_vehicle.is_some()
        || s.vehicle.as_ref().is_some_and(|v| v.occupied)
        || (s.vehicle.is_some() && s.config.config_type != ConfigType::Level)
    {
        return true;
    }
    if !matches!(
        s.config.entity_type,
        EntityType::Monster
            | EntityType::Animal
            | EntityType::Npc
            | EntityType::SceneItem
            | EntityType::Vision
    ) {
        return true;
    }
    s.config.config_type != ConfigType::Level && s.world_item.npc_spawn_id == 0
}

/// Entities that eviction never removes within normal range: players, followers, vehicles,
/// summons, battle and quest targets, and level entities that are shown, have a saved state or
/// belong to an entered level play.
fn is_kept_world_entity(
    s: &EntityComponentStorage,
    scene: &Scene,
    assets: &Assets,
    quest_info: &QuestInfo,
    active_quest_targets: &HashSet<i32>,
) -> bool {
    if s.player_id.is_some()
        || s.follower.is_some()
        || s.npc_drive_vehicle.is_some()
        || s.vehicle.as_ref().is_some_and(|v| v.occupied)
        || (s.vehicle.is_some() && s.config.config_type != ConfigType::Level)
        || s.summoner.is_some()
        || s.concomitant.is_some()
    {
        return true;
    }
    if !matches!(
        s.config.entity_type,
        EntityType::Monster
            | EntityType::Animal
            | EntityType::Npc
            | EntityType::SceneItem
            | EntityType::Vision
    ) {
        return true;
    }
    if scene.active_battle_entities.contains(&s.net_id)
        || active_quest_targets.contains(&s.config.config_id)
    {
        return true;
    }
    let multi_map = quest_actions::is_multi_map_entity(assets, i64::from(s.config.config_id));
    s.config.config_id > 0
        && (quest_info.is_entity_shown_in_map(scene.instance_id, s.config.config_id, multi_map)
            || quest_info
                .get_entity_state_in_map(
                    scene.instance_id,
                    i64::from(s.config.config_id),
                    multi_map,
                )
                .is_some()
            || (!assets
                .find_level_entity(scene.instance_id, i64::from(s.config.config_id))
                .is_some_and(|cfg| cfg.InSleep)
                && assets
                    .indexes
                    .level_play_indices_for_ref_entity(s.config.config_id)
                    .iter()
                    .any(|&lp_idx| {
                        let lpid = assets.tables.level_play_data.items[lp_idx as usize].LevelPlayId;
                        quest_info.progress.entered_level_plays.contains(&lpid)
                    })))
}

fn remove_evicted_entities<S: PushSink + ?Sized>(
    scene: &mut Scene,
    assets: &Assets,
    fs: &FileSystem,
    sink: &mut S,
    net_ids: Vec<i64>,
) {
    let mut remove_infos = Vec::new();
    for net_id in net_ids {
        let eff_type = quest_actions::effective_remove_entity_type(
            assets,
            scene,
            net_id,
            ERemoveEntityType::RemoveTypeNormal,
        );
        if scene.remove(fs, net_id).is_ok() {
            remove_infos.push(EntityRemoveInfo {
                EntityId: net_id,
                Type: Some(eff_type),
            });
        }
    }
    scene.push_entity_remove(sink, remove_infos, true);
}

/// Client `IComponentDefine.AoiXyLayerValues`, keyed by BaseInfoComponent.AoiLayer
/// (Aki.TdInterface.dll, `IComponentDefine..cctor`). No BinData or assets.db table has them.
const AOI_XY_LAYER_VALUES: [(i32, f32); 8] = [
    (0, 6000.0),
    (1, 24000.0),
    (2, 99000.0),
    (3, 11000.0),
    (6, 3000.0),
    (7, 9000.0),
    (8, 14000.0),
    (9, 49000.0),
];
/// Client `IComponentDefine.AoizLayerValues`, keyed by BaseInfoComponent.AoiZRadius (same
/// source); -1 means no Z limit.
const AOI_Z_LAYER_VALUES: [(i32, f32); 5] = [
    (0, -1.0),
    (1, 24000.0),
    (2, 6000.0),
    (3, 3000.0),
    (4, 50000.0),
];

/// Value of an AOI layer key; a missing or unknown key uses the Default (0) entry.
fn aoi_layer_value(table: &[(i32, f32)], key: Option<i32>) -> f32 {
    let key = key.unwrap_or(0);
    table
        .iter()
        .find(|e| e.0 == key)
        .or_else(|| table.first())
        .map_or(0.0, |e| e.1)
}

/// A level entity's client AOI radii: (XY, Z), from its own BaseInfoComponent or its template's.
/// Z is `None` when the client has no Z limit.
fn client_aoi_radii(assets: &Assets, cfg: &LevelEntityConfig) -> (f32, Option<f32>) {
    let own_info = cfg.ComponentsData.BaseInfoComponent.as_ref();
    let mut layer = own_info.and_then(|bi| bi.AoiLayer);
    let mut z_layer = own_info.and_then(|bi| bi.AoiZRadius);
    if (layer.is_none() || z_layer.is_none())
        && let Some(tpl) = assets.find_template_config(&cfg.BlueprintType)
        && let Some(tpl_info) = tpl.ComponentsData.BaseInfoComponent.as_ref()
    {
        layer = layer.or(tpl_info.AoiLayer);
        z_layer = z_layer.or(tpl_info.AoiZRadius);
    }
    let z = aoi_layer_value(&AOI_Z_LAYER_VALUES, z_layer);
    (
        aoi_layer_value(&AOI_XY_LAYER_VALUES, layer),
        (z >= 0.0).then_some(z),
    )
}

/// The Z half of the client's AOI test: no limit, or |dz| below it.
fn within_client_aoi_z(z_radius: Option<f32>, dz: f32) -> bool {
    z_radius.is_none_or(|z| dz.abs() < z)
}

fn in_client_aoi(
    assets: &Assets,
    cfg: &LevelEntityConfig,
    pos: [f32; 3],
    player_loc: [f32; 3],
) -> bool {
    let (xy, z) = client_aoi_radii(assets, cfg);
    let dx = pos[0] - player_loc[0];
    let dy = pos[1] - player_loc[1];
    dx * dx + dy * dy < xy * xy && within_client_aoi_z(z, pos[2] - player_loc[2])
}

/// Full ambient scene: in spawn order, an ambient candidate inside its client AOI takes the slot
/// of an evictable non-priority level entity outside its own AOI (farthest first) or, when none is
/// left, of a farther one. Priority world entities (beacons, chests, NPCs, puzzles) are never
/// evicted by ambient churn.
#[allow(clippy::too_many_arguments)]
fn make_room_for_candidates<S: PushSink + ?Sized>(
    scene: &mut Scene,
    fs: &FileSystem,
    assets: &Assets,
    sink: &mut S,
    quest_info: &QuestInfo,
    active_quest_targets: &HashSet<i32>,
    player_loc: [f32; 3],
    target_cap: usize,
    require_client_aoi: bool,
    pool: &mut Vec<SpawnCandidate>,
) {
    let mut free = target_cap.saturating_sub(scene.entities.len());
    let mut excess = scene.entities.len().saturating_sub(target_cap);
    let mut victims = Vec::new();
    for s in &scene.entities {
        if s.config.config_type != ConfigType::Level
            || s.config.config_id <= 0
            || is_kept_world_entity(s, scene, assets, quest_info, active_quest_targets)
        {
            continue;
        }
        let Some(pos) = s.position else {
            continue;
        };
        let Some(cfg) = assets.find_level_entity(scene.instance_id, i64::from(s.config.config_id))
        else {
            continue;
        };
        if is_priority_world_entity(assets, &cfg) {
            continue;
        }
        let in_aoi = in_client_aoi(assets, &cfg, pos.location, player_loc);
        let dx = pos.location[0] - player_loc[0];
        let dy = pos.location[1] - player_loc[1];
        let dz = pos.location[2] - player_loc[2];
        victims.push((s.net_id, dx * dx + dy * dy + dz * dz, in_aoi));
    }
    // Outside the AOI first, then farthest first.
    victims.sort_by(|a, b| a.2.cmp(&b.2).then(b.1.total_cmp(&a.1)));

    let mut evicted = Vec::new();
    pool.retain(|cand| {
        if free > 0 {
            free -= 1;
            return true;
        }
        let need = excess + 1;
        if victims
            .get(need - 1)
            .is_none_or(|&(_, dist2, in_aoi)| in_aoi && dist2 <= cand.dist2)
        {
            return false;
        }
        if require_client_aoi {
            let Some(cfg) = assets.get_level_entity_by_idx(cand.cfg_idx) else {
                return false;
            };
            if !in_client_aoi(assets, &cfg, [cand.x, cand.y, cand.z], player_loc) {
                return false;
            }
        }
        evicted.extend(victims.drain(..need).map(|(net_id, ..)| net_id));
        excess = 0;
        true
    });
    remove_evicted_entities(scene, assets, fs, sink, evicted);
}

#[derive(Clone, Copy)]
struct SpawnCandidate {
    cfg_idx: u32,
    x: f32,
    y: f32,
    z: f32,
    dist2: f32,
}

pub fn is_priority_world_entity(assets: &Assets, cfg: &LevelEntityConfig) -> bool {
    if cfg.BlueprintType.contains("Treasure") || cfg.BlueprintType.contains("Teleport") {
        return true;
    }
    if cfg
        .ComponentsData
        .InteractComponent
        .as_ref()
        .is_some_and(|ic| !ic.Disabled.unwrap_or(false))
    {
        return true;
    }
    let Some(bp) = assets.indexes.find_blueprint_config(&assets.tables, &cfg.BlueprintType) else {
        return false;
    };
    if bp.EntityLogic == EntityLogic::Vehicle || bp.EntityLogic == EntityLogic::Npc {
        return true;
    }
    matches!(
        bp.EntityType,
        BpEntityType::AdsorptionFoundation
            | BpEntityType::AiMovementGear
            | BpEntityType::AirWallEffectTrigger
            | BpEntityType::AirPassage
            | BpEntityType::AnnunciatorCenter
            | BpEntityType::BeamCaster
            | BpEntityType::BeamCrystal
            | BpEntityType::BeamDeliver
            | BpEntityType::BeamReceiver
            | BpEntityType::BuffProducer
            | BpEntityType::BurstCrystalFoundation
            | BpEntityType::Chair
            | BpEntityType::Chair2
            | BpEntityType::ChallengeInteract
            | BpEntityType::Chessboard
            | BpEntityType::Chessman
            | BpEntityType::CollectWithHook
            | BpEntityType::CollectWithListener
            | BpEntityType::CookTool
            | BpEntityType::DaemonHack
            | BpEntityType::DeadeyeHookTrigger
            | BpEntityType::DestructibleAiMovementGear
            | BpEntityType::Disc
            | BpEntityType::DollGrabMachine
            | BpEntityType::DollGrabShowcase
            | BpEntityType::DragActorPlayEntity
            | BpEntityType::Drop
            | BpEntityType::DropItem
            | BpEntityType::DungeonEntry
            | BpEntityType::DungeonEntryWithTrigger
            | BpEntityType::DungeonTeleporter
            | BpEntityType::ElementalBoxFoundation
            | BpEntityType::ElementalHolder
            | BpEntityType::ElementalNpc
            | BpEntityType::ElementalWell
            | BpEntityType::ExhibitBase
            | BpEntityType::ExploreSkillGroupInteractor
            | BpEntityType::ExploreSkillInteractor
            | BpEntityType::FireBoxSearchlight
            | BpEntityType::FollowTrackFoundation
            | BpEntityType::FoxPushBox
            | BpEntityType::GameplayInteractGear
            | BpEntityType::GodKingFrequencyController
            | BpEntityType::Gramophone
            | BpEntityType::GravityFlip
            | BpEntityType::HitConditionListener
            | BpEntityType::HookLockPoint
            | BpEntityType::HookPullSoundBox
            | BpEntityType::HookPullSoundBoxWithSplineMove
            | BpEntityType::HookSoundBox
            | BpEntityType::HookTreasureBox
            | BpEntityType::HookWithRange
            | BpEntityType::InteractFoundation
            | BpEntityType::InteractFoundationWithSceneItemAttribute
            | BpEntityType::InteractGear
            | BpEntityType::InteractGear2
            | BpEntityType::InteractGearCanHit
            | BpEntityType::InteractGearGroup
            | BpEntityType::InteractGearTrigger
            | BpEntityType::InteractiveConditionListener
            | BpEntityType::ItemFoundation
            | BpEntityType::JigsawFoundation
            | BpEntityType::JigsawItem
            | BpEntityType::KiteHook
            | BpEntityType::CableWayHook
            | BpEntityType::LifePointCenter
            | BpEntityType::Lift
            | BpEntityType::Lift2
            | BpEntityType::MatchGear
            | BpEntityType::Mirror
            | BpEntityType::MusicStand
            | BpEntityType::Npc
            | BpEntityType::Npc2
            | BpEntityType::NpcMonster
            | BpEntityType::OrientationUnlockStatue
            | BpEntityType::PasserbyNpc
            | BpEntityType::Paver
            | BpEntityType::ProgressBarController
            | BpEntityType::ProgressBarControllerWithAttribute
            | BpEntityType::Projector
            | BpEntityType::PullingObject
            | BpEntityType::QuickHack
            | BpEntityType::RangeTriggerTargetGear
            | BpEntityType::ReboundPlateGear
            | BpEntityType::Resurrection
            | BpEntityType::RewardNpc
            | BpEntityType::RollBlock
            | BpEntityType::RollBlockFloor
            | BpEntityType::RollBlockItem
            | BpEntityType::Rotator
            | BpEntityType::SequenceDrivenHook
            | BpEntityType::SequenceLift
            | BpEntityType::Portal
            | BpEntityType::NoRenderPortal
            | BpEntityType::NoRenderPortalWithInteract
            | BpEntityType::MoveNoRenderPortal
            | BpEntityType::SceneAura
            | BpEntityType::SimpleInteract
            | BpEntityType::SimpleNPc
            | BpEntityType::SoundBox
            | BpEntityType::SpawnPasserbyNpc
            | BpEntityType::StateSceneItem
            | BpEntityType::StateTrigger
            | BpEntityType::StatueFoundation
            | BpEntityType::SuiGuangHook
            | BpEntityType::SummonGongduolaPoint
            | BpEntityType::SunSpiritCollectUnit
            | BpEntityType::SunSpiritCombiner
            | BpEntityType::SunSpiritGear
            | BpEntityType::SunSpiritGearLauncher
            | BpEntityType::SunSpiritPlatform
            | BpEntityType::TargetGear
            | BpEntityType::TargetGear2
            | BpEntityType::TargetGearExploreInteractor
            | BpEntityType::TargetGearGroup
            | BpEntityType::TargetGearGroup2
            | BpEntityType::TargetGearPro
            | BpEntityType::TargetGearWithConditionListener
            | BpEntityType::TargetGearWithLevelPrefabPerform
            | BpEntityType::TargetGearWithVariable
            | BpEntityType::TeleControl
            | BpEntityType::TeleControl3
            | BpEntityType::TeleControl4
            | BpEntityType::TeleControlGroup
            | BpEntityType::Teleporter
            | BpEntityType::TemporaryTeleporter
            | BpEntityType::TimeScaledHook
            | BpEntityType::TimeStop
            | BpEntityType::TimedStrikeDevice
            | BpEntityType::TimelineTrackController
            | BpEntityType::TraceTrackingFootPrint
            | BpEntityType::TreasureBox
            | BpEntityType::Trigger
            | BpEntityType::TriggerConditionListener
            | BpEntityType::TriggerTeleporter
            | BpEntityType::TuanziNpc
            | BpEntityType::TuningStand
            | BpEntityType::TurntableController
            | BpEntityType::VacuumCleaner
            | BpEntityType::VarManager
            | BpEntityType::VehicleNpc
            | BpEntityType::VehicleSceneItem
            | BpEntityType::VisionTreasureBox
            | BpEntityType::WalkingPatternController
            | BpEntityType::WaterCollection
            | BpEntityType::WaterSpout
            | BpEntityType::WindSource
    )
}

fn insert_spawn_candidate(buf: &mut Vec<SpawnCandidate>, cap: usize, cand: SpawnCandidate) {
    if cap == 0 {
        return;
    }
    if buf.len() < cap {
        buf.push(cand);
    } else if let Some(last) = buf.last_mut()
        && cand.dist2 < last.dist2
    {
        *last = cand;
    } else {
        return;
    }
    let mut j = buf.len() - 1;
    while j > 0 && buf[j].dist2 < buf[j - 1].dist2 {
        buf.swap(j, j - 1);
        j -= 1;
    }
}

fn is_destructible_already_destroyed(
    assets: &Assets,
    instance_id: i32,
    progress_info: Option<&ProgressInfo>,
    cfg: &LevelEntityConfig,
    tpl_opt: Option<&sonoro_gamesv_data::tables::template_config::TemplateConfig>,
) -> bool {
    let Some(info) = progress_info else {
        return false;
    };
    let eid = cfg.EntityId;
    if eid <= 0 {
        return false;
    }
    let map_id = assets.resolve_map_config_id(instance_id);
    let multi_map = assets.indexes.level_entity_indices_by_id(eid).len() > 1;
    let is_empty = (map_id > 0 && info.has_claim(&format!("durability_empty:m{map_id}:{eid}")))
        || (!multi_map && info.has_claim(&format!("durability_empty:{eid}")));
    if !is_empty {
        return false;
    }

    let mut comps = cfg.ComponentsData.clone();
    let resolved_tpl;
    let tpl_ref = if tpl_opt.is_some() {
        tpl_opt
    } else {
        resolved_tpl = assets.find_template_config(&cfg.BlueprintType);
        resolved_tpl.as_deref()
    };
    if let Some(tpl) = tpl_ref {
        tpl.ComponentsData.merge_into(&mut comps);
    }
    let Some(di) = comps.DestructibleItem.as_ref() else {
        return false;
    };
    if di.Disabled.unwrap_or(false) {
        return false;
    }
    let non_destructable = di
        .DurabilityStateConfig
        .get("NonDestructable")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !non_destructable {
        return true;
    }
    let has_destroy_action = di.DestructionActions.as_array().is_some_and(|acts| {
        acts.iter()
            .any(|a| a.get("Name").and_then(|n| n.as_str()) == Some("DestroySelf"))
    });
    if has_destroy_action {
        return true;
    }
    let zero_state = di
        .DurabilityStateConfig
        .get("DurabilityStates")
        .and_then(|v| v.as_array())
        .and_then(|arr| {
            arr.iter()
                .filter_map(|entry| {
                    let d = entry.get("Durability").and_then(|v| v.as_i64())?;
                    let st = entry.get("State").and_then(|v| v.as_str())?;
                    (d >= 0).then_some((d, st))
                })
                .min_by_key(|(d, _)| *d)
                .map(|(_, st)| st)
        });
    let Some(zero_state) = zero_state else {
        return false;
    };
    comps
        .EntityStateComponent
        .as_ref()
        .filter(|esc| !esc.Disabled.unwrap_or(false))
        .is_some_and(|esc| {
        esc.StateChangeBehaviors.iter().any(|beh| {
            beh.get("State").and_then(|s| s.as_str()) == Some(zero_state)
                && beh
                    .get("Action")
                    .and_then(|a| a.as_array())
                    .is_some_and(|acts| {
                        acts.iter()
                            .any(|a| a.get("Name").and_then(|n| n.as_str()) == Some("DestroySelf"))
                    })
        })
    })
}

fn passes_entity_visible_conditions(
    assets: &Assets,
    eval_ctx: &EvalContext<'_>,
    cfg: &LevelEntityConfig,
    tpl_opt: Option<&sonoro_gamesv_data::tables::template_config::TemplateConfig>,
    is_quest_target: bool,
    explicitly_shown: bool,
) -> bool {
    if is_quest_target || explicitly_shown {
        return true;
    }
    if let Ok(cfg_id32) = i32::try_from(cfg.EntityId)
        && cfg_id32 > 0
    {
        let inst_id = eval_ctx.scene.map_or(8, |s| s.instance_id);
        if crate::handlers::misc::is_entity_blocked_by_locked_level_play(eval_ctx, inst_id, cfg_id32)
        {
            return false;
        }
    }
    let mut vis_ctx = eval_ctx.clone();
    vis_ctx.self_entity_config_id = i32::try_from(cfg.EntityId).unwrap_or(0);
    if tpl_opt.is_some() {
        condition::eval_entity_visible_components(
            &vis_ctx,
            &cfg.ComponentsData,
            tpl_opt.map(|t| &t.ComponentsData),
        )
    } else if let Some(tpl) = assets.find_template_config(&cfg.BlueprintType) {
        condition::eval_entity_visible_components(
            &vis_ctx,
            &cfg.ComponentsData,
            Some(&tpl.ComponentsData),
        )
    } else {
        condition::eval_entity_visible_components(&vis_ctx, &cfg.ComponentsData, None)
    }
}

fn is_npc_world_entity(assets: &Assets, cfg: &LevelEntityConfig) -> bool {
    let Some(bp) = assets.indexes.find_blueprint_config(&assets.tables, &cfg.BlueprintType) else {
        return false;
    };
    bp.EntityLogic == EntityLogic::Npc
        || matches!(
            bp.EntityType,
            BpEntityType::ElementalNpc
                | BpEntityType::Npc
                | BpEntityType::Npc2
                | BpEntityType::NpcMonster
                | BpEntityType::PasserbyNpc
                | BpEntityType::RewardNpc
                | BpEntityType::SimpleNPc
                | BpEntityType::SpawnPasserbyNpc
                | BpEntityType::TuanziNpc
        )
}

/// Collects up to 6 closest visible `PasserbyNpcSpawnComponent` indices within `r2`.
#[allow(clippy::too_many_arguments)]
fn collect_nearby_passerby_spawners(
    assets: &Assets,
    scene: &Scene,
    quest_info: &QuestInfo,
    eval_ctx: &EvalContext<'_>,
    active_quest_targets: &HashSet<i32>,
    map_id: i32,
    player_loc: [f32; 3],
    r2: f32,
) -> Vec<(f32, u32)> {
    let mut nearby = Vec::new();
    for &cfg_idx in assets.indexes.passerby_spawner_indices_for_map(map_id) {
        if let Some(meta) = assets.indexes.quick_entity_meta(cfg_idx) {
            if scene.client_is_mobile && meta.pc_only {
                continue;
            }
            let cfg_id32 = i32::try_from(meta.entity_id).unwrap_or(0);
            let is_quest_target = cfg_id32 > 0 && active_quest_targets.contains(&cfg_id32);
            let multi_map = cfg_id32 > 0 && quest_actions::is_multi_map_entity(assets, meta.entity_id);
            let explicitly_shown = cfg_id32 > 0
                && quest_info.is_entity_shown_in_map(scene.instance_id, cfg_id32, multi_map);
            if (meta.in_sleep || meta.is_hidden) && !explicitly_shown && !is_quest_target {
                continue;
            }
            if quest_engine::should_hide_world_entity_in_map(
                assets,
                scene.instance_id,
                quest_info,
                active_quest_targets,
                cfg_id32,
            ) {
                continue;
            }
        }
        let Some(cfg) = assets.get_level_entity_by_idx(cfg_idx) else {
            continue;
        };
        if scene.client_is_mobile && assets.is_entity_pc_only(scene.instance_id, cfg.EntityId) {
            continue;
        }
        if scene.instance_id == 8
            && crate::helpers::client_compat::is_player_pre_4_0(scene.player_id)
            && crate::helpers::client_compat::is_v4_only_map8_entity(cfg.AreaId, &cfg.BlueprintType)
        {
            continue;
        }
        if !quest_actions::entity_data_layers_active(assets, quest_info, scene.instance_id, &cfg) {
            continue;
        }
        let Some(pos) = entity_world_pos(&cfg) else {
            continue;
        };
        let dx = pos[0] - player_loc[0];
        let dy = pos[1] - player_loc[1];
        let dz = pos[2] - player_loc[2];
        let dist2 = dx * dx + dy * dy + dz * dz;
        if dist2 > r2 {
            continue;
        }
        let cfg_id32 = i32::try_from(cfg.EntityId).unwrap_or(0);
        let is_quest_target = cfg_id32 > 0 && active_quest_targets.contains(&cfg_id32);
        let multi_map = cfg_id32 > 0 && quest_actions::is_multi_map_entity(assets, cfg.EntityId);
        let explicitly_shown = cfg_id32 > 0
            && quest_info.is_entity_shown_in_map(scene.instance_id, cfg_id32, multi_map);
        if (cfg.InSleep || cfg.IsHidden) && !explicitly_shown && !is_quest_target {
            continue;
        }
        if quest_engine::should_hide_world_entity_in_map(
            assets,
            scene.instance_id,
            quest_info,
            active_quest_targets,
            cfg_id32,
        ) {
            continue;
        }
        let tpl_opt = assets.find_template_config(&cfg.BlueprintType);
        let base_disabled = cfg
            .ComponentsData
            .BaseInfoComponent
            .as_ref()
            .and_then(|bi| bi.Disabled)
            .or_else(|| {
                tpl_opt
                    .as_ref()
                    .and_then(|tpl| tpl.ComponentsData.BaseInfoComponent.as_ref())
                    .and_then(|tbi| tbi.Disabled)
            });
        if base_disabled.unwrap_or(false) && !explicitly_shown && !is_quest_target {
            continue;
        }
        if !passes_entity_visible_conditions(
            assets,
            eval_ctx,
            &cfg,
            tpl_opt.as_deref(),
            is_quest_target,
            explicitly_shown,
        ) {
            continue;
        }
        nearby.push((dist2, cfg_idx));
    }
    nearby.sort_by(|a, b| a.0.total_cmp(&b.0));
    nearby.truncate(6);
    nearby
}

#[allow(clippy::too_many_arguments)]
fn consider_spawn_candidates(
    assets: &Assets,
    scene: &Scene,
    quest_info: &QuestInfo,
    eval_ctx: &EvalContext<'_>,
    active_quest_targets: &HashSet<i32>,
    now_ms: i64,
    player_loc: [f32; 3],
    r2: f32,
    use_client_aoi: bool,
    indices: &[u32],
    npc_buf: &mut Vec<SpawnCandidate>,
    priority_buf: &mut Vec<SpawnCandidate>,
    best_buf: &mut Vec<SpawnCandidate>,
    cap: usize,
    seen_cfg_indices: &mut HashSet<u32>,
) {
    for &cfg_idx in indices {
        if !seen_cfg_indices.insert(cfg_idx) {
            continue;
        }
        if let Some(meta) = assets.indexes.quick_entity_meta(cfg_idx) {
            if scene.client_is_mobile && meta.pc_only {
                continue;
            }
            let cfg_id32 = i32::try_from(meta.entity_id).unwrap_or(0);
            let is_quest_target = cfg_id32 > 0 && active_quest_targets.contains(&cfg_id32);
            let multi_map = cfg_id32 > 0 && quest_actions::is_multi_map_entity(assets, meta.entity_id);
            let explicitly_shown = cfg_id32 > 0
                && (quest_info.is_entity_shown_in_map(scene.instance_id, cfg_id32, multi_map)
                    || has_active_saved_barrier_state(
                        quest_info,
                        scene.instance_id,
                        cfg_id32,
                        multi_map,
                    ));
            if (meta.in_sleep || meta.is_hidden) && !explicitly_shown && !is_quest_target {
                continue;
            }
            if scene.debug_spawn_route(meta.entity_id).is_some() {
                continue;
            }
            if cfg_id32 > 0
                && (scene.find_entity_net_id_by_config_id(cfg_id32).is_some()
                    || scene.is_any_lp_entity_killed(cfg_id32)
                    || (!is_quest_target
                        && (quest_info.has_opened_chest(cfg_id32)
                            || scene.instance.is_on_respawn_cooldown(cfg_id32, now_ms))))
            {
                continue;
            }
            if quest_engine::should_hide_world_entity_in_map(
                assets,
                scene.instance_id,
                quest_info,
                active_quest_targets,
                cfg_id32,
            ) {
                continue;
            }
        }
        let Some(cfg) = assets.get_level_entity_by_idx(cfg_idx) else {
            continue;
        };
        if scene.client_is_mobile && assets.is_entity_pc_only(scene.instance_id, cfg.EntityId) {
            continue;
        }
        if scene.instance_id == 8
            && crate::helpers::client_compat::is_player_pre_4_0(scene.player_id)
            && crate::helpers::client_compat::is_v4_only_map8_entity(cfg.AreaId, &cfg.BlueprintType)
        {
            continue;
        }
        if !quest_actions::entity_data_layers_active(assets, quest_info, scene.instance_id, &cfg) {
            continue;
        }
        let Some(pos) = entity_world_pos(&cfg) else {
            continue;
        };
        let dx = pos[0] - player_loc[0];
        let dy = pos[1] - player_loc[1];
        let dz = pos[2] - player_loc[2];
        let dist2 = dx * dx + dy * dy + dz * dz;
        if use_client_aoi {
            let (aoi_xy, aoi_z) = client_aoi_radii(assets, &cfg);
            if dx * dx + dy * dy > aoi_xy * aoi_xy || !within_client_aoi_z(aoi_z, dz) {
                continue;
            }
        } else if dist2 > r2 {
            continue;
        }
        let cfg_id32 = i32::try_from(cfg.EntityId).unwrap_or(0);
        let is_quest_target = cfg_id32 > 0 && active_quest_targets.contains(&cfg_id32);
        let multi_map = cfg_id32 > 0 && quest_actions::is_multi_map_entity(assets, cfg.EntityId);
        let explicitly_shown = cfg_id32 > 0
            && (quest_info.is_entity_shown_in_map(scene.instance_id, cfg_id32, multi_map)
                || (!quest_actions::is_trigger_or_qte_entity(assets, &cfg)
                    && has_active_saved_barrier_state(
                        quest_info,
                        scene.instance_id,
                        cfg_id32,
                        multi_map,
                    )));
        let is_npc = is_npc_world_entity(assets, &cfg);
        let is_priority = is_quest_target || is_npc || is_priority_world_entity(assets, &cfg);
        if !is_priority
            && !explicitly_shown
            && !within_client_aoi_z(client_aoi_radii(assets, &cfg).1, dz)
        {
            continue;
        }
        if is_npc {
            if npc_buf.len() >= 96 && npc_buf.last().is_some_and(|l| dist2 >= l.dist2) {
                continue;
            }
        } else if is_priority {
            if priority_buf.len() >= 96 && priority_buf.last().is_some_and(|l| dist2 >= l.dist2) {
                continue;
            }
        } else if cap > 0
            && best_buf.len() >= cap
            && best_buf.last().is_some_and(|l| dist2 >= l.dist2)
        {
            continue;
        }
        if scene.debug_spawn_route(cfg.EntityId).is_some() {
            continue;
        }
        if cfg_id32 > 0
            && (scene.find_entity_net_id_by_config_id(cfg_id32).is_some()
                || scene.is_any_lp_entity_killed(cfg_id32)
                || (!is_quest_target
                    && (quest_info.has_opened_chest(cfg_id32)
                        || scene.instance.is_on_respawn_cooldown(cfg_id32, now_ms))))
        {
            continue;
        }
        let tpl_opt = assets.find_template_config(&cfg.BlueprintType);
        let mut is_priority = is_priority;
        if !is_priority
            && let Some(tpl) = tpl_opt.as_deref()
            && let Some(tpl_ic) = &tpl.ComponentsData.InteractComponent
        {
            let lvl_disabled = cfg
                .ComponentsData
                .InteractComponent
                .as_ref()
                .and_then(|ic| ic.Disabled);
            if !lvl_disabled.unwrap_or_else(|| tpl_ic.Disabled.unwrap_or(false)) {
                is_priority = true;
            }
        }
        if is_blocked_world_entity_config_with_tpl(
            assets,
            quest_info,
            scene.instance_id,
            &cfg,
            tpl_opt.as_deref(),
            is_quest_target,
            explicitly_shown,
        ) || is_destructible_already_destroyed(
            assets,
            scene.instance_id,
            eval_ctx.progress_comp.map(|p| &p.info),
            &cfg,
            tpl_opt.as_deref(),
        ) {
            continue;
        }
        if !passes_entity_visible_conditions(
            assets,
            eval_ctx,
            &cfg,
            tpl_opt.as_deref(),
            is_quest_target,
            explicitly_shown,
        ) {
            continue;
        }
        if (cfg.InSleep || cfg.IsHidden) && !explicitly_shown && !is_quest_target {
            continue;
        }
        if quest_engine::should_hide_world_entity_in_map(
            assets,
            scene.instance_id,
            quest_info,
            active_quest_targets,
            cfg_id32,
        ) {
            continue;
        }

        let cand = SpawnCandidate {
            cfg_idx,
            x: pos[0],
            y: pos[1],
            z: pos[2],
            dist2,
        };
        if is_npc {
            insert_spawn_candidate(npc_buf, 96, cand);
        } else if is_priority {
            insert_spawn_candidate(priority_buf, 96, cand);
        } else {
            insert_spawn_candidate(best_buf, cap, cand);
        }
    }
}

pub fn is_blocked_world_entity_config(
    assets: &Assets,
    quest_info: &QuestInfo,
    instance_id: i32,
    lcfg: &LevelEntityConfig,
    is_quest_target: bool,
    explicitly_shown: bool,
) -> bool {
    let tpl_opt = assets.find_template_config(&lcfg.BlueprintType);
    is_blocked_world_entity_config_with_tpl(
        assets,
        quest_info,
        instance_id,
        lcfg,
        tpl_opt.as_deref(),
        is_quest_target,
        explicitly_shown,
    )
}

fn is_blocked_world_entity_config_with_tpl(
    assets: &Assets,
    quest_info: &QuestInfo,
    instance_id: i32,
    lcfg: &LevelEntityConfig,
    tpl_opt: Option<&sonoro_gamesv_data::tables::template_config::TemplateConfig>,
    is_quest_target: bool,
    explicitly_shown: bool,
) -> bool {
    if !quest_actions::entity_data_layers_active(assets, quest_info, instance_id, lcfg) {
        return true;
    }
    if !quest_actions::entity_pack_active(assets, instance_id, lcfg) {
        return true;
    }
    if is_quest_target || explicitly_shown {
        return false;
    }
    if lcfg.BlueprintType.starts_with("Editor") {
        return true;
    }

    if let Some(bp) = assets
        .indexes
        .find_blueprint_config(&assets.tables, &lcfg.BlueprintType)
    {
        if !is_spawnable_blueprint_and_template(lcfg, bp, tpl_opt) {
            return true;
        }
        if matches!(
            bp.EntityType,
            BpEntityType::TriggerConditionListener
                | BpEntityType::HitConditionListener
                | BpEntityType::InteractiveConditionListener
                | BpEntityType::TargetGearWithConditionListener
        ) {
            let cl_disabled = lcfg
                .ComponentsData
                .ConditionListenerComponent
                .as_ref()
                .and_then(|cl| cl.Disabled)
                .or_else(|| {
                    tpl_opt
                        .and_then(|tpl| tpl.ComponentsData.ConditionListenerComponent.as_ref())
                        .and_then(|tcl| tcl.Disabled)
                });
            if cl_disabled.unwrap_or(false) {
                return true;
            }
        }
    }

    let base_disabled = lcfg
        .ComponentsData
        .BaseInfoComponent
        .as_ref()
        .and_then(|bi| bi.Disabled)
        .or_else(|| {
            tpl_opt
                .as_ref()
                .and_then(|tpl| tpl.ComponentsData.BaseInfoComponent.as_ref())
                .and_then(|tbi| tbi.Disabled)
        });
    if base_disabled.unwrap_or(false) {
        return true;
    }

    if let Ok(cfg_id32) = i32::try_from(lcfg.EntityId)
        && cfg_id32 > 0
    {
        let is_recall_lp = |lp: &sonoro_gamesv_data::tables::level_play_data::LevelPlayData| {
            lp.Data.Key.contains("回顾_")
        };
        let scene_map = assets.resolve_map_config_id(instance_id);
        let mut has_reward_lp = false;
        let mut any_reward_lp_completed = false;
        for &lp_idx in assets.indexes.level_play_indices_for_reward_entity(cfg_id32) {
            let lp = &assets.tables.level_play_data.items[lp_idx as usize];
            if is_recall_lp(lp) {
                continue;
            }
            let lp_map = assets.resolve_map_config_id(if lp.Data.InstanceId != 0 {
                lp.Data.InstanceId
            } else {
                lp.Data.LevelId
            });
            if lp.Data.InstanceId != instance_id && lp.Data.LevelId != instance_id && lp_map != scene_map
            {
                continue;
            }
            has_reward_lp = true;
            if quest_info.completed_level_plays.contains(&lp.LevelPlayId) {
                any_reward_lp_completed = true;
            }
        }
        if has_reward_lp && !any_reward_lp_completed {
            return true;
        }

        let mut any_entered_or_completed = false;
        let mut any_blocking_lp = false;
        for &lp_idx in assets.indexes.level_play_indices_for_ref_entity(cfg_id32) {
            let lp = &assets.tables.level_play_data.items[lp_idx as usize];
            if is_recall_lp(lp) {
                continue;
            }
            let lp_map = assets.resolve_map_config_id(if lp.Data.InstanceId != 0 {
                lp.Data.InstanceId
            } else {
                lp.Data.LevelId
            });
            if lp.Data.InstanceId != instance_id && lp.Data.LevelId != instance_id && lp_map != scene_map
            {
                continue;
            }
            if lp.Data.LevelPlayEntityId == cfg_id32 {
                continue;
            }
            if !matches!(lp.Data.Type.as_str(), "Quest" | "Dungeon" | "LordGym") {
                continue;
            }
            if quest_info.progress.entered_level_plays.contains(&lp.LevelPlayId)
                || quest_info.completed_level_plays.contains(&lp.LevelPlayId)
            {
                any_entered_or_completed = true;
                continue;
            }
            if lp.Data.Children.is_empty() {
                continue;
            }
            if matches!(lp.Data.Type.as_str(), "Dungeon" | "LordGym") {
                any_blocking_lp = true;
            } else {
                let is_lp_child = lp
                    .Data
                    .Children
                    .iter()
                    .any(|r| asset_indexes::parse_ref_suffix_id(r) == Some(cfg_id32));
                if is_lp_child || lcfg.InSleep || lcfg.IsHidden {
                    any_blocking_lp = true;
                }
            }
        }
        if any_blocking_lp && !any_entered_or_completed {
            return true;
        }
    }
    false
}

pub fn saved_spawn_state<'a>(
    assets: &Assets,
    quest_comp: &'a PlayerQuestComponent,
    map_comp: &PlayerMapComponent,
    map_id: i32,
    entity_config_id: i64,
) -> Option<&'a str> {
    let multi_map = quest_actions::is_multi_map_entity(assets, entity_config_id);
    if let Some(saved) = quest_comp
        .info
        .get_entity_state_in_map(map_id, entity_config_id, multi_map)
    {
        if matches!(saved, "关卡.电梯.上升" | "关卡.电梯.下降") {
            // Do not respawn an elevator stuck in a transient movement state from an interrupted run.
            return Some("关卡.电梯.停靠");
        }
        if (saved == "关卡.Common.状态.激活"
            && quest_actions::is_reversible_proximity_trigger_entity(
                assets,
                map_id,
                entity_config_id,
            ))
            || (matches!(saved, "关卡.Common.状态.完成" | "关卡.Common.状态.失败")
                && assets.is_exit_reset_to_default_target(map_id, entity_config_id))
        {
            return None;
        }
        return (!saved.is_empty()).then_some(saved);
    }
    is_unlocked_teleporter_entity(assets, map_comp, map_id, entity_config_id)
        .then_some("关卡.Common.状态.激活")
}

fn is_unlocked_teleporter_entity(
    assets: &Assets,
    map_comp: &PlayerMapComponent,
    map_id: i32,
    entity_config_id: i64,
) -> bool {
    if entity_config_id <= 0 {
        return false;
    }
    for &tp_idx in assets.indexes.teleporter_indices_for_map(map_id) {
        let tp = &assets.tables.teleporter.items[tp_idx as usize];
        if tp.TeleportEntityConfigId == entity_config_id
            && map_comp.info.unlocked_teleporters.contains(&tp.Id)
        {
            return true;
        }
    }
    false
}

fn collect_active_target_entity_ids(
    assets: &Assets,
    quest_comp: &PlayerQuestComponent,
    progress_comp: Option<&PlayerProgressComponent>,
    map_id: i32,
    out: &mut HashSet<i32>,
) {
    quest_engine::collect_active_quest_targets_in_map(assets, quest_comp, map_id, out);
    crate::helpers::level_play::collect_active_target_entity_ids(
        assets,
        quest_comp,
        progress_comp,
        out,
    );
}

struct PendingWorldSpawn {
    handle: crate::events::EntityHandle,
    entity_id: i64,
    source_map_id: i32,
    cfg_id: Option<i32>,
    net_id: Option<i64>,
    lift_target_floor: Option<i32>,
    is_lift: bool,
    is_passerby_spawner: bool,
}

static LARGE_AOI_CACHE: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<(usize, usize, i32, usize), Vec<u32>>>,
> = std::sync::OnceLock::new();

#[allow(clippy::too_many_arguments)]
fn spawn_nearby_world_entities<S: PushSink + ?Sized>(
    events: &mut EventQueue,
    scene: &mut Scene,
    fs: &FileSystem,
    assets: &Assets,
    sink: &mut S,
    basic_comp: &PlayerBasicComponent,
    inventory_comp: &PlayerInventoryComponent,
    weapon_comp: &PlayerWeaponComponent,
    echo_comp: &PlayerEchoComponent,
    map_comp: &PlayerMapComponent,
    quest_comp: &PlayerQuestComponent,
    progress_comp: &PlayerProgressComponent,
    role_comp: &PlayerRoleComponent,
    mut dirty_saves: Option<&mut DirtySaveQueue>,
    player_loc: [f32; 3],
    radius: f32,
    max_count: usize,
    now_ms: i64,
) -> io::Result<Vec<i32>> {
    let mut active_quest_targets = HashSet::new();
    collect_active_target_entity_ids(
        assets,
        quest_comp,
        Some(progress_comp),
        scene.instance_id,
        &mut active_quest_targets,
    );

    // Always evict non-kept distant ambient NPCs/entities outside client streaming range (280m)
    // so ambient pedestrians/NPCs don't fall under unloaded terrain (`Z = -88000..-120000`).
    evict_distant_ambient_entities(
        scene,
        fs,
        assets,
        sink,
        &quest_comp.info,
        &active_quest_targets,
        player_loc,
        28000.0,
        false,
    );

    if scene.entities.len() >= 280 {
        evict_distant_ambient_entities(
            scene,
            fs,
            assets,
            sink,
            &quest_comp.info,
            &active_quest_targets,
            player_loc,
            24000.0,
            true,
        );
        if scene.entities.len() >= 300 {
            evict_distant_ambient_entities(
                scene,
                fs,
                assets,
                sink,
                &quest_comp.info,
                &active_quest_targets,
                player_loc,
                21000.0,
                true,
            );
        }
        if scene.entities.len() >= 320 {
            evict_distant_ambient_entities(
                scene,
                fs,
                assets,
                sink,
                &quest_comp.info,
                &active_quest_targets,
                player_loc,
                22000.0,
                false,
            );
        }
    }

    let cap = max_count.min(48);
    let mut npc_buf = Vec::new();
    let mut priority_buf = Vec::new();
    let mut best_buf = Vec::new();
    let r2 = radius * radius;
    let map_id = assets.resolve_map_config_id(scene.instance_id);
    if scene.large_aoi_world_indices.is_none() {
        let spawnable = assets.indexes.spawnable_indices_for_map(map_id);
        let db_opt = assets.tables.assets_db();
        let cache_key = (
            assets as *const Assets as usize,
            db_opt.map_or(0, |d| std::sync::Arc::as_ptr(d) as usize),
            map_id,
            spawnable.len(),
        );
        let cache = LARGE_AOI_CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
        let cached_opt = cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&cache_key)
            .cloned();
        let large = if let Some(hit) = cached_opt {
            hit
        } else {
            let mut computed = Vec::new();
            if let Some(db) = db_opt {
                let mut extra_blueprints = Vec::new();
                for bp in assets.tables.blueprint_config.as_slice() {
                    if matches!(
                        bp.EntityType,
                        BpEntityType::SceneAura | BpEntityType::AirWallEffectTrigger
                    ) && !bp.BlueprintType.is_empty()
                    {
                        extra_blueprints.push(bp.BlueprintType.clone());
                    }
                }
                for tpl in assets.tables.template_config.as_slice() {
                    if (tpl
                        .ComponentsData
                        .has_extra(ExtraKind::SceneActorRefComponent)
                        || tpl
                            .ComponentsData
                            .has_extra(ExtraKind::AirWallSpawnerComponent))
                        && !tpl.BlueprintType.is_empty()
                    {
                        extra_blueprints.push(tpl.BlueprintType.clone());
                    }
                }
                if let Ok(candidates) = db.query_large_aoi_candidate_indices(map_id, &extra_blueprints) {
                    for cfg_idx in candidates {
                        if let Some(cfg) = assets.get_level_entity_by_idx(cfg_idx)
                            && is_large_aoi_barrier_or_scene_ref(assets, &cfg)
                        {
                            computed.push(cfg_idx);
                        }
                    }
                }
            } else {
                for &cfg_idx in spawnable {
                    if let Some(cfg) = assets.get_level_entity_by_idx(cfg_idx)
                        && is_large_aoi_barrier_or_scene_ref(assets, &cfg)
                    {
                        computed.push(cfg_idx);
                    }
                }
            }
            cache
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(cache_key, computed.clone());
            computed
        };
        scene.large_aoi_world_indices = Some(large);
    }

    let nearby_passerby_spawners = {
        let mut eval_ctx =
            EvalContext::new(basic_comp, echo_comp, inventory_comp, map_comp, quest_comp);
        eval_ctx.assets = Some(assets);
        eval_ctx.role_comp = Some(role_comp);
        eval_ctx.weapon_comp = Some(weapon_comp);
        eval_ctx.progress_comp = Some(progress_comp);
        eval_ctx.scene = Some(scene);

        let mut seen_cfg_indices = HashSet::new();
        if let Some(CellRange {
            min_x,
            max_x,
            min_y,
            max_y,
        }) = asset_indexes::spatial_cell_range(player_loc[0], player_loc[1], radius)
        {
            for cx in min_x..=max_x {
                for cy in min_y..=max_y {
                    let cell_indices = assets.indexes.spawnable_indices_for_map_cell(map_id, cx, cy);
                    if cell_indices.is_empty() {
                        continue;
                    }
                    consider_spawn_candidates(
                        assets,
                        scene,
                        &quest_comp.info,
                        &eval_ctx,
                        &active_quest_targets,
                        now_ms,
                        player_loc,
                        r2,
                        false,
                        cell_indices,
                        &mut npc_buf,
                        &mut priority_buf,
                        &mut best_buf,
                        cap,
                        &mut seen_cfg_indices,
                    );
                }
            }
            if radius >= 20000.0
                && let Some(large_indices) = scene.large_aoi_world_indices.as_deref()
                && !large_indices.is_empty()
            {
                consider_spawn_candidates(
                    assets,
                    scene,
                    &quest_comp.info,
                    &eval_ctx,
                    &active_quest_targets,
                    now_ms,
                    player_loc,
                    r2,
                    true,
                    large_indices,
                    &mut npc_buf,
                    &mut priority_buf,
                    &mut best_buf,
                    cap,
                    &mut seen_cfg_indices,
                );
            }
        } else {
            consider_spawn_candidates(
                assets,
                scene,
                &quest_comp.info,
                &eval_ctx,
                &active_quest_targets,
                now_ms,
                player_loc,
                r2,
                false,
                assets.indexes.spawnable_indices_for_map(map_id),
                &mut npc_buf,
                &mut priority_buf,
                &mut best_buf,
                cap,
                &mut seen_cfg_indices,
            );
        }

        let active_target_indices: Vec<u32> = active_quest_targets
            .iter()
            .filter(|&&cid| cid > 0 && scene.find_entity_net_id_by_config_id(cid).is_none())
            .filter_map(|&cid| assets.indexes.level_entity_idx(map_id, i64::from(cid)))
            .collect();
        if !active_target_indices.is_empty() {
            consider_spawn_candidates(
                assets,
                scene,
                &quest_comp.info,
                &eval_ctx,
                &active_quest_targets,
                now_ms,
                player_loc,
                r2,
                false,
                &active_target_indices,
                &mut npc_buf,
                &mut priority_buf,
                &mut best_buf,
                cap,
                &mut seen_cfg_indices,
            );
        }

        collect_nearby_passerby_spawners(
            assets,
            scene,
            &quest_comp.info,
            &eval_ctx,
            &active_quest_targets,
            map_id,
            player_loc,
            r2,
        )
    };

    for (_, cfg_idx) in nearby_passerby_spawners {
        if scene.entities.len() >= SCENE_PRIORITY_CAP {
            break;
        }
        if let Some(spawner_cfg) = assets.get_level_entity_by_idx(cfg_idx) {
            let _ = entity_cmd::spawn_passerby_npcs_for_spawner(
                scene,
                fs,
                assets,
                sink,
                &spawner_cfg,
                None,
            );
        }
    }

    if npc_buf.len() > SCENE_PRIORITY_CAP.saturating_sub(scene.entities.len()) {
        make_room_for_candidates(
            scene,
            fs,
            assets,
            sink,
            &quest_comp.info,
            &active_quest_targets,
            player_loc,
            SCENE_PRIORITY_CAP,
            false,
            &mut npc_buf,
        );
    }
    if priority_buf.len() > SCENE_PRIORITY_CAP.saturating_sub(scene.entities.len()) {
        make_room_for_candidates(
            scene,
            fs,
            assets,
            sink,
            &quest_comp.info,
            &active_quest_targets,
            player_loc,
            SCENE_PRIORITY_CAP,
            false,
            &mut priority_buf,
        );
    }
    if best_buf.len() > SCENE_ENTITY_CAP.saturating_sub(scene.entities.len()) {
        make_room_for_candidates(
            scene,
            fs,
            assets,
            sink,
            &quest_comp.info,
            &active_quest_targets,
            player_loc,
            SCENE_ENTITY_CAP,
            true,
            &mut best_buf,
        );
    }

    let mut pending = Vec::new();
    for (pool, pool_cap) in [
        (npc_buf, SCENE_PRIORITY_CAP),
        (priority_buf, SCENE_PRIORITY_CAP),
        (best_buf, SCENE_ENTITY_CAP),
    ] {
        for cand in pool {
            if scene.entities.len() >= pool_cap {
                break;
            }
            let Some(cfg) = assets.get_level_entity_by_idx(cand.cfg_idx) else {
                continue;
            };
            let cfg_id32_hint = i32::try_from(cfg.EntityId).unwrap_or(0);
            if cfg_id32_hint > 0 && scene.find_entity_net_id_by_config_id(cfg_id32_hint).is_some() {
                continue;
            }
            let is_qt = cfg_id32_hint > 0 && active_quest_targets.contains(&cfg_id32_hint);
            let multi_map = quest_actions::is_multi_map_entity(assets, cfg.EntityId);
            let exp_shown = cfg_id32_hint > 0
                && (quest_comp
                    .info
                    .is_entity_shown_in_map(map_id, cfg_id32_hint, multi_map)
                    || (!quest_actions::is_trigger_or_qte_entity(assets, &cfg)
                        && has_active_saved_barrier_state(
                            &quest_comp.info,
                            map_id,
                            cfg_id32_hint,
                            multi_map,
                        )));
            let mut merged_comps = cfg.ComponentsData.clone();
            if let Some(tpl) = assets.find_template_config(&cfg.BlueprintType) {
                tpl.ComponentsData.merge_into(&mut merged_comps);
            }
            let active_lift = merged_comps
                .LiftComponent
                .as_ref()
                .filter(|lc| !lc.Disabled.unwrap_or(false));
            let is_lift = active_lift.is_some();
            let lift_target_floor = active_lift.and_then(|lc| {
                let stored = crate::helpers::entity_motion::get_scoped_progress_int(
                    &progress_comp.info,
                    Some(assets),
                    map_id,
                    "lift_target",
                    cfg.EntityId,
                    "",
                )
                .filter(|&v| v > 0)
                .or_else(|| {
                    crate::helpers::entity_motion::get_scoped_progress_int(
                        &progress_comp.info,
                        Some(assets),
                        map_id,
                        "elevator",
                        cfg.EntityId,
                        "",
                    )
                    .filter(|&v| v > 0)
                })
                .and_then(|v| i32::try_from(v).ok());
                let init_floor = lc.InitialFloor.unwrap_or(1);
                let floor = stored.unwrap_or(init_floor);
                let should_notify = floor > 1
                    || (stored.is_some()
                        && (floor != init_floor
                            || !lift_stay_pos_matches_spawn(
                                assets,
                                map_id,
                                cfg_id32_hint,
                                floor,
                                [cand.x, cand.y, cand.z],
                            )));
                should_notify.then_some(floor)
            });
            let saved_location = if is_lift {
                None
            } else if cfg_id32_hint > 0 {
                stored_world_location(&progress_comp.info, assets, map_id, cfg_id32_hint)
            } else {
                None
            };
            let initial_location = saved_location.unwrap_or([cand.x, cand.y, cand.z]);
            let Ok(Some(spawned_ent)) = entity_cmd::spawn_with_location_and_progress(
                events,
                scene,
                fs,
                assets,
                sink,
                basic_comp,
                cfg.EntityId,
                Some(false),
                Some(false),
                Some(cfg.MapId),
                Some(initial_location),
                true,
                &progress_comp.info,
                !(exp_shown || is_qt),
                true,
            ) else {
                continue;
            };

            if let Ok(cfg_id) = i32::try_from(cfg.EntityId)
                && let Some(net_id) = scene.find_entity_net_id_by_config_id(cfg_id)
            {
                apply_stored_world_entity_overrides(
                    scene,
                    assets,
                    fs,
                    progress_comp,
                    dirty_saves.as_deref_mut(),
                    cfg_id,
                    net_id,
                )?;
                if let Some(target_loc) = lift_target_floor
                    && let Some(storage) = scene.entity_mut(net_id)
                {
                    storage.world_item.lift = Some(LiftComponent {
                        location: target_loc,
                    });
                }
                if let Some(state_name) =
                    saved_spawn_state(assets, quest_comp, map_comp, map_id, cfg.EntityId)
                {
                    let _ = scene.update_entity_state_tag(
                        &assets.tables.gameplay_tag_remap,
                        net_id,
                        state_name,
                    );
                }
                if let Some(storage) = scene.entity_mut(net_id) {
                    crate::component::entity::apply_quest_info_entity_vars(
                        storage,
                        &quest_comp.info,
                        Some(&progress_comp.info),
                    );
                    quest_actions::sync_entity_lock_tag(
                        assets,
                        &quest_comp.info,
                        map_id,
                        cfg_id,
                        storage,
                    );
                }
                quest_engine::register_dynamic_interact_options_for_entity(
                    scene,
                    assets,
                    &quest_comp.info,
                    Some(progress_comp),
                    cfg.EntityId,
                )?;
                let is_passerby_spawner = merged_comps
                    .has_extra(ExtraKind::PasserbyNpcSpawnComponent);
                pending.push(PendingWorldSpawn {
                    handle: spawned_ent,
                    entity_id: cfg.EntityId,
                    source_map_id: cfg.MapId,
                    cfg_id: Some(cfg_id),
                    net_id: Some(net_id),
                    lift_target_floor,
                    is_lift,
                    is_passerby_spawner,
                });
            } else {
                pending.push(PendingWorldSpawn {
                    handle: spawned_ent,
                    entity_id: cfg.EntityId,
                    source_map_id: cfg.MapId,
                    cfg_id: None,
                    net_id: None,
                    lift_target_floor,
                    is_lift,
                    is_passerby_spawner: merged_comps
                        .has_extra(ExtraKind::PasserbyNpcSpawnComponent),
                });
            }
        }
    }

    let batch_items: Vec<(crate::events::EntityHandle, i64, i32)> = pending
        .iter()
        .map(|p| (p.handle, p.entity_id, p.source_map_id))
        .collect();
    let published_handles: HashSet<i64> = entity_cmd::publish_world_spawn_batch(
        scene,
        fs,
        assets,
        sink,
        &batch_items,
    )
    .into_iter()
    .map(|h| h.net_id)
    .collect();

    let mut group_trigger_members = Vec::new();
    for item in pending {
        if !published_handles.contains(&item.handle.net_id) {
            continue;
        }
        if item.is_passerby_spawner
            && let Some(spawner_cfg) = assets.find_level_entity(item.source_map_id, item.entity_id)
        {
            let _ = entity_cmd::spawn_passerby_npcs_for_spawner(
                scene,
                fs,
                assets,
                sink,
                &spawner_cfg,
                None,
            );
        }
        if let (Some(cfg_id), Some(net_id)) = (item.cfg_id, item.net_id) {
            if scene
                .entity(net_id)
                .and_then(|s| s.vehicle.as_ref())
                .is_some()
            {
                crate::helpers::quest_actions::spawn_default_passengers_for_vehicle(
                    events,
                    scene,
                    fs,
                    assets,
                    sink,
                    basic_comp,
                    &quest_comp.info,
                    item.entity_id,
                    net_id,
                    Some(item.source_map_id),
                );
            }
            let group_key = sonoro_gamesv_data::asset_indexes::MapEntityKey {
                map_id,
                entity_id: i64::from(cfg_id),
            };
            if item.is_lift
                || assets.indexes.entity_groups_by_member.contains_key(&group_key)
                || assets.indexes.target_gear_groups_by_member.contains_key(&group_key)
            {
                group_trigger_members.push(cfg_id);
            }
            if let Some(location) = item.lift_target_floor
                && let Some(storage) = scene.entity_mut(net_id)
            {
                storage.world_item.lift = Some(LiftComponent { location });
            }
            if scene.join_scene_pushed {
                if !item.is_lift {
                    push_stored_world_transform(
                        scene,
                        assets,
                        map_id,
                        sink,
                        &progress_comp.info,
                        cfg_id,
                        net_id,
                    );
                }
                if let Some(location) = item.lift_target_floor {
                    sink.push(
                        ElevatorMoveNotify::MSG_ID,
                        &ElevatorMoveNotify {
                            EntityId: net_id,
                            Location: location,
                            MoveType: Some(sonoro_proto::pb::LiftMoveTypePb {
                                Type: Some(sonoro_proto::enums::LiftMoveType::CustomSpeed),
                                CustomSpeed: Some(sonoro_proto::pb::LiftMoveTypeCustomSpeedPb {
                                    TotalTime: 0.01,
                                    ..Default::default()
                                }),
                                ..Default::default()
                            }),
                        },
                    );
                } else if !item.is_lift
                    && let Some(location) = crate::helpers::entity_motion::get_scoped_progress_int(
                        &progress_comp.info,
                        Some(assets),
                        map_id,
                        "lift_target",
                        i64::from(cfg_id),
                        "",
                    )
                    .and_then(|v| i32::try_from(v).ok())
                {
                    sink.push(
                        ElevatorMoveNotify::MSG_ID,
                        &ElevatorMoveNotify {
                            EntityId: net_id,
                            Location: location,
                            MoveType: None,
                        },
                    );
                }
                if item.lift_target_floor.is_none()
                    && let Some(storage) = scene.entity_mut(net_id)
                {
                    push_stored_elevator_state(sink, assets, map_id, &progress_comp.info, storage);
                }
                if let Some(storage) = scene.entity(net_id) {
                    if let Some(move_spline) = &storage.world_item.move_spline
                        && !assets.is_cross_map_level_entity(
                            scene.instance_id,
                            i64::from(move_spline.spline_entity_id),
                        )
                    {
                        sink.push(
                            MoveSplineStatusNotify::MSG_ID,
                            &MoveSplineStatusNotify {
                                SceneItemRuntimeData: move_spline.runtime_data.clone(),
                                MoveStatus: move_spline.move_status,
                                EntityId: net_id,
                                SplineEntityId: move_spline.spline_entity_id,
                                MoveSplineConfig: move_spline.move_spline_config.clone(),
                            },
                        );
                    }
                    if let Some(move_to) = storage.world_item.move_to_point {
                        sink.push(
                            SceneItemMoveTargetNotify::MSG_ID,
                            &SceneItemMoveTargetNotify {
                                MoveInfo: Some(SceneItemMoveTargetInfo {
                                    EntityId: net_id,
                                    Location: Some(Vector {
                                        X: move_to.target_pos[0],
                                        Y: move_to.target_pos[1],
                                        Z: move_to.target_pos[2],
                                    }),
                                    MoveTime: move_to.move_time,
                                    StayTime: move_to.stay_time,
                                    MaxSpeed: move_to.max_speed,
                                    Acceleration: move_to.acceleration,
                                }),
                            },
                        );
                    }
                }
            }
            quest_actions::sync_persisted_vehicle_npc_links(
                scene,
                progress_comp,
                sink,
                Some(cfg_id),
            );
        }
    }
    Ok(group_trigger_members)
}
