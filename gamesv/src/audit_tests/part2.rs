use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::Value;
use sonoro_common::fs::{FileSystem, SyncOp};
use sonoro_gamesv_data::asset_indexes::{entity_world_scale, is_spawnable_item_config};
use sonoro_gamesv_data::fsm_graph_registry::Graph;
use sonoro_gamesv_data::tables::blueprint_config::EntityType as BpEntityType;
use sonoro_gamesv_data::tables::damage::Damage;
use sonoro_gamesv_data::tables::entity_components::base_info::BaseInfoComponent;
use sonoro_gamesv_data::tables::entity_components::components::{
    Components, gravity_flip_from_default,
};
use sonoro_gamesv_data::tables::entity_components::extra::{
    ClientTriggerComponent, EntityVisibleComponent, ExtraEntry, ExtraKind,
};
use sonoro_gamesv_data::tables::entity_components::range::{ShapeConfig, Vec3};
use sonoro_gamesv_data::tables::level_entity_config::{LevelEntityConfig, Vector as LVector};
use sonoro_gamesv_fs::echo_info::EchoInfo;
use sonoro_gamesv_fs::formation_info::{Formation, FormationRole};
use sonoro_gamesv_fs::progress_info::ProgressInfo;
use sonoro_gamesv_fs::quest_info::append_unique_int;
use sonoro_gamesv_fs::role_info::RoleInfo;
use sonoro_gamesv_fs::scene_instance::ScenePlayer;
use sonoro_gamesv_fs::weapon_item::WeaponItem;
use sonoro_gamesv_logic::commands::{cheat, entity as entity_cmd};
use sonoro_gamesv_logic::component::entity::attribute::AttributeComponent;
use sonoro_gamesv_logic::component::entity::fight_buff::{FightBuffComponent, Shield};
use sonoro_gamesv_logic::component::entity::fsm::FsmComponent;
use sonoro_gamesv_logic::component::entity::logic_state::LogicStateComponent;
use sonoro_gamesv_logic::component::entity::part::PartComponent;
use sonoro_gamesv_logic::component::entity::small::{
    ConfigComponent, ConfigType, EntityState, EntityType, MonsterAiComponent, PositionComponent,
    SummonerComponent,
};
use sonoro_gamesv_logic::component::entity::{EntityComponentStorage, TagComponent};
use sonoro_gamesv_logic::coop_service::{CoopService, OnlinePlayer, VecCoopSender};
use sonoro_gamesv_logic::event_queue::EventQueue;
use sonoro_gamesv_logic::events::{Event, PendingFlow};
use sonoro_gamesv_logic::fsm::types::wake_reason;
use sonoro_gamesv_logic::handlers::{
    fsm as fsm_handler, misc as misc_logic, role as role_logic, scene as scene_logic,
};
use sonoro_gamesv_logic::helpers::condition::{
    eval_entity_visible_component, eval_single_inline_condition, is_pos_inside_range_shape,
};
use sonoro_gamesv_logic::helpers::quest_actions::{
    emit_entity_state_tag_update_checked, execute_action, execute_action_list,
    update_player_scene_state,
};
use sonoro_gamesv_logic::helpers::quest_types::{ActionCallbacks, QuestContext};
use sonoro_gamesv_logic::helpers::reward::{self, RewardContext, RewardItem, grant_items};
use sonoro_gamesv_logic::helpers::{
    attributes, buff as buff_helper, damage as damage_helper, gameplay_tags, gravity, level_play,
    quest_engine, role as role_helper,
};
use sonoro_gamesv_logic::schedulers::quest_timer_queue::QuestTimerEntry;
use sonoro_gamesv_logic::templates::role_entity_templates;
use sonoro_proto::PbEnum;
use sonoro_proto::enums::{
    AccessRangeType, BtType, EAttributeType, EClientStorageSystemIdType, EDamageImmune,
    ESummonType, ErrorCode, GravityFlipType, RangeType,
};
use sonoro_proto::pb::{
    AbyssRankListRequest, AchievementInfoRequest, AfterJoinSceneNotify, BabelTowerRankListRequest,
    BeControlledRequest, BeControlledShowRequest, BehaviorTreeInfoNotify,
    BossRushSettlementRequest, BuffItemRequest, ChangeEntityStateRequest, ChannelChatRequest,
    CharacterDeathPush, ClientStorageInfo, ClientStorageInfoDataOneof, ClientStorageMapData,
    ClientStorageMapMapData, CombatNotifyDataMessageOneof, CombatReceiveData,
    CombatReceiveDataMessageOneof, DamageExecuteRequest, EntityAccessRangeRequest,
    EntityAddDynamicInteractNotify, EntityAddNotify, EntityComponentPbComponentPbOneof,
    EntityPatrolChangeDirRequest, EntityPositionRequest, EntityRemoveDynamicInteractNotify,
    FlowStartNotify, GachaInfoRequest, GachaPoolDetailRequest,
    GravityFlipInteractRequest, GravityFlipUpdateTypeNotify, HoldHandRequest, HookLockPointRequest,
    ItemDisuseRequest, ItemExchangeInfoRequest, ItemRewardNotify, JoinSceneNotify,
    KurotatoSyncEntityDealDamagePush, LandingDamageRequest, LowMemoryChangeSceneFinishRequest,
    LowMemoryChangeSceneStartNotify, MonsterDetectionInfoRequest, MonthCardRequest,
    MotorCycleCruiseStatePush, MotorFightRankListRequest, MotorSummonAndRidePush,
    AddPlacementNotify, NewTowerRecommendRequest, OperationRestrictionNotify, PayGiftInfoRequest,
    PayInfoRequest, PayShopInfoRequest, PhantomBattleCallCardRequest, PhantomBattleStartRequest,
    PhantomFetterRecommendRequest, PhantomMusicSwitchRequest, PinballFriendRankRequest,
    PlaceItemOnBoardRequest, PlayerAccessRangeRequest, PlayerDeadNotify,
    PrivateChatHistoryRequest, PrivateChatRequest, QuestReadyListNotify, RacingBetsRankRequest,
    ReadDisplayInfoRequest, RemoveSummonEntityRequest, RhythmRankListRequest,
    RoleTowerRankRequest, RoverRogueBlessGroupSelectRequest, SceneLoadingFinishRequest,
    SlashAndTowerRecommendRequest, StorageInfoNotify, StorageInfoRequest,
    StorageInfoUpdateRequest, SummonEntityNotify, TeleportDataRequest, TeleportTransferRequest,
    TimelineTraceControlRequest, TraceQuestNotify, TraceQuestRequest, UseSkillRequest,
    WeatherControlRequest, WeekCardInfoRequest, ZitherPlayNotePush,
};

use super::{TempDirGuard, TestHarness};
use crate::network::gm_i18n;
use crate::network::handlers::{
    achievement, activity, chat, combat_sync, compat_3811, echo, endgame, events_major,
    events_misc, explore, gacha, inventory, map, minimal, motor, phantom_battle, qol, quest,
    roguelike, scene, shop, skin, teleport, world_puzzle,
};

#[test]
fn audit_98_3d_scale_shapes_rotation_remove_claim_and_level_play_control() {
    let vecs = vec![
        LVector::default(),
        LVector::default(),
        LVector {
            X: 150.0,
            Y: 200.0,
            Z: 300.0,
        },
    ];
    let cfg_no_scale = LevelEntityConfig {
        Id: 1,
        EntityId: 1,
        BlueprintType: "Test".to_string(),
        IsScaleEnabled: false,
        MapId: 8,
        AreaId: 1,
        Transform: vecs.clone(),
        ..Default::default()
    };
    let cfg_scaled = LevelEntityConfig {
        Id: 2,
        EntityId: 2,
        BlueprintType: "Test".to_string(),
        IsScaleEnabled: true,
        MapId: 8,
        AreaId: 1,
        Transform: vecs,
        ..Default::default()
    };
    assert_eq!(entity_world_scale(&cfg_no_scale), [1.0, 1.0, 1.0]);
    assert_eq!(entity_world_scale(&cfg_scaled), [1.5, 2.0, 3.0]);

    let rot_v = gravity::rotate_local_offset_ue([100.0, 0.0, 0.0], [0.0, 0.0, 90.0]);
    assert!(rot_v[0].abs() < 0.01);
    assert!((rot_v[1] - 100.0).abs() < 0.01);
    assert!(rot_v[2].abs() < 0.01);

    let vol_shape = ShapeConfig {
        Type: Some("Volume".to_string()),
        Size: Some(Vec3 {
            X: Some(200.0),
            Y: Some(200.0),
            Z: Some(100.0),
        }),
        ..Default::default()
    };
    assert!(is_pos_inside_range_shape([150.0, 0.0, 50.0], [0.0; 3], [0.0; 3], &vol_shape, 0.0, 0.0));
    assert!(!is_pos_inside_range_shape([150.0, 0.0, 150.0], [0.0; 3], [0.0; 3], &vol_shape, 0.0, 0.0));

    let tbox_shape = ShapeConfig {
        Type: Some("TransportBox".to_string()),
        Size: Some(Vec3 {
            X: Some(50.0),
            Y: Some(50.0),
            Z: Some(50.0),
        }),
        ..Default::default()
    };
    assert!(is_pos_inside_range_shape([40.0, 40.0, 40.0], [0.0; 3], [0.0; 3], &tbox_shape, 0.0, 0.0));
    assert!(!is_pos_inside_range_shape([80.0, 0.0, 0.0], [0.0; 3], [0.0; 3], &tbox_shape, 0.0, 0.0));

    let cone_shape = ShapeConfig {
        Type: Some("Cone".to_string()),
        Radius: Some(500.0),
        Height: Some(300.0),
        Angle: Some(60.0),
        ..Default::default()
    };
    assert!(is_pos_inside_range_shape([300.0, 0.0, 0.0], [0.0; 3], [0.0; 3], &cone_shape, 0.0, 0.0));
    assert!(!is_pos_inside_range_shape([0.0, 300.0, 0.0], [0.0; 3], [0.0; 3], &cone_shape, 0.0, 0.0));
    assert!(!is_pos_inside_range_shape([300.0, 0.0, 400.0], [0.0; 3], [0.0; 3], &cone_shape, 0.0, 0.0));

    let small_box = ShapeConfig {
        Type: Some("Box".to_string()),
        Size: Some(Vec3 {
            X: Some(10.0),
            Y: Some(10.0),
            Z: Some(10.0),
        }),
        ..Default::default()
    };
    assert!(is_pos_inside_range_shape([5.0, 5.0, 5.0], [0.0; 3], [0.0; 3], &small_box, 0.0, 0.0));
    assert!(!is_pos_inside_range_shape([50.0, 0.0, 0.0], [0.0; 3], [0.0; 3], &small_box, 0.0, 0.0));

    let mut pinfo = ProgressInfo::default();
    assert!(pinfo.mark_claim("lp_node:10:1"));
    assert!(pinfo.has_claim("lp_node:10:1"));
    assert!(pinfo.remove_claim("lp_node:10:1"));
    assert!(!pinfo.has_claim("lp_node:10:1"));
    assert!(!pinfo.remove_claim("lp_node:10:1"));

    let mut h = TestHarness::new("audit98", Some(8));
    let mut events = EventQueue::new();
    h.state.player_components.basic.info.attributes.sex = 1;
    h.state.player_components.quest.info.get_or_add_active_quest(859_000_001);
    let _ = quest_engine::tree::recheck_pending_conditions(&mut h.state.quest_context(&mut events))
        .expect("recheck active trees");
    let _ = quest_engine::step_pending_control_nodes(&mut h.state.quest_context(&mut events))
        .expect("step pending");

    h.state.scene.as_mut().unwrap().lp_fail_timers.upsert(QuestTimerEntry {
        quest_id: 2_000_033,
        node_id: 9,
        due_ms: 5000,
    });
    quest_engine::on_entity_killed(
        &mut h.state.quest_context(&mut events),
        999_999,
        Some(999_999),
    )
    .expect("on entity killed");
    assert!(h.state.scene.as_ref().unwrap().lp_fail_timers.contains(2_000_033, 9));

    append_unique_int(
        &mut h.state.player_components.quest.info.progress.entered_level_plays,
        2_000_033,
    );
    h.state
        .player_components
        .progress
        .info
        .set_key_int("lp_act:2000033:5", 1);
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut lctx = level_play::LevelPlayContext::from_quest_ctx(&mut qctx).unwrap();
        let _ = level_play::on_bt_timer_end(&mut lctx, 2_000_033).expect("lp bt timer end");
    }
    assert_eq!(h.state.player_components.progress.info.get_key_int("lp_node:2000033:5"), 1);
    quest_engine::on_forced_occupation(&mut h.state.quest_context(&mut events), 2_000_033)
        .expect("forced occ");
}

#[test]
fn audit_99_condition_action_sub_options_and_world_combat_rpc_sync() {
    let mut h = TestHarness::new("audit99", Some(8));
    let mut events = EventQueue::new();
    h.state.scene.as_mut().unwrap().instance.players = vec![ScenePlayer {
        id: 1,
        location: [0.0, 0.0, 0.0],
        rotation: [0.0, 0.0, 15.0],
        group_type: 0,
    }];

    let (role_net_id, npc_net_id) = {
        let sc = h.state.scene.as_mut().unwrap();
        let mut role_attr = AttributeComponent::default();
        role_attr.set_prop(EAttributeType::LifeMax, 10000);
        role_attr.set_prop(EAttributeType::Life, 10000);
        let mut role_buffs = FightBuffComponent::default();
        role_buffs.upsert_shield(Shield {
            handle_id: 1,
            shield_id: 9001,
            buff_handle_id: 0,
            current: 5000,
            max: 5000,
            priority: 1,
        });
        let mut role_storage = EntityComponentStorage::new(
            110_201,
            ConfigComponent {
                camp: 1,
                config_id: 1102,
                config_type: ConfigType::Character,
                entity_type: EntityType::Player,
                state: EntityState::Default,
            },
        );
        role_storage.position = Some(PositionComponent {
            location: [0.0, 0.0, 0.0],
            rotation: [-90.0, 0.0, 0.0],
        });
        role_storage.direct_control = true;
        role_storage.attribute = Some(role_attr);
        role_storage.buffs = Some(role_buffs);
        role_storage.world_item.gravity = Some(sonoro_gamesv_logic::component::entity::small::GravityComponent {
            location: [0.0, 1.0, 0.0],
        });
        let role_ent = sc.spawn_with_net_id(110_201, role_storage).unwrap();
        sc.formation_info.cur_formation = 0;
        sc.formation_info.formations[0].cur_role = 1102;
        sc.formation_info.formations[0].roles[0] = Some(FormationRole {
            role_id: 1102,
            entity_id: role_ent.net_id,
            ..Default::default()
        });

        let mut npc_storage = EntityComponentStorage::new(
            550_001,
            ConfigComponent {
                camp: 2,
                config_id: 550_001,
                config_type: ConfigType::Level,
                entity_type: EntityType::Npc,
                state: EntityState::Default,
            },
        );
        npc_storage.position = Some(PositionComponent {
            location: [100.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0],
        });
        let npc_ent = sc.spawn_with_net_id(550_001, npc_storage).unwrap();
        (role_ent.net_id, npc_ent.net_id)
    };

    h.state.player_components.basic.info.attributes.sex = 1;
    let pass_cases = [
        r#"{"Type":"CheckPlayerGender","Gender":"Male"}"#,
        r#"{"Type":"CheckGameplayTag","GameplayTag":"怪物.common.调试","Compare":"Ne","Target":{"Type":"Npc","EntityId":550001}}"#,
        r#"{"Type":"CheckDirection","Direction":{},"AngleInterval":30}"#,
        r#"{"Type":"CheckTargetAttribute","Option":{"Type":"Player","Option":"CurRole","AttributeTypes":[{"Type":"Shield","Compare":"Eq","Value":50}]}}"#,
        r#"{"Type":"CheckBvbChallengeState","ChallengeId":2007,"ChallengeState":0}"#,
        r#"{"Type":"CheckEntityGravityDirection","Target":{"Type":"OnlinePlayer","OnlinePlayerConditionTargetOption":{"Type":"Host"}},"GravityDirection":{"Type":"SelfRotation"}}"#,
    ];
    for raw in pass_cases {
        let v: Value = serde_json::from_str(raw).unwrap();
        assert!(eval_single_inline_condition(&h.state.eval_context(), &v), "expected true: {raw}");
    }
    let fail_cases = [
        r#"{"Type":"CheckDirection","AngleInterval":60}"#,
        r#"{"Type":"CheckDirection","Direction":{"Z":0},"AngleInterval":0}"#,
        r#"{"Type":"CheckBvbChallengeState","ChallengeId":2007,"ChallengeState":2}"#,
    ];
    for raw in fail_cases {
        let v: Value = serde_json::from_str(raw).unwrap();
        assert!(!eval_single_inline_condition(&h.state.eval_context(), &v), "expected false: {raw}");
    }

    let _ = h.state.player_components.quest.info.unlock_system(10012);
    let acts_val: Value = serde_json::from_str(
        r#"[
            {"Name":"SetBattleState","Params":{"StateOption":{"Type":"SetBattleTag","SetTags":[{"EntityId":550001,"SetType":"Add","GameplayTag":"怪物.common.调试"}]}}},
            {"Name":"ModifySceneItemAttributeTag","Params":{"Type":"Target","IsAddTag":true,"EntityIds":[550001],"PerformanceTag":[1937741205]}},
            {"Name":"ExecAlertSystemAction","Params":{"Option":{"Type":"EnableAlertArea","AreaId":900001,"IsEnable":true}}},
            {"Name":"EnableFunction","Params":{"Type":"Other","FunctionId":10012,"Enable":false}},
            {"Name":"EnableHostility","Params":{"EntityIds":[550001],"IsEnable":false}},
            {"Name":"EnableAI","Params":{"EntityIds":[550001],"IsEnable":true}},
            {"Name":"OverrideAiBehaviorTree","Params":{"Key":"B1","EntityIds":[550001],"BehaviorTree":800043}},
            {"Name":"ManualOccupations","Params":{"OccupationType":"Request","Occupations":["ganxue"]}},
            {"Name":"SetNpcGroupPerform","Params":{"Key":"q1","PerformType":{"Type":0}}}
        ]"#,
    )
    .unwrap();
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        execute_action_list(&mut qctx, &mut cbs, 100, 1, acts_val.as_array().unwrap())
            .expect("exec acts");
    }

    assert!(!h.state.scene.as_ref().unwrap().player_in_battle);
    assert!(!h.state.player_components.quest.info.has_unlocked_system(10012));
    assert_eq!(h.state.player_components.progress.info.get_key_int("alert_enable:900001"), 1);
    assert_eq!(h.state.player_components.progress.info.get_key_int("hostility:550001"), 0);
    assert_eq!(h.state.player_components.progress.info.get_key_int("ai_enabled:550001"), 1);
    assert_eq!(h.state.player_components.progress.info.get_key_int("ai_bt_cur:550001"), 800_043);
    assert_eq!(h.state.player_components.progress.info.get_key_int("occ:ganxue"), 1);
    assert_eq!(h.state.player_components.progress.info.get_key_int("hold_hand:110201"), 1);

    h.drain_count();
    let _ = compat_3811::handle_landing_damage_request(
        &mut h.state,
        &mut events,
        LandingDamageRequest {
            EntityId: role_net_id,
            SpeedZ: -2600.0,
            ..Default::default()
        },
    )
    .expect("landing dmg");
    let updated_life = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .entity(role_net_id)
        .unwrap()
        .attribute
        .as_ref()
        .unwrap()
        .get_current(EAttributeType::Life);
    assert!((1..10000).contains(&updated_life));
    assert!(h.drain_count() > 0);

    let _ = world_puzzle::handle_be_controlled_request(
        &mut h.state,
        BeControlledRequest {
            EntityId: npc_net_id,
            IsControl: true,
        },
    )
    .expect("be ctrl");
    let _ = world_puzzle::handle_be_controlled_show_request(
        &mut h.state,
        BeControlledShowRequest {
            EntityId: npc_net_id,
            IsShow: true,
        },
    )
    .expect("be ctrl show");
    let _ = world_puzzle::handle_entity_patrol_change_dir_request(
        &mut h.state,
        EntityPatrolChangeDirRequest {
            EntityId: npc_net_id,
            Dir: true,
        },
    )
    .expect("patrol dir");
    let _ = world_puzzle::handle_hold_hand_request(
        &mut h.state,
        HoldHandRequest {
            EntityId: role_net_id,
            TargetEntityId: npc_net_id,
            HandType: 1,
            IsHold: true,
            ..Default::default()
        },
    )
    .expect("hold hand");

    let sc = h.state.scene.as_ref().unwrap();
    let role_pb = sc.entity(role_net_id).unwrap().to_proto(&h.state.assets, 0);
    let saw_shield = role_pb.ComponentPbs.iter().any(|c| {
        matches!(
            &c.ComponentPb,
            Some(EntityComponentPbComponentPbOneof::ShieldComponentPb(s))
                if s.ShieldValueTotal == 5000 && s.ShieldInfoPbList.len() == 1
        )
    });
    let saw_hold_hand = role_pb.ComponentPbs.iter().any(|c| {
        matches!(
            &c.ComponentPb,
            Some(EntityComponentPbComponentPbOneof::HoldHandComponentPb(hh))
                if hh.TargetEntityId == npc_net_id && hh.HandType == 1
        )
    });
    assert!(saw_shield);
    assert!(saw_hold_hand);

    let npc_pb = sc.entity(npc_net_id).unwrap().to_proto(&h.state.assets, 0);
    let saw_be_ctrl = npc_pb.ComponentPbs.iter().any(|c| {
        matches!(
            &c.ComponentPb,
            Some(EntityComponentPbComponentPbOneof::BeControlledComponentPb(b))
                if b.IsShow && b.PlayerEntityId == role_net_id
        )
    });
    let saw_patrol = npc_pb.ComponentPbs.iter().any(|c| {
        matches!(
            &c.ComponentPb,
            Some(EntityComponentPbComponentPbOneof::PatrolComponent(p)) if p.Dir
        )
    });
    assert!(saw_be_ctrl);
    assert!(saw_patrol);
}

#[test]
fn audit_100_gravity_volume_access_range_monster_ai_and_push_handlers() {
    let mut h = TestHarness::new("audit100", Some(8));
    let mut events = EventQueue::new();

    let (role_net_id, gv_net_id) = {
        let sc = h.state.scene.as_mut().unwrap();
        let mut role_attr = AttributeComponent::default();
        role_attr.set_prop(EAttributeType::LifeMax, 10000);
        role_attr.set_prop(EAttributeType::Life, 10000);
        let mut role_storage = EntityComponentStorage::new(
            110_201,
            ConfigComponent {
                camp: 1,
                config_id: 1102,
                entity_type: EntityType::Player,
                config_type: ConfigType::Character,
                state: EntityState::Default,
            },
        );
        role_storage.attribute = Some(role_attr);
        let role_ent = sc.spawn_with_net_id(110_201, role_storage).unwrap();
        sc.formation_info.cur_formation = 0;
        sc.formation_info.formations[0].cur_role = 1102;
        sc.formation_info.formations[0].roles[0] = Some(FormationRole {
            role_id: 1102,
            entity_id: role_ent.net_id,
            ..Default::default()
        });

        let mut gv_storage = EntityComponentStorage::new(
            880_101,
            ConfigComponent {
                camp: 2,
                config_id: 187_000_148,
                entity_type: EntityType::SceneItem,
                config_type: ConfigType::Level,
                state: EntityState::Default,
            },
        );
        gv_storage.world_item.range_present = true;
        gv_storage.world_item.trigger_present = true;
        let gv_ent = sc.spawn_with_net_id(880_101, gv_storage).unwrap();
        (role_ent.net_id, gv_ent.net_id)
    };

    let mai = MonsterAiComponent {
        weapon_id: 1001,
        hatred_id: 21001,
        perception_ids: [1, 170001, 0, 0, 0, 0, 0, 0],
        perception_len: 2,
        ..Default::default()
    };
    let mai_pb = mai.to_proto();
    assert_eq!(mai_pb.HatredId, 21001);
    assert_eq!(mai_pb.BasicPerceptionIds.len(), 2);
    assert_eq!(mai_pb.BasicPerceptionIds[1], 170001);
    assert!(h.state.assets.tables.ai_sense_group.get_data_by_id(&1).is_some());

    let _ = map::handle_player_access_range_request(
        &mut h.state,
        &mut events,
        PlayerAccessRangeRequest {
            RangeEntityId: gv_net_id,
            AccessRangeType: Some(AccessRangeType::RangeEnter),
        },
    )
    .expect("range enter");
    assert_eq!(h.state.scene.as_ref().unwrap().entity(gv_net_id).unwrap().world_item.in_range_player_id, 1);
    assert!(h.state.scene.as_ref().unwrap().entity(role_net_id).unwrap().world_item.gravity.is_some());

    let gv_pb = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .entity(gv_net_id)
        .unwrap()
        .to_proto(&h.state.assets, 0);
    assert!(gv_pb.ComponentPbs.iter().any(|c| {
        matches!(
            &c.ComponentPb,
            Some(EntityComponentPbComponentPbOneof::RangeComponent(r))
                if r.InRangePlayers == vec![1]
        )
    }));

    let _ = map::handle_player_access_range_request(
        &mut h.state,
        &mut events,
        PlayerAccessRangeRequest {
            RangeEntityId: gv_net_id,
            AccessRangeType: Some(AccessRangeType::RangeLeave),
        },
    )
    .expect("range leave");
    assert_eq!(h.state.scene.as_ref().unwrap().entity(gv_net_id).unwrap().world_item.in_range_player_id, 0);
    assert!(h.state.scene.as_ref().unwrap().entity(role_net_id).unwrap().world_item.gravity.is_none());

    let _ = crate::network::handlers::motor::handle_motor_summon_and_ride_push(
        &mut h.state,
        &mut events,
        MotorSummonAndRidePush {
            EntityId: role_net_id,
            VehicleIncId: 500,
            ..Default::default()
        },
    );
    assert_eq!(h.state.player_components.progress.info.get_key_int("motor:riding"), 1);

    let _ = crate::network::handlers::motor::handle_motor_cycle_cruise_state_push(
        &mut h.state,
        &mut events,
        MotorCycleCruiseStatePush { IsStart: true },
    );
    assert_eq!(h.state.player_components.progress.info.get_key_int("motor:cruise"), 1);

    let _ = events_misc::handle_zither_play_note_push(
        &mut h.state,
        ZitherPlayNotePush {
            Note: b"C4".to_vec(),
        },
    );
    assert_eq!(h.state.player_components.progress.info.get_key_int("misc:zither_notes"), 1);

    let mut kd_map = BTreeMap::new();
    kd_map.insert(10, 250);
    let _ = events_major::handle_kurotato_sync_entity_deal_damage_push(
        &mut h.state,
        KurotatoSyncEntityDealDamagePush {
            EntityDealDamages: kd_map,
        },
    );
    assert_eq!(h.state.player_components.progress.info.get_key_int("kurotato:dmg_total"), 250);

    h.drain_count();
    let _ = minimal::handle_character_death_push(
        &mut h.state,
        CharacterDeathPush {
            RoleId: 1102,
            ..Default::default()
        },
    );
    assert_eq!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .entity(role_net_id)
            .unwrap()
            .attribute
            .as_ref()
            .unwrap()
            .get_current(EAttributeType::Life),
        0
    );
    assert!(h.drain_count() > 0);
}

#[test]
fn audit_101_deep_audit_talk_flow_interact_always_false_and_world_3d_sync() {
    let mut h = TestHarness::new("audit101", Some(8));
    let mut events = EventQueue::new();
    let lp_anchor = h
        .state
        .assets
        .find_level_entity(8, 135_901_340)
        .and_then(|cfg| sonoro_gamesv_data::asset_indexes::entity_world_pos(&cfg))
        .unwrap_or([0.0, 0.0, 0.0]);
    h.state.scene.as_mut().unwrap().instance.players = vec![ScenePlayer {
        id: 1,
        location: lp_anchor,
        rotation: [0.0, 0.0, 0.0],
        group_type: 0,
    }];

    h.state
        .player_components
        .quest
        .info
        .finish_quest(quest_engine::PROLOGUE_QUEST_ID);
    h.state.scene.as_mut().unwrap().join_scene_pushed = false;
    quest_engine::sync_on_login(&mut h.state.quest_context(&mut events)).expect("sync on login");
    assert!(!h.drain_push_msg_ids().contains(&QuestReadyListNotify::MSG_ID));

    h.state.scene.as_mut().unwrap().join_scene_pushed = true;
    quest_engine::triggers::push_ready_quest_list(&mut h.state.quest_context(&mut events));
    assert!(h.drain_push_msg_ids().contains(&QuestReadyListNotify::MSG_ID));

    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut lctx = level_play::LevelPlayContext::from_quest_ctx(&mut qctx).unwrap();
        level_play::on_level_play_enabled(&mut lctx, 135_900_013, true).expect("enable lp");
    }
    let lp_ids = h.drain_push_msg_ids();
    let bt_info_pos = lp_ids
        .iter()
        .position(|&m| m == BehaviorTreeInfoNotify::MSG_ID)
        .expect("bt info notify");
    let var_or_leave_before = lp_ids[..bt_info_pos].iter().any(|&m| {
        m == sonoro_proto::pb::BtVarUpdateNotify::MSG_ID
            || m == sonoro_proto::pb::UpdateNodeStatusNotify::MSG_ID
            || m == sonoro_proto::pb::LeaveLevelPlayNotify::MSG_ID
    });
    assert!(!var_or_leave_before);
    assert_eq!(h.state.player_components.progress.info.get_key_int("lp_act:135900013:14"), 1);

    let ent_a_net = h
        .state
        .scene
        .as_mut()
        .unwrap()
        .spawn_with_net_id(
            70001,
            EntityComponentStorage::new(
                70001,
                ConfigComponent {
                    camp: 2,
                    config_id: 145_750_006,
                    config_type: ConfigType::Level,
                    entity_type: EntityType::SceneItem,
                    state: EntityState::Default,
                },
            ),
        )
        .unwrap()
        .net_id;
    let st_id = gameplay_tags::id_from_name(
        &h.state.assets.tables.gameplay_tag_remap,
        "关卡.Common.状态.激活",
    )
    .unwrap_or(0);
    let ces = world_puzzle::handle_change_entity_state_request(
        &mut h.state,
        ChangeEntityStateRequest {
            EntityId: ent_a_net as i32,
            StateTagId: st_id,
        },
    )
    .expect("ces");
    assert_eq!(ces.ErrorCode, Some(ErrorCode::Success));
    assert_eq!(
        h.state.player_components.quest.info.get_entity_state(145_750_006),
        Some("关卡.Common.状态.激活")
    );
    h.drain_count();

    let mut act_map = BTreeMap::new();
    act_map.insert(1001, 1);
    let _ = qol::handle_storage_info_update_request(
        &mut h.state,
        StorageInfoUpdateRequest {
            Infos: vec![ClientStorageInfo {
                SystemId: EClientStorageSystemIdType::Activity.to_i32(),
                Data: Some(ClientStorageInfoDataOneof::MapData(ClientStorageMapData {
                    Data: act_map,
                })),
            }],
        },
    )
    .expect("storage update");
    let sg = qol::handle_storage_info_request(&mut h.state, StorageInfoRequest::default())
        .expect("storage get");
    assert!(sg.Infos.iter().any(|inf| {
        inf.SystemId == EClientStorageSystemIdType::Activity.to_i32()
            && matches!(&inf.Data, Some(ClientStorageInfoDataOneof::MapData(m)) if m.Data.len() == 1)
    }));

    let hook_net = {
        let mut s = EntityComponentStorage::new(
            70002,
            ConfigComponent {
                camp: 2,
                config_id: 187_000_148,
                config_type: ConfigType::Level,
                entity_type: EntityType::SceneItem,
                state: EntityState::Default,
            },
        );
        s.world_item.range_present = true;
        h.state.scene.as_mut().unwrap().spawn_with_net_id(70002, s).unwrap().net_id
    };
    let _ = world_puzzle::handle_hook_lock_point_request(
        &mut h.state,
        HookLockPointRequest { EntityId: hook_net },
    )
    .expect("hook lock");
    assert_eq!(h.state.player_components.progress.info.get_key_int("hook_point:active:187000148"), 1);

    let _ = map::handle_entity_access_range_request(
        &mut h.state,
        &mut events,
        EntityAccessRangeRequest {
            EntityId: hook_net,
            RangeType: Some(RangeType::RangeEnter),
            EntitiesToCheck: vec![999_001],
        },
    )
    .expect("entity range");
    assert_eq!(h.state.scene.as_ref().unwrap().entity(hook_net).unwrap().world_item.in_range_player_id, 0);

    let saved_scene = h.state.scene.take();
    quest_engine::sync_on_login(&mut h.state.quest_context(&mut events)).expect("sync no scene");
    assert!(!h.drain_push_msg_ids().contains(&QuestReadyListNotify::MSG_ID));
    h.state.scene = saved_scene;

    h.state.scene.as_mut().unwrap().remove(&h.state.fs, ent_a_net).expect("remove ent_a");
    assert!(!h.state.scene.as_ref().unwrap().net_id_map.contains_key(&ent_a_net));

    let mut scene_lp = sonoro_gamesv_logic::scene::Scene::init(&h.state.fs, 1, 8).unwrap();
    scene_lp.join_scene_pushed = true;
    sonoro_gamesv_fs::quest_info::remove_int_value(
        &mut h.state.player_components.quest.info.progress.entered_level_plays,
        135_900_013,
    );
    append_unique_int(
        &mut h.state.player_components.quest.info.progress.entered_level_plays,
        316_700_001,
    );
    h.state.scene = Some(scene_lp);
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut lctx = level_play::LevelPlayContext::from_quest_ctx(&mut qctx).unwrap();
        level_play::sync_on_login(&mut lctx).expect("lp316 sync");
    }
    let lp316_ids = h.drain_push_msg_ids();
    let enter_pos = lp316_ids
        .iter()
        .position(|&m| m == sonoro_proto::pb::EnterLevelPlayNotify::MSG_ID)
        .unwrap();
    let bt_pos = lp316_ids
        .iter()
        .position(|&m| m == BehaviorTreeInfoNotify::MSG_ID)
        .unwrap();
    assert!(enter_pos < bt_pos);
    let update_before = lp316_ids[..bt_pos].iter().any(|&m| {
        m == sonoro_proto::pb::BtVarUpdateNotify::MSG_ID
            || m == sonoro_proto::pb::UpdateNodeStatusNotify::MSG_ID
            || m == sonoro_proto::pb::UpdateChildQuestNodeStatusNotify::MSG_ID
            || m == sonoro_proto::pb::ActionNotify::MSG_ID
    });
    assert!(!update_before);
    assert!(lp316_ids.len() < 20);
}

#[test]
fn audit_102_fs_noop_skip_join_seq_batch_bullet_ready_filter_and_level_tag_guard() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let tmp = TempDirGuard::new("audit102_fs");
    let fs = FileSystem::open(&tmp.path).unwrap();
    let counter = Arc::new(AtomicUsize::new(0));
    let counter_c = Arc::clone(&counter);
    fs.set_sync_hook(Arc::new(move |_op: SyncOp, _k: &str, _b: &[u8]| {
        counter_c.fetch_add(1, Ordering::Relaxed);
    }));
    fs.write_file("test/noop_check", b"payload_v1").unwrap();
    assert_eq!(counter.load(Ordering::Relaxed), 1);
    fs.write_file("test/noop_check", b"payload_v1").unwrap();
    assert_eq!(counter.load(Ordering::Relaxed), 1);
    fs.write_file("test/noop_check", b"payload_v2").unwrap();
    assert_eq!(counter.load(Ordering::Relaxed), 2);

    let mut h = TestHarness::new("audit102", Some(8));
    assert_eq!(h.state.conn.last_scene_transition_seq(), 0);
    h.state
        .conn
        .push_msg(QuestReadyListNotify::MSG_ID, &QuestReadyListNotify::default())
        .unwrap();
    assert_eq!(h.state.conn.last_scene_transition_seq(), 0);
    h.state
        .conn
        .push_msg(JoinSceneNotify::MSG_ID, &JoinSceneNotify::default())
        .unwrap();
    assert_eq!(h.state.conn.last_scene_transition_seq(), h.state.conn.seq());
    h.drain_count();

    let mut bbc = EntityComponentStorage::new(
        81001,
        ConfigComponent {
            camp: 2,
            config_id: 161_900_039,
            config_type: ConfigType::Level,
            entity_type: EntityType::SceneItem,
            state: EntityState::Default,
        },
    );
    bbc.world_item.batch_bullet_cast_present = true;
    h.state.scene.as_mut().unwrap().spawn_with_net_id(81001, bbc).unwrap();
    let bbc_pb = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .entity(81001)
        .unwrap()
        .to_proto(&h.state.assets, 0);
    assert!(bbc_pb.ComponentPbs.iter().any(|c| {
        matches!(&c.ComponentPb, Some(EntityComponentPbComponentPbOneof::BatchBulletCastComponentPb(_)))
    }));

    let mut events = EventQueue::new();
    h.state
        .player_components
        .quest
        .info
        .finish_quest(quest_engine::PROLOGUE_QUEST_ID);
    h.state.scene.as_mut().unwrap().join_scene_pushed = true;
    quest_engine::triggers::push_ready_quest_list(&mut h.state.quest_context(&mut events));

    let ready_list = h.drain_decoded::<QuestReadyListNotify>(QuestReadyListNotify::MSG_ID);
    assert!(!ready_list.is_empty());
    for ready in ready_list {
        for qid in ready.QuestId {
            assert_ne!(qid, 133_000_010);
            if let Some(qe) = h.state.assets.tables.quest_data.get_data_by_id(&qid) {
                assert!(qe.Data.DungeonId == 0 || qe.Data.DungeonId == 8);
                if let Some(Value::Object(aio)) = qe.Data.AddInteractOption.as_ref()
                    && let Some(ev) = aio.get("EntityId").and_then(Value::as_i64)
                    && ev > 0
                {
                    assert!(h.state.assets.find_level_entity(8, ev).is_some());
                }
            }
        }
    }

    let item_net = h
        .state
        .scene
        .as_mut()
        .unwrap()
        .spawn_with_net_id(
            81002,
            EntityComponentStorage::new(
                81002,
                ConfigComponent {
                    camp: 2,
                    config_id: 145_750_006,
                    config_type: ConfigType::Level,
                    entity_type: EntityType::SceneItem,
                    state: EntityState::Default,
                },
            ),
        )
        .unwrap()
        .net_id;
    let npc_net = h
        .state
        .scene
        .as_mut()
        .unwrap()
        .spawn_with_net_id(
            81003,
            EntityComponentStorage::new(
                81003,
                ConfigComponent {
                    camp: 0,
                    config_id: 9_000_001,
                    config_type: ConfigType::Level,
                    entity_type: EntityType::Npc,
                    state: EntityState::Default,
                },
            ),
        )
        .unwrap()
        .net_id;
    assert!(sonoro_gamesv_logic::handlers::tags::has_client_level_tag_component(
        h.state.scene.as_ref().unwrap(),
        Some(&h.state.assets),
        item_net
    ));
    assert!(!sonoro_gamesv_logic::handlers::tags::has_client_level_tag_component(
        h.state.scene.as_ref().unwrap(),
        Some(&h.state.assets),
        npc_net
    ));

    h.drain_count();
    let sc = h.state.scene.as_ref().unwrap();
    emit_entity_state_tag_update_checked(
        sc,
        Some(&h.state.assets),
        &mut h.state.conn,
        npc_net,
        sonoro_gamesv_logic::scene::StateTagUpdate {
            old_tag_id: 101,
            new_tag_id: 102,
        },
    );
    let ids = h.drain_push_msg_ids();
    assert!(!ids.contains(&sonoro_proto::pb::EntityCommonTagNotify::MSG_ID));
    assert!(ids.contains(&sonoro_proto::pb::EntityStateReadyNotify::MSG_ID));
}

#[test]
fn audit_103_full_solo_regression_suite() {
    let tpl_comp = Components {
        extra: vec![ExtraEntry::VehicleComponent(Box::default())],
        ..Default::default()
    };
    let mut merged_comp = Components {
        extra: vec![ExtraEntry::BatchBulletCasterComponent(Box::default())],
        ..Default::default()
    };
    tpl_comp.merge_into(&mut merged_comp);
    assert!(merged_comp.has_extra(ExtraKind::BatchBulletCasterComponent));
    assert!(merged_comp.has_extra(ExtraKind::VehicleComponent));
    assert_eq!(gravity_flip_from_default(1), Some(0));
    assert_eq!(gravity_flip_from_default(4), Some(3));
    assert_eq!(gravity_flip_from_default(0), None);

    let mut h = TestHarness::new("audit103", Some(8));
    let mut events = EventQueue::new();

    {
        let mut full = EntityComponentStorage::new(
            82001,
            ConfigComponent {
                camp: 2,
                config_id: 161_900_039,
                config_type: ConfigType::Level,
                entity_type: EntityType::SceneItem,
                state: EntityState::Default,
            },
        );
        full.world_item.sub_entity_type = 5;
        full.world_item.be_controlled_present = true;
        full.world_item.drop_present = true;
        full.world_item.drop_item_id = 2;
        full.world_item.drop_item_count = 10;
        full.world_item.foundation_source_entity_id = 82002;
        full.world_item.range_present = true;
        full.world_item.in_range_entity_ids[0] = 9001;
        full.world_item.in_range_entity_len = 1;
        h.state.scene.as_mut().unwrap().spawn_with_net_id(82001, full).unwrap();
    }
    let full_pb = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .entity(82001)
        .unwrap()
        .to_proto(&h.state.assets, 0);
    assert_eq!(full_pb.SubEntityType, 5);
    assert!(full_pb.ComponentPbs.iter().any(|c| matches!(&c.ComponentPb, Some(EntityComponentPbComponentPbOneof::BeControlledComponentPb(_)))));
    assert!(full_pb.ComponentPbs.iter().any(|c| matches!(&c.ComponentPb, Some(EntityComponentPbComponentPbOneof::DropComponentPb(d)) if d.ItemId == 2 && d.ItemCount == 10)));
    assert!(full_pb.ComponentPbs.iter().any(|c| matches!(&c.ComponentPb, Some(EntityComponentPbComponentPbOneof::EntityFoundationComponentPb(_)))));
    assert!(full_pb.ComponentPbs.iter().any(|c| matches!(&c.ComponentPb, Some(EntityComponentPbComponentPbOneof::RangeComponent(r)) if r.InRangeEntities == vec![9001])));

    let grav_net = h
        .state
        .scene
        .as_mut()
        .unwrap()
        .spawn_with_net_id(
            82010,
            EntityComponentStorage::new(
                82010,
                ConfigComponent {
                    camp: 2,
                    config_id: 5_551_234,
                    config_type: ConfigType::Level,
                    entity_type: EntityType::SceneItem,
                    state: EntityState::Default,
                },
            ),
        )
        .unwrap()
        .net_id;
    h.drain_count();
    let flip_resp = world_puzzle::handle_gravity_flip_interact_request(
        &mut h.state,
        GravityFlipInteractRequest {
            GravityFlipEntityId: grav_net,
            TargetGravityFlipType: Some(GravityFlipType::GravityLeft),
        },
    )
    .expect("gravity flip");
    assert_eq!(flip_resp.ErrorCode, Some(ErrorCode::Success));
    assert_eq!(flip_resp.CurGravityFlipType, Some(GravityFlipType::GravityLeft));
    assert_eq!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .entity(grav_net)
            .unwrap()
            .world_item
            .gravity_flip,
        Some(2)
    );
    let gfn = h.drain_decoded::<GravityFlipUpdateTypeNotify>(GravityFlipUpdateTypeNotify::MSG_ID);
    assert!(
        gfn.is_empty(),
        "requesting player must not receive self-echo GravityFlipUpdateTypeNotify: {gfn:?}"
    );

    let flow_act: Value = serde_json::from_str(
        r#"{"Name":"PlayFlow","Async":true,"Params":{"FlowListName":"TestFlow","FlowId":1,"StateId":1}}"#,
    )
    .unwrap();
    assert!(quest_engine::has_async_play_flow_action(&[flow_act]));

    {
        let sc = h.state.scene.as_mut().unwrap();
        sc.set_active_flow(1, 139_000_025, 10, "FlowA", 1, 1);
        sc.enqueue_pending_flow(139_000_025, 10, "FlowB", 1, 1);
        assert!(sc.has_pending_flow_for_node(139_000_025, 10));
        sc.clear_active_flow();
        sc.clear_pending_flows();
    }
    quest_engine::on_entity_killed(&mut h.state.quest_context(&mut events), 0, Some(999_999)).unwrap();
    if let Some(aq) = h
        .state
        .player_components
        .quest
        .info
        .find_active_quest(quest_engine::PROLOGUE_QUEST_ID)
    {
        assert!(!aq.killed_entities.contains(&999_999));
    }

    h.state.player_components.inventory.info.add_normal_item(42_100_030, 3);
    let role_net = {
        let sc = h.state.scene.as_mut().unwrap();
        let mut attr = AttributeComponent::default();
        attr.set_prop(EAttributeType::LifeMax, 10000);
        attr.set_prop(EAttributeType::Life, 0);
        let mut s = EntityComponentStorage::new(
            110_201,
            ConfigComponent {
                camp: 1,
                config_id: 1102,
                config_type: ConfigType::Character,
                entity_type: EntityType::Player,
                state: EntityState::Default,
            },
        );
        s.attribute = Some(attr);
        let ent = sc.spawn_with_net_id(110_201, s).unwrap();
        sc.formation_info.cur_formation = 0;
        sc.formation_info.formations[0] = Formation {
            cur_role: 1102,
            roles: [
                Some(FormationRole {
                    role_id: 1102,
                    entity_id: ent.net_id,
                    ..Default::default()
                }),
                None,
                None,
            ],
            ..Default::default()
        };
        ent.net_id
    };
    h.drain_count();
    let buff1 = combat_sync::handle_buff_item_request(
        &mut h.state,
        &mut events,
        BuffItemRequest {
            ItemId: 42_100_030,
            Num: 1,
            RoleId: 1102,
        },
    )
    .expect("buff item 1");
    assert_eq!(buff1.ErrorCode, Some(ErrorCode::Success));
    assert!(
        attributes::get_attr_value(
            h.state
                .scene
                .as_ref()
                .unwrap()
                .entity(role_net)
                .unwrap()
                .attribute
                .as_ref()
                .unwrap(),
            EAttributeType::Life
        ) > 0
    );
    let buff2 = combat_sync::handle_buff_item_request(
        &mut h.state,
        &mut events,
        BuffItemRequest {
            ItemId: 42_100_030,
            Num: 1,
            RoleId: 1102,
        },
    )
    .expect("buff item 2");
    assert_eq!(buff2.ErrorCode, Some(ErrorCode::ErrBuffItemCdLimit));

    attributes::set_life_unconditional(
        h.state
            .scene
            .as_mut()
            .unwrap()
            .entity_mut(role_net)
            .unwrap()
            .attribute
            .as_mut()
            .unwrap(),
        0,
    );
    h.drain_count();
    let _ = minimal::handle_character_death_push(
        &mut h.state,
        CharacterDeathPush {
            RoleId: 1102,
            ..Default::default()
        },
    );
    assert!(h.drain_push_msg_ids().contains(&PlayerDeadNotify::MSG_ID));

    let wc = world_puzzle::handle_weather_control_request(
        &mut h.state,
        WeatherControlRequest { WeatherSwitchId: 2 },
    )
    .expect("weather ctrl");
    assert_eq!(wc.WeatherId, 30002);

    h.drain_count();
    let _ = events_misc::handle_place_item_on_board_request(
        &mut h.state,
        PlaceItemOnBoardRequest {
            TargetBoardEntityId: 82050,
            PlacementEntityId: 82051,
            ToPlace: 1,
            ..Default::default()
        },
    )
    .expect("place on board");
    assert!(!h.state.player_components.progress.info.get_key_str("misc:board_item:82050:82051").is_empty());
    assert!(h.drain_push_msg_ids().contains(&AddPlacementNotify::MSG_ID));

    h.state.player_components.echo.echo_map.insert(
        501,
        EchoInfo {
            id: 600_001,
            func_value: 0,
            ..Default::default()
        },
    );
    let dis1 = inventory::handle_item_disuse_request(
        &mut h.state,
        ItemDisuseRequest { IncrId: 501, Oper: 1 },
    )
    .unwrap();
    assert_eq!(dis1.ErrCode, Some(ErrorCode::Success));
    assert_eq!(h.state.player_components.echo.echo_map.get(&501).unwrap().func_value, 2);
    let dis2 = inventory::handle_item_disuse_request(
        &mut h.state,
        ItemDisuseRequest { IncrId: 501, Oper: 2 },
    )
    .unwrap();
    assert_eq!(dis2.ErrCode, Some(ErrorCode::Success));
    assert_eq!(h.state.player_components.echo.echo_map.get(&501).unwrap().func_value, 0);
}

#[test]
fn audit_104_damage_formula_solo_sync_delayed_boss_removal_and_shop() {
    let mut h = TestHarness::new("audit104", Some(8));
    let mut events = EventQueue::new();

    let (atk_net, boss_net) = {
        let sc = h.state.scene.as_mut().unwrap();
        let mut atk_attr = AttributeComponent::default();
        atk_attr.set_prop(EAttributeType::Lv, 90);
        atk_attr.set_prop(EAttributeType::Atk, 1000);
        atk_attr.set_prop(EAttributeType::CritDamage, 15000);
        atk_attr.set_prop(EAttributeType::Crit, 0);

        let mut atk_s = EntityComponentStorage::new(
            900_101,
            ConfigComponent {
                camp: 1,
                config_id: 1506,
                config_type: ConfigType::Character,
                entity_type: EntityType::Player,
                state: EntityState::Default,
            },
        );
        atk_s.attribute = Some(atk_attr);
        atk_s.buffs = Some(FightBuffComponent::default());
        atk_s.tag = Some(TagComponent::default());
        sc.spawn_with_net_id(900_101, atk_s).unwrap();

        let mut def_attr = AttributeComponent::default();
        def_attr.set_prop(EAttributeType::Lv, 90);
        def_attr.set_prop(EAttributeType::Life, 5000);
        def_attr.set_prop(EAttributeType::LifeMax, 5000);
        def_attr.set_prop(EAttributeType::Def, 1520);

        let mut boss_s = EntityComponentStorage::new(
            900_102,
            ConfigComponent {
                camp: 2,
                config_id: 147_902_300,
                config_type: ConfigType::Level,
                entity_type: EntityType::Monster,
                state: EntityState::Default,
            },
        );
        boss_s.attribute = Some(def_attr);
        boss_s.buffs = Some(FightBuffComponent::default());
        boss_s.tag = Some(TagComponent::default());
        boss_s.fsm = Some(FsmComponent::from_graph(Arc::new(Graph::default()), 0).unwrap());
        sc.spawn_with_net_id(900_102, boss_s).unwrap();
        (900_101, 900_102)
    };

    let dmg_cfg = Damage {
        Id: 900_001,
        FormulaType: 0,
        CalculateType: 0,
        Element: 0,
        Type: 0,
        ImmuneType: 0,
        RelatedProperty: EAttributeType::Atk.to_i32(),
        RateLv: vec![10000],
        FluctuationLower: vec![9000],
        FluctuationUpper: vec![11000],
        ..Default::default()
    };
    let mut pack: Vec<CombatReceiveData> = Vec::new();
    let dmg_res = damage_helper::damage_entity(
        &mut pack,
        &DamageExecuteRequest {
            DamageId: dmg_cfg.Id,
            SkillLevel: 1,
            AttackerEntityId: atk_net,
            TargetEntityId: boss_net,
            RandomSeed: 5000,
            ..Default::default()
        },
        &dmg_cfg,
        &h.state.assets,
        h.state.scene.as_mut().unwrap(),
        None,
    );
    assert_eq!(dmg_res.Damage, 500);
    for entry in &pack {
        if let Some(CombatReceiveDataMessageOneof::CombatNotifyData(cn)) = &entry.Message {
            assert!(!matches!(
                &cn.Message,
                Some(CombatNotifyDataMessageOneof::DamageExecuteNotify(_))
            ));
        }
    }

    let inv_tag = gameplay_tags::id_from_name(
        &h.state.assets.tables.gameplay_tag_remap,
        "功能.逻辑状态标识.无敌",
    )
    .unwrap_or(1_918_148_596);
    h.state
        .scene
        .as_mut()
        .unwrap()
        .entity_mut(boss_net)
        .unwrap()
        .tag
        .as_mut()
        .unwrap()
        .add_tag(inv_tag, 1);
    let inv_res = damage_helper::damage_entity(
        &mut pack,
        &DamageExecuteRequest {
            DamageId: dmg_cfg.Id,
            SkillLevel: 1,
            AttackerEntityId: atk_net,
            TargetEntityId: boss_net,
            RandomSeed: 5000,
            ..Default::default()
        },
        &dmg_cfg,
        &h.state.assets,
        h.state.scene.as_mut().unwrap(),
        None,
    );
    assert_eq!(inv_res.ImmuneType, Some(EDamageImmune::Invincible));
    assert_eq!(inv_res.Damage, 0);
    h.state
        .scene
        .as_mut()
        .unwrap()
        .entity_mut(boss_net)
        .unwrap()
        .tag
        .as_mut()
        .unwrap()
        .remove_tag(inv_tag);

    let ab_dmg = Damage {
        Id: 900_002,
        FormulaType: 1001,
        CalculateType: 0,
        Element: 4,
        RelatedProperty: EAttributeType::Atk.to_i32(),
        FormulaParam1: vec![10000],
        ..Default::default()
    };
    h.state
        .scene
        .as_mut()
        .unwrap()
        .entity_mut(atk_net)
        .unwrap()
        .attribute
        .as_mut()
        .unwrap()
        .set_prop(EAttributeType::SpecialDamageChange, 0);
    let ab_full = damage_helper::damage_entity(
        &mut pack,
        &DamageExecuteRequest {
            DamageId: ab_dmg.Id,
            SkillLevel: 1,
            AttackerEntityId: atk_net,
            TargetEntityId: boss_net,
            ..Default::default()
        },
        &ab_dmg,
        &h.state.assets,
        h.state.scene.as_mut().unwrap(),
        None,
    );
    h.state
        .scene
        .as_mut()
        .unwrap()
        .entity_mut(atk_net)
        .unwrap()
        .attribute
        .as_mut()
        .unwrap()
        .set_prop(EAttributeType::SpecialDamageChange, -5000);
    let ab_half = damage_helper::damage_entity(
        &mut pack,
        &DamageExecuteRequest {
            DamageId: ab_dmg.Id,
            SkillLevel: 1,
            AttackerEntityId: atk_net,
            TargetEntityId: boss_net,
            ..Default::default()
        },
        &ab_dmg,
        &h.state.assets,
        h.state.scene.as_mut().unwrap(),
        None,
    );
    assert!(ab_full.Damage > 0);
    assert!(ab_half.Damage < ab_full.Damage);

    let now_ms: i64 = 1_000_000;
    h.state
        .scene
        .as_mut()
        .unwrap()
        .queue_killed_monster_removal_at(boss_net, now_ms + 300);
    assert_eq!(
        h.state.scene.as_ref().unwrap().pending_update_wake_delay_ms(now_ms),
        Some(300)
    );
    scene_logic::handle_scene_pending_updates(
        now_ms,
        h.state.scene.as_mut().unwrap(),
        &h.state.fs,
        &mut h.state.conn,
    );
    assert!(h.state.scene.as_ref().unwrap().net_id_map.contains_key(&boss_net));
    h.drain_count();
    scene_logic::handle_scene_pending_updates(
        now_ms + 300,
        h.state.scene.as_mut().unwrap(),
        &h.state.fs,
        &mut h.state.conn,
    );
    assert!(!h.state.scene.as_ref().unwrap().net_id_map.contains_key(&boss_net));
    assert!(h.drain_count() > 0);

    {
        let mut dead = EntityComponentStorage::new(
            900_103,
            ConfigComponent {
                camp: 2,
                config_id: 147_902_300,
                config_type: ConfigType::Level,
                entity_type: EntityType::Monster,
                state: EntityState::Default,
            },
        );
        dead.attribute = Some(AttributeComponent::default());
        dead.buffs = Some(FightBuffComponent::default());
        dead.logic_state = Some(LogicStateComponent::default());
        dead.tag = Some(TagComponent::default());
        dead.part = Some(PartComponent::default());
        dead.fsm = Some(FsmComponent::from_graph(Arc::new(Graph::default()), 0).unwrap());
        let sc = h.state.scene.as_mut().unwrap();
        sc.spawn_with_net_id(900_103, dead).unwrap();
        sc.mark_fsm_dirty(900_103, wake_reason::ATTRIBUTE);
    }
    h.drain_count();
    {
        let st = &mut h.state;
        let mut qctx = QuestContext {
            assets: &st.assets,
            fs: &st.fs,
            sink: &mut st.conn,
            scene: st.scene.as_mut(),
            scene_comp: Some(&mut st.player_components.scene),
            events: &mut events,
            basic_comp: &mut st.player_components.basic,
            inventory_comp: &mut st.player_components.inventory,
            weapon_comp: &mut st.player_components.weapon,
            echo_comp: &mut st.player_components.echo,
            map_comp: &mut st.player_components.map,
            quest_comp: &mut st.player_components.quest,
            role_comp: None,
            guide_comp: Some(&mut st.player_components.guide),
            mail_comp: Some(&mut st.player_components.mail),
            progress_comp: Some(&mut st.player_components.progress),
            activity_notify: None,
        };
        fsm_handler::handle_fsm_wake(
            now_ms,
            &mut qctx,
            &st.assets,
            &mut st.player_components.role,
            &st.fs,
            &mut st.buff_timers,
        );
    }
    assert_eq!(h.drain_count(), 0);

    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut lctx = level_play::LevelPlayContext::from_quest_ctx(&mut qctx).unwrap();
        level_play::spawn_vision_capture_phantom(
            &mut lctx,
            atk_net,
            147_902_300,
            "VisionItem001",
            600_001,
        );
    }
    assert!(h.state.scene.as_ref().unwrap().entities.iter().any(|s| {
        s.config.config_id == 14_000_056 && s.state_tag.is_some_and(|st| st.state_tag_id != 0)
    }));

    {
        let mut concom = EntityComponentStorage::new(
            900_106,
            ConfigComponent {
                camp: 1,
                config_id: 100_000_031,
                config_type: ConfigType::Template,
                entity_type: EntityType::Player,
                state: EntityState::Default,
            },
        );
        concom.summoner = Some(SummonerComponent {
            summoner_id: atk_net,
            summon_type: ESummonType::ConcomitantCustom,
            ..Default::default()
        });
        h.state.scene.as_mut().unwrap().spawn_with_net_id(900_106, concom).unwrap();
    }
    let _ = explore::handle_remove_summon_entity_request(
        &mut h.state,
        RemoveSummonEntityRequest {
            SummonerId: atk_net,
            RemoveENtityIds: vec![900_106],
            ..Default::default()
        },
    )
    .expect("remove summon");
    assert!(h.state.scene.as_ref().unwrap().net_id_map.contains_key(&900_106));

    let shop_resp = shop::handle_pay_shop_info_request(&mut h.state, PayShopInfoRequest::default())
        .expect("pay shop");
    for rec in &shop_resp.PayShopRecommendData {
        assert!(rec.Show);
        assert!(!rec.PrefabPath.is_empty());
        assert!(!rec.TabImage.is_empty());
    }
    assert!(shop_resp.Infos.iter().any(|i| i.Items.iter().any(|it| it.Id == 104_300_001)));
    assert!(shop_resp.Infos.iter().any(|i| i.Items.iter().any(|it| it.Id == 106_100_008)));

    h.drain_count();
    {
        let mut rctx = h.state.reward_context();
        let _ = grant_items(
            &mut rctx,
            999_999_991,
            true,
            &[RewardItem { item_id: 2, count: 10 }],
            19500,
        )
        .expect("grant items");
    }
    let rewards = h.drain_decoded::<ItemRewardNotify>(ItemRewardNotify::MSG_ID);
    assert!(!rewards.is_empty());
    for r in rewards {
        assert!(h.state.assets.tables.drop_package.get_data_by_id(&r.DropId).is_some());
        assert_ne!(r.DropId, 1);
    }
}

#[test]
fn audit_105_tower_heal_weekcard_shop_activity_and_auto_buffs() {
    let mut h = TestHarness::new("audit105", Some(8));
    let mut events = EventQueue::new();

    let role_net = {
        let sc = h.state.scene.as_mut().unwrap();
        let mut attr = AttributeComponent::default();
        attr.set_prop(EAttributeType::Lv, 60);
        attr.set_prop(EAttributeType::LifeMax, 10000);
        attr.set_prop(EAttributeType::Life, 4000);
        let mut s = EntityComponentStorage::new(
            900_201,
            ConfigComponent {
                camp: 0,
                config_id: 1506,
                config_type: ConfigType::Character,
                entity_type: EntityType::Player,
                state: EntityState::Default,
            },
        );
        s.attribute = Some(attr);
        s.buffs = Some(FightBuffComponent::default());
        let ent = sc.spawn_with_net_id(900_201, s).unwrap();
        sc.formation_info.cur_formation = 0;
        sc.formation_info.formations[0].cur_role = 1506;
        sc.formation_info.formations[0].roles[0] = Some(FormationRole {
            role_id: 1506,
            entity_id: ent.net_id,
            ..Default::default()
        });
        ent.net_id
    };

    role_helper::revive_and_heal_formation(
        &mut h.state.conn,
        h.state.scene.as_mut().unwrap(),
        &mut h.state.player_components.role,
        &mut events,
        &h.state.fs,
    );
    assert_eq!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .entity(role_net)
            .unwrap()
            .attribute
            .as_ref()
            .unwrap()
            .get_current(EAttributeType::Life),
        10000
    );
    while let Some(ev) = events.dequeue() {
        assert!(!matches!(ev, Event::BuffAddition { .. }));
    }

    let wc = qol::handle_week_card_info_request(
        &mut h.state,
        WeekCardInfoRequest {
            WeekCardIds: vec![1, 2],
            ..Default::default()
        },
    )
    .expect("week card");
    assert_eq!(wc.WeekCardInfos.len(), 2);
    assert_eq!(wc.WeekCardInfos[0].WeekCardContentInfos.len(), 3);
    assert_eq!(wc.WeekCardInfos[0].WeekCardContentInfos[0].WeekCardContentId, 101);
    assert_eq!(wc.WeekCardInfos[1].WeekCardContentInfos[0].WeekCardContentId, 201);

    let shop_resp = shop::handle_pay_shop_info_request(&mut h.state, PayShopInfoRequest::default())
        .expect("pay shop");
    let mut saw_gift = false;
    let mut saw_53009 = false;
    let mut saw_53010 = false;
    for info in &shop_resp.Infos {
        if info.Id == 3 && !info.Items.is_empty() {
            saw_gift = true;
        }
        for it in &info.Items {
            assert_eq!(it.Quality, 0);
            if it.Id == 106_100_007 && it.ItemId == 53009 {
                saw_53009 = true;
            }
            if it.Id == 106_100_008 && it.ItemId == 53010 {
                saw_53010 = true;
            }
        }
    }
    assert!(saw_gift && saw_53009 && saw_53010);

    assert!(!activity::is_activity_unlocked(None, &h.state.assets, 100_100_019));
    assert!(activity::is_activity_unlocked(None, &h.state.assets, 100_300_001));

    h.state.player_components.weapon.weapon_map.insert(
        9001,
        WeaponItem {
            id: 21_050_046,
            level: 60,
            breach: 3,
            reson_level: 1,
            role_id: Some(1506),
            ..Default::default()
        },
    );
    let mut phoebe_info = RoleInfo::create_default(&h.state.assets, 1506).expect("phoebe");
    phoebe_info.level = 60;
    phoebe_info.breakthrough = 3;
    phoebe_info.weapon = 9001;
    let _ = phoebe_info.refresh_scaled_properties(&h.state.assets, 1506);
    h.state.player_components.role.role_map.insert(1506, phoebe_info);

    let inst_dungeon = h
        .state
        .assets
        .tables
        .instance_dungeon
        .get_data_by_id(&8)
        .unwrap()
        .into_owned();
    let phoebe = role_entity_templates::create_role_entity(
        &h.state.fs,
        h.state.scene.as_mut().unwrap(),
        1,
        &h.state.assets,
        &mut h.state.player_components.role,
        &h.state.player_components.weapon,
        &h.state.player_components.echo,
        &inst_dungeon,
        1506,
    )
    .expect("create phoebe entity");

    let mut pack = Vec::new();
    buff_helper::sync_continuous_buff_modifiers(
        &mut pack,
        h.state.scene.as_mut().unwrap(),
        phoebe.net_id,
        &h.state.assets,
    );
    let spectro_dmg = attributes::get_attr_value(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .entity(phoebe.net_id)
            .unwrap()
            .attribute
            .as_ref()
            .unwrap(),
        EAttributeType::DamageChangeElement5,
    );
    assert!(spectro_dmg >= 0);

    for bi in &mut h
        .state
        .scene
        .as_mut()
        .unwrap()
        .entity_mut(phoebe.net_id)
        .unwrap()
        .buffs
        .as_mut()
        .unwrap()
        .buffs
    {
        if bi.BuffId == 1_506_000_020 {
            bi.IsActive = true;
        }
    }
    buff_helper::sync_continuous_buff_modifiers(
        &mut pack,
        h.state.scene.as_mut().unwrap(),
        phoebe.net_id,
        &h.state.assets,
    );
    let spectro_dmg_after = attributes::get_attr_value(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .entity(phoebe.net_id)
            .unwrap()
            .attribute
            .as_ref()
            .unwrap(),
        EAttributeType::DamageChangeElement5,
    );
    assert_eq!(spectro_dmg_after, spectro_dmg + 1200);
}

#[test]
fn audit_106_storage_info_notify_activity_and_month_card_silent_grant() {
    let mut h = TestHarness::new("audit106", None);

    let mut inner_map = BTreeMap::new();
    inner_map.insert(100_000, 1);
    let mut outer_map = BTreeMap::new();
    outer_map.insert(100_200_001, ClientStorageMapData { Data: inner_map });
    let _ = qol::handle_storage_info_update_request(
        &mut h.state,
        StorageInfoUpdateRequest {
            Infos: vec![ClientStorageInfo {
                SystemId: EClientStorageSystemIdType::Activity.to_i32(),
                Data: Some(ClientStorageInfoDataOneof::MapMapData(
                    ClientStorageMapMapData { Data: outer_map },
                )),
            }],
        },
    )
    .expect("storage update");

    role_logic::push_data(
        &mut h.state.conn,
        &h.state.assets,
        &h.state.player_components.basic,
        &mut h.state.player_components.role,
        &mut h.state.player_components.weapon,
        &mut h.state.player_components.echo,
        &h.state.player_components.cosmetic,
        &h.state.player_components.inventory,
        &h.state.player_components.quest,
        &h.state.player_components.progress,
    );
    let notifies = h.drain_decoded::<StorageInfoNotify>(StorageInfoNotify::MSG_ID);
    let saw_splash = notifies.iter().any(|n| {
        n.Infos.iter().any(|inf| {
            inf.SystemId == EClientStorageSystemIdType::Activity.to_i32()
                && matches!(
                    &inf.Data,
                    Some(ClientStorageInfoDataOneof::MapMapData(m))
                        if m.Data.get(&100_200_001).and_then(|im| im.Data.get(&100_000)) == Some(&1)
                )
        })
    });
    assert!(saw_splash);

    let before_astrite = h.state.player_components.inventory.info.normal_item_count(3);
    let mc = qol::handle_month_card_request(&mut h.state, MonthCardRequest::default())
        .expect("month card");
    assert_eq!(mc.ErrorCode, Some(ErrorCode::Success));
    assert_eq!(h.state.player_components.inventory.info.normal_item_count(3), before_astrite + 90);
    assert!(!h.drain_push_msg_ids().contains(&ItemRewardNotify::MSG_ID));
}

#[test]
fn audit_107_trace_quest_manual_untrack_and_resync() {
    let mut h = TestHarness::new("audit107", Some(8));
    let mut events = EventQueue::new();

    h.state
        .player_components
        .quest
        .info
        .get_or_add_active_quest(139_000_025);
    h.state.player_components.quest.info.tracked_quest_id = 139_000_025;

    let cancel = quest::handle_trace_quest_request(
        &mut h.state,
        &mut events,
        TraceQuestRequest {
            QuestId: 139_000_025,
            TraceType: 2,
            Operate: 1,
        },
    )
    .expect("trace cancel");
    assert_eq!(cancel.ErrorId, Some(ErrorCode::Success));
    assert_eq!(h.state.player_components.quest.info.tracked_quest_id, 0);
    assert_eq!(h.state.scene.as_ref().unwrap().current_quest_id, 0);

    let traces = h.drain_decoded::<TraceQuestNotify>(TraceQuestNotify::MSG_ID);
    assert!(traces.iter().any(|t| t.QuestId == 0));

    quest_engine::resync_on_reconnect(&mut h.state.quest_context(&mut events)).expect("resync");
    assert_eq!(h.state.player_components.quest.info.tracked_quest_id, 0);
    h.drain_count();

    quest_engine::sync_on_login(&mut h.state.quest_context(&mut events)).expect("sync login");
    assert_eq!(h.state.player_components.quest.info.tracked_quest_id, 0);
    h.drain_count();

    let track = quest::handle_trace_quest_request(
        &mut h.state,
        &mut events,
        TraceQuestRequest {
            QuestId: 139_000_025,
            TraceType: 1,
            Operate: 1,
        },
    )
    .expect("trace set");
    assert_eq!(track.ErrorId, Some(ErrorCode::Success));
    assert_eq!(h.state.player_components.quest.info.tracked_quest_id, 139_000_025);
    h.drain_count();
}

#[test]
fn audit_108_gm_skip_quest_repair_account_and_gm_i18n() {
    let mut h = TestHarness::new("audit108", Some(8));
    let mut events = EventQueue::new();

    h.state.player_components.quest.info.finished_quests =
        vec![139_000_025, 139_000_026, 140_800_000];
    h.state.player_components.quest.info.env.trial_roles = vec![5_001_001];
    h.state.player_components.quest.info.env.time_locked = true;
    h.state.player_components.quest.info.env.weather_locked = true;
    h.state.player_components.quest.info.world.active_guests = vec![1404];
    h.state.player_components.basic.info.attributes.level = 25;
    h.state.player_components.basic.info.attributes.sex = 1;
    h.state.player_components.basic.info.selected_main_role_id = 0;

    let leaked_trial = RoleInfo::create_default(&h.state.assets, 5_001_001).expect("trial");
    h.state.player_components.role.role_map.insert(5_001_001, leaked_trial);
    if let Some(rover) = h.state.player_components.role.role_map.get_mut(&1501) {
        rover.weapon = 0;
    }

    let rep = quest_engine::reconcile_account_state(&mut h.state.quest_context(&mut events), true)
        .expect("reconcile");
    assert_eq!(rep.repaired_quests, 3);
    assert_eq!(rep.removed_trial_roles, 1);
    assert!(rep.unlocked_locks >= 2);
    assert_eq!(rep.role_summary.removed_leaks, 1);
    assert!(!h.state.player_components.role.role_map.contains_key(&5_001_001));
    assert!(h.state.player_components.quest.info.env.trial_roles.is_empty());
    assert!(!h.state.player_components.quest.info.env.time_locked);
    assert!(!h.state.player_components.quest.info.env.weather_locked);
    assert!(h.state.player_components.quest.info.world.active_guests.is_empty());
    assert_eq!(h.state.player_components.basic.info.selected_main_role_id, 1501);
    assert_ne!(h.state.player_components.role.role_map.get(&1501).unwrap().weapon, 0);

    assert!(h.state.player_components.quest.info.has_finished_child_quest(140_800_000, 330));
    assert!(h.state.player_components.quest.info.has_unlocked_system(10036));
    assert!(h.state.player_components.map.info.unlocked_teleporters.contains(&300_201));
    assert!(
        h.state.player_components.quest.info.has_active_quest(880_000_013)
            || h.state.player_components.quest.info.has_finished_quest(880_000_013)
    );
    h.drain_count();

    let skipped_id = quest_engine::gm_skip_quest(&mut h.state.quest_context(&mut events), Some(880_000_013))
        .expect("gm skip quest");
    assert_eq!(skipped_id, 880_000_013);
    assert!(h.state.player_components.quest.info.has_finished_quest(880_000_013));
    assert!(!h.state.player_components.quest.info.has_active_quest(880_000_013));
    h.drain_count();

    let t_pro = gm_i18n::resolve_quest_title(139_000_025, 1, 1, 1, "万象新声");
    assert!(gm_i18n::is_ascii_printable(&t_pro));
    assert!(t_pro.contains("Utterance of Marvels"));

    let t_abby = gm_i18n::resolve_quest_title(880_000_013, 1, 8, 6, "阿布出现");
    assert!(gm_i18n::is_ascii_printable(&t_abby));
    assert!(t_abby.contains("Abby Appears"));

    let t_fallback = gm_i18n::resolve_quest_title(999_999_999, 9, 2004, 9, "怨鸟泽");
    assert!(gm_i18n::is_ascii_printable(&t_fallback));

    cheat::switch_rover::call(
        &mut events,
        &h.state.fs,
        &h.state.assets,
        &mut h.state.conn,
        h.state.scene.as_mut(),
        &mut h.state.player_components.basic,
        &mut h.state.player_components.role,
        &mut h.state.player_components.weapon,
        &mut h.state.player_components.echo,
        "havoc",
    )
    .expect("switch rover");
    h.drain_count();
    assert_eq!(h.state.player_components.basic.info.selected_main_role_id, 1605);
    assert!(h.state.player_components.role.role_map.contains_key(&1605));
    cheat::repair_account::call(&mut h.state.quest_context(&mut events)).expect("repair account");
    h.drain_count();
}

#[test]
fn audit_109_scene_join_defers_world_sync_until_loading_finish() {
    let mut h = TestHarness::new("audit109", Some(8));
    let mut events = EventQueue::new();

    {
        let sc = h.state.scene.as_mut().unwrap();
        sc.join_scene_pushed = true;
        sc.scene_loading_finished = false;
        sc.deferred_join_sync_pending = true;
    }
    append_unique_int(
        &mut h.state.player_components.quest.info.progress.entered_level_plays,
        135_900_013,
    );
    h.state
        .player_components
        .quest
        .info
        .get_or_add_active_quest(139_000_025)
        .mark_node_active(19);

    let pf = PendingFlow {
        flow_list_name: "TestFlow".to_string(),
        flow_id: 1,
        state_id: 1,
        start_action_id: 0,
        source_quest_id: 0,
        source_quest_child_id: 0,
        pos_sender: 1,
    };
    {
        let fs_c = Arc::clone(&h.state.fs);
        let mut qctx = h.state.quest_context(&mut events);
        let mut dummy_ev = EventQueue::new();
        scene_logic::after_scene_join(Some(&pf), &mut dummy_ev, &fs_c, &mut qctx, 1)
            .expect("after scene join");
    }
    {
        let sc = h.state.scene.as_ref().unwrap();
        assert!(!sc.scene_loading_finished);
        assert!(sc.deferred_join_sync_pending);
        assert!(sc.deferred_join_flow.is_some());
    }
    let after_ids = h.drain_push_msg_ids();
    assert!(after_ids.contains(&AfterJoinSceneNotify::MSG_ID));
    assert!(!after_ids.contains(&FlowStartNotify::MSG_ID));
    assert!(!after_ids.contains(&BehaviorTreeInfoNotify::MSG_ID));
    assert!(!after_ids.contains(&EntityAddNotify::MSG_ID));

    quest_engine::resync_on_reconnect(&mut h.state.quest_context(&mut events)).expect("reconnect");
    let reconn_ids = h.drain_push_msg_ids();
    assert!(reconn_ids.contains(&TraceQuestNotify::MSG_ID));
    assert!(!reconn_ids.contains(&BehaviorTreeInfoNotify::MSG_ID));
    assert!(!reconn_ids.contains(&EntityAddNotify::MSG_ID));

    let fin = crate::network::handlers::scene::handle_scene_loading_finish_request(
        &mut h.state,
        &mut events,
        SceneLoadingFinishRequest::default(),
    )
    .expect("scene loading finish");
    assert_eq!(fin.ErrorCode, Some(ErrorCode::Success));
    {
        let sc = h.state.scene.as_ref().unwrap();
        assert!(sc.scene_loading_finished);
        assert!(!sc.deferred_join_sync_pending);
        assert!(sc.deferred_join_flow.is_none());
    }
    let fin_ids = h.drain_push_msg_ids();
    assert!(fin_ids.contains(&BehaviorTreeInfoNotify::MSG_ID));
    assert!(fin_ids.contains(&FlowStartNotify::MSG_ID));
}

#[test]
fn audit_110_speed_ring_lift_component_and_missing_actions() {
    let mut h = TestHarness::new("audit110", Some(8));
    let mut events = EventQueue::new();

    {
        let mut p = EntityComponentStorage::new(
            1,
            ConfigComponent {
                camp: 0,
                config_id: 0,
                config_type: ConfigType::Character,
                entity_type: EntityType::Player,
                state: EntityState::Default,
            },
        );
        p.buffs = Some(FightBuffComponent::default());
        p.position = Some(PositionComponent::default());
        h.state.scene.as_mut().unwrap().spawn(p);
    }

    let lift_net = {
        let rt = h.state.as_runtime(&mut events, None);
        let sc = rt.scene.as_mut().unwrap();
        entity_cmd::spawn_with_location_and_progress(
            rt.events,
            sc,
            rt.fs,
            rt.assets,
            rt.sink,
            rt.basic_comp,
            122_005_926,
            Some(false),
            Some(false),
            Some(8),
            Some([-47_440.81, 4_137.25, 13_109.63]),
            true,
            &rt.progress_comp.info,
            true,
            true,
        )
        .unwrap()
        .unwrap()
        .net_id
    };
    assert_eq!(
        h.state.scene.as_ref().unwrap().entity(lift_net).unwrap().world_item.lift.unwrap().location,
        1
    );
    let lift_pb = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .entity(lift_net)
        .unwrap()
        .to_proto(&h.state.assets, 0);
    assert!(lift_pb.ComponentPbs.iter().any(|c| matches!(&c.ComponentPb, Some(EntityComponentPbComponentPbOneof::LiftComponentPb(_)))));

    let cl_json: Value = serde_json::from_str(
        r#"{"Name":"ChangeLiftTarget","Params":{"EntityId":122005926,"Location":2}}"#,
    )
    .unwrap();
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        execute_action(&mut qctx, &mut cbs, 0, 0, &cl_json).expect("change lift");
    }
    assert_eq!(
        h.state.scene.as_ref().unwrap().entity(lift_net).unwrap().world_item.lift.unwrap().location,
        2
    );
    h.drain_count();

    let _ = map::handle_player_access_range_request(
        &mut h.state,
        &mut events,
        PlayerAccessRangeRequest {
            RangeEntityId: 131_900_002,
            AccessRangeType: Some(AccessRangeType::RangeEnter),
        },
    )
    .expect("speed ring");
    let mut saw_speed_buff = false;
    while let Some(ev) = events.dequeue() {
        if let Event::BuffAddition { buffs, .. } = ev
            && buffs.iter().any(|b| b.id == 640_007_012)
        {
            saw_speed_buff = true;
        }
    }
    assert!(saw_speed_buff);
    h.drain_count();

    let editor_cfg = LevelEntityConfig {
        Id: 900_001,
        EntityId: 900_001,
        BlueprintType: "Editor001".to_string(),
        MapId: 8,
        AreaId: 1,
        ..Default::default()
    };
    assert!(scene_logic::is_blocked_world_entity_config(
        &h.state.assets,
        &h.state.player_components.quest.info,
        8,
        &editor_cfg,
        false,
        false
    ));
    assert!(!scene_logic::is_blocked_world_entity_config(
        &h.state.assets,
        &h.state.player_components.quest.info,
        8,
        &editor_cfg,
        true,
        false
    ));

    let disabled_cfg = LevelEntityConfig {
        Id: 900_002,
        EntityId: 900_002,
        BlueprintType: "Monster001".to_string(),
        MapId: 8,
        AreaId: 1,
        ComponentsData: Components {
            BaseInfoComponent: Some(BaseInfoComponent {
                Disabled: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(scene_logic::is_blocked_world_entity_config(
        &h.state.assets,
        &h.state.player_components.quest.info,
        8,
        &disabled_cfg,
        false,
        false
    ));
    assert!(!scene_logic::is_blocked_world_entity_config(
        &h.state.assets,
        &h.state.player_components.quest.info,
        8,
        &disabled_cfg,
        false,
        true
    ));

    let passerby_spawner_cfg = LevelEntityConfig {
        Id: 900_003,
        EntityId: 900_003,
        BlueprintType: "Gameplay581".to_string(),
        MapId: 8,
        AreaId: 1,
        ..Default::default()
    };
    assert!(!scene_logic::is_blocked_world_entity_config(
        &h.state.assets,
        &h.state.player_components.quest.info,
        8,
        &passerby_spawner_cfg,
        false,
        false
    ));

    let blocked_spawner_cfg = LevelEntityConfig {
        Id: 900_004,
        EntityId: 900_004,
        BlueprintType: "Gameplay101".to_string(),
        MapId: 8,
        AreaId: 1,
        ..Default::default()
    };
    assert!(scene_logic::is_blocked_world_entity_config(
        &h.state.assets,
        &h.state.player_components.quest.info,
        8,
        &blocked_spawner_cfg,
        false,
        false
    ));

    h.state.scene.as_mut().unwrap().active_flow_owner_entity_id = lift_net;
    for raw in [
        r#"{"Name":"ToggleEntityElementalAbility","Params":{"EntityId":0,"Enable":false}}"#,
        r#"{"Name":"RogueGotoNextFloor","Params":{}}"#,
        r#"{"Name":"DangoAbyssGotoNextFloor","Params":{}}"#,
        r#"{"Name":"HonamiStoryReceiveCorruptedChestReward","Params":{"Cost":0}}"#,
    ] {
        let act: Value = serde_json::from_str(raw).unwrap();
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        execute_action(&mut qctx, &mut cbs, 0, 0, &act).unwrap();
    }
    assert_eq!(
        h.state.scene.as_ref().unwrap().entity(lift_net).unwrap().world_item.elemental_holder_enable,
        Some(false)
    );
    assert_eq!(h.state.player_components.progress.info.get_key_int("rogue:floor"), 1);
    assert_eq!(h.state.player_components.progress.info.get_key_int("abyss:floor"), 1);
    assert_eq!(h.state.player_components.progress.info.get_key_int("honami:corrupted_chest_cnt"), 1);
    assert!(h.state.player_components.quest.info.has_opened_chest(122_005_926));

    let dself: Value = serde_json::from_str(r#"{"Name":"DestroySelf","Params":{}}"#).unwrap();
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        execute_action(&mut qctx, &mut cbs, 0, 0, &dself).unwrap();
    }
    assert!(h.state.scene.as_ref().unwrap().find_entity_net_id_by_config_id(122_005_926).is_none());
    h.drain_count();
}

#[test]
fn audit_111_clock_weather_collect_lock_reset_point_and_filter_parity() {
    let mut h = TestHarness::new("audit111", Some(8));
    let mut events = EventQueue::new();

    {
        let mut p = EntityComponentStorage::new(
            1,
            ConfigComponent {
                camp: 0,
                config_id: 0,
                config_type: ConfigType::Character,
                entity_type: EntityType::Player,
                state: EntityState::Default,
            },
        );
        p.buffs = Some(FightBuffComponent::default());
        p.position = Some(PositionComponent::default());
        h.state.scene.as_mut().unwrap().spawn(p);
    }

    let var_mgr = LevelEntityConfig {
        Id: 900_101,
        EntityId: 900_101,
        BlueprintType: "Gameplay097".to_string(),
        MapId: 8,
        AreaId: 1,
        ..Default::default()
    };
    assert!(!scene_logic::is_blocked_world_entity_config(
        &h.state.assets,
        &h.state.player_components.quest.info,
        8,
        &var_mgr,
        false,
        false
    ));
    assert!(is_spawnable_item_config(&var_mgr, BpEntityType::Monitor));
    assert!(!is_spawnable_item_config(&var_mgr, BpEntityType::VarManager));

    h.state.player_components.quest.info.env.time_locked = true;
    h.state.player_components.quest.info.env.time_lock_hour = 20;
    h.state.player_components.quest.info.env.time_lock_minute = 0;
    h.state.player_components.quest.info.env.weather_id = 3;

    let clock_wrap: Value = serde_json::from_str(r#"{"Type":"Clock","Compare":"Eq","Start":18,"End":2}"#).unwrap();
    let clock_day: Value = serde_json::from_str(r#"{"Type":"Clock","Compare":"Eq","Start":6,"End":16}"#).unwrap();
    let weather: Value = serde_json::from_str(r#"{"Type":"Weather","Compare":"Ne","WeatherId":2}"#).unwrap();
    assert!(eval_single_inline_condition(&h.state.eval_context(), &clock_wrap));
    assert!(!eval_single_inline_condition(&h.state.eval_context(), &clock_day));
    assert!(eval_single_inline_condition(&h.state.eval_context(), &weather));

    h.state.player_components.quest.info.set_entity_state(14_000_359, "关卡.时间回放.状态5");
    h.state.player_components.quest.info.set_entity_state(14_000_360, "关卡.时间回放.状态7");
    let grp_cond: Value = serde_json::from_str(
        r#"{"Type":"CompareEntityGroupState","GroupCondition":{"Conditions":[{"EntityId":14000359,"State":"关卡.时间回放.状态5"},{"EntityId":14000360,"State":"关卡.时间回放.状态7"}],"Count":2,"Compare":"Eq"}}"#,
    )
    .unwrap();
    assert!(eval_single_inline_condition(&h.state.eval_context(), &grp_cond));

    let sun_avail: Value = serde_json::from_str(
        r#"{"Type":"CheckAvailableSunSpiritCount","AreaId":36106,"Compare":"Ge","Count":1}"#,
    )
    .unwrap();
    assert!(eval_single_inline_condition(&h.state.eval_context(), &sun_avail));

    let spawn_one = |state: &mut crate::network::state::State, ev: &mut EventQueue, cfg_id: i64, map_id: Option<i32>, pos: [f32; 3]| -> i64 {
        let rt = state.as_runtime(ev, None);
        let sc = rt.scene.as_mut().unwrap();
        entity_cmd::spawn_with_location_and_progress(
            rt.events,
            sc,
            rt.fs,
            rt.assets,
            rt.sink,
            rt.basic_comp,
            cfg_id,
            Some(false),
            Some(false),
            map_id,
            Some(pos),
            true,
            &rt.progress_comp.info,
            true,
            true,
        )
        .unwrap()
        .unwrap()
        .net_id
    };

    let sun_net = spawn_one(&mut h.state, &mut events, 939_000_138, None, [0.0; 3]);
    h.state.scene.as_mut().unwrap().active_flow_owner_entity_id = sun_net;
    for raw in [
        r#"{"Name":"SetInteractionLockState","Params":{"IsLock":true}}"#,
        r#"{"Name":"CollectSunSpirit","Params":{}}"#,
    ] {
        let act: Value = serde_json::from_str(raw).unwrap();
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        execute_action(&mut qctx, &mut cbs, 0, 0, &act).unwrap();
    }
    assert!(h.state.player_components.quest.info.world.locked_entities.contains(&939_000_138));
    assert!(h.state.player_components.progress.info.has_claim("sun_spirit:939000138"));
    assert!(h.state.scene.as_ref().unwrap().find_entity_net_id_by_config_id(939_000_138).is_none());

    let col_net = spawn_one(&mut h.state, &mut events, 11_000_249, Some(8), [-49_500.0, 11_000.0, 1600.0]);
    h.state.scene.as_mut().unwrap().active_flow_owner_entity_id = col_net;
    for raw in [
        r#"{"Name":"Collect","Params":{}}"#,
        r#"{"Name":"RemoveBuffToTriggeredEntity","Params":{"BuffIds":[640012025]}}"#,
    ] {
        let act: Value = serde_json::from_str(raw).unwrap();
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        execute_action(&mut qctx, &mut cbs, 0, 0, &act).unwrap();
    }
    assert!(h.state.scene.as_ref().unwrap().find_entity_net_id_by_config_id(11_000_249).is_none());

    let rp_net = spawn_one(&mut h.state, &mut events, 122_005_926, Some(8), [-47_440.0, 4_137.0, 13_109.0]);
    h.state.scene.as_mut().unwrap().active_flow_owner_entity_id = rp_net;
    {
        let act: Value = serde_json::from_str(r#"{"Name":"ActivateResetPoint","Params":{}}"#).unwrap();
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        execute_action(&mut qctx, &mut cbs, 0, 0, &act).unwrap();
    }
    assert_eq!(h.state.player_components.progress.info.get_key_int("reset_point:cfg"), 122_005_926);
    let _ = update_player_scene_state(&mut h.state.quest_context(&mut events), [1234.0, 5678.0, 90.0], None);
    {
        let act: Value = serde_json::from_str(
            r#"{"Name":"TeleportToLatestResetPoint","Params":{"Option":{"Type":"Directly"}}}"#,
        )
        .unwrap();
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        execute_action(&mut qctx, &mut cbs, 0, 0, &act).unwrap();
    }
    assert_ne!(h.state.player_components.progress.info.get_key_int("reset_point:x"), 0);
    h.drain_count();
}

#[test]
fn audit_112_visible_conditions_condition_listener_auto_interact_and_client_trigger() {
    let mut h = TestHarness::new("audit112", Some(8));
    let mut events = EventQueue::new();

    {
        let mut p = EntityComponentStorage::new(
            1,
            ConfigComponent {
                camp: 0,
                config_id: 0,
                config_type: ConfigType::Character,
                entity_type: EntityType::Player,
                state: EntityState::Default,
            },
        );
        p.buffs = Some(FightBuffComponent::default());
        p.position = Some(PositionComponent::default());
        h.state.scene.as_mut().unwrap().spawn(p);
    }

    h.state.player_components.quest.info.env.time_locked = true;
    h.state.player_components.quest.info.env.time_lock_hour = 21;
    h.state.player_components.quest.info.env.time_lock_minute = 0;

    let vis_night: Value = serde_json::from_str(
        r#"[{"Conditions":[{"Type":"TimePeriod","TimePeriod":"Night","Compare":"Eq"},{"Type":"PreQuest","PreQuest":140000100,"Compare":"Ne"}]}]"#,
    )
    .unwrap();
    let comps_vis = Components {
        extra: vec![ExtraEntry::EntityVisibleComponent(Box::new(
            EntityVisibleComponent {
                VisibleConditions: Some(vis_night),
                ..Default::default()
            },
        ))],
        ..Default::default()
    };
    assert!(eval_entity_visible_component(&h.state.eval_context(), &comps_vis));
    h.state.player_components.quest.info.finish_quest(140_000_100);
    assert!(!eval_entity_visible_component(&h.state.eval_context(), &comps_vis));

    let lcfg_night = h
        .state
        .assets
        .find_level_entity(8, 152_700_181)
        .expect("missing night audio entity")
        .into_owned();
    assert!(eval_entity_visible_component(&h.state.eval_context(), &lcfg_night.ComponentsData));
    h.state.player_components.quest.info.env.time_lock_hour = 12;
    assert!(!eval_entity_visible_component(&h.state.eval_context(), &lcfg_night.ComponentsData));
    h.state.player_components.quest.info.env.time_lock_hour = 21;

    h.state.player_components.progress.info.set_key_int("tag_ent:55112:3001", 1);
    h.state.player_components.progress.info.set_key_str("ai_state:55112", "Alert");
    h.state.player_components.progress.info.set_key_int("alert_enable:7001", 1);

    let tag_cond: Value = serde_json::from_str(
        r#"{"Type":"CheckEntityHasSceneItemAttributeTag","CheckType":0,"Tags":[3001]}"#,
    )
    .unwrap();
    let restr_cond: Value = serde_json::from_str(
        r#"{"Type":"CheckPlayerStateRestriction","RestrictionId":750001}"#,
    )
    .unwrap();
    let alert_cond: Value = serde_json::from_str(
        r#"{"Type":"CheckAlertAreaEnabled","AreaId":7001}"#,
    )
    .unwrap();
    let ai_cond: Value = serde_json::from_str(
        r#"{"Type":"CheckAiState","StateType":"Alert","Compare":"Eq"}"#,
    )
    .unwrap();

    {
        let mut ent_ctx = h.state.eval_context();
        ent_ctx.self_entity_config_id = 55112;
        assert!(eval_single_inline_condition(&ent_ctx, &tag_cond));
        assert!(eval_single_inline_condition(&ent_ctx, &alert_cond));
        assert!(eval_single_inline_condition(&ent_ctx, &ai_cond));
    }
    assert!(eval_single_inline_condition(&h.state.eval_context(), &restr_cond));
    h.state.scene.as_mut().unwrap().player_in_battle = true;
    assert!(!eval_single_inline_condition(&h.state.eval_context(), &restr_cond));
    h.state.scene.as_mut().unwrap().player_in_battle = false;

    let spawn_one = |state: &mut crate::network::state::State, ev: &mut EventQueue, cfg_id: i64, pos: [f32; 3]| -> i64 {
        let rt = state.as_runtime(ev, None);
        let sc = rt.scene.as_mut().unwrap();
        entity_cmd::spawn_with_location_and_progress(
            rt.events,
            sc,
            rt.fs,
            rt.assets,
            rt.sink,
            rt.basic_comp,
            cfg_id,
            Some(false),
            Some(false),
            Some(8),
            Some(pos),
            true,
            &rt.progress_comp.info,
            true,
            true,
        )
        .unwrap()
        .unwrap()
        .net_id
    };

    let _ = spawn_one(&mut h.state, &mut events, 2_900_002, [-43_990.0, 299_000.0, 5550.0]);
    quest_engine::on_condition_state_changed(&mut h.state.quest_context(&mut events)).unwrap();
    assert!(h.state.player_components.quest.info.get_entity_state(2_900_002).is_none());
    h.state
        .player_components
        .quest
        .info
        .record_child_quest_finished(106_000_002, 59);
    quest_engine::on_condition_state_changed(&mut h.state.quest_context(&mut events)).unwrap();
    assert_eq!(
        h.state.player_components.quest.info.get_entity_state(2_900_002),
        Some("关卡.Common.状态.完成")
    );

    h.state
        .player_components
        .quest
        .info
        .set_entity_state(109_005_550, "关卡.Common.状态.常态");
    let _ = spawn_one(&mut h.state, &mut events, 109_005_550, [-22_386.98, 267_128.44, 1251.0]);
    quest_engine::on_player_move(
        &mut h.state.quest_context(&mut events),
        -22_386.98,
        267_128.44,
        1251.0,
    )
    .unwrap();
    assert_eq!(
        h.state.player_components.quest.info.get_entity_state(109_005_550),
        Some("关卡.Common.状态.激活")
    );

    let cat_tpl = h
        .state
        .assets
        .find_template_config("Gameplay042")
        .expect("missing Gameplay042");
    let cat_interact = cat_tpl
        .ComponentsData
        .InteractComponent
        .as_ref()
        .expect("cat interact");
    assert_eq!(cat_interact.Range, Some(50));

    let ct_net = spawn_one(&mut h.state, &mut events, 29_750_002, [1_184_055.0, 1_286_034.8, 23_756.94]);
    let _ = map::handle_player_access_range_request(
        &mut h.state,
        &mut events,
        PlayerAccessRangeRequest {
            RangeEntityId: ct_net,
            AccessRangeType: Some(AccessRangeType::RangeEnter),
        },
    )
    .unwrap();

    let ct_enter: Value = serde_json::from_str(
        r#"{"Actions":[{"Name":"ChangeEntityState","Params":{"Type":"Directly","EntityId":991123,"State":"TriggeredEnter"}}]}"#,
    )
    .unwrap();
    quest_engine::triggers::handle_client_trigger_actions(
        &mut h.state.quest_context(&mut events),
        ct_net,
        991_123,
        &ClientTriggerComponent {
            OnTriggerEnter: Some(ct_enter),
            ..Default::default()
        },
        true,
    )
    .unwrap();
    assert_eq!(
        h.state.player_components.quest.info.get_entity_state(991_123),
        Some("TriggeredEnter")
    );
    h.drain_count();
}

#[test]
fn audit_113_save_block_destructible_do_interact_combat_state_and_spawn_state() {
    use sonoro_gamesv_logic::commands::entity as entity_cmd;
    use sonoro_gamesv_logic::handlers::scene as scene_logic;
    use sonoro_gamesv_logic::helpers::destructible;
    use sonoro_gamesv_logic::helpers::save_block;

    let mut h = TestHarness::new("audit113", Some(8));
    let mut events = EventQueue::new();

    // 1) Destructible item: DurabilityValue in EntityPb + WeaponDamage in ThrowDamageRequest
    let (ore_cfg_id, ore_dur) = {
        let mut found = None;
        for &idx in h.state.assets.indexes.spawnable_indices_for_map(8) {
            let Some(cfg) = h.state.assets.get_level_entity_by_idx(idx) else {
                continue;
            };
            if cfg.BlueprintType == "Collect504" {
                let tpl = h.state.assets.find_template_config(&cfg.BlueprintType);
                let dur = cfg
                    .ComponentsData
                    .DestructibleItem
                    .as_ref()
                    .and_then(|d| d.Durability)
                    .or_else(|| {
                        tpl.and_then(|t| t.ComponentsData.DestructibleItem.as_ref()?.Durability)
                    })
                    .unwrap_or(destructible::DEFAULT_DURABILITY);
                found = Some((cfg.EntityId, dur));
                break;
            }
        }
        found.expect("expected Collect504 ore entity on map 8")
    };

    entity_cmd::spawn_with_location(
        &mut events,
        h.state.scene.as_mut().unwrap(),
        &h.state.fs,
        &h.state.assets,
        &mut h.state.conn,
        &h.state.player_components.basic,
        ore_cfg_id,
        Some(false),
        Some(false),
        Some(8),
        Some([0.0, 0.0, 0.0]),
        true,
    )
    .expect("spawn ore");
    let ore_net = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(i32::try_from(ore_cfg_id).unwrap())
        .expect("ore net id");
    let pb_ore = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .entity(ore_net)
        .unwrap()
        .to_proto(&h.state.assets, 0);
    assert_eq!(pb_ore.DurabilityValue, ore_dur);
    assert!(pb_ore.DurabilityValue > 0);

    // Equip GreatSword role (WeaponType 1) if present in RoleInfo and verify ThrowDamageRequest updates durability.
    if let Some(gs_role) = h
        .state
        .assets
        .tables
        .role_info
        .items
        .iter()
        .find(|r| r.WeaponType == 1)
    {
        let sc = h.state.scene.as_mut().unwrap();
        sc.formation_info.cur_formation = 0;
        sc.formation_info.formations[0].cur_role = gs_role.Id;
    }
    let resp = combat_sync::handle_throw_damage_request(
        &mut h.state,
        &mut events,
        sonoro_proto::pb::ThrowDamageRequest {
            EntityId: ore_net,
            ..Default::default()
        },
    )
    .expect("throw damage");
    assert_eq!(resp.ErrorCode, Some(ErrorCode::Success));
    let saved_after_hit = h
        .state
        .player_components
        .progress
        .info
        .get_key_int(&format!("durability:{ore_cfg_id}"));
    assert!(saved_after_hit < i64::from(ore_dur));

    // 2) SaveConfig login discard + PosRollbackCfg in on_initial_scene_join + re-entry in on_scene_loading_finish
    let nodes = h
        .state
        .assets
        .quest_nodes
        .get_owner_nodes(139_000_025)
        .expect("prologue quest nodes");
    let save_node_with_child = nodes.iter().find_map(|n| {
        let block_id = save_block::find_enclosing_save_node(&nodes, n.id)?;
        (n.id != block_id && n.node_type == "ChildQuest").then_some((block_id, n.id))
    });
    if let Some((block_id, child_id)) = save_node_with_child {
        let aq = h.state.player_components.quest.info.get_or_add_active_quest(139_000_025);
        aq.active_nodes = vec![child_id];
        aq.finished_nodes.push(block_id + 1_000_000); // outside sanity
        quest_engine::sync_on_login(&mut h.state.quest_context(&mut events)).expect("sync_on_login");
        assert!(
            h.state
                .player_components
                .quest
                .login_restore
                .reenter_quests
                .contains(&139_000_025)
        );
        // advance_quest_tree must stay deferred until scene loading finishes
        let active_before = h
            .state
            .player_components
            .quest
            .info
            .find_active_quest(139_000_025)
            .unwrap()
            .active_nodes
            .clone();
        assert!(!active_before.contains(&child_id));
        quest_engine::on_scene_loading_finish(&mut h.state.quest_context(&mut events))
            .expect("scene loading finish");
        assert!(
            !h.state
                .player_components
                .quest
                .login_restore
                .reenter_quests
                .contains(&139_000_025)
        );
    }

    // 3) notify_join_scene applies saved quest entity state onto persisted scene entities before AoiData proto
    h.state
        .scene
        .as_mut()
        .unwrap()
        .instance
        .players
        .push(sonoro_gamesv_fs::scene_instance::ScenePlayer {
            id: 1,
            group_type: 1,
            location: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0],
        });
    h.state
        .player_components
        .quest
        .info
        .set_entity_state(ore_cfg_id, "关卡.Common.状态.激活");
    scene_logic::notify_join_scene(
        None,
        &mut events,
        &h.state.fs,
        &h.state.assets,
        &mut h.state.conn,
        1,
        &mut h.state.player_components.scene,
        &h.state.player_components.basic,
        &mut h.state.player_components.role,
        &mut h.state.player_components.weapon,
        &h.state.player_components.motor,
        &mut h.state.player_components.echo,
        &h.state.player_components.inventory,
        &h.state.player_components.map,
        &h.state.player_components.quest,
        &h.state.player_components.progress,
        h.state.scene.as_mut().unwrap(),
        &mut h.state.buff_timers,
    )
    .expect("notify_join_scene");
    let activated_tag = sonoro_gamesv_logic::helpers::gameplay_tags::id_from_name(
        &h.state.assets.tables.gameplay_tag_remap,
        "关卡.Common.状态.激活",
    )
    .expect("activated tag id");
    let ore_state_tag = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .entity(ore_net)
        .unwrap()
        .state_tag
        .as_ref()
        .map(|st| st.state_tag_id);
    assert_eq!(ore_state_tag, Some(activated_tag));
    h.drain_count();
}

#[test]
fn audit_114_boss_teleport_battle_lock_chest_owner_trace_gacha_trophy_and_quest_fixes() {
    let mut h = TestHarness::new("audit96", Some(8));
    let mut events = EventQueue::new();

    // 1. Scene::init sets non-zero owner_id so treasure chests allow client interaction.
    assert_eq!(h.state.scene.as_ref().unwrap().instance.owner_id, 1);

    // 2. Boss/challenge MapMarks do not hijack EntityMapMarkInfo, and quick-transfer teleporters (Type == 3)
    // are included in TeleportDataResponse.Ids.
    let prev_level = h.state.player_components.basic.info.attributes.level;
    h.state.player_components.basic.info.attributes.level = 10;
    h.state
        .player_components
        .quest
        .info
        .finish_quest(quest_engine::PROLOGUE_QUEST_ID);
    let mark_notify = misc_logic::build_map_mark_info_notify(
        &h.state.assets,
        &h.state.player_components.map,
        &h.state.player_components.basic,
        &h.state.player_components.quest,
    );
    h.state.player_components.basic.info.attributes.level = prev_level;
    h.state
        .player_components
        .quest
        .info
        .finished_quests
        .retain(|&qid| qid != quest_engine::PROLOGUE_QUEST_ID);
    assert!(mark_notify.EntityMapMarkInfo.is_empty());
    assert!(!mark_notify.UnlockMarkIds.is_empty());

    let tp_data = teleport::handle_teleport_data_request(&mut h.state, TeleportDataRequest {})
        .expect("teleport_data");
    let boss_quick_tp = h
        .state
        .assets
        .tables
        .teleporter
        .items
        .iter()
        .find(|t| t.Type == 3)
        .expect("at least one Type == 3 teleporter");
    assert!(tp_data.Ids.contains(&boss_quick_tp.Id));

    // 3. Non-lethal damage on a player role never marks that player entity as active_battle_entities;
    // revive_and_heal_formation and same-map teleports also clear battle state.
    let player_net = {
        let sc = h.state.scene.as_mut().unwrap();
        let mut attr = AttributeComponent::default();
        attr.set_prop(EAttributeType::LifeMax, 10_000);
        attr.set_prop(EAttributeType::Life, 10_000);
        let mut s = EntityComponentStorage::new(
            0,
            ConfigComponent {
                camp: 1,
                config_id: 1102,
                entity_type: EntityType::Player,
                config_type: ConfigType::Character,
                state: EntityState::Default,
            },
        );
        s.attribute = Some(attr);
        sc.spawn(s).net_id
    };
    let attacker_net = {
        let sc = h.state.scene.as_mut().unwrap();
        sc.spawn(EntityComponentStorage::new(
            0,
            ConfigComponent {
                camp: 2,
                config_id: 9001,
                entity_type: EntityType::Monster,
                config_type: ConfigType::Level,
                state: EntityState::Default,
            },
        ))
        .net_id
    };
    let dmg_cfg = Damage {
        Id: 99_961,
        FormulaType: 0,
        RateLv: vec![0; 10],
        CalculateType: 0,
        Element: 0,
        ..Default::default()
    };
    let mut pack = Vec::new();
    let _ = damage_helper::damage_entity(
        &mut pack,
        &DamageExecuteRequest {
            DamageId: dmg_cfg.Id,
            SkillLevel: 1,
            AttackerEntityId: attacker_net,
            TargetEntityId: player_net,
            RandomSeed: 1,
            ..Default::default()
        },
        &dmg_cfg,
        &h.state.assets,
        h.state.scene.as_mut().unwrap(),
        None,
    );
    {
        let sc = h.state.scene.as_ref().unwrap();
        assert!(!sc.active_battle_entities.contains(&player_net));
        assert!(!sc.player_in_battle);
    }

    h.state.scene.as_mut().unwrap().force_battle_state(true);
    assert!(h.state.scene.as_ref().unwrap().player_in_battle);
    {
        let sc = h.state.scene.as_mut().unwrap();
        let mut sink = sonoro_gamesv_logic::sink::VecPushSink::default();
        role_helper::revive_and_heal_formation(
            &mut sink,
            sc,
            &mut h.state.player_components.role,
            &mut events,
            &h.state.fs,
        );
        assert!(!sc.player_in_battle);
    }

    if let Some(map8_tp) = h
        .state
        .assets
        .tables
        .teleporter
        .items
        .iter()
        .find(|t| t.MapId == 8 && t.TeleportEntityConfigId > 0)
        .map(|t| t.Id)
    {
        h.state.scene.as_mut().unwrap().force_battle_state(true);
        let tp_resp = teleport::handle_teleport_transfer_request(
            &mut h.state,
            &mut events,
            TeleportTransferRequest { Id: map8_tp },
        )
        .expect("same-map teleport");
        assert_eq!(tp_resp.ErrorCode, Some(ErrorCode::Success));
        assert!(!h.state.scene.as_ref().unwrap().player_in_battle);
    }

    // 4. Achievement/Trophy list emits unfinished achievements with TotalProgress = 1 so UI groups populate.
    let ach_resp =
        achievement::handle_achievement_info_request(&mut h.state, AchievementInfoRequest {})
            .expect("achievement_info");
    assert!(!ach_resp.AchievementGroupInfoList.is_empty());
    let first_nonempty = ach_resp
        .AchievementGroupInfoList
        .iter()
        .find(|g| !g.AchievementEntryList.is_empty())
        .expect("at least one trophy group has entries");
    assert!(
        first_nonempty
            .AchievementEntryList
            .iter()
            .any(|e| e.FinishTime == 0 && e.Progress.as_ref().is_some_and(|p| p.TotalProgress == 1))
    );

    // 5. Gacha info & detail fixes: WeaponCommon (5) & NewPlayerCustom (6) resources_id + 5-star characters in FiveStarRoles.
    let gacha_info = gacha::handle_gacha_info_request(
        &mut h.state,
        GachaInfoRequest { Language: 0 },
    )
    .expect("gacha_info");
    assert!(
        gacha_info
            .GachaInfos
            .iter()
            .any(|g| g.Id == 3 && !g.ResourcesId.is_empty())
    );
    assert!(
        gacha_info
            .GachaInfos
            .iter()
            .any(|g| (g.Id == 4 || g.Id == 5) && !g.ResourcesId.is_empty())
    );
    let detail_resp = gacha::handle_gacha_pool_detail_request(
        &mut h.state,
        GachaPoolDetailRequest { PoolId: 1000011 },
    );
    if let Ok(detail) = detail_resp
        && detail.ErrorCode == Some(ErrorCode::Success)
        && let Some(pool) = detail.GachaPoolDetail
    {
        assert!(!pool.FiveStarRoles.is_empty());
    }

    // 6. EntityPositionRequest (wire 21153 = TraceEntityPosRequest) returns real LevelEntity world position instead of (0,0,0).
    let map8_tp_cfg_id = h
        .state
        .assets
        .tables
        .teleporter
        .items
        .iter()
        .find(|t| t.MapId == 8 && t.TeleportEntityConfigId > 0)
        .expect("map 8 teleporter entity")
        .TeleportEntityConfigId as i32;
    let trace_resp = scene::handle_entity_position_request(
        &mut h.state,
        EntityPositionRequest {
            DungeonInstanceId: 8,
            ConfigId: map8_tp_cfg_id,
        },
    )
    .expect("entity_position");
    assert_eq!(trace_resp.ErrorCode, Some(ErrorCode::Success));
    let pos = trace_resp.Pos.expect("EntityPositionResponse.Pos");
    assert!(pos.X != 0.0 || pos.Y != 0.0 || pos.Z != 0.0);
    h.drain_count();
}

#[test]
fn audit_115_comprehensive_server_fixes() {
    let mut h = TestHarness::new("audit_115", Some(8));
    h.drain_count();

    // 1. PayInfo & MonsterDetection return real Asset table rows.
    let pay_info = minimal::handle_pay_info_request(&mut h.state, PayInfoRequest { Version: Vec::new() })
        .expect("pay_info");
    assert_eq!(pay_info.ErrorCode, Some(ErrorCode::Success));
    assert!(!pay_info.Infos.is_empty(), "PayItem table should populate PayInfoResponse");

    let det_info = minimal::handle_monster_detection_info_request(
        &mut h.state,
        MonsterDetectionInfoRequest { Params: Vec::new() },
    )
    .expect("monster_detection");
    assert!(!det_info.DetectionTarget.is_empty());

    // 2. Chest Drops & DropShowPlan: chest drop 1001 grants real rewards with ShowPlanId > 0 and non-modal chest reason.
    {
        let pcs = &mut h.state.player_components;
        let mut rctx = RewardContext {
            fs: &h.state.fs,
            assets: &h.state.assets,
            sink: &mut h.state.conn,
            basic_comp: &mut pcs.basic,
            inventory_comp: &mut pcs.inventory,
            weapon_comp: &mut pcs.weapon,
            echo_comp: &mut pcs.echo,
            progress_comp: Some(&mut pcs.progress),
        };
        let res = reward::grant_treasure_box_reward(&mut rctx, 1, 1001, 0).expect("chest drop");
        assert!(res.granted_count > 0, "tier override should yield non-empty chest rewards");
    }
    let notifies = h.drain_decoded::<ItemRewardNotify>(ItemRewardNotify::MSG_ID);
    assert!(!notifies.is_empty(), "chest should emit ItemRewardNotify");
    assert_eq!(notifies[0].Reason, reward::CHEST_REWARD_REASON);
    assert!(
        notifies[0]
            .RewardItems
            .values()
            .flat_map(|l| &l.ItemList)
            .any(|ri| ri.ShowPlanId > 0 && ri.Count > 0),
        "non-currency / chest drop items must carry valid DropShowPlan ShowPlanId"
    );

    // 3. EntityGroupComponent index populated from BinData/db.
    assert!(
        !h.state.assets.indexes.entity_groups_by_member.is_empty(),
        "entity_groups_by_member index should contain EntityGroupComponent members"
    );

    // 4. Quest actions: SetPlayerOperationRestriction (15930), CreatePrefab/DestroyPrefab, SummonEntity/DestroySummonedEntities.
    let tpl_id = h
        .state
        .assets
        .tables
        .blueprint_config
        .items
        .iter()
        .find(|b| {
            matches!(
                b.EntityLogic,
                sonoro_gamesv_data::tables::blueprint_config::EntityLogic::Monster
                    | sonoro_gamesv_data::tables::blueprint_config::EntityLogic::Npc
            ) && h.state.assets.find_template_config(&b.BlueprintType).is_some()
        })
        .map(|b| b.BlueprintType.clone())
        .expect("spawnable blueprint with template_config");
    let prefab_id = h
        .state
        .assets
        .tables
        .prefab_config
        .items
        .first()
        .map_or(610_000_000, |p| p.Id);
    let mut events = EventQueue::new();
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        let restriction_action = serde_json::json!({
            "Name": "SetPlayerOperationRestriction",
            "Params": { "RestrictionType": 1, "IsDisable": true }
        });
        execute_action(&mut qctx, &mut cbs, 1, 1, &restriction_action)
            .expect("SetPlayerOperationRestriction");

        let prefab_action = serde_json::json!({
            "Name": "CreatePrefab",
            "Params": { "Config": { "PrefabId": prefab_id }, "VarName": { "Name": "TestPrefab" } }
        });
        execute_action(&mut qctx, &mut cbs, 1, 1, &prefab_action)
            .expect("CreatePrefab");

        let summon_action = serde_json::json!({
            "Name": "SummonEntity",
            "Params": { "SummonEntityConfig": { "TemplateId": tpl_id } }
        });
        execute_action(&mut qctx, &mut cbs, 1, 1, &summon_action)
            .expect("SummonEntity");
    }
    let pushed_ids = h.drain_push_msg_ids();
    assert!(
        pushed_ids.contains(&OperationRestrictionNotify::MSG_ID),
        "SetPlayerOperationRestriction should push OperationRestrictionNotify (15930)"
    );
    assert!(
        pushed_ids.contains(&SummonEntityNotify::MSG_ID),
        "SummonEntity action should spawn into Scene & push SummonEntityNotify"
    );

    // 5. ProgramSpecialProcess, ReadDisplayInfoRequest & LowMemoryChangeSceneFinishRequest compile & execute cleanly.
    let _ = world_puzzle::handle_read_display_info_request(
        &mut h.state,
        &mut events,
        ReadDisplayInfoRequest { DisplayId: 1001 },
    )
    .expect("read_display_info");
    let _ = world_puzzle::handle_low_memory_change_scene_finish_request(
        &mut h.state,
        &mut events,
        LowMemoryChangeSceneFinishRequest {},
    )
    .expect("low_memory_finish");
    assert!(
        !h.drain_push_msg_ids().contains(&LowMemoryChangeSceneStartNotify::MSG_ID),
        "finish should not emit start notify"
    );

    // 6. Phase 5: PhantomFetterRecommend uses PhantomRecommend table for RoleId 1402.
    let fetter_rec = echo::presets::handle_phantom_fetter_recommend_request(
        &mut h.state,
        PhantomFetterRecommendRequest { RoleId: 1402 },
    )
    .expect("phantom_fetter_recommend");
    assert!(!fetter_rec.PhantomFetterRecommendInfos.is_empty());
    assert!(
        fetter_rec.PhantomFetterRecommendInfos[0]
            .PhantomFetterGroupInfos
            .iter()
            .any(|g| g.PhantomFetterGroupId == 4)
    );
    assert!(
        !fetter_rec.PhantomFetterRecommendInfos[0]
            .MainPhantomRecommendInfos
            .is_empty()
    );

    // 7. Phase 5: PrivateChat persistence + TimelineTraceControl multi-step + BossRush & Tower recommends.
    chat::handle_private_chat_request(
        &mut h.state,
        PrivateChatRequest {
            TargetUid: 999999,
            ChatContentType: None,
            Content: b"hello wuwa".to_vec(),
            XboxBlockedPlayerIds: Vec::new(),
        },
    )
    .expect("private_chat");
    let hist = chat::handle_private_chat_history_request(
        &mut h.state,
        PrivateChatHistoryRequest {
            TargetUid: 999999,
            StartIndex: 0,
        },
    )
    .expect("private_chat_history");
    let data = hist.Data.expect("history data");
    assert_eq!(data.TotalNums, 1);
    assert_eq!(data.Chats[0].Content, b"hello wuwa");

    let tc1 = world_puzzle::handle_timeline_trace_control_request(
        &mut h.state,
        TimelineTraceControlRequest {
            EntityId: 4242,
            Forward: true,
        },
    )
    .expect("timeline step 1");
    assert_eq!(tc1.Code, Some(ErrorCode::Success));
    let tc2 = world_puzzle::handle_timeline_trace_control_request(
        &mut h.state,
        TimelineTraceControlRequest {
            EntityId: 4242,
            Forward: true,
        },
    )
    .expect("timeline step 2");
    assert_eq!(tc2.Code, Some(ErrorCode::Success));
    assert_eq!(tc2.ControlPoint, 2);

    let boss_rush = endgame::handle_boss_rush_settlement_request(
        &mut h.state,
        BossRushSettlementRequest {},
    )
    .expect("boss_rush_settlement");
    assert_eq!(boss_rush.ErrorCode, Some(ErrorCode::Success));
    assert!(h.state.player_components.progress.info.get_key_int("bossrush:score") >= 1500);

    let slash_rec = endgame::handle_slash_and_tower_recommend_request(
        &mut h.state,
        SlashAndTowerRecommendRequest { Id: 1 },
    )
    .expect("slash_rec");
    assert!(
        slash_rec.RecommendInfos[0]
            .FormationFirst
            .as_ref()
            .is_some_and(|f| !f.SelectRoles.is_empty())
    );
    let nt_rec = endgame::handle_new_tower_recommend_request(
        &mut h.state,
        NewTowerRecommendRequest {},
    )
    .expect("nt_rec");
    assert!(
        nt_rec
            .NewTowerRecommendData
            .is_some_and(|d| !d.RecommendLevels.is_empty())
    );
    h.drain_count();
}

#[test]
fn audit_116_remaining_conditions_actions_and_item_exchange() {
    let mut h = TestHarness::new("audit_116", Some(8));
    h.drain_count();
    let mut events = EventQueue::new();

    // 1. Trigger skill, music, BvB card & RoverRogue handlers.
    let _ = combat_sync::handle_use_skill_request(
        &mut h.state,
        &mut events,
        UseSkillRequest {
            SkillSingleId: 1502003,
            ..Default::default()
        },
    )
    .expect("use_skill");
    let _ = skin::handle_phantom_music_switch_request(
        &mut h.state,
        &mut events,
        PhantomMusicSwitchRequest { MusicId: 10000001 },
    )
    .expect("music_switch");
    let _ = phantom_battle::handle_phantom_battle_start_request(
        &mut h.state,
        &mut events,
        PhantomBattleStartRequest::default(),
    )
    .expect("pb_start");
    let _ = phantom_battle::handle_phantom_battle_call_card_request(
        &mut h.state,
        &mut events,
        PhantomBattleCallCardRequest {
            EffectUid: 1,
            SelectedCardUid: vec![11, 12, 13],
        },
    )
    .expect("pb_call_card");
    let _ = roguelike::handle_rover_rogue_bless_group_select_request(
        &mut h.state,
        &mut events,
        RoverRogueBlessGroupSelectRequest {
            BlessGroupId: 7,
            ..Default::default()
        },
    )
    .expect("rover_rogue_select");

    // 2. Execute new server-stateful and client-FX quest actions cleanly.
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        let drag_on = serde_json::json!({
            "Name": "ToggleDragActorPlay",
            "Params": { "Config": { "Type": "Enable" } }
        });
        execute_action(&mut qctx, &mut cbs, 1, 1, &drag_on).expect("ToggleDragActorPlay");

        let take_photo = serde_json::json!({
            "Name": "TakePlotPhoto",
            "Params": {}
        });
        execute_action(&mut qctx, &mut cbs, 1, 1, &take_photo).expect("TakePlotPhoto");

        let client_fx = serde_json::json!({
            "Name": "Wait",
            "Params": { "Time": 1 }
        });
        execute_action(&mut qctx, &mut cbs, 1, 1, &client_fx).expect("Wait client action");
    }

    let _ = crate::network::handlers::quest::handle_submit_photo_node_request(
        &mut h.state,
        &mut events,
        sonoro_proto::pb::SubmitPhotoNodeRequest {
            TreeIncId: 0,
            NodeId: 0,
            TreeOwnerId: 0,
            EntityIds: Vec::new(),
        },
    )
    .expect("submit_photo_node");

    // 3. Evaluate remaining inline Condition variants directly.
    {
        let qctx = h.state.quest_context(&mut events);
        let ec = qctx.make_eval_context();
        assert!(eval_single_inline_condition(
            &ec,
            &serde_json::json!({"Type": "CheckFinishLoading", "CheckTarget": {"Type": "AllPlayer"}})
        ));
        assert!(eval_single_inline_condition(
            &ec,
            &serde_json::json!({"Type": "CheckPlayerUseSkill", "CheckSkills": [{"SkillId": 1502003}]})
        ));
        assert!(eval_single_inline_condition(
            &ec,
            &serde_json::json!({"Type": "CheckIsGramophonePlayingMusic", "TargetGramophone": 36000157, "CheckCondition": {"PlayList": [10000001]}})
        ));
        assert!(eval_single_inline_condition(
            &ec,
            &serde_json::json!({"Type": "CheckBVBEvent", "EventName": "WaitForGameBegin"})
        ));
        assert!(eval_single_inline_condition(
            &ec,
            &serde_json::json!({"Type": "CompareCost", "CompareType": "Eq", "Cost": 3})
        ));
        assert!(eval_single_inline_condition(
            &ec,
            &serde_json::json!({"Type": "IsCapableToEvolve", "Cost": 3})
        ));
        assert!(eval_single_inline_condition(
            &ec,
            &serde_json::json!({"Type": "CheckRoverRogueAbilitySelect", "SelectType": "BlessGroup", "IsReceived": true})
        ));
        assert!(eval_single_inline_condition(
            &ec,
            &serde_json::json!({"Type": "CheckIsInDragActorPlay", "IsIn": true})
        ));
        assert!(eval_single_inline_condition(
            &ec,
            &serde_json::json!({"Type": "CheckPhotographCameraParam", "CameraParam": [{"TemplateId": 2}]})
        ));
        assert!(eval_single_inline_condition(
            &ec,
            &serde_json::json!({"Type": "CompareTeammateDie", "Compare": "Eq", "DieCount": 0})
        ));
    }

    // 4. ItemExchangeInfo reflects real table entries + player's exchange count.
    let ex_info = minimal::handle_item_exchange_info_request(
        &mut h.state,
        ItemExchangeInfoRequest {},
    )
    .expect("item_exchange_info");
    assert!(!ex_info.ItemExchangeInfos.is_empty());
    h.drain_count();
}

#[test]
fn audit_117_private_server_multiplayer_chat_ranks_and_cfgsv() {
    let mut h = TestHarness::new("audit_117", Some(8));
    h.drain_count();
    let mut events = EventQueue::new();

    // Create a second registered player account on the same server filesystem & write scores.
    let mut pcs2 =
        crate::network::state::PlayerComponentStorage::init(&h.state.fs, &h.state.assets, 2)
            .expect("init player 2");
    pcs2.basic.info.attributes.name = "PeerTwo".to_string();
    let _ = h.state.fs.write_file(
        "player/2/basic_info",
        &sonoro_gamesv_fs::file_util::serialize_zon(&pcs2.basic.info).unwrap(),
    );
    pcs2.progress.info.set_key_int("role_tower:stage", 12);
    pcs2.progress.info.set_key_int("abyss:room", 6);
    pcs2.progress.info.set_key_int("babel:finish", 1);
    pcs2.progress.info.set_key_int("motor_fight:best_score", 9500);
    pcs2.progress.info.set_key_int("rb:cash", 4200);
    pcs2.progress.info.set_key_int("pinball:kicks", 3);
    pcs2.progress.info.set_key_int("pinball:tower", 4);
    pcs2.progress.save(&h.state.fs).expect("save player 2 progress");

    // Attach CoopService with online PeerTwo (pid=2) & PlayerOne (pid=1).
    let coop = Arc::new(CoopService::new());
    let sender1 = Arc::new(VecCoopSender::default());
    let sender2 = Arc::new(VecCoopSender::default());
    coop.register_online(OnlinePlayer::new(1, sender1, "PlayerOne"));
    coop.register_online(OnlinePlayer::new(2, Arc::clone(&sender2) as Arc<dyn sonoro_gamesv_logic::coop_service::CoopSender>, "PeerTwo"));
    h.state.coop_service = Some(Arc::clone(&coop));

    // 1. World ChannelChat broadcasts to all online players, and PrivateChat delivers live + disk inbox.
    chat::handle_channel_chat_request(
        &mut h.state,
        &mut events,
        ChannelChatRequest {
            Content: b"world hello!".to_vec(),
            ..Default::default()
        },
    )
    .expect("channel chat");
    chat::handle_private_chat_request(
        &mut h.state,
        PrivateChatRequest {
            TargetUid: 2,
            Content: b"pm peer two".to_vec(),
            ..Default::default()
        },
    )
    .expect("private chat");
    let p2_packets = sender2.packets.lock().unwrap();
    assert_eq!(p2_packets.len(), 2, "PeerTwo should receive both world & private ChatNotify");
    drop(p2_packets);

    let pcs2_reloaded =
        sonoro_gamesv_logic::component::player::PlayerProgressComponent::init(&h.state.fs, 2)
            .expect("reload p2 progress");
    assert!(
        !pcs2_reloaded.info.get_key_str("chat:priv:1").is_empty(),
        "Private chat should also persist in TargetUid inbox on disk"
    );

    // 2. Server leaderboards read real multi-player scores from disk + CoopService.
    let rt_rank = endgame::handle_role_tower_rank_request(&mut h.state, RoleTowerRankRequest::default())
        .expect("role tower rank");
    assert_eq!(rt_rank.RankInfo[0].FriendEntries.len(), 1);
    assert_eq!(rt_rank.RankInfo[0].SelfServerEntry.as_ref().unwrap().Rank, 2);

    let abyss_rank = endgame::handle_abyss_rank_list_request(&mut h.state, AbyssRankListRequest::default())
        .expect("abyss rank");
    assert_eq!(abyss_rank.FriendPassData.len(), 1);

    let babel_rank = endgame::handle_babel_tower_rank_list_request(&mut h.state, BabelTowerRankListRequest::default())
        .expect("babel rank");
    assert_eq!(babel_rank.FriendPassData.len(), 1);

    let motor_rank = motor::handle_motor_fight_rank_list_request(&mut h.state, MotorFightRankListRequest::default())
        .expect("motor fight rank");
    assert_eq!(motor_rank.FriendData.len(), 1);

    let rhythm_rank = events_major::handle_rhythm_rank_list_request(&mut h.state, RhythmRankListRequest::default())
        .expect("rhythm rank");
    assert_eq!(rhythm_rank.FriendData.len(), 1);

    let pinball_rank = events_major::handle_pinball_friend_rank_request(&mut h.state, PinballFriendRankRequest::default())
        .expect("pinball rank");
    assert_eq!(pinball_rank.RankData.len(), 1);

    let rb_rank = events_major::handle_racing_bets_rank_request(&mut h.state, RacingBetsRankRequest::default())
        .expect("racing bets rank");
    assert_eq!(rb_rank.PlayerInfo.len(), 1);
    assert_eq!(rb_rank.PlayerInfo[0].Cash, 4200);
    h.drain_count();
}

#[test]
fn audit_114_cross_instance_skip_clears_black_screen_on_scene_loading_finish() {
    use crate::network::handlers::{flow, minimal, scene};
    use sonoro_gamesv_logic::events::Event;
    use sonoro_proto::pb::{
        BlackScreenStatePush, FlowEndRequest, FlowServerSkipNotify, SceneLoadingFinishRequest,
    };

    let mut h = TestHarness::new("audit114", Some(8));
    let mut events = EventQueue::new();

    h.state
        .scene
        .as_mut()
        .unwrap()
        .set_active_flow(9901, 0, 0, "TestCrossInstanceSkip", 1, 1);
    minimal::handle_black_screen_state_push(
        &mut h.state,
        BlackScreenStatePush {
            IsOpen: true,
            BlackScreenReason: b"SkipPlot_TestCrossInstanceSkip_1_1".to_vec(),
            ..Default::default()
        },
    )
    .expect("black screen push");
    assert!(h.state.scene.as_ref().unwrap().client_black_screen_open);

    // Simulate cross-instance transition while skipping active flow.
    {
        let s = h.state.scene.as_mut().unwrap();
        s.clear_active_flow();
        s.pending_transition_instance_id = Some(1529);
    }
    h.state.player_components.scene.last_scene_info.instance_id = 1529;
    let _ = flow::handle_flow_end_request(
        &mut h.state,
        &mut events,
        FlowEndRequest {
            FlowIncId: 9901,
            IsSkip: true,
            ..Default::default()
        },
    )
    .expect("flow end");
    let before_finish = h.drain_push_msg_ids();
    assert!(!before_finish.contains(&FlowServerSkipNotify::MSG_ID));
    assert!(h.state.scene.as_ref().unwrap().client_black_screen_open);

    // Entering the new instance must preserve client_black_screen_open across Scene replacement.
    let mut join_events = EventQueue::new();
    join_events.enqueue(Event::InitialSceneJoin {
        player_id: h.state.player_id,
        map_config_id: 1529,
        instance_id: 1529,
        location: None,
        rotation: None,
        pending_flow: None,
    });
    while let Some(ev) = join_events.dequeue() {
        let mut rt = h.state.as_runtime(&mut events, None);
        sonoro_gamesv_logic::handlers::dispatch_event(&mut rt, ev).expect("dispatch join");
    }
    assert_eq!(h.state.scene.as_ref().unwrap().instance_id, 1529);
    assert!(h.state.scene.as_ref().unwrap().client_black_screen_open);

    scene::handle_scene_loading_finish_request(
        &mut h.state,
        &mut events,
        SceneLoadingFinishRequest::default(),
    )
    .expect("scene loading finish");
    assert!(!h.state.scene.as_ref().unwrap().client_black_screen_open);

    let after_finish = h.drain_push_msg_ids();
    assert!(
        after_finish.contains(&FlowServerSkipNotify::MSG_ID),
        "SceneLoadingFinishRequest must clear pre-transition SkipPlot black screen"
    );
}

#[test]
fn audit_115_lift_initial_pos_dungeon_level_play_npc_priority_and_batch_spawn() {
    use sonoro_proto::enums::{ElevatorState, LiftMoveType};
    use sonoro_proto::pb::{
        ChangeDataLayerFinishRequest, ElevatorMoveNotify, ElevatorStateChangeRequest,
        EntityAddNotify, EnterLevelPlayNotify, JSPatchNotify, MapMarkInfoNotify,
        RoleDevelopConfigRequest, UpdateNodeStatusNotify,
    };

    let mut h = TestHarness::new("audit115", None);
    let mut events = EventQueue::new();

    // Seed many active quests + off-map Jinzhou LevelPlay 200700001 + active tracked quest.
    h.state
        .player_components
        .quest
        .info
        .get_or_add_active_quest(880_000_044)
        .active_nodes
        .push(4);
    h.state
        .player_components
        .quest
        .info
        .get_or_add_active_quest(311_000_000)
        .active_nodes
        .push(5);
    h.state
        .player_components
        .quest
        .info
        .get_or_add_active_quest(151_000_000)
        .active_nodes
        .push(2);
    h.state.player_components.quest.info.tracked_quest_id = 880_000_044;
    h.state
        .player_components
        .quest
        .info
        .progress
        .entered_level_plays
        .push(200_700_001);

    // Enter Instance 1529 cleanly and run SceneLoadingFinishRequest + SpatialSpawnsCheck.
    {
        let mut sc = sonoro_gamesv_logic::scene::Scene::init(&h.state.fs, h.state.player_id, 1529)
            .expect("init scene 1529");
        sc.join_scene_pushed = true;
        sc.deferred_join_sync_pending = true;
        if let Some(p) = sc.instance.players.first_mut() {
            p.location = [-14_610.0, 72_450.0, 5_250.0];
        } else {
            sc.instance.players.push(ScenePlayer {
                id: h.state.player_id,
                group_type: 1,
                location: [-14_610.0, 72_450.0, 5_250.0],
                rotation: [0.0; 3],
            });
        }
        h.state.scene = Some(sc);
    }
    h.drain_count();

    scene::handle_scene_loading_finish_request(
        &mut h.state,
        &mut events,
        SceneLoadingFinishRequest::default(),
    )
    .expect("scene loading finish 1529");
    while let Some(ev) = events.dequeue() {
        let mut rt = h.state.as_runtime(&mut events, None);
        sonoro_gamesv_logic::handlers::dispatch_event(&mut rt, ev)
            .expect("drain spatial spawns in 1529");
    }

    // 1. Dungeon LevelPlay 880000003 (Map 900 PackId 1529) must enter and load DataLayer 850039,
    // while unrelated Map 900 Dungeon LevelPlay 241750000 (PackId 1101008) must NOT enter.
    let qinfo = &h.state.player_components.quest.info;
    assert!(qinfo.progress.entered_level_plays.contains(&880000003));
    assert!(!qinfo.progress.entered_level_plays.contains(&241750000));
    assert!(qinfo.world.loaded_datalayers.contains(&850039));

    // 2. Elevator 880850006 MUST spawn at base Transform (-335.0) so client HoverPoints stay
    // [-335.0, +4365.0], with Floor 2 stored server-side and snapped via CustomSpeed notify.
    let scene_ref = h.state.scene.as_ref().expect("scene 1529");
    let lift_ent = scene_ref
        .find_entity_net_id_by_config_id(880_850_006)
        .and_then(|nid| scene_ref.entity(nid))
        .expect("elevator 880850006 spawned in 1529");
    let lift_net_id = lift_ent.net_id;
    assert_eq!(lift_ent.world_item.lift.map(|l| l.location), Some(2));
    let lift_z = lift_ent.position.expect("lift position").location[2];
    assert!(
        (lift_z - (-335.0)).abs() < 1.0,
        "expected elevator 880850006 base pos Z ~-335.0, got {lift_z}"
    );
    assert!(
        scene_ref.find_entity_net_id_by_config_id(880_850_034).is_some(),
        "NPC 880850034 near spawn must spawn in 1529"
    );
    let cond_eq2: Value = serde_json::from_str(
        r#"{"Type":"CompareLift","EntityId":880850006,"Location":2,"Compare":"Eq"}"#,
    )
    .unwrap();
    let cond_eq1: Value = serde_json::from_str(
        r#"{"Type":"CompareLift","EntityId":880850006,"Location":1,"Compare":"Eq"}"#,
    )
    .unwrap();
    assert!(eval_single_inline_condition(
        &h.state.eval_context(),
        &cond_eq2,
    ));
    assert!(!eval_single_inline_condition(
        &h.state.eval_context(),
        &cond_eq1,
    ));

    // 3. Spatial world spawns must batch EntityAddNotify natively (without JSPatchNotify),
    // spawn lift via CustomSpeed ElevatorMoveNotify, and SceneLoadingFinishRequest must NOT flood active quest nodes.
    let mut adds: Vec<EntityAddNotify> = Vec::new();
    let mut lift_moves: Vec<ElevatorMoveNotify> = Vec::new();
    let mut node_updates: Vec<UpdateNodeStatusNotify> = Vec::new();
    while let Ok(frame) = h.rx.try_recv() {
        if frame.len() < 3 {
            continue;
        }
        if let Ok(msg) = super::Message::decode(&frame[3..]) {
            let id = msg.header.message_id();
            if id == EntityAddNotify::MSG_ID
                && let Ok(v) = <EntityAddNotify as sonoro_proto::wire::PbMessage>::decode(&msg.payload)
            {
                adds.push(v);
            } else if id == ElevatorMoveNotify::MSG_ID
                && let Ok(v) = <ElevatorMoveNotify as sonoro_proto::wire::PbMessage>::decode(&msg.payload)
            {
                lift_moves.push(v);
            } else if id == UpdateNodeStatusNotify::MSG_ID
                && let Ok(v) = <UpdateNodeStatusNotify as sonoro_proto::wire::PbMessage>::decode(&msg.payload)
            {
                node_updates.push(v);
            }
        }
    }
    let total_added: usize = adds.iter().map(|n| n.EntityPbs.len()).sum();
    assert!(
        total_added > 1,
        "expected multiple entities spawned in 1529, got {total_added}"
    );
    assert!(
        adds.iter().any(|n| n.EntityPbs.len() > 1),
        "expected batched EntityAddNotify with multiple EntityPbs per notify, got {} notifies for {total_added} entities",
        adds.len()
    );
    assert!(
        lift_moves.iter().any(|m| {
            m.EntityId == lift_net_id
                && m.Location == 2
                && m.MoveType
                    .as_ref()
                    .and_then(|mt| mt.Type)
                    == Some(LiftMoveType::CustomSpeed)
        }),
        "expected CustomSpeed ElevatorMoveNotify to snap lift 880850006 to floor 2"
    );
    assert!(
        !node_updates
            .iter()
            .any(|u| u.TreeOwnerId == 311_000_000 || u.TreeOwnerId == 151_000_000),
        "SceneLoadingFinishRequest must not flood UpdateNodeStatusNotify across unrelated active quests: {node_updates:?}"
    );

    // 4. ElevatorStateChangeRequest End on same floor must NOT echo ElevatorMoveNotify;
    // Forward to Floor 1 MUST emit ElevatorMoveNotify { Location: 1 }, and End on Floor 1 must not.
    world_puzzle::handle_elevator_state_change_request(
        &mut h.state,
        ElevatorStateChangeRequest {
            EntityId: lift_net_id,
            State: Some(ElevatorState::End),
            TagState: 2,
        },
    )
    .expect("elevator end at floor 2");
    assert!(
        h.drain_decoded::<ElevatorMoveNotify>(ElevatorMoveNotify::MSG_ID)
            .is_empty(),
        "ElevatorState::End must not echo ElevatorMoveNotify back to client"
    );
    world_puzzle::handle_elevator_state_change_request(
        &mut h.state,
        ElevatorStateChangeRequest {
            EntityId: lift_net_id,
            State: Some(ElevatorState::Forward),
            TagState: 1,
        },
    )
    .expect("elevator forward to floor 1");
    let fwd_moves: Vec<ElevatorMoveNotify> = h.drain_decoded(ElevatorMoveNotify::MSG_ID);
    assert_eq!(fwd_moves.len(), 1);
    assert_eq!(fwd_moves[0].Location, 1);

    // 5. Call-the-elevator 880850007 StateChangeBehaviors moves 880850006 back to Floor 2.
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = sonoro_gamesv_logic::helpers::quest_types::ActionCallbacks::default();
        sonoro_gamesv_logic::helpers::quest_actions::apply_entity_state_change(
            &mut qctx,
            &mut cbs,
            880_850_007,
            "关卡.Common.状态.激活",
        )
        .expect("apply 880850007 active state");
        sonoro_gamesv_logic::helpers::quest_actions::apply_entity_state_change(
            &mut qctx,
            &mut cbs,
            880_850_007,
            "关卡.Common.状态.常态",
        )
        .expect("apply 880850007 normal state");
    }
    let call_moves: Vec<ElevatorMoveNotify> = h.drain_decoded(ElevatorMoveNotify::MSG_ID);
    assert_eq!(
        call_moves.len(),
        1,
        "calling elevator 880850007 should emit exactly one ElevatorMoveNotify without duplicate NaN move"
    );
    assert_eq!(call_moves[0].Location, 2);

    // 6. ChangeDataLayerFinishRequest in 1529 must NOT trigger off-map LevelPlay 200700001
    // (Wait -> LevelEventWait key release) or flood active quest notifications.
    crate::network::handlers::inst::handle_change_data_layer_finish_request(
        &mut h.state,
        &mut events,
        ChangeDataLayerFinishRequest { InstId: 1529 },
    )
    .expect("change data layer finish");
    let dl_updates: Vec<UpdateNodeStatusNotify> = h.drain_decoded(UpdateNodeStatusNotify::MSG_ID);
    assert!(
        !dl_updates.iter().any(|u| u.TreeOwnerId == 200_700_001),
        "off-map LevelPlay 200700001 must not tick inside Instance 1529"
    );
    assert!(
        !dl_updates.iter().any(|u| u.TreeOwnerId == 311_000_000),
        "ChangeDataLayerFinishRequest must not flood unrelated quests"
    );

    // 7. TraceQuestRequest Operate=Auto(2) must not steal tracking from active tracked quest,
    // build_map_mark_info_notify deduplicates MarkIds, PhantomFetterRecommend gives 2..=3 entries,
    // and RoleDevelopConfigResponse includes Configs.
    quest::handle_trace_quest_request(
        &mut h.state,
        &mut events,
        TraceQuestRequest {
            QuestId: 311_000_000,
            TraceType: 1,
            Operate: 2,
        },
    )
    .expect("auto trace blocked");
    quest::handle_trace_quest_request(
        &mut h.state,
        &mut events,
        TraceQuestRequest {
            QuestId: 311_000_000,
            TraceType: 1,
            Operate: 0,
        },
    )
    .expect("none-operate auto trace blocked");
    assert_eq!(h.state.player_components.quest.info.tracked_quest_id, 880_000_044);
    for herald_id in [
        100_200_001,
        108_000_001,
        110_800_001,
        110_900_001,
        111_000_001,
        111_100_001,
    ] {
        assert!(
            !activity::is_activity_unlocked(None, &h.state.assets, herald_id),
            "Herald/Newcomer activity {herald_id} must remain locked/disabled"
        );
    }
    let acts = activity::build_activity_list(
        &h.state.assets,
        &h.state.player_components.progress,
        None,
    );
    for herald_id in [
        100_200_001,
        108_000_001,
        110_800_001,
        110_900_001,
        111_000_001,
        111_100_001,
    ] {
        assert!(
            !acts.iter().any(|a| a.Id == herald_id),
            "Herald/Newcomer activity {herald_id} must not appear in build_activity_list"
        );
    }
    let mut show_seen = std::collections::HashSet::new();
    let mm_notify: MapMarkInfoNotify = sonoro_gamesv_logic::handlers::misc::build_map_mark_info_notify(
        &h.state.assets,
        &h.state.player_components.map,
        &h.state.player_components.basic,
        &h.state.player_components.quest,
    );
    assert!(mm_notify.ShowMarkIds.iter().all(|m| show_seen.insert(m.MarkId)));
    let fetter_rec = echo::presets::handle_phantom_fetter_recommend_request(
        &mut h.state,
        PhantomFetterRecommendRequest { RoleId: 1402 },
    )
    .expect("phantom fetter rec");
    let fgroups = &fetter_rec.PhantomFetterRecommendInfos[0].PhantomFetterGroupInfos;
    assert!((2..=3).contains(&fgroups.len()));
    let role_dev = minimal::handle_role_develop_config_request(
        &mut h.state,
        RoleDevelopConfigRequest::default(),
    )
    .expect("role develop config");
    assert!(role_dev.Configs.is_some());

    // Also verify EnterLevelPlayNotify for 880000003 + batched spawn preserves JSPatch source map call.
    h.state.scene.as_mut().unwrap().entities.clear();
    let rt = h.state.as_runtime(&mut events, None);
    let sc = rt.scene.as_mut().unwrap();
    let handles = vec![
        entity_cmd::spawn_with_location_and_progress(
            rt.events,
            sc,
            rt.fs,
            rt.assets,
            rt.sink,
            rt.basic_comp,
            880_850_006,
            Some(false),
            Some(false),
            Some(900),
            None,
            true,
            &rt.progress_comp.info,
            false,
            true,
        )
        .unwrap()
        .unwrap(),
        entity_cmd::spawn_with_location_and_progress(
            rt.events,
            sc,
            rt.fs,
            rt.assets,
            rt.sink,
            rt.basic_comp,
            880_000_004,
            Some(false),
            Some(false),
            Some(900),
            None,
            true,
            &rt.progress_comp.info,
            false,
            true,
        )
        .unwrap()
        .unwrap(),
    ];
    let batch: Vec<_> = handles
        .iter()
        .zip([880_850_006i64, 880_000_004i64])
        .map(|(&hnd, eid)| (hnd, eid, 900))
        .collect();
    let published = entity_cmd::publish_world_spawn_batch(sc, rt.fs, rt.assets, rt.sink, &batch);
    assert_eq!(published.len(), 2);
    let batch_msg_ids = h.drain_push_msg_ids();
    assert_eq!(
        batch_msg_ids
            .iter()
            .filter(|&&id| id == EntityAddNotify::MSG_ID)
            .count(),
        1
    );
    assert_eq!(
        batch_msg_ids
            .iter()
            .filter(|&&id| id == JSPatchNotify::MSG_ID)
            .count(),
        0
    );
    // Also verify pre-spawn DoInteract registration embeds DynamicInteractInfos into EntityAddNotify
    // without emitting EntityRemoveDynamicInteractNotify flicker on re-sync.
    h.state.scene.as_mut().unwrap().entities.clear();
    h.state
        .scene
        .as_mut()
        .unwrap()
        .dynamic_interact_options
        .clear();
    let rt = h.state.as_runtime(&mut events, None);
    let sc = rt.scene.as_mut().unwrap();
    let dyn_handle = entity_cmd::spawn_with_location_and_progress(
        rt.events,
        sc,
        rt.fs,
        rt.assets,
        rt.sink,
        rt.basic_comp,
        880_000_004,
        Some(false),
        Some(false),
        Some(900),
        None,
        true,
        &rt.progress_comp.info,
        false,
        true,
    )
    .unwrap()
    .unwrap();
    let do_interact_node = sonoro_gamesv_data::lazy_node_store::NodeEntry {
        id: 77,
        parent_id: 1,
        node_type: "ChildQuest".to_string(),
        count: 1,
        reward_id: 0,
        data: serde_json::json!({
            "Condition": {
                "Type": "DoInteract",
                "AddOptions": [{
                    "EntityId": 880_000_004i64,
                    "Option": {
                        "Guid": "audit115-dyn-guid",
                        "TidContent": "TestInteract",
                        "Type": { "Type": "Actions", "Actions": [] }
                    }
                }]
            }
        }),
    };
    quest_engine::push_do_interact_options_for_bt_node_mode(
        sc,
        rt.sink,
        BtType::BtTypeQuest,
        880_000_044,
        &do_interact_node,
        Some(880_000_004),
        false,
    )
    .expect("pre-spawn register dynamic interact");
    let published_dyn =
        entity_cmd::publish_world_spawn_batch(sc, rt.fs, rt.assets, rt.sink, &[(dyn_handle, 880_000_004, 900)]);
    assert_eq!(published_dyn.len(), 1);
    let dyn_adds: Vec<EntityAddNotify> = h.drain_decoded(EntityAddNotify::MSG_ID);
    let dyn_pb = dyn_adds
        .iter()
        .flat_map(|n| n.EntityPbs.iter())
        .find(|pb| pb.Id == dyn_handle.net_id)
        .expect("EntityPb in EntityAddNotify");
    let embedded_dyn = dyn_pb.ComponentPbs.iter().any(|c| {
        matches!(
            &c.ComponentPb,
            Some(EntityComponentPbComponentPbOneof::InteractComponent(ic))
                if ic
                    .DynamicInteractInfos
                    .iter()
                    .any(|di| di.OptionGuid == b"audit115-dyn-guid")
        )
    });
    assert!(
        embedded_dyn,
        "EntityAddNotify must embed DynamicInteractInfo synchronously in InteractComponentPb"
    );

    let rt = h.state.as_runtime(&mut events, None);
    let sc = rt.scene.as_mut().unwrap();
    quest_engine::push_do_interact_options_for_bt_node_mode(
        sc,
        rt.sink,
        BtType::BtTypeQuest,
        880_000_044,
        &do_interact_node,
        Some(880_000_004),
        true,
    )
    .expect("idempotent dynamic interact resync");
    let resync_msg_ids = h.drain_push_msg_ids();
    assert!(
        !resync_msg_ids.contains(&EntityRemoveDynamicInteractNotify::MSG_ID),
        "idempotent DoInteract sync must not emit EntityRemoveDynamicInteractNotify"
    );
    assert!(
        !resync_msg_ids.contains(&EntityAddDynamicInteractNotify::MSG_ID),
        "idempotent DoInteract sync must not duplicate EntityAddDynamicInteractNotify"
    );
    let _ = EnterLevelPlayNotify::MSG_ID;
}

#[test]
fn audit_116_join_scene_and_quest_entity_spawn_attach_dynamic_interact_infos() {
    let mut h = TestHarness::new("audit116", Some(8));
    let mut events = EventQueue::new();

    {
        let info = &mut h.state.player_components.quest.info;
        info.active_quests.push(sonoro_gamesv_fs::quest_info::ActiveQuest {
            quest_id: 152_750_013,
            active_nodes: vec![2],
            finished_nodes: Vec::new(),
            killed_entities: Vec::new(),
        });
    }

    // Simulate EnterGame sync_on_login spawning quest target entities prior to JoinSceneNotify.
    {
        let mut qctx = h.state.quest_context(&mut events);
        sonoro_gamesv_logic::helpers::quest_actions::ensure_quest_entity_spawned(
            &mut qctx,
            152_750_020,
        );
        if let Some(sc) = qctx.scene.as_deref_mut() {
            sc.instance.players.push(ScenePlayer {
                id: 1,
                group_type: 1,
                location: [305_050.0, 127_199.0, 4_895.0],
                rotation: [0.0; 3],
            });
        }
    }
    let _ = h.drain_push_msg_ids();

    scene_logic::notify_join_scene(
        None,
        &mut events,
        &h.state.fs,
        &h.state.assets,
        &mut h.state.conn,
        1,
        &mut h.state.player_components.scene,
        &h.state.player_components.basic,
        &mut h.state.player_components.role,
        &mut h.state.player_components.weapon,
        &mut h.state.player_components.motor,
        &mut h.state.player_components.echo,
        &mut h.state.player_components.inventory,
        &mut h.state.player_components.map,
        &h.state.player_components.quest,
        &h.state.player_components.progress,
        h.state.scene.as_mut().unwrap(),
        &mut h.state.buff_timers,
    )
    .expect("notify_join_scene");

    let join_notifies: Vec<JoinSceneNotify> = h.drain_decoded(JoinSceneNotify::MSG_ID);
    assert_eq!(join_notifies.len(), 1);
    let aoi_ents = &join_notifies[0]
        .SceneInfo
        .as_ref()
        .expect("SceneInfo")
        .AoiData
        .as_ref()
        .expect("AoiData")
        .Entities;
    let npc_pb = aoi_ents
        .iter()
        .find(|e| e.ConfigId == 152_750_020)
        .expect("NPC 152750020 in JoinSceneNotify");
    let has_join_dyn = npc_pb.ComponentPbs.iter().any(|c| {
        matches!(
            &c.ComponentPb,
            Some(EntityComponentPbComponentPbOneof::InteractComponent(ic))
                if ic
                    .DynamicInteractInfos
                    .iter()
                    .any(|di| di.OptionGuid == b"60011bf2c6c944dfb768850e90548d0b")
        )
    });
    assert!(
        has_join_dyn,
        "JoinSceneNotify must embed quest NPC DynamicInteractInfo inside InteractComponentPb"
    );

    // After JoinSceneNotify, ensure_quest_entity_spawned for 880000345 must also register & sync its DoInteract option.
    h.state
        .player_components
        .quest
        .info
        .active_quests
        .push(sonoro_gamesv_fs::quest_info::ActiveQuest {
            quest_id: 880_000_044,
            active_nodes: vec![4],
            finished_nodes: Vec::new(),
            killed_entities: Vec::new(),
        });
    {
        let mut qctx = h.state.quest_context(&mut events);
        sonoro_gamesv_logic::helpers::quest_actions::ensure_quest_entity_spawned(
            &mut qctx,
            880_000_345,
        );
    }
    let dyn_notifies: Vec<EntityAddDynamicInteractNotify> =
        h.drain_decoded(EntityAddDynamicInteractNotify::MSG_ID);
    assert!(
        dyn_notifies
            .iter()
            .any(|n| n.OptionGuid == b"089ae92a86984afcbb6f230705750e25"),
        "post-join quest entity spawn must emit EntityAddDynamicInteractNotify for 880000345"
    );

    // Subsequent on_scene_loading_finish must preserve dynamic interact options idempotently.
    {
        let mut qctx = h.state.quest_context(&mut events);
        quest_engine::on_scene_loading_finish(&mut qctx).expect("on_scene_loading_finish");
    }
    let scene_ref = h.state.scene.as_ref().unwrap();
    assert!(
        scene_ref
            .find_dynamic_interact_option("60011bf2c6c944dfb768850e90548d0b")
            .is_some()
            && scene_ref
                .find_dynamic_interact_option("089ae92a86984afcbb6f230705750e25")
                .is_some(),
        "dynamic interact options must remain registered after scene loading finish"
    );
}

#[test]
fn audit_117_scene_loading_finish_defers_spatial_spawns_and_skips_duplicate_login_sync() {
    let mut h = TestHarness::new("audit117", Some(8));
    h.state
        .player_components
        .quest
        .info
        .progress
        .entered_level_plays
        .push(200_700_001);
    {
        let sc = h.state.scene.as_mut().unwrap();
        sc.join_scene_pushed = true;
        sc.deferred_join_sync_pending = true;
        sc.login_world_synced = true;
        sc.instance.players.push(ScenePlayer {
            id: 1,
            group_type: 1,
            location: [305_050.0, 127_199.0, 4_895.0],
            rotation: [0.0; 3],
        });
    }
    let _ = h.drain_push_msg_ids();

    let req_msg = crate::network::message::Message {
        header: crate::network::message::Header::Request(crate::network::message::RequestHeader {
            seq_no: 1,
            rpc_id: 77,
            msg_id: SceneLoadingFinishRequest::MSG_ID,
        }),
        payload: sonoro_proto::PbMessage::encode_to_vec(&SceneLoadingFinishRequest::default()),
    };
    crate::network::handlers::dispatch_message(&mut h.state, &req_msg)
        .expect("dispatch SceneLoadingFinishRequest");

    let push_ids = h.drain_push_msg_ids();
    assert!(
        !push_ids.contains(&BehaviorTreeInfoNotify::MSG_ID),
        "initial login SceneLoadingFinishRequest must not duplicate LevelPlay BehaviorTreeInfoNotify"
    );
    assert!(
        !push_ids.contains(&EntityAddNotify::MSG_ID),
        "live SceneLoadingFinishRequest must defer SpatialSpawnsCheck instead of flooding EntityAddNotify ahead of mask4 RPCs"
    );

    let now_ms = sonoro_gamesv_logic::scene::now_millis();
    let sc = h.state.scene.as_mut().unwrap();
    assert!(!sc.login_world_synced);
    assert!(sc.deferred_post_load_sync_at_ms.is_some());
    assert!(sc.is_post_load_sync_pending(now_ms));
    assert_eq!(sc.take_due_deferred_post_load_sync(now_ms), None);
    assert!(sc.take_due_deferred_post_load_sync(now_ms + 1_000).is_some());
    assert!(sc.deferred_post_load_sync_at_ms.is_none());
    assert!(sc.deferred_spatial_spawns_at_ms.is_some());
    assert!(!sc.take_due_deferred_spatial_spawns(now_ms));
    assert!(!sc.take_due_deferred_spatial_spawns(now_ms + 500));
    assert!(sc.take_due_deferred_spatial_spawns(now_ms + 1_500));
    assert!(sc.deferred_spatial_spawns_at_ms.is_none());
}

#[test]
fn audit_118_issue3_prologue_open_system_reach_area_flow_skip_echo_and_collectibles() {
    use sonoro_proto::pb::{
        EntityInteractRequest, EntityRemoveNotify, FlowEndRequest, FlowServerSkipNotify,
        FlowShowEntityNotify,
    };

    let mut h = TestHarness::new("audit118", Some(8));
    let mut events = EventQueue::new();

    // 1. OpenSystemFunction systems remain locked on a fresh account even when OpenConditionId == 0.
    {
        let eval_ctx = h.state.eval_context();
        assert!(condition_helper_is_open(&eval_ctx, 10001));
        for gated_id in [10007, 10031, 10036, 10001003] {
            assert!(
                !condition_helper_is_open(&eval_ctx, gated_id),
                "system {gated_id} should stay locked before OpenSystemFunction action"
            );
        }
    }
    assert!(h.state.player_components.quest.info.unlock_system(10036));
    assert!(condition_helper_is_open(&h.state.eval_context(), 10036));

    // 2. Quest 139000025 node 19 completion advances to ParallelSelect 23 (child node 4), not node 21.
    quest_engine::tree::activate_quest(&mut h.state.quest_context(&mut events), 139_000_025, false)
        .expect("activate 139000025");
    {
        let sc = h.state.scene.as_mut().unwrap();
        sc.set_active_flow(1, 139_000_025, 19, "剧情_新主线_CE版_序章", 1, 1);
    }
    quest_engine::on_flow_end_with_options(
        &mut h.state.quest_context(&mut events),
        1,
        &BTreeMap::new(),
        true,
    )
    .expect("finish node 19 flow");
    let aq_prologue = h
        .state
        .player_components
        .quest
        .info
        .find_active_quest(139_000_025)
        .expect("prologue remains active");
    assert!(aq_prologue.is_node_finished(19));
    assert!(
        aq_prologue.is_node_active(4) || aq_prologue.is_node_active(23),
        "expected node 19 to advance into ParallelSelect 23 / child 4, got active={:?}",
        aq_prologue.active_nodes
    );
    assert!(
        !aq_prologue.is_node_active(21),
        "node 19 must not jump straight to node 21"
    );

    // 3. Flow skip transitioning directly into another flow still emits FlowServerSkipNotify,
    //    and HideByRangeInFlow's __flow_range hidden group is restored when the flow ends.
    h.drain_count();
    {
        let sc = h.state.scene.as_mut().unwrap();
        sc.set_active_flow(10, 139_000_025, 4, "FlowA", 1, 1);
        sc.client_black_screen_open = true;
        sc.enqueue_pending_flow(139_000_025, 4, "FlowB", 2, 1);
    }
    let hide_range_act: Value = serde_json::from_str(
        r#"{"Name":"HideByRangeInFlow","Params":{"Center":{"X":0,"Y":0,"Z":0},"Radius":500,"EntityIds":[139800002]}}"#,
    )
    .unwrap();
    execute_action(
        &mut h.state.quest_context(&mut events),
        &mut ActionCallbacks::default(),
        139_000_025,
        4,
        &hide_range_act,
    )
    .expect("HideByRangeInFlow");
    assert!(
        h.state
            .player_components
            .quest
            .info
            .world
            .hidden_groups
            .iter()
            .any(|g| g.group_key == "__flow_range")
    );
    let _ = h.drain_count();

    crate::network::handlers::flow::handle_flow_end_request(
        &mut h.state,
        &mut events,
        FlowEndRequest {
            FlowIncId: 10,
            OptionInfos: BTreeMap::new(),
            IsSkip: true,
            ..Default::default()
        },
    )
    .expect("chained skip flow end");
    let push_ids = h.drain_push_msg_ids();
    assert!(
        push_ids.contains(&FlowServerSkipNotify::MSG_ID),
        "chained SkipPlot transition must emit FlowServerSkipNotify to clear FadeOutScreen"
    );
    assert!(
        !h.state
            .player_components
            .quest
            .info
            .world
            .hidden_groups
            .iter()
            .any(|g| g.group_key == "__flow_range"),
        "__flow_range must be cleared on flow end/skip"
    );
    assert!(
        push_ids.contains(&FlowShowEntityNotify::MSG_ID),
        "restoring __flow_range should push FlowShowEntityNotify"
    );
    assert!(
        !h.state
            .player_components
            .quest
            .info
            .world
            .hidden_entities
            .contains(&139_800_002),
        "restoring __flow_range must remove hidden entities mark"
    );

    // 4. ReachArea uses true 3D sphere even when Range > 3000 (node 13 vs node 140).
    let qnodes_139 = h
        .state
        .assets
        .quest_nodes
        .get_owner_nodes(139_000_025)
        .expect("139000025 nodes");
    let node13 = qnodes_139.iter().find(|n| n.id == 13).expect("node 13");
    let cond13 = node13
        .data
        .get("Condition")
        .and_then(|v| v.as_object())
        .expect("node 13 Condition");
    assert!(
        !quest_engine::triggers::matches_reach_area_pub(
            &mut h.state.quest_context(&mut events),
            139_000_025,
            &node13.data,
            cond13,
            [-114_191.45, 71_894.34, 13_479.53],
        ),
        "node 13 must not trigger 84m vertically above Z=5077 outside 3D sphere"
    );
    assert!(quest_engine::triggers::matches_reach_area_pub(
        &mut h.state.quest_context(&mut events),
        139_000_025,
        &node13.data,
        cond13,
        [-110_030.0, 73_280.0, 5_200.0],
    ));

    // 5. VisionCapture Disabled=true suppresses drop/phantom, while invalid level VisionCaptureId
    //    (139800002 -> 391090005) falls back to template ID present in CalabashDevelopReward (390077021).
    let (disabled_mob_nid, fallback_boss_nid) = {
        let mut s1 = EntityComponentStorage::new(
            0,
            ConfigComponent {
                camp: 1,
                config_id: 310_000_578,
                config_type: ConfigType::Level,
                entity_type: EntityType::Monster,
                state: EntityState::Default,
            },
        );
        s1.position = Some(PositionComponent {
            location: [0.0; 3],
            rotation: [0.0; 3],
        });
        let mut s2 = EntityComponentStorage::new(
            0,
            ConfigComponent {
                camp: 1,
                config_id: 139_800_002,
                config_type: ConfigType::Level,
                entity_type: EntityType::Monster,
                state: EntityState::Default,
            },
        );
        s2.position = Some(PositionComponent {
            location: [100.0, 200.0, 300.0],
            rotation: [0.0; 3],
        });
        let sc = h.state.scene.as_mut().unwrap();
        let e1 = sc.spawn(s1).net_id;
        let e2 = sc.spawn(s2).net_id;
        (e1, e2)
    };
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut lp_ctx = level_play::LevelPlayContext::from_quest_ctx(&mut qctx).expect("lp ctx");
        level_play::on_entity_killed(&mut lp_ctx, disabled_mob_nid, Some(310_000_578))
            .expect("kill disabled mob");
    }
    assert!(
        !h.state
            .scene
            .as_ref()
            .unwrap()
            .entities
            .iter()
            .any(|e| e.world_item.monster_capture.is_some()),
        "Disabled VisionCaptureComponent must not spawn an Echo phantom"
    );

    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut lp_ctx = level_play::LevelPlayContext::from_quest_ctx(&mut qctx).expect("lp ctx");
        level_play::on_entity_killed(&mut lp_ctx, fallback_boss_nid, Some(139_800_002))
            .expect("kill 139800002");
    }
    let phantom = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .entities
        .iter()
        .find_map(|e| e.world_item.monster_capture.as_ref())
        .expect("139800002 should spawn Echo phantom using valid template VisionCaptureId");
    assert_eq!(phantom.monster_id, 39_0077_021);

    // 6. Collectible interaction (Collect106 102001084 with RefreshComponent) removes entity from scene,
    //    sets cooldown, and does not stick permanently in hidden_entities.
    let collect_nid = {
        let mut s = EntityComponentStorage::new(
            0,
            ConfigComponent {
                camp: 2,
                config_id: 102_001_084,
                config_type: ConfigType::Level,
                entity_type: EntityType::SceneItem,
                state: EntityState::Default,
            },
        );
        s.position = Some(PositionComponent {
            location: [0.0; 3],
            rotation: [0.0; 3],
        });
        h.state.scene.as_mut().unwrap().spawn(s).net_id
    };
    let _ = h.drain_count();
    let resp = scene::handle_entity_interact_request(
        &mut h.state,
        &mut events,
        EntityInteractRequest {
            EntityId: collect_nid,
            OptionIndex: 0,
            ..Default::default()
        },
    )
    .expect("interact collectible");
    assert_eq!(resp.ErrorCode, Some(ErrorCode::Success));
    assert!(h.state.scene.as_ref().unwrap().entity(collect_nid).is_none());
    let removes: Vec<EntityRemoveNotify> = h.drain_decoded(EntityRemoveNotify::MSG_ID);
    assert!(
        removes
            .iter()
            .any(|n| n.RemoveInfos.iter().any(|ri| ri.EntityId == collect_nid))
    );
    assert!(
        !h.state
            .player_components
            .quest
            .info
            .world
            .hidden_entities
            .contains(&102_001_084),
        "repeatable RefreshComponent collectible should use cooldown, not permanent hidden_entities"
    );
}

fn condition_helper_is_open(
    ctx: &sonoro_gamesv_logic::helpers::condition::EvalContext<'_>,
    function_id: i32,
) -> bool {
    sonoro_gamesv_logic::helpers::condition::is_function_open(ctx, function_id)
}

#[test]
fn audit_119_rage_hardness_switch_guard_and_wavesline_gating() {
    use sonoro_proto::pb::{
        HardnessModeChangedRequest, ShortMessageInfoRequest, ShortMessageReadRequest,
        ShortMessageUpdateNotify,
    };

    let mut h = TestHarness::new("audit_119", Some(8));
    let mut events = EventQueue::new();

    // 1. Item 8: spawn + FSM BindBuff drives Rage / 狂暴生效 without hardcoded non-FSM bypass.
    let rage_tag_id = gameplay_tags::id_from_name(
        &h.state.assets.tables.gameplay_tag_remap,
        "功能.功能制作.狂暴生效",
    )
    .expect("rage tag id");

    // 2. Item 8 Step B: Damage with HardnessLv > 0 depletes Rage in Rage state (and triggers FSM
    //    transition 10130 -> 10131 paralysis when Rage hits 0, clearing 70000045 / 狂暴生效), and
    //    builds Hardness in non-rage HardnessMode when Percent > 0.
    let mut boss_props = vec![0i32; 144];
    boss_props[EAttributeType::LifeMax.to_i32() as usize] = 100_000;
    boss_props[EAttributeType::Life.to_i32() as usize] = 100_000;
    boss_props[EAttributeType::RageMax.to_i32() as usize] = 200;
    boss_props[EAttributeType::Rage.to_i32() as usize] = 200;
    boss_props[EAttributeType::HardnessMax.to_i32() as usize] = 500;
    boss_props[EAttributeType::Hardness.to_i32() as usize] = 0;

    let mut boss_attr = AttributeComponent::create_with_modes(&boss_props, 101, 1);
    boss_attr.set_prop(EAttributeType::RageMax, 200);
    boss_attr.set_prop(EAttributeType::Rage, 200);

    let graph = h
        .state
        .assets
        .fsm_graphs
        .get("SM_MB1DaniyaMd00101")
        .expect("SM_MB1DaniyaMd00101 graph");

    let mut boss_storage = EntityComponentStorage::new(
        0,
        ConfigComponent {
            camp: 2,
            config_id: 1,
            config_type: ConfigType::Level,
            entity_type: EntityType::Monster,
            state: EntityState::Default,
        },
    );
    boss_storage.attribute = Some(boss_attr);
    boss_storage.buffs = Some(FightBuffComponent::default());
    boss_storage.logic_state = Some(LogicStateComponent::default());
    boss_storage.tag = Some(TagComponent::default());
    boss_storage.part = Some(PartComponent::default());
    boss_storage.fsm = Some(FsmComponent::from_graph(graph, 0).expect("fsm graph"));

    let boss_nid = h.state.scene.as_mut().unwrap().spawn(boss_storage).net_id;
    let attacker_nid = {
        let mut s = EntityComponentStorage::new(
            0,
            ConfigComponent {
                camp: 1,
                config_id: 1501,
                config_type: ConfigType::Character,
                entity_type: EntityType::Player,
                state: EntityState::Default,
            },
        );
        let mut props = vec![0i32; 144];
        props[EAttributeType::Atk.to_i32() as usize] = 1000;
        props[EAttributeType::LifeMax.to_i32() as usize] = 10_000;
        props[EAttributeType::Life.to_i32() as usize] = 10_000;
        s.attribute = Some(AttributeComponent::create(&props));
        s.buffs = Some(FightBuffComponent::default());
        h.state.scene.as_mut().unwrap().spawn(s).net_id
    };

    // Give the boss an active hate target so SM_Common 10131 does not immediately de-aggro back to 10130.
    {
        let sc = h.state.scene.as_mut().unwrap();
        sc.update_fsm_hate_target(boss_nid, true);
        sc.set_fsm_encounter_target(boss_nid, Some(attacker_nid))
            .expect("set encounter target");
    }

    // Verify entity spawn did NOT hardcode non-FSM Buff 70000045 before FSM wake runs.
    assert!(
        !h.state
            .scene
            .as_ref()
            .unwrap()
            .entity(boss_nid)
            .unwrap()
            .tag
            .as_ref()
            .unwrap()
            .has_tag(&h.state.assets.tables.gameplay_tag_parent, rage_tag_id),
        "Spawn must let FSM apply 狂暴生效 instead of hardcoding it pre-FSM"
    );

    // Flush initial FSM BindBuff (10130 -> 70000045 -> grants 狂暴生效) via Event::FsmWake.
    let now_ms = 1_000_000i64;
    events.enqueue(Event::FsmWake {
        entity_id: 0,
        now_ms,
    });
    crate::network::connection::drain_event_queue_best_effort(&mut events, &mut h.state);

    let boss_has_rage_buff = {
        let sc = h.state.scene.as_ref().unwrap();
        let st = sc.entity(boss_nid).unwrap();
        st.buffs
            .as_ref()
            .unwrap()
            .get_by_buff_id(70_000_045)
            .is_some()
    };
    assert!(
        boss_has_rage_buff,
        "FSM initial state 10130 must apply BindBuff 70000045 -> 狂暴生效"
    );

    let dmg = Damage {
        Id: 999_001,
        CalculateType: 0,
        Type: 1,
        FormulaType: 0,
        RateLv: vec![10_000],
        HardnessLv: vec![120],
        ..Default::default()
    };
    let req = DamageExecuteRequest {
        DamageId: 999_001,
        SkillLevel: 1,
        AttackerEntityId: attacker_nid,
        TargetEntityId: boss_nid,
        ..Default::default()
    };
    let mut pack = Vec::new();
    damage_helper::damage_entity(
        &mut pack,
        &req,
        &dmg,
        &h.state.assets,
        h.state.scene.as_mut().unwrap(),
        Some(&mut h.state.buff_timers),
    );
    let rage_after_one = attributes::get_attr_value(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .entity(boss_nid)
            .unwrap()
            .attribute
            .as_ref()
            .unwrap(),
        EAttributeType::Rage,
    );
    assert_eq!(rage_after_one, 80, "120 HardnessLv hit should reduce 200 Rage to 80");

    damage_helper::damage_entity(
        &mut pack,
        &req,
        &dmg,
        &h.state.assets,
        h.state.scene.as_mut().unwrap(),
        Some(&mut h.state.buff_timers),
    );
    let rage_after_two = attributes::get_attr_value(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .entity(boss_nid)
            .unwrap()
            .attribute
            .as_ref()
            .unwrap(),
        EAttributeType::Rage,
    );
    assert_eq!(rage_after_two, 0, "Second hit clamps Rage at 0");

    // Wake FSM -> sets pending transition 10130 -> 10131; client confirm commits paralysis and drops 70000045.
    events.enqueue(Event::FsmWake {
        entity_id: 0,
        now_ms: now_ms + 100,
    });
    crate::network::connection::drain_event_queue_best_effort(&mut events, &mut h.state);
    {
        let pending = h
            .state
            .scene
            .as_ref()
            .unwrap()
            .entity(boss_nid)
            .unwrap()
            .fsm
            .as_ref()
            .unwrap()
            .runtime_nodes
            .iter()
            .find(|r| r.fsm_id == 10129)
            .and_then(|r| r.pending_to);
        assert_eq!(pending, Some(10131), "Rage=0 must initiate transition 10130 -> 10131");
    }
    let confirm_resp = crate::network::handlers::fsm::handle_change_state_confirm_request(
        &mut h.state,
        &mut events,
        Some(&sonoro_proto::pb::CombatCommon {
            EntityId: boss_nid,
            ..Default::default()
        }),
        &mut pack,
        sonoro_proto::pb::ChangeStateConfirmRequest {
            FsmId: 10129,
            State: 10131,
            ..Default::default()
        },
    );
    assert_eq!(confirm_resp.State, 10132);
    crate::network::connection::drain_event_queue_best_effort(&mut events, &mut h.state);

    let sc = h.state.scene.as_ref().unwrap();
    let st = sc.entity(boss_nid).unwrap();
    assert!(
        st.buffs
            .as_ref()
            .unwrap()
            .get_by_buff_id(70_000_045)
            .is_none()
            && !st
                .tag
                .as_ref()
                .unwrap()
                .has_tag(&h.state.assets.tables.gameplay_tag_parent, rage_tag_id),
        "Paralyzed state 10131 must drop BindBuff 70000045 and 狂暴生效 tag"
    );

    // Non-rage Hardness buildup when HardnessModeChangedRequest sets an active HardnessModeId (1 = Percent 10000).
    let hp_resp = crate::network::handlers::world_puzzle::handle_hardness_mode_changed_request(
        &mut h.state,
        HardnessModeChangedRequest {
            EntityId: boss_nid,
            HardnessModeId: 1,
        },
    )
    .expect("HardnessModeChangedRequest");
    assert_eq!(hp_resp.ErrorCode, Some(ErrorCode::Success));
    damage_helper::damage_entity(
        &mut pack,
        &req,
        &dmg,
        &h.state.assets,
        h.state.scene.as_mut().unwrap(),
        Some(&mut h.state.buff_timers),
    );
    let hardness_after = attributes::get_attr_value(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .entity(boss_nid)
            .unwrap()
            .attribute
            .as_ref()
            .unwrap(),
        EAttributeType::Hardness,
    );
    assert_eq!(hardness_after, 120, "Active HardnessModeId=1 builds 120 Hardness");

    // 3. Item 3 (Opsi 1): 139000025 Guide 10043/10044 waits when >= 2 roles exist, auto-completes if < 2 roles.
    let owner_nodes = h
        .state
        .assets
        .quest_nodes
        .get_owner_nodes(quest_engine::PROLOGUE_QUEST_ID)
        .expect("139000025 nodes");
    let single_node = owner_nodes
        .iter()
        .find(|n| {
            n.node_type == "ChildQuest"
                && n.data
                    .get("Condition")
                    .and_then(|c| c.get("GuideGroupId"))
                    .and_then(|v| v.as_i64())
                    == Some(10043)
        })
        .cloned()
        .expect("139000025 Guide 10043 child node");
    {
        let sc = h.state.scene.as_mut().unwrap();
        sc.formation_info.cur_formation = 0;
        sc.formation_info.formations[0] = Formation {
            cur_role: 1501,
            name: None,
            roles: [
                Some(FormationRole {
                    role_id: 1501,
                    entity_id: attacker_nid,
                    on_stage_without_control: false,
                }),
                None,
                None,
            ],
        };
    }
    let auto_single = quest_engine::triggers::eval_child_condition_auto(
        &h.state.quest_context(&mut events),
        quest_engine::PROLOGUE_QUEST_ID,
        &single_node,
    );
    assert!(
        auto_single,
        "139000025 switch-role tutorial must auto-complete when active party has < 2 roles"
    );
    {
        let sc = h.state.scene.as_mut().unwrap();
        sc.formation_info.formations[0].roles[1] = Some(FormationRole {
            role_id: 1402,
            entity_id: attacker_nid + 1,
            on_stage_without_control: false,
        });
    }
    let auto_multi = quest_engine::triggers::eval_child_condition_auto(
        &h.state.quest_context(&mut events),
        quest_engine::PROLOGUE_QUEST_ID,
        &single_node,
    );
    assert!(
        !auto_multi,
        "139000025 switch-role tutorial should remain active when party has >= 2 roles"
    );

    // 4. WavesLine ShortMessage gating: empty before triggers, unlocks only triggered message.
    let initial_sm = crate::network::handlers::qol::handle_short_message_info_request(
        &mut h.state,
        ShortMessageInfoRequest::default(),
    )
    .expect("short message info");
    assert!(
        initial_sm.ShortMessageInfos.is_empty(),
        "Fresh account must start with 0 WavesLine messages unlocked"
    );

    let send_msg_act: Value = serde_json::from_str(
        r#"{"Name":"PhoneSystemInteract","Params":{"InteractType":{"Type":"SendPhoneMessage","PhoneRecordActionConfig":{"PhoneMessageId":30015}}}}"#,
    )
    .unwrap();
    let _ = h.drain_count();
    execute_action(
        &mut h.state.quest_context(&mut events),
        &mut ActionCallbacks::default(),
        196_700_003,
        2,
        &send_msg_act,
    )
    .expect("SendPhoneMessage");

    let updates: Vec<ShortMessageUpdateNotify> = h.drain_decoded(ShortMessageUpdateNotify::MSG_ID);
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0].Adds.len(), 1);
    assert_eq!(updates[0].Adds[0].ConfigId, 30015);
    assert!(
        !h.state
            .player_components
            .quest
            .info
            .progress
            .read_phone_messages
            .contains(&30015),
        "SendPhoneMessage must unlock without prematurely marking the message read"
    );

    let after_unlock = crate::network::handlers::qol::handle_short_message_info_request(
        &mut h.state,
        ShortMessageInfoRequest::default(),
    )
    .expect("short message info after unlock");
    assert_eq!(after_unlock.ShortMessageInfos.len(), 1);
    assert_eq!(after_unlock.ShortMessageInfos[0].ConfigId, 30015);
    assert!(!after_unlock.ShortMessageInfos[0].IsRead);

    let read_resp = crate::network::handlers::qol::handle_short_message_read_request(
        &mut h.state,
        &mut events,
        ShortMessageReadRequest { ConfigId: 30015 },
    )
    .expect("read short message");
    assert_eq!(read_resp.ErrCode, Some(ErrorCode::Success));
    assert!(
        h.state
            .player_components
            .quest
            .info
            .progress
            .read_phone_messages
            .contains(&30015)
    );

    let del_msg_act: Value = serde_json::from_str(
        r#"{"Name":"PhoneSystemInteract","Params":{"InteractType":{"Type":"DeletePhoneMessage","PhoneMessageId":30015}}}"#,
    )
    .unwrap();
    let _ = h.drain_count();
    execute_action(
        &mut h.state.quest_context(&mut events),
        &mut ActionCallbacks::default(),
        196_700_003,
        2,
        &del_msg_act,
    )
    .expect("DeletePhoneMessage");
    let del_updates: Vec<ShortMessageUpdateNotify> = h.drain_decoded(ShortMessageUpdateNotify::MSG_ID);
    assert_eq!(del_updates.len(), 1);
    assert_eq!(del_updates[0].Removes, vec![30015]);
    let after_del = crate::network::handlers::qol::handle_short_message_info_request(
        &mut h.state,
        ShortMessageInfoRequest::default(),
    )
    .expect("short message info after delete");
    assert!(after_del.ShortMessageInfos.is_empty());
}

#[test]
fn audit_120_tune_break_elite_regen_and_active_flow_collectibles() {
    use crate::network::handlers::damage as net_damage;
    use crate::network::handlers::scene as net_scene;
    use sonoro_gamesv_data::tables::damage::Damage;
    use sonoro_gamesv_logic::component::entity::{
        AttributeComponent, ConfigComponent, FightBuffComponent, FsmComponent, LogicStateComponent,
        PartComponent, PositionComponent, TagComponent,
        small::{ConfigType, EntityState, EntityType},
    };
    use sonoro_gamesv_logic::events::Event;
    use sonoro_gamesv_logic::helpers::damage as damage_helper;
    use sonoro_gamesv_logic::helpers::gameplay_tags;
    use sonoro_gamesv_logic::helpers::level_play;
    use sonoro_proto::enums::{EAttributeType, ErrorCode};
    use sonoro_proto::pb::{
        AnimalDropRequest, DamageExecuteRequest, EntityInteractRequest, EntityRemoveNotify,
    };

    let mut h = TestHarness::new("audit_120", Some(8));
    let mut events = EventQueue::new();

    // 1. Item #11 (Tune Break): WeaknessBuildUp fill -> Buff 3158 (FullTag) -> IsBreakWeakness
    //    scaling via WeaknessMastery -> ChangeWeakness=1 -> resets buildup & applies Buff 3197 (Elite CD)
    //    which strips 3158 and blocks buildup while CdTag is active.
    let full_tid = gameplay_tags::id_from_name(
        &h.state.assets.tables.gameplay_tag_remap,
        damage_helper::TAG_WEAKNESS_FULL,
    );
    let cd_tid = gameplay_tags::id_from_name(
        &h.state.assets.tables.gameplay_tag_remap,
        damage_helper::TAG_WEAKNESS_CD,
    );

    let attacker_nid = {
        let mut s = EntityComponentStorage::new(
            0,
            ConfigComponent {
                camp: 1,
                config_id: 1402,
                config_type: ConfigType::Character,
                entity_type: EntityType::Player,
                state: EntityState::Default,
            },
        );
        let mut props = vec![0i32; 144];
        props[EAttributeType::Lv.to_i32() as usize] = 10;
        props[EAttributeType::Atk.to_i32() as usize] = 1000;
        props[EAttributeType::LifeMax.to_i32() as usize] = 10_000;
        props[EAttributeType::Life.to_i32() as usize] = 10_000;
        props[EAttributeType::BreakWeaknessRatio.to_i32() as usize] = 10_000;
        props[EAttributeType::WeaknessMastery.to_i32() as usize] = 100;
        s.attribute = Some(AttributeComponent::create(&props));
        s.buffs = Some(FightBuffComponent::default());
        h.state.scene.as_mut().unwrap().spawn(s).net_id
    };

    let mut elite_props = vec![0i32; 144];
    elite_props[EAttributeType::Lv.to_i32() as usize] = 5;
    elite_props[EAttributeType::LifeMax.to_i32() as usize] = 100_000;
    elite_props[EAttributeType::Life.to_i32() as usize] = 100_000;
    elite_props[EAttributeType::HardnessMax.to_i32() as usize] = 27_950;
    elite_props[EAttributeType::Hardness.to_i32() as usize] = 0;
    elite_props[EAttributeType::HardnessRecover.to_i32() as usize] = 1_863;
    elite_props[EAttributeType::RageMax.to_i32() as usize] = 26_503;
    elite_props[EAttributeType::Rage.to_i32() as usize] = 26_503;
    elite_props[EAttributeType::WeaknessBuildUpMax.to_i32() as usize] = 10_000;
    elite_props[EAttributeType::WeaknessBuildUp.to_i32() as usize] = 0;

    let elite_graph = h
        .state
        .assets
        .fsm_graphs
        .get("SM_ME1QunJingMd00001_New")
        .expect("Antanke graph");
    let mut elite_storage = EntityComponentStorage::new(
        0,
        ConfigComponent {
            camp: 2,
            config_id: 139_800_002,
            config_type: ConfigType::Level,
            entity_type: EntityType::Monster,
            state: EntityState::Default,
        },
    );
    elite_storage.attribute = Some(AttributeComponent::create_with_modes(&elite_props, 101, 1));
    elite_storage.buffs = Some(FightBuffComponent::default());
    elite_storage.logic_state = Some(LogicStateComponent::default());
    elite_storage.tag = Some(TagComponent::default());
    elite_storage.part = Some(PartComponent::default());
    elite_storage.fsm = Some(FsmComponent::from_graph(elite_graph, 0).expect("fsm graph"));
    let elite_nid = h.state.scene.as_mut().unwrap().spawn(elite_storage).net_id;

    {
        let sc = h.state.scene.as_mut().unwrap();
        sc.update_fsm_hate_target(elite_nid, true);
        sc.set_fsm_encounter_target(elite_nid, Some(attacker_nid))
            .expect("set encounter");
    }
    events.enqueue(Event::FsmWake {
        entity_id: 0,
        now_ms: 1_000_000,
    });
    crate::network::connection::drain_event_queue_best_effort(&mut events, &mut h.state);

    // Item #8 check on Antanke 139800002: initiates conduit 10026 -> 10029, confirms into C白条狂暴 (70000045) + attaches Buff 1102.
    {
        let pending = h
            .state
            .scene
            .as_ref()
            .unwrap()
            .entity(elite_nid)
            .unwrap()
            .fsm
            .as_ref()
            .unwrap()
            .runtime_nodes
            .iter()
            .find(|r| r.fsm_id == 10023)
            .and_then(|r| r.pending_to);
        assert_eq!(pending, Some(10029), "Antanke must initiate 10026 -> 10029 when Rage > 0");
    }
    let mut pack = Vec::new();
    let confirm_elite = crate::network::handlers::fsm::handle_change_state_confirm_request(
        &mut h.state,
        &mut events,
        Some(&sonoro_proto::pb::CombatCommon {
            EntityId: elite_nid,
            ..Default::default()
        }),
        &mut pack,
        sonoro_proto::pb::ChangeStateConfirmRequest {
            FsmId: 10_023,
            State: 10_029,
            ..Default::default()
        },
    );
    assert!(
        confirm_elite.Error.is_none() || confirm_elite.Error.as_ref().is_some_and(|e| e.ErrorCode == Some(ErrorCode::Success)),
        "confirm_elite failed: {confirm_elite:?}"
    );
    crate::network::connection::drain_event_queue_best_effort(&mut events, &mut h.state);
    {
        let sc = h.state.scene.as_ref().unwrap();
        let st = sc.entity(elite_nid).unwrap();
        let buffs = st.buffs.as_ref().unwrap();
        assert!(
            buffs.get_by_buff_id(70_000_045).is_some(),
            "Antanke should enter C白条狂暴 (70000045); confirm={confirm_elite:?}, runtime={:?}, buffs={:?}",
            st.fsm.as_ref().unwrap().runtime_nodes,
            buffs.buffs.iter().map(|b| (b.BuffId, b.IsActive)).collect::<Vec<_>>()
        );
        assert!(buffs.get_by_buff_id(1102).is_some(), "Antanke should receive passive HardnessRecover Buff 1102");
    }

    // While 狂暴生效 (70000045) is active, Buff 1102 periodic tick must NOT recover Hardness.
    let buff_1102 = h.state.assets.tables.buff.get_data_by_id(&1102).unwrap().into_owned();
    sonoro_gamesv_logic::helpers::buff::execute_periodic_with_assets(
        &mut pack,
        elite_nid,
        elite_nid,
        &buff_1102,
        h.state.scene.as_mut().unwrap(),
        &h.state.assets,
    );
    assert_eq!(
        h.state.scene.as_ref().unwrap().entity(elite_nid).unwrap().attribute.as_ref().unwrap().get_current(EAttributeType::Hardness),
        0,
        "Hardness must stay 0 during 狂暴生效"
    );

    // Remove 70000045 (simulating entry into C白条常态) and tick Buff 1102 once: Hardness recovers by 1863 * 0.1 = 186.
    let (elite_handle, rage_handle) = {
        let sc = h.state.scene.as_ref().unwrap();
        let eh = sc.entity_handle(elite_nid).unwrap();
        let rh = sc.entity(elite_nid).unwrap().buffs.as_ref().unwrap().get_by_buff_id(70_000_045).unwrap().HandleId;
        (eh, rh)
    };
    sonoro_gamesv_logic::handlers::buff::remove_buff_from_entity(
        &mut h.state.conn,
        &mut events,
        h.state.scene.as_mut().unwrap(),
        &h.state.assets,
        &mut h.state.buff_timers,
        elite_handle,
        &[rage_handle],
        None,
    );
    sonoro_gamesv_logic::helpers::buff::execute_periodic_with_assets(
        &mut pack,
        elite_nid,
        elite_nid,
        &buff_1102,
        h.state.scene.as_mut().unwrap(),
        &h.state.assets,
    );
    assert_eq!(
        h.state.scene.as_ref().unwrap().entity(elite_nid).unwrap().attribute.as_ref().unwrap().get_current(EAttributeType::Hardness),
        186,
        "Buff 1102 must recover HardnessRecover * Period (1863 * 0.1 = 186) in C白条常态"
    );

    // Pick a real Damage ID with WeaknessLvl from assets (1202004001 -> WeakLv [10400]) + break hit (1000009900)
    let _ = h.drain_count();
    let req_build = DamageExecuteRequest {
        DamageId: 1_202_004_001,
        SkillLevel: 1,
        AttackerEntityId: attacker_nid,
        TargetEntityId: elite_nid,
        ..Default::default()
    };
    let build_resp = net_damage::handle_damage_execute_request(&mut h.state, &mut events, &mut pack, req_build);
    assert_eq!(build_resp.ErrorCode, Some(ErrorCode::Success));
    assert_eq!(build_resp.ChangeWeakness, 0);
    {
        let st = h.state.scene.as_ref().unwrap().entity(elite_nid).unwrap();
        assert_eq!(st.attribute.as_ref().unwrap().get_current(EAttributeType::WeaknessBuildUp), 10_000);
        assert!(st.buffs.as_ref().unwrap().get_by_buff_id(3158).is_some(), "Full WeaknessBuildUp must grant Buff 3158");
        assert!(damage_helper::entity_has_gameplay_tag(st, &h.state.assets, full_tid));
    }

    // Compare normal 1000009900 damage vs IsBreakWeakness=true with WeaknessMastery=100 (2.0x)
    let req_break = DamageExecuteRequest {
        DamageId: 1_000_009_900,
        SkillLevel: 1,
        AttackerEntityId: attacker_nid,
        TargetEntityId: elite_nid,
        IsBreakWeakness: true,
        ..Default::default()
    };
    let break_resp = net_damage::handle_damage_execute_request(&mut h.state, &mut events, &mut pack, req_break);
    assert_eq!(break_resp.ErrorCode, Some(ErrorCode::Success));
    assert_eq!(break_resp.ChangeWeakness, 1, "IsBreakWeakness on FullTag target must return ChangeWeakness=1");
    assert!(break_resp.Damage > 0);
    {
        let st = h.state.scene.as_ref().unwrap().entity(elite_nid).unwrap();
        assert_eq!(st.attribute.as_ref().unwrap().get_current(EAttributeType::WeaknessBuildUp), 0, "Tune Break must reset WeaknessBuildUp to 0");
        assert!(st.buffs.as_ref().unwrap().get_by_buff_id(3158).is_none(), "Cooldown buff 3197 must remove FullTag buff 3158");
        assert!(st.buffs.as_ref().unwrap().get_by_buff_id(3197).is_some(), "Elite monster must enter 6s Tune Break cooldown Buff 3197");
        assert!(damage_helper::entity_has_gameplay_tag(st, &h.state.assets, cd_tid));
    }

    // While Buff 3197 CdTag is active, WeaknessLvl hit must NOT add WeaknessBuildUp
    let cd_hit = Damage {
        Id: 999_120,
        CalculateType: 0,
        Type: 0,
        FormulaType: 0,
        RateLv: vec![1_000],
        WeaknessLvl: vec![5_000],
        ..Default::default()
    };
    let _ = damage_helper::damage_entity(
        &mut pack,
        &DamageExecuteRequest {
            DamageId: 999_120,
            SkillLevel: 1,
            AttackerEntityId: attacker_nid,
            TargetEntityId: elite_nid,
            ..Default::default()
        },
        &cd_hit,
        &h.state.assets,
        h.state.scene.as_mut().unwrap(),
        Some(&mut h.state.buff_timers),
    );
    assert_eq!(
        h.state.scene.as_ref().unwrap().entity(elite_nid).unwrap().attribute.as_ref().unwrap().get_current(EAttributeType::WeaknessBuildUp),
        0,
        "CdTag must prevent WeaknessBuildUp accumulation during cooldown"
    );

    // 2. Item #10: Collect106 (136001964) and Animal028 (136001965) collected cleanly even when active_flow_inc_id != 0
    h.state.scene.as_mut().unwrap().active_flow_inc_id = 42;
    let (plant_nid, lizard_interact_nid, lizard_drop_nid) = {
        let mut s1 = EntityComponentStorage::new(
            0,
            ConfigComponent {
                camp: 2,
                config_id: 136_001_964,
                config_type: ConfigType::Level,
                entity_type: EntityType::SceneItem,
                state: EntityState::Default,
            },
        );
        s1.position = Some(PositionComponent { location: [0.0; 3], rotation: [0.0; 3] });
        let mut s2 = EntityComponentStorage::new(
            0,
            ConfigComponent {
                camp: 6,
                config_id: 136_001_965,
                config_type: ConfigType::Level,
                entity_type: EntityType::Animal,
                state: EntityState::Default,
            },
        );
        s2.position = Some(PositionComponent { location: [10.0; 3], rotation: [0.0; 3] });
        let s3 = s2.clone();
        let sc = h.state.scene.as_mut().unwrap();
        (sc.spawn(s1).net_id, sc.spawn(s2).net_id, sc.spawn(s3).net_id)
    };
    let _ = h.drain_count();
    let r1 = net_scene::handle_entity_interact_request(
        &mut h.state,
        &mut events,
        EntityInteractRequest { EntityId: plant_nid, OptionIndex: 0, ..Default::default() },
    ).expect("Collect106 interact during flow");
    let r2 = net_scene::handle_entity_interact_request(
        &mut h.state,
        &mut events,
        EntityInteractRequest { EntityId: lizard_interact_nid, OptionIndex: 0, ..Default::default() },
    ).expect("Animal028 interact during flow");
    let r3 = net_scene::handle_animal_drop_request(
        &mut h.state,
        &mut events,
        AnimalDropRequest { EntityId: lizard_drop_nid },
    ).expect("Animal028 drop during flow");
    assert_eq!(r1.ErrorCode, Some(ErrorCode::Success));
    assert_eq!(r2.ErrorCode, Some(ErrorCode::Success));
    assert_eq!(r3.ErrorCode, Some(ErrorCode::Success));
    let sc = h.state.scene.as_ref().unwrap();
    assert!(sc.entity(plant_nid).is_none(), "136001964 must be removed from scene during active flow");
    assert!(sc.entity(lizard_interact_nid).is_none(), "136001965 must be removed on interact during active flow");
    assert!(sc.entity(lizard_drop_nid).is_none(), "136001965 must be removed on AnimalDropRequest during active flow");
    let removes: Vec<EntityRemoveNotify> = h.drain_decoded(EntityRemoveNotify::MSG_ID);
    assert!(removes.iter().flat_map(|n| n.RemoveInfos.iter()).any(|ri| ri.EntityId == plant_nid));
    assert!(removes.iter().flat_map(|n| n.RemoveInfos.iter()).any(|ri| ri.EntityId == lizard_interact_nid));
    assert!(removes.iter().flat_map(|n| n.RemoveInfos.iter()).any(|ri| ri.EntityId == lizard_drop_nid));
    assert!(level_play::resolve_entity_config(&h.state.assets, 8, 136_001_965).is_some());
}

#[test]
fn audit_client_log_fixes_lock_hp_guide_chest_and_multiwave() {
    let mut h = TestHarness::new("audit_client_log_fixes", Some(8));
    let mut events = EventQueue::default();
    let _ = h.drain_count();

    // 1. Invulnerability parity + Lock-HP (ExtraEffectID == 16) + duplicate death guard.
    let (atk_net, boss_net) = {
        let mut atk_attr = AttributeComponent::default();
        atk_attr.set_prop(EAttributeType::Atk, 1_000);
        atk_attr.set_prop(EAttributeType::LifeMax, 10_000);
        atk_attr.set_prop(EAttributeType::Life, 10_000);
        let mut atk_s = EntityComponentStorage::new(
            0,
            ConfigComponent {
                camp: 1,
                config_id: 1104,
                config_type: ConfigType::Character,
                entity_type: EntityType::Player,
                state: EntityState::Default,
            },
        );
        atk_s.attribute = Some(atk_attr);

        let mut def_attr = AttributeComponent::default();
        def_attr.set_prop(EAttributeType::LifeMax, 1_000);
        def_attr.set_prop(EAttributeType::Life, 1_000);
        let mut boss_s = EntityComponentStorage::new(
            0,
            ConfigComponent {
                camp: 2,
                config_id: 990_001,
                config_type: ConfigType::Level,
                entity_type: EntityType::Monster,
                state: EntityState::Default,
            },
        );
        boss_s.attribute = Some(def_attr);
        boss_s.buffs = Some(FightBuffComponent::default());
        boss_s.tag = Some(TagComponent::default());
        boss_s.fsm = Some(FsmComponent::from_graph(Arc::new(Graph::default()), 0).unwrap());

        let sc = h.state.scene.as_mut().unwrap();
        sc.spawn_with_net_id(910_101, atk_s).unwrap();
        sc.spawn_with_net_id(910_102, boss_s).unwrap();
        (910_101, 910_102)
    };

    let inv_tag = gameplay_tags::id_from_name(
        &h.state.assets.tables.gameplay_tag_remap,
        "功能.逻辑状态标识.无敌",
    )
    .unwrap_or(1_918_148_596);
    h.state
        .scene
        .as_mut()
        .unwrap()
        .entity_mut(boss_net)
        .unwrap()
        .tag
        .as_mut()
        .unwrap()
        .add_tag(inv_tag, 1);

    let mut dmg_cfg = Damage {
        Id: 910_001,
        FormulaType: 0,
        CalculateType: 0,
        ImmuneType: 0,
        RelatedProperty: EAttributeType::Atk.to_i32(),
        RateLv: vec![50_000],
        FluctuationLower: vec![10_000],
        FluctuationUpper: vec![10_000],
        ..Default::default()
    };
    let mut pack: Vec<CombatReceiveData> = Vec::new();
    let blocked = damage_helper::damage_entity(
        &mut pack,
        &DamageExecuteRequest {
            DamageId: dmg_cfg.Id,
            SkillLevel: 1,
            AttackerEntityId: atk_net,
            TargetEntityId: boss_net,
            RandomSeed: 5_000,
            ..Default::default()
        },
        &dmg_cfg,
        &h.state.assets,
        h.state.scene.as_mut().unwrap(),
        None,
    );
    assert_eq!(blocked.ImmuneType, Some(EDamageImmune::Invincible));
    assert_eq!(blocked.Damage, 0);

    // Non-zero ImmuneType bypasses the invulnerable tag per client BaseDamageComponent.
    dmg_cfg.ImmuneType = 1;
    let lock_buff_id = h
        .state
        .assets
        .tables
        .buff
        .get_data_by_id(&41_601)
        .filter(|b| b.ExtraEffectID == 16)
        .map(|b| b.Id)
        .expect("asset table must contain ExtraEffectID=16 Life Lock-HP buff 41601");
    {
        let sc = h.state.scene.as_mut().unwrap();
        let st = sc.entity_mut(boss_net).unwrap();
        st.tag.as_mut().unwrap().remove_tag(inv_tag);
        st.buffs.as_mut().unwrap().buffs.push(sonoro_proto::pb::FightBuffInformation {
            BuffId: lock_buff_id,
            HandleId: 77,
            Level: 1,
            IsActive: true,
            ..Default::default()
        });
    }
    let expected_floor = {
        let sc = h.state.scene.as_ref().unwrap();
        let st = sc.entity(boss_net).unwrap();
        buff_helper::lock_hp_floor(st, &h.state.assets).expect("active lock_hp_floor")
    };
    assert!(expected_floor >= 1 && expected_floor <= 1_000);

    pack.clear();
    let _ = damage_helper::damage_entity(
        &mut pack,
        &DamageExecuteRequest {
            DamageId: dmg_cfg.Id,
            SkillLevel: 1,
            AttackerEntityId: atk_net,
            TargetEntityId: boss_net,
            RandomSeed: 5_000,
            ..Default::default()
        },
        &dmg_cfg,
        &h.state.assets,
        h.state.scene.as_mut().unwrap(),
        None,
    );
    {
        let sc = h.state.scene.as_ref().unwrap();
        let st = sc.entity(boss_net).unwrap();
        let cur_hp = attributes::get_attr_value(st.attribute.as_ref().unwrap(), EAttributeType::Life);
        assert!(
            cur_hp >= expected_floor,
            "Lock-HP buff must prevent HP ({cur_hp}) from dropping below floor ({expected_floor})"
        );
        assert!(!st.dead_notified, "locked boss must not emit dead_notified");
    }

    // Remove Lock-HP buff and deal lethal damage twice -> EntityLivingStatusNotify(Dead) emitted once.
    h.state
        .scene
        .as_mut()
        .unwrap()
        .entity_mut(boss_net)
        .unwrap()
        .buffs
        .as_mut()
        .unwrap()
        .buffs
        .clear();
    pack.clear();
    for _ in 0..2 {
        let _ = damage_helper::damage_entity(
            &mut pack,
            &DamageExecuteRequest {
                DamageId: dmg_cfg.Id,
                SkillLevel: 1,
                AttackerEntityId: atk_net,
                TargetEntityId: boss_net,
                RandomSeed: 5_000,
                ..Default::default()
            },
            &dmg_cfg,
            &h.state.assets,
            h.state.scene.as_mut().unwrap(),
            None,
        );
    }
    let dead_notifies = pack
        .iter()
        .filter(|entry| {
            matches!(
                &entry.Message,
                Some(CombatReceiveDataMessageOneof::CombatNotifyData(cn))
                    if matches!(cn.Message, Some(CombatNotifyDataMessageOneof::EntityLivingStatusNotify(_)))
            )
        })
        .count();
    assert_eq!(dead_notifies, 1, "EntityLivingStatusNotify(Dead) must only fire once per death");
    assert!(h.state.scene.as_ref().unwrap().entity(boss_net).unwrap().dead_notified);

    // 2. Tutorials: GuideTrigger pushes GuideCondDoneNotify without pre-completing, and GuideTriggerRequest does not finish.
    let guide_act: Value =
        serde_json::from_str(r#"{"Name":"GuideTrigger","Params":{"GuideId":10001}}"#).unwrap();
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        execute_action(&mut qctx, &mut cbs, 0, 0, &guide_act).expect("GuideTrigger");
    }
    let guide_notifies: Vec<sonoro_proto::pb::GuideCondDoneNotify> =
        h.drain_decoded(sonoro_proto::pb::GuideCondDoneNotify::MSG_ID);
    assert_eq!(guide_notifies.len(), 1);
    assert_eq!(guide_notifies[0].GroupId, 10_001);
    assert!(
        !h.state.player_components.guide.info.has_finished(10_001),
        "GuideTrigger must not pre-complete tutorial before client finishes it"
    );
    let guide_resp = crate::network::handlers::guide::handle_guide_trigger_request(
        &mut h.state,
        &mut events,
        sonoro_proto::pb::GuideTriggerRequest { GroupId: 10_001 },
    )
    .expect("GuideTriggerRequest");
    assert_eq!(guide_resp.ErrorCode, Some(ErrorCode::Success));
    assert!(
        !h.state.player_components.guide.info.has_finished(10_001),
        "GuideTriggerRequest (on opening) must not mark tutorial finished"
    );

    // 3. Multi-wave MonsterCreator target expansion.
    assert!(h.state.assets.has_spawn_monster_component(8, 102_700_037));
    assert!(
        h.state.assets.spawn_monster_targets(8, 102_700_037).len() > 1,
        "multi-wave SpawnMonsterComponent 102700037 must expand to all configured monster targets"
    );
}

#[test]
fn audit_issue4_jinzhou_early_game_fixes() {
    let mut h = TestHarness::new("audit_issue4_fixes", Some(8));
    let mut events = EventQueue::default();
    let _ = h.drain_count();

    // 1. Elevator 109002461 updates quest entity state tag ("关卡.电梯.上升") and emits ElevatorMoveNotify.
    let lift_nid = {
        let mut s = EntityComponentStorage::new(
            0,
            ConfigComponent {
                camp: 0,
                config_id: 109_002_461,
                config_type: ConfigType::Level,
                entity_type: EntityType::SceneItem,
                state: EntityState::Default,
            },
        );
        s.world_item.lift = Some(sonoro_gamesv_logic::component::entity::LiftComponent { location: 1 });
        h.state.scene.as_mut().unwrap().spawn(s).net_id
    };
    let elev_resp = world_puzzle::handle_elevator_state_change_request(
        &mut h.state,
        sonoro_proto::pb::ElevatorStateChangeRequest {
            EntityId: lift_nid,
            State: Some(sonoro_proto::enums::ElevatorState::Forward),
            TagState: 2,
        },
    )
    .expect("elevator state change");
    assert_eq!(elev_resp.ErrorCode, Some(ErrorCode::Success));
    assert_eq!(
        h.state.player_components.quest.info.get_entity_state(109_002_461),
        Some("关卡.电梯.上升")
    );
    let elev_moves: Vec<sonoro_proto::pb::ElevatorMoveNotify> =
        h.drain_decoded(sonoro_proto::pb::ElevatorMoveNotify::MSG_ID);
    assert!(
        elev_moves.iter().any(|m| m.EntityId == lift_nid && m.Location == 2),
        "Forward elevator change must emit ElevatorMoveNotify for floor 2"
    );
    // Proto3 omits default End (0) => State: None must map to 关卡.电梯.停靠 without ElevatorMoveNotify.
    let end_none_resp = world_puzzle::handle_elevator_state_change_request(
        &mut h.state,
        sonoro_proto::pb::ElevatorStateChangeRequest {
            EntityId: lift_nid,
            State: None,
            TagState: 1,
        },
    )
    .expect("elevator none end");
    assert_eq!(end_none_resp.ErrorCode, Some(ErrorCode::Success));
    assert_eq!(
        h.state.player_components.quest.info.get_entity_state(109_002_461),
        Some("关卡.电梯.停靠")
    );
    assert!(
        h.drain_decoded::<sonoro_proto::pb::ElevatorMoveNotify>(
            sonoro_proto::pb::ElevatorMoveNotify::MSG_ID
        )
        .is_empty(),
        "State: None (proto3 End) must not emit ElevatorMoveNotify"
    );

    // 2. ChangePhantomFormation switches SceneGroup to Phantom (Group 2), spawns Echo role, allows SwitchRoleRequest, and RestorePhantomFormation reverts to Battle (Group 1).
    {
        let act: Value = serde_json::from_str(
            r#"{"Name":"ChangePhantomFormation","Params":{"FormationId":1}}"#,
        )
        .unwrap();
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        execute_action(&mut qctx, &mut cbs, 0, 0, &act).expect("ChangePhantomFormation");
    }
    assert!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .phantom_role_entity_id(5_001_001)
            .is_some(),
        "ChangePhantomFormation must spawn Echo role 5001001"
    );
    let mut grp_updates: Vec<sonoro_proto::pb::UpdateGroupFormationNotify> = Vec::new();
    let mut sw_groups_enter: Vec<sonoro_proto::pb::SwitchSceneGroupNotify> = Vec::new();
    while let Ok(frame) = h.rx.try_recv() {
        if frame.len() >= 3
            && let Ok(msg) = super::Message::decode(&frame[3..])
        {
            match msg.header.message_id() {
                sonoro_proto::pb::UpdateGroupFormationNotify::MSG_ID => {
                    if let Ok(v) = <sonoro_proto::pb::UpdateGroupFormationNotify as sonoro_proto::wire::PbMessage>::decode(&msg.payload) {
                        grp_updates.push(v);
                    }
                }
                sonoro_proto::pb::SwitchSceneGroupNotify::MSG_ID => {
                    if let Ok(v) = <sonoro_proto::pb::SwitchSceneGroupNotify as sonoro_proto::wire::PbMessage>::decode(&msg.payload) {
                        sw_groups_enter.push(v);
                    }
                }
                _ => {}
            }
        }
    }
    assert!(
        grp_updates
            .iter()
            .flat_map(|n| &n.GroupFormation)
            .any(|gf| gf.CurrentGroupType == sonoro_proto::enums::ESceneRolesGroup::Phantom.to_i32()),
        "ChangePhantomFormation must push UpdateGroupFormationNotify for Phantom group"
    );
    assert!(
        sw_groups_enter
            .iter()
            .any(|n| n.Group == sonoro_proto::enums::ESceneRolesGroup::Phantom.to_i32()),
        "ChangePhantomFormation must emit SwitchSceneGroupNotify to Phantom"
    );
    let sw_role_resp = crate::network::handlers::role::handle_switch_role_request(
        &mut h.state,
        sonoro_proto::pb::SwitchRoleRequest {
            RoleId: 5_001_001,
            ..Default::default()
        },
    );
    assert_eq!(
        sw_role_resp.ErrorCode,
        Some(ErrorCode::Success),
        "SwitchRoleRequest for spawned Echo role 5001001 must succeed"
    );
    {
        let act: Value =
            serde_json::from_str(r#"{"Name":"RestorePhantomFormation","Params":{}}"#).unwrap();
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        execute_action(&mut qctx, &mut cbs, 0, 0, &act).expect("RestorePhantomFormation");
    }
    assert!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .phantom_role_entity_ids
            .is_empty(),
        "RestorePhantomFormation must remove phantom role entities"
    );
    let sw_groups_exit: Vec<sonoro_proto::pb::SwitchSceneGroupNotify> =
        h.drain_decoded(sonoro_proto::pb::SwitchSceneGroupNotify::MSG_ID);
    assert!(
        sw_groups_exit
            .iter()
            .any(|n| n.Group == sonoro_proto::enums::ESceneRolesGroup::Battle.to_i32()),
        "RestorePhantomFormation must emit SwitchSceneGroupNotify back to Battle"
    );

    // 2b. EnableNearbyTracking pushes EnableNearbyTrackingNotify for self entity.
    {
        let act: Value =
            serde_json::from_str(r#"{"Name":"EnableNearbyTracking","Params":{"IsEnable":true}}"#)
                .unwrap();
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        execute_action(&mut qctx, &mut cbs, 109_002_461, 0, &act)
            .expect("EnableNearbyTracking");
    }
    let track_notifies: Vec<sonoro_proto::pb::EnableNearbyTrackingNotify> =
        h.drain_decoded(sonoro_proto::pb::EnableNearbyTrackingNotify::MSG_ID);
    assert_eq!(track_notifies.len(), 1);
    assert_eq!(track_notifies[0].EntityIds, vec![lift_nid]);
    assert!(track_notifies[0].IsEnable);

    // 3. Interrupting active Flow closes black screen cleanly via FlowServerSkipNotify { FadeOutScreen: true }.
    {
        let sc = h.state.scene.as_mut().unwrap();
        sc.active_flow_inc_id = 42;
        sc.active_flow_quest_id = 139_000_027;
        sc.active_flow_list_name = "Flow_Jinzhou_Test".to_owned();
        sc.active_flow_id = 3;
        sc.active_flow_state_id = 9;
        sc.client_black_screen_open = true;
    }
    {
        let mut qctx = h.state.quest_context(&mut events);
        let ended = quest_engine::interrupt_active_flow_for_quest(&mut qctx, 139_000_027);
        assert_eq!(ended, Some(42));
    }
    let flow_skips: Vec<sonoro_proto::pb::FlowServerSkipNotify> =
        h.drain_decoded(sonoro_proto::pb::FlowServerSkipNotify::MSG_ID);
    assert!(
        flow_skips.iter().any(|n| n.FadeOutScreen),
        "interrupt_active_flow_for_quest must emit FlowServerSkipNotify with FadeOutScreen=true"
    );

    // 4. First Echo GetSkill (200001) condition satisfied once echo 60000182 is in echo_map.
    let get_skill_cond: Value =
        serde_json::from_str(r#"{"Type":"GetSkill","SkillId":200001}"#).unwrap();
    {
        let qctx = h.state.quest_context(&mut events);
        let eval_ctx = qctx.make_eval_context();
        assert!(!eval_single_inline_condition(&eval_ctx, &get_skill_cond));
    }
    h.state.player_components.echo.echo_map.insert(
        1,
        EchoInfo {
            id: 60_000_182,
            level: 1,
            ..Default::default()
        },
    );
    {
        let qctx = h.state.quest_context(&mut events);
        let eval_ctx = qctx.make_eval_context();
        assert!(
            eval_single_inline_condition(&eval_ctx, &get_skill_cond),
            "echo 60000182 (SkillId 200001) must satisfy GetSkill 200001"
        );
    }
}

#[test]
fn audit_prologue_spawns_towers_chests_rover_and_boss_level1() {
    use sonoro_gamesv_logic::commands::entity as entity_cmd;
    use sonoro_gamesv_logic::component::entity::small::PositionComponent;
    use sonoro_gamesv_logic::handlers::scene as scene_logic;

    // 1. Fresh player join emits Battle group with Rover (1501) in FightRoleInfos & AoiData, no UI hide restriction.
    let mut h = TestHarness::new("audit_prologue_join_and_spawns", None);
    let mut events = EventQueue::default();
    h.state.player_components.basic.info.attributes.sex = 1;
    h.state.player_components.basic.info.attributes.cur_world_level = 1;
    sonoro_gamesv_logic::handlers::phase::notify_push_data_complete(
        &mut h.state.quest_context(&mut events),
    )
    .expect("notify_push_data_complete");
    scene_logic::on_initial_scene_join(
        Some(8),
        None,
        None,
        None,
        &mut events,
        &h.state.fs,
        h.state.player_id,
        &h.state.assets,
        &mut h.state.player_components.scene,
        &h.state.player_components.basic,
        &mut h.state.player_components.role,
        &mut h.state.player_components.weapon,
        &mut h.state.player_components.echo,
        &mut h.state.player_components.quest,
        &mut h.state.scene,
        &mut h.state.buff_timers,
        &mut h.state.dirty_saves,
    )
    .expect("on_initial_scene_join");
    {
        let mut sc = h.state.scene.take().expect("scene");
        let _ = h.drain_count();
        scene_logic::notify_join_scene(
            None,
            &mut events,
            &h.state.fs,
            &h.state.assets,
            &mut h.state.conn,
            h.state.player_id,
            &mut h.state.player_components.scene,
            &h.state.player_components.basic,
            &mut h.state.player_components.role,
            &mut h.state.player_components.weapon,
            &mut h.state.player_components.motor,
            &mut h.state.player_components.echo,
            &mut h.state.player_components.inventory,
            &mut h.state.player_components.map,
            &mut h.state.player_components.quest,
            &mut h.state.player_components.progress,
            &mut sc,
            &mut h.state.buff_timers,
        )
        .expect("notify_join_scene");
        h.state.scene = Some(sc);
    }
    let join_notifies: Vec<sonoro_proto::pb::JoinSceneNotify> =
        h.drain_decoded(sonoro_proto::pb::JoinSceneNotify::MSG_ID);
    assert_eq!(join_notifies.len(), 1);
    let scene_info = join_notifies[0].SceneInfo.as_ref().expect("SceneInfo");
    let pinfo = &scene_info.PlayerInfos[0];
    assert_eq!(pinfo.GroupType, 1);
    assert_eq!(pinfo.CurRole, 1501);
    let grp = &pinfo.FightRoleInfos[0];
    assert_eq!(grp.CurRole, 1501);
    assert!(
        grp.FightRoleInfos.iter().any(|r| r.RoleId == 1501),
        "Rover (1501) must be present in initial FightRoleInfos"
    );
    let rover_eid = grp
        .FightRoleInfos
        .iter()
        .find(|r| r.RoleId == 1501)
        .unwrap()
        .EntityId;
    assert!(
        scene_info
            .AoiData
            .as_ref()
            .unwrap()
            .Entities
            .iter()
            .any(|e| e.Id == rover_eid),
        "Rover entity must be present in JoinScene AoiData.Entities"
    );

    // 2. Boss Crownless (310000014) and prologue mob (310000587) keep explicit Level 1;
    //    unleveled world monster (11000229) still scales with Area/WorldLevel.
    entity_cmd::spawn_with_location(
        &mut events,
        h.state.scene.as_mut().unwrap(),
        &h.state.fs,
        &h.state.assets,
        &mut h.state.conn,
        &h.state.player_components.basic,
        310_000_014,
        Some(false),
        Some(false),
        Some(8),
        None,
        true,
    )
    .expect("spawn Crownless");
    let crownless_nid = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(310_000_014)
        .expect("Crownless spawned");
    entity_cmd::spawn_with_location(
        &mut events,
        h.state.scene.as_mut().unwrap(),
        &h.state.fs,
        &h.state.assets,
        &mut h.state.conn,
        &h.state.player_components.basic,
        310_000_587,
        Some(false),
        Some(false),
        Some(8),
        None,
        true,
    )
    .expect("spawn prologue mob");
    let prologue_mob_nid = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(310_000_587)
        .expect("prologue mob spawned");
    entity_cmd::spawn_with_location(
        &mut events,
        h.state.scene.as_mut().unwrap(),
        &h.state.fs,
        &h.state.assets,
        &mut h.state.conn,
        &h.state.player_components.basic,
        11_000_229,
        Some(false),
        Some(false),
        Some(8),
        None,
        true,
    )
    .expect("spawn overworld mob");
    let overworld_mob_nid = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(11_000_229)
        .expect("overworld mob spawned");

    {
        let sc = h.state.scene.as_ref().unwrap();
        let boss_lv = attributes::get_attr_value(
            sc.entity(crownless_nid).unwrap().attribute.as_ref().unwrap(),
            EAttributeType::Lv,
        );
        let pmob_lv = attributes::get_attr_value(
            sc.entity(prologue_mob_nid).unwrap().attribute.as_ref().unwrap(),
            EAttributeType::Lv,
        );
        let ow_lv = attributes::get_attr_value(
            sc.entity(overworld_mob_nid).unwrap().attribute.as_ref().unwrap(),
            EAttributeType::Lv,
        );
        assert_eq!(boss_lv, 1, "Prologue boss Crownless (310000014) must be Level 1");
        assert_eq!(pmob_lv, 1, "Prologue mob (310000587) must be Level 1");
        assert!(ow_lv >= 5, "Normal unleveled overworld monster (11000229) must still scale (got {ow_lv})");
    }

    // 3. Towers (Teleport007 122750076) and Chests (Treasure001 122001000 / 122000241)
    //    spawn and stay protected past >60m / >30m Z even when 240 closer ambient entities exist.
    let prologue_pos = [-139333.3f32, 66243.8, 7550.0];
    entity_cmd::spawn_with_location(
        &mut events,
        h.state.scene.as_mut().unwrap(),
        &h.state.fs,
        &h.state.assets,
        &mut h.state.conn,
        &h.state.player_components.basic,
        122_000_241,
        Some(false),
        Some(false),
        Some(8),
        None,
        true,
    )
    .expect("spawn chest 122000241");
    let existing_chest_nid = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(122_000_241)
        .expect("chest 122000241 spawned");
    {
        let sc = h.state.scene.as_mut().unwrap();
        let base_count = sc.entities.len();
        for i in base_count..240usize {
            let mut s = EntityComponentStorage::new(
                0,
                ConfigComponent {
                    camp: 2,
                    config_id: 11_000_229,
                    config_type: ConfigType::Level,
                    entity_type: EntityType::Monster,
                    state: EntityState::Default,
                },
            );
            s.position = Some(PositionComponent {
                location: [prologue_pos[0] + (i as f32) * 5.0, prologue_pos[1], prologue_pos[2]],
                rotation: [0.0; 3],
            });
            sc.spawn(s);
        }
        assert!(sc.entities.len() >= 240);
    }

    let mut sc = h.state.scene.take().unwrap();
    scene_logic::handle_spatial_spawns_check(
        prologue_pos,
        &mut events,
        &mut sc,
        Some(&mut h.state.player_components.scene),
        &h.state.fs,
        &h.state.assets,
        &mut h.state.conn,
        &mut h.state.player_components.basic,
        &mut h.state.player_components.inventory,
        &mut h.state.player_components.weapon,
        &mut h.state.player_components.echo,
        &mut h.state.player_components.map,
        &mut h.state.player_components.quest,
        Some(&mut h.state.player_components.guide),
        Some(&mut h.state.player_components.mail),
        &mut h.state.player_components.progress,
        &mut h.state.player_components.role,
        None,
    )
    .expect("handle_spatial_spawns_check");
    assert!(
        sc.entity(existing_chest_nid).is_some(),
        "Existing treasure chest (122000241) > 60m must not be evicted at 240-entity cap"
    );
    assert!(
        sc.find_entity_net_id_by_config_id(122_750_076).is_some(),
        "Nearby Resonance Beacon Teleport007 (122750076, ~99m, AoiLayer=0) must still spawn"
    );
    assert!(
        sc.find_entity_net_id_by_config_id(122_001_000).is_some(),
        "Nearby Treasure Chest (122001000, ~109m, +35.7m Z) must still spawn"
    );
    h.state.scene = Some(sc);
}

#[test]
fn audit_99_prologue_and_level_play_regressions() {
    use crate::network::handlers::{inst, profile};
    use sonoro_gamesv_data::asset_indexes::entity_world_pos;
    use sonoro_gamesv_fs::quest_info::ActiveQuest;
    use sonoro_gamesv_logic::helpers::condition::EvalContext;
    use sonoro_gamesv_logic::helpers::quest_engine;
    use sonoro_gamesv_logic::helpers::trial_roles;
    use sonoro_proto::enums::ErrorCode;
    use sonoro_proto::pb::{
        ChildQuestNodeProgressProgressOneof, EntityInteractRequest, ExchangeRewardInfoNotify,
        ExchangeRewardInfoRequest, LevelPlayInfoNotify, LevelPlayRewardRequest,
        PlayerTitleRequest, UpdateGroupFormationNotify,
    };

    let mut h = TestHarness::new("audit99", Some(8));
    h.drain_count();

    // 1) KillProgress.MonId starts empty (0/1 and 0/2) and only contains killed IDs.
    let q_nodes = h
        .state
        .assets
        .quest_nodes
        .get_owner_nodes(quest_engine::PROLOGUE_QUEST_ID)
        .expect("139000025 quest nodes")
        .to_vec();
    let node_kill1 = q_nodes.iter().find(|n| n.id == 6).expect("139000025 node 6");
    let node_kill2 = q_nodes.iter().find(|n| n.id == 99).expect("139000025 node 99");
    let node_reach8 = q_nodes.iter().find(|n| n.id == 8).expect("139000025 node 8");

    h.state
        .player_components
        .quest
        .info
        .active_quests
        .push(ActiveQuest {
            quest_id: quest_engine::PROLOGUE_QUEST_ID,
            active_nodes: vec![6, 99, 8],
            finished_nodes: vec![],
            killed_entities: vec![],
        });

    let mut events = EventQueue::new();
    {
        let qctx = h.state.quest_context(&mut events);
        let aq = &qctx.quest_comp.info.active_quests[0];
        let p1 = quest_engine::triggers::build_child_node_progress(&qctx, aq, node_kill1)
            .expect("node 6 progress");
        let Some(ChildQuestNodeProgressProgressOneof::Kill(kp1)) = p1.Progress else {
            panic!("expected KillProgress on node 6");
        };
        assert_eq!(kp1.CurrNum, 0);
        assert_eq!(kp1.TotalNum, 1);
        assert!(
            kp1.MonId.is_empty(),
            "MonId must be empty before enemy is killed (was {:?})",
            kp1.MonId
        );

        let p2 = quest_engine::triggers::build_child_node_progress(&qctx, aq, node_kill2)
            .expect("node 99 progress");
        let Some(ChildQuestNodeProgressProgressOneof::Kill(kp2)) = p2.Progress else {
            panic!("expected KillProgress on node 99");
        };
        assert_eq!(kp2.CurrNum, 0);
        assert_eq!(kp2.TotalNum, 2);
        assert!(kp2.MonId.is_empty());
    }

    h.state.player_components.quest.info.active_quests[0]
        .record_killed_entity(310_000_000);
    {
        let qctx = h.state.quest_context(&mut events);
        let aq = &qctx.quest_comp.info.active_quests[0];
        let p2_partial = quest_engine::triggers::build_child_node_progress(&qctx, aq, node_kill2)
            .expect("node 99 partial progress");
        let Some(ChildQuestNodeProgressProgressOneof::Kill(kp2_partial)) = p2_partial.Progress else {
            panic!("expected KillProgress");
        };
        assert_eq!(kp2_partial.CurrNum, 1);
        assert_eq!(kp2_partial.TotalNum, 2);
        assert_eq!(kp2_partial.MonId, vec![310_000_000]);
    }

    // 2) ReachArea node 8 must use Condition.Pos (-128737.73, 62616.8, 10176.38, r=4000)
    // and NOT fall back to TrackTarget.Locations (-131224, 62578, 10171).
    {
        let cond_8 = node_reach8
            .data
            .get("Condition")
            .and_then(|v| v.as_object())
            .expect("node 8 Condition");
        let mut qctx = h.state.quest_context(&mut events);
        assert!(
            !quest_engine::matches_reach_area_pub(
                &mut qctx,
                quest_engine::PROLOGUE_QUEST_ID,
                &node_reach8.data,
                cond_8,
                [-133_620.0, 62_578.0, 10_171.0],
            ),
            "ReachArea must not fall back to TrackTarget.Locations when Condition.Pos is present"
        );
        assert!(
            quest_engine::matches_reach_area_pub(
                &mut qctx,
                quest_engine::PROLOGUE_QUEST_ID,
                &node_reach8.data,
                cond_8,
                [-128_737.73, 62_616.8, 10_176.38],
            ),
            "ReachArea must trigger inside Condition.Pos range"
        );
    }

    // 3) Yangyang (1402) joins Formation Slot 2 after Node 9 (on Node 155 / 10) even without
    // pre-existing RoleInfo or equipped weapon.
    assert_eq!(trial_roles::PROLOGUE_YANGYANG_ROLE_ID, 1402);
    h.state
        .player_components
        .role
        .role_map
        .remove(&trial_roles::PROLOGUE_YANGYANG_ROLE_ID);
    assert!(!trial_roles::should_prologue_have_yangyang(
        &h.state.player_components.quest
    ));
    h.state.player_components.quest.info.active_quests[0]
        .active_nodes
        .push(155);
    assert!(trial_roles::should_prologue_have_yangyang(
        &h.state.player_components.quest
    ));
    h.drain_count();
    {
        let mut sc = h.state.scene.take().unwrap();
        let rc = &mut h.state.player_components.role;
        let wc = &mut h.state.player_components.weapon;
        let ec = &h.state.player_components.echo;
        let qc = &h.state.player_components.quest;
        trial_roles::sync_prologue_yangyang_live(
            &mut sc,
            &h.state.fs,
            &h.state.assets,
            &mut h.state.conn,
            &mut events,
            rc,
            wc,
            ec,
            qc,
        )
        .expect("sync_prologue_yangyang_live");
        h.state.scene = Some(sc);
    }
    assert!(
        h.state
            .player_components
            .role
            .role_map
            .get(&1402)
            .is_some_and(|r| r.weapon > 0),
        "sync_prologue_yangyang_live must auto-provision Yangyang 1402 + her weapon"
    );
    let formation_roles: Vec<i32> = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .formation_info
        .formations
        .first()
        .map(|f| f.roles.iter().flatten().map(|r| r.role_id).collect())
        .unwrap_or_default();
    assert!(
        formation_roles.contains(&trial_roles::PROLOGUE_YANGYANG_ROLE_ID),
        "Yangyang 1402 must join active formation: {:?}",
        formation_roles
    );
    let form_notifs: Vec<UpdateGroupFormationNotify> =
        h.drain_decoded(UpdateGroupFormationNotify::MSG_ID);
    assert!(
        form_notifs.iter().any(|n| n.GroupFormation.iter().any(|gf| {
            gf.FightRoleInfos.iter().any(|group| {
                group
                    .FightRoleInfos
                    .iter()
                    .any(|fr| fr.RoleId == trial_roles::PROLOGUE_YANGYANG_ROLE_ID)
            })
        })),
        "UpdateGroupFormationNotify must include Yangyang 1402"
    );

    // Login repair must also re-add Yangyang if missing from formation while on 155/10..131.
    if let Some(f0) = h
        .state
        .scene
        .as_mut()
        .unwrap()
        .formation_info
        .formations
        .first_mut()
    {
        for slot in &mut f0.roles {
            if slot
                .as_ref()
                .is_some_and(|r| r.role_id == trial_roles::PROLOGUE_YANGYANG_ROLE_ID)
            {
                *slot = None;
            }
        }
    }
    h.state
        .player_components
        .role
        .role_map
        .remove(&trial_roles::PROLOGUE_YANGYANG_ROLE_ID);
    {
        let mut sc = h.state.scene.take().unwrap();
        trial_roles::ensure_prologue_yangyang_in_formation_login(
            &h.state.fs,
            &h.state.assets,
            &mut sc.formation_info,
            &mut h.state.player_components.role,
            &mut h.state.player_components.weapon,
            &h.state.player_components.quest,
        );
        let repaired_roles: Vec<i32> = sc
            .formation_info
            .formations
            .first()
            .map(|f| f.roles.iter().flatten().map(|r| r.role_id).collect())
            .unwrap_or_default();
        assert!(repaired_roles.contains(&1402));
        h.state.scene = Some(sc);
    }

    // 3b) Unset world weather (env.weather_id == 0) must NOT be forced on join before a quest trigger fires;
    // explicit weather already set on quest state (e.g. WeatherId=3) must still sync on join.
    h.state.player_components.quest.info.env.weather_id = 0;
    h.drain_count();
    {
        let mut qctx = h.state.quest_context(&mut events);
        sonoro_gamesv_logic::helpers::quest_actions::sync_world_state_on_join(&mut qctx)
            .expect("sync_world_state_on_join");
    }
    assert_eq!(h.state.player_components.quest.info.env.weather_id, 0);
    let weather_notifs_unset: Vec<sonoro_proto::pb::WeatherNotify> =
        h.drain_decoded(sonoro_proto::pb::WeatherNotify::MSG_ID);
    assert!(
        weather_notifs_unset.is_empty(),
        "sync_world_state_on_join must not prematurely push WeatherNotify when env.weather_id is unset"
    );

    h.state.player_components.quest.info.env.weather_id = 3;
    {
        let mut qctx = h.state.quest_context(&mut events);
        sonoro_gamesv_logic::helpers::quest_actions::sync_world_state_on_join(&mut qctx)
            .expect("sync_world_state_on_join explicit");
    }
    assert_eq!(h.state.player_components.quest.info.env.weather_id, 3);
    let weather_notifs: Vec<sonoro_proto::pb::WeatherNotify> =
        h.drain_decoded(sonoro_proto::pb::WeatherNotify::MSG_ID);
    assert!(
        weather_notifs.iter().any(|w| w.WeatherId == 3),
        "sync_world_state_on_join must sync explicit WeatherId=3 when already set"
    );
    h.state.player_components.quest.info.env.weather_id = 0;

    // 4) LevelPlay 110000000 (RebornBoss), its map marker 5021, and arena entities (110000595, 110001071)
    // must stay hidden/blocked during unfinished 139000025 or ExploreLevel < 10.
    h.state.player_components.basic.info.attributes.level = 1;
    {
        let lp_init = misc_logic::build_level_play_info_notify(
            &h.state.assets,
            &h.state.player_components.basic,
            &h.state.player_components.quest,
        );
        assert!(
            !lp_init.LevelPlayInfo.iter().any(|lp| lp.Id == 110_000_000),
            "110000000 must not be pushed at login during prologue"
        );
        let mm_init = misc_logic::build_map_mark_info_notify(
            &h.state.assets,
            &h.state.player_components.map,
            &h.state.player_components.basic,
            &h.state.player_components.quest,
        );
        assert!(
            !mm_init.ShowMarkIds.iter().any(|m| m.MarkId == 5021)
                && !mm_init.UnlockMarkIds.contains(&5021),
            "Boss MarkId 5021 must be hidden and locked at game start"
        );
        let eval_ctx = h.state.eval_context();
        assert!(
            misc_logic::is_entity_blocked_by_locked_level_play(&eval_ctx, 8, 110_000_595)
                && misc_logic::is_entity_blocked_by_locked_level_play(&eval_ctx, 8, 110_001_071),
            "Challenge chord 110000595 and Tacet Field atmosphere 110001071 must be hidden while 110000000 is locked"
        );
    }
    let open_blocked = inst::handle_level_play_open_request(
        &mut h.state,
        sonoro_proto::pb::LevelPlayOpenRequest {
            LevelPlayId: 110_000_000,
            ..Default::default()
        },
    )
    .expect("lp open blocked");
    assert_ne!(open_blocked.ErrorCode, Some(ErrorCode::Success));
    let interact_blocked = scene::handle_entity_interact_request(
        &mut h.state,
        &mut events,
        EntityInteractRequest {
            EntityId: 110_000_595,
            OptionIndex: 0,
            ..Default::default()
        },
    )
    .expect("interact blocked");
    assert_ne!(interact_blocked.ErrorCode, Some(ErrorCode::Success));

    let lp_anchor_pos = entity_world_pos(
        &h.state
            .assets
            .find_level_entity(8, 129_800_000)
            .expect("entity 129800000"),
    )
    .expect("129800000 world pos");
    h.state.player_components.basic.info.attributes.level = 10;
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut lp_ctx = level_play::LevelPlayContext::from_quest_ctx(&mut qctx).unwrap();
        level_play::on_player_move(
            &mut lp_ctx,
            lp_anchor_pos[0],
            lp_anchor_pos[1],
            lp_anchor_pos[2],
        )
        .expect("lp move 1");
    }
    assert!(
        !h.state
            .player_components
            .quest
            .info
            .progress
            .entered_level_plays
            .contains(&110_000_000),
        "RebornBoss LevelPlay 110000000 must stay blocked while prologue 139000025 is active"
    );

    // Stale entered 110000000 during unfinished prologue must be pruned on login sync.
    append_unique_int(
        &mut h.state.player_components.quest.info.progress.entered_level_plays,
        110_000_000,
    );
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut lp_ctx = level_play::LevelPlayContext::from_quest_ctx(&mut qctx).unwrap();
        level_play::sync_on_login(&mut lp_ctx).expect("lp sync_on_login");
    }
    assert!(
        !h.state
            .player_components
            .quest
            .info
            .progress
            .entered_level_plays
            .contains(&110_000_000),
        "sync_on_login must prune stale RebornBoss entry during prologue"
    );

    // Finish prologue 139000025, but keep ExploreLevel = 1 (< 10): still blocked by OpenCondition.
    h.state.player_components.quest.info.active_quests.clear();
    append_unique_int(
        &mut h.state.player_components.quest.info.finished_quests,
        quest_engine::PROLOGUE_QUEST_ID,
    );
    h.state.player_components.basic.info.attributes.level = 1;
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut lp_ctx = level_play::LevelPlayContext::from_quest_ctx(&mut qctx).unwrap();
        level_play::on_player_move(
            &mut lp_ctx,
            lp_anchor_pos[0],
            lp_anchor_pos[1],
            lp_anchor_pos[2],
        )
        .expect("lp move lv1");
    }
    assert!(
        !h.state
            .player_components
            .quest
            .info
            .progress
            .entered_level_plays
            .contains(&110_000_000),
        "LevelPlay 110000000 must stay blocked when ExploreLevel < 10"
    );

    // With prologue finished AND ExploreLevel >= 10, 5021/110000000/110000595 unlock and entering 129800000 activates 110000000.
    h.state.player_components.basic.info.attributes.level = 10;
    {
        let lp_unlocked = misc_logic::build_level_play_info_notify(
            &h.state.assets,
            &h.state.player_components.basic,
            &h.state.player_components.quest,
        );
        assert!(lp_unlocked.LevelPlayInfo.iter().any(|lp| lp.Id == 110_000_000));
        let mm_unlocked = misc_logic::build_map_mark_info_notify(
            &h.state.assets,
            &h.state.player_components.map,
            &h.state.player_components.basic,
            &h.state.player_components.quest,
        );
        assert!(
            mm_unlocked.ShowMarkIds.iter().any(|m| m.MarkId == 5021)
                && mm_unlocked.UnlockMarkIds.contains(&5021),
            "Boss MarkId 5021 must appear once prologue finishes and ExploreLevel >= 10"
        );
        let eval_ctx = h.state.eval_context();
        assert!(!misc_logic::is_entity_blocked_by_locked_level_play(&eval_ctx, 8, 110_000_595));
    }
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut lp_ctx = level_play::LevelPlayContext::from_quest_ctx(&mut qctx).unwrap();
        level_play::on_player_move(
            &mut lp_ctx,
            lp_anchor_pos[0],
            lp_anchor_pos[1],
            lp_anchor_pos[2],
        )
        .expect("lp move lv10");
    }
    assert!(
        h.state
            .player_components
            .quest
            .info
            .progress
            .entered_level_plays
            .contains(&110_000_000),
        "LevelPlay 110000000 should activate once prologue is done and ExploreLevel >= 10"
    );

    // 5) CompareLevelPlayRewardState (no State field), LevelPlayRewardRequest, ExchangeRewardInfoRequest, ResetLevelPlay.
    append_unique_int(
        &mut h.state.player_components.quest.info.completed_level_plays,
        110_000_000,
    );
    h.state
        .player_components
        .progress
        .info
        .set_key_int("lp_state:110000000", 3);
    let cond_reward_ready = serde_json::json!({
        "Type": "CompareLevelPlayRewardState",
        "EntityId": 110_000_089,
        "Compare": "Ne"
    });
    let cond_reward_not_ready = serde_json::json!({
        "Type": "CompareLevelPlayRewardState",
        "EntityId": 110_000_089
    });
    {
        let mut ectx = EvalContext::new(
            &h.state.player_components.basic,
            &h.state.player_components.echo,
            &h.state.player_components.inventory,
            &h.state.player_components.map,
            &h.state.player_components.quest,
        );
        ectx.assets = Some(&h.state.assets);
        ectx.progress_comp = Some(&h.state.player_components.progress);
        assert!(
            eval_single_inline_condition(&ectx, &cond_reward_ready),
            "CompareLevelPlayRewardState (Ne, no State) must be true when completed and unclaimed"
        );
        assert!(
            !eval_single_inline_condition(&ectx, &cond_reward_not_ready),
            "CompareLevelPlayRewardState (Eq default, no State) must be false while CanGetReward is true"
        );
    }

    h.drain_count();
    let reward_resp = inst::handle_level_play_reward_request(
        &mut h.state,
        LevelPlayRewardRequest {
            EntityId: 110_000_089,
            ExchangeCount: 1,
        },
    )
    .expect("handle_level_play_reward_request");
    assert_eq!(reward_resp.ErrorCode, Some(ErrorCode::Success));
    assert!(
        h.state
            .player_components
            .quest
            .info
            .opened_chests
            .contains(&110_000_089)
    );
    use crate::network::message::Message;
    use sonoro_proto::PbMessage;
    let mut lp_notifs = Vec::new();
    let mut ex_notifs = Vec::new();
    while let Ok(frame) = h.rx.try_recv() {
        if frame.len() < 3 {
            continue;
        }
        if let Ok(msg) = Message::decode(&frame[3..]) {
            if msg.header.message_id() == LevelPlayInfoNotify::MSG_ID
                && let Ok(n) = LevelPlayInfoNotify::decode(&msg.payload)
            {
                lp_notifs.push(n);
            } else if msg.header.message_id() == ExchangeRewardInfoNotify::MSG_ID
                && let Ok(n) = ExchangeRewardInfoNotify::decode(&msg.payload)
            {
                ex_notifs.push(n);
            }
        }
    }
    assert!(
        lp_notifs
            .iter()
            .any(|n| n.LevelPlayInfo.iter().any(|i| i.Id == 110_000_000 && i.GetRewardCount == 1))
    );
    assert!(
        ex_notifs
            .iter()
            .any(|n| n.ExchangeRewardId > 0 && n.Count >= 1)
    );

    {
        let mut ectx = EvalContext::new(
            &h.state.player_components.basic,
            &h.state.player_components.echo,
            &h.state.player_components.inventory,
            &h.state.player_components.map,
            &h.state.player_components.quest,
        );
        ectx.assets = Some(&h.state.assets);
        ectx.progress_comp = Some(&h.state.player_components.progress);
        assert!(
            !eval_single_inline_condition(&ectx, &cond_reward_ready),
            "CompareLevelPlayRewardState (Ne) must become false after claiming"
        );
        assert!(
            eval_single_inline_condition(&ectx, &cond_reward_not_ready),
            "CompareLevelPlayRewardState (Eq default) must become true after claiming"
        );
    }

    let ex_info = inst::handle_exchange_reward_info_request(
        &mut h.state,
        ExchangeRewardInfoRequest::default(),
    )
    .expect("handle_exchange_reward_info_request");
    assert_eq!(ex_info.ExchangeRewardDict.get(&110_000_089).copied(), Some(1));

    // ResetLevelPlay clears claim, opened chest, and pushes State: 1.
    h.drain_count();
    {
        let mut qctx = h.state.quest_context(&mut events);
        let reset_act = serde_json::json!({
            "Name": "ResetLevelPlay",
            "Params": { "ResetLevelPlayList": [110_000_000] }
        });
        execute_action(&mut qctx, &mut ActionCallbacks::default(), 0, 0, &reset_act)
            .expect("ResetLevelPlay");
    }
    assert!(
        !h.state
            .player_components
            .quest
            .info
            .opened_chests
            .contains(&110_000_089)
    );
    assert_eq!(
        h.state
            .player_components
            .progress
            .info
            .get_key_int("lp_reward_claimed:110000000"),
        0
    );
    let reset_notifs: Vec<LevelPlayInfoNotify> = h.drain_decoded(LevelPlayInfoNotify::MSG_ID);
    assert!(
        reset_notifs
            .iter()
            .any(|n| n.LevelPlayInfo.iter().any(|i| i.Id == 110_000_000 && i.State == 1))
    );

    // 6) PlayerTitleRequest returns unlocked title list.
    let title_resp = profile::handle_player_title_request(
        &mut h.state,
        PlayerTitleRequest::default(),
    )
    .expect("handle_player_title_request");
    assert_eq!(title_resp.ErrorCode, Some(ErrorCode::Success));
    assert!(!title_resp.PlayerTitleInfo.is_empty());
}

#[test]
fn audit_142_boss_hp_does_not_refill_on_lifemax_buff_or_fsm_reset() {
    use sonoro_gamesv_logic::events::{BuffAdditionEntry, FsmServerActionKind};
    use sonoro_gamesv_logic::helpers::attributes::{
        self, AttributeChangeType, AttributeValueType,
    };

    // 1) Direct LifeMax delta must NOT scale current HP upward, and only clamps down when LifeMax shrinks below Life.
    let mut direct_props = vec![0i32; 144];
    direct_props[EAttributeType::LifeMax.to_i32() as usize] = 100_000;
    direct_props[EAttributeType::Life.to_i32() as usize] = 40_000;
    let mut direct_attr = AttributeComponent::create(&direct_props);

    let changed_up = attributes::change_attr(
        &mut direct_attr,
        EAttributeType::LifeMax,
        AttributeChangeType::Delta,
        AttributeValueType::Current,
        100_000,
    );
    assert!(changed_up.contains(&EAttributeType::LifeMax));
    assert!(!changed_up.contains(&EAttributeType::Life));
    assert_eq!(
        attributes::get_attr_value(&direct_attr, EAttributeType::LifeMax),
        200_000
    );
    assert_eq!(
        attributes::get_attr_value(&direct_attr, EAttributeType::Life),
        40_000,
        "increasing LifeMax must not scale current Life upward"
    );

    // Raise Life to 120_000 (healed while buffed), then shrink LifeMax back to 100_000 -> Life clamps down to 100_000 and is reported.
    attributes::change_attr(
        &mut direct_attr,
        EAttributeType::Life,
        AttributeChangeType::Override,
        AttributeValueType::Current,
        120_000,
    );
    let changed_down = attributes::change_attr(
        &mut direct_attr,
        EAttributeType::LifeMax,
        AttributeChangeType::Delta,
        AttributeValueType::Current,
        -100_000,
    );
    assert!(changed_down.contains(&EAttributeType::LifeMax));
    assert!(changed_down.contains(&EAttributeType::Life));
    assert_eq!(
        attributes::get_attr_value(&direct_attr, EAttributeType::Life),
        100_000
    );

    // 2) Live scene boss entity: Crownless Phase-3 +100% LifeMax buff (80004034) and FSM ResetStatus must NOT refill HP.
    let mut h = TestHarness::new("audit_142_boss_hp", Some(8));
    let mut events = EventQueue::default();

    let boss_nid = {
        let graph = h
            .state
            .assets
            .fsm_graphs
            .get("SM_MB1DaniyaMd00101")
            .expect("SM_MB1DaniyaMd00101 graph");
        let mut s = EntityComponentStorage::new(
            0,
            ConfigComponent {
                camp: 2,
                config_id: 900_142,
                config_type: ConfigType::Level,
                entity_type: EntityType::Monster,
                state: EntityState::Default,
            },
        );
        let mut props = vec![0i32; 144];
        props[EAttributeType::LifeMax.to_i32() as usize] = 100_000;
        props[EAttributeType::Life.to_i32() as usize] = 35_000;
        props[EAttributeType::ToughMax.to_i32() as usize] = 1_000;
        props[EAttributeType::Tough.to_i32() as usize] = 1_000;
        let mut attr = AttributeComponent::create(&props);
        attributes::change_attr(
            &mut attr,
            EAttributeType::Tough,
            AttributeChangeType::Override,
            AttributeValueType::Current,
            200,
        );
        s.attribute = Some(attr);
        s.buffs = Some(FightBuffComponent::default());
        s.tag = Some(TagComponent::default());
        s.logic_state = Some(LogicStateComponent::default());
        s.part = Some(PartComponent::default());
        s.fsm = Some(FsmComponent::from_graph(graph, 0).expect("fsm graph"));
        h.state.scene.as_mut().unwrap().spawn(s).net_id
    };
    let boss_handle = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .entity_handle(boss_nid)
        .expect("boss handle");

    // Apply Buff 80004034 (+100% LifeMax) via event queue.
    events.enqueue(Event::BuffAddition {
        target: boss_handle,
        instigator: boss_handle,
        buffs: vec![BuffAdditionEntry {
            id: 80_004_034,
            is_active: true,
            duration_seconds: Some(10.0),
            ..Default::default()
        }],
    });
    crate::network::connection::drain_event_queue_best_effort(&mut events, &mut h.state);
    h.drain_count();

    {
        let sc = h.state.scene.as_ref().unwrap();
        let attr = sc.entity(boss_nid).unwrap().attribute.as_ref().unwrap();
        assert_eq!(attributes::get_attr_value(attr, EAttributeType::LifeMax), 200_000);
        assert_eq!(
            attributes::get_attr_value(attr, EAttributeType::Life),
            35_000,
            "Buff 80004034 (+100% LifeMax) must leave boss current Life unchanged"
        );
    }

    // Trigger FSM ResetStatus: must clear Tough back to 1000 and remove buffs without refilling Life to 100_000.
    events.enqueue(Event::FsmServerAction {
        entity: boss_handle,
        kind: FsmServerActionKind::ResetStatus,
    });
    crate::network::connection::drain_event_queue_best_effort(&mut events, &mut h.state);
    h.drain_count();

    {
        let sc = h.state.scene.as_ref().unwrap();
        let attr = sc.entity(boss_nid).unwrap().attribute.as_ref().unwrap();
        assert_eq!(
            attributes::get_attr_value(attr, EAttributeType::Life),
            35_000,
            "FsmServerActionKind::ResetStatus must not refill boss Life"
        );
        assert_eq!(
            attributes::get_attr_value(attr, EAttributeType::Tough),
            1_000
        );
    }
}

#[test]
fn audit_143_weather_not_forced_prematurely_and_deferred_past_flow_or_wait() {
    let mut h = TestHarness::new("audit_143_weather", Some(8));
    let mut events = EventQueue::default();

    // 1) World join + entering 139000025 Node 19 must NOT force WeatherId=1 when env.weather_id is unset.
    h.state.player_components.quest.info.env.weather_id = 0;
    {
        let mut qctx = h.state.quest_context(&mut events);
        sonoro_gamesv_logic::helpers::quest_actions::sync_world_state_on_join(&mut qctx)
            .expect("sync_world_state_on_join");
    }
    assert_eq!(h.state.player_components.quest.info.env.weather_id, 0);
    assert!(
        h.drain_decoded::<sonoro_proto::pb::WeatherNotify>(sonoro_proto::pb::WeatherNotify::MSG_ID)
            .is_empty()
    );

    quest_engine::tree::activate_quest(&mut h.state.quest_context(&mut events), 139_000_025, true)
        .expect("activate prologue");
    assert_eq!(
        h.state.player_components.quest.info.env.weather_id, 0,
        "entering prologue node 19 must not force weather before quest SetWeather trigger"
    );
    assert!(
        h.drain_decoded::<sonoro_proto::pb::WeatherNotify>(sonoro_proto::pb::WeatherNotify::MSG_ID)
            .is_empty()
    );
    let _ = events.drain_all().count();

    // 2) Normal quest SetWeather emits WeatherNotify cleanly WITHOUT injecting tweentime=0 JSPatchNotify snap.
    let mut cbs = quest_engine::action_callbacks();
    let set_w2 = serde_json::json!({
        "Name": "SetWeather",
        "Params": { "WeatherId": 2 }
    });
    {
        let mut qctx = h.state.quest_context(&mut events);
        sonoro_gamesv_logic::helpers::quest_actions::execute_action(
            &mut qctx,
            &mut cbs,
            139_000_025,
            35,
            &set_w2,
        )
        .expect("apply weather 2");
    }
    assert_eq!(h.state.player_components.quest.info.env.weather_id, 2);
    let w2_notifs: Vec<sonoro_proto::pb::WeatherNotify> =
        h.drain_decoded(sonoro_proto::pb::WeatherNotify::MSG_ID);
    assert_eq!(w2_notifs.len(), 1);
    assert_eq!(w2_notifs[0].WeatherId, 2);
    let js_notifs: Vec<sonoro_proto::pb::JSPatchNotify> =
        h.drain_decoded(sonoro_proto::pb::JSPatchNotify::MSG_ID);
    assert!(
        !js_notifs.iter().any(|p| String::from_utf8_lossy(&p.Content).contains("ChangeCurrentWeather")),
        "quest weather change must not inject instant-snap ChangeCurrentWeather JS patch"
    );
    let _ = events.drain_all().count();

    // 3) In an action list with sync PlayFlow followed by SetWeather, SetWeather must NOT fire until that Flow ends
    // (including across multi-state next_state_id transitions).
    if let Some(sc) = h.state.scene.as_mut() {
        sc.clear_active_flow();
        sc.clear_pending_flows();
    }
    let flow_then_weather = vec![
        serde_json::json!({
            "Name": "PlayFlow",
            "Params": { "FlowListName": "剧情_新主线_CE版_序章", "FlowId": 1, "StateId": 18 }
        }),
        serde_json::json!({
            "Name": "SetWeather",
            "Params": { "WeatherId": 3 }
        }),
    ];
    {
        let mut qctx = h.state.quest_context(&mut events);
        sonoro_gamesv_logic::helpers::quest_actions::execute_action_list(
            &mut qctx,
            &mut cbs,
            189_000_005,
            18,
            &flow_then_weather,
        )
        .expect("execute PlayFlow + SetWeather");
    }
    let started_inc = h.state.scene.as_ref().unwrap().active_flow_inc_id;
    assert_ne!(started_inc, 0);
    assert_eq!(
        h.state.player_components.quest.info.env.weather_id, 2,
        "SetWeather after sync PlayFlow must NOT apply before the flow ends"
    );
    h.drain_count();

    // Ending flow transitions through any intermediate FlowStates (or completes immediately if terminal).
    let mut safety = 0usize;
    loop {
        let cur_inc = h.state.scene.as_ref().unwrap().active_flow_inc_id;
        if cur_inc == 0 {
            break;
        }
        assert!(safety < 16, "flow chain exceeded expected length");
        safety += 1;
        let _ = crate::network::handlers::flow::handle_flow_end_request(
            &mut h.state,
            &mut events,
            sonoro_proto::pb::FlowEndRequest {
                FlowIncId: cur_inc,
                OptionInfos: BTreeMap::new(),
                IsSkip: true,
                ..Default::default()
            },
        )
        .expect("end flow");
        let _ = events.drain_all().count();
    }
    assert_eq!(
        h.state.player_components.quest.info.env.weather_id, 3,
        "deferred SetWeather must apply once the preceding PlayFlow finishes"
    );
    let w3_notifs: Vec<sonoro_proto::pb::WeatherNotify> =
        h.drain_decoded(sonoro_proto::pb::WeatherNotify::MSG_ID);
    assert!(w3_notifs.iter().any(|w| w.WeatherId == 3));

    // 4) Action list with Wait(0.25s) followed by SetWeather(4) must defer until timer fires.
    let wait_then_weather = vec![
        serde_json::json!({
            "Name": "Wait",
            "Params": { "Time": 0.25 }
        }),
        serde_json::json!({
            "Name": "SetWeather",
            "Params": { "WeatherId": 4 }
        }),
    ];
    {
        let mut qctx = h.state.quest_context(&mut events);
        sonoro_gamesv_logic::helpers::quest_actions::execute_action_list(
            &mut qctx,
            &mut cbs,
            151_000_024,
            82,
            &wait_then_weather,
        )
        .expect("execute Wait + SetWeather");
    }
    assert_eq!(
        h.state.player_components.quest.info.env.weather_id, 3,
        "SetWeather after Wait must not apply immediately"
    );
    {
        let future_ms = sonoro_gamesv_logic::scene::now_millis() + 1_000;
        let mut qctx = h.state.quest_context(&mut events);
        quest_engine::tree::on_timers_due(&mut qctx, future_ms).expect("on_timers_due");
    }
    assert_eq!(h.state.player_components.quest.info.env.weather_id, 4);
}

#[test]
fn audit_144_explore_teleporter_index_and_udp_kcp_burst_reconnect() {
    use sonoro_proto::PbMessage;
    use std::time::Instant;

    let mut h = TestHarness::new("audit_144_net", Some(8));
    let mut events = EventQueue::default();

    // 1) teleporters_by_area matches full teleporter scan across all 524 areas and runs fast (< 50ms even unoptimized debug).
    let all_areas: Vec<i32> = h.state.assets.tables.area.items.iter().map(|a| a.AreaId).collect();
    let mut area_tp_counts_expected = std::collections::HashMap::<i32, usize>::new();
    for tp in &h.state.assets.tables.teleporter.items {
        if let Some(lcfg) = h.state.assets.find_level_entity(tp.MapId, tp.TeleportEntityConfigId)
            && lcfg.AreaId > 0
        {
            *area_tp_counts_expected.entry(lcfg.AreaId).or_insert(0) += 1;
        }
    }
    for &aid in &all_areas {
        let exp = area_tp_counts_expected.get(&aid).copied().unwrap_or(0);
        assert_eq!(
            h.state.assets.indexes.teleporter_indices_for_area(aid).len(),
            exp,
            "teleporters_by_area count mismatch for area {aid}"
        );
    }
    let t_exp = Instant::now();
    let exp_resp = map::handle_explore_progress_request(
        &mut h.state,
        sonoro_proto::pb::ExploreProgressRequest { AreaIds: all_areas },
    )
    .expect("explore progress");
    assert!(!exp_resp.AreaProgress.is_empty());
    assert!(
        t_exp.elapsed() < std::time::Duration::from_millis(50),
        "ExploreProgressRequest took {:?}, expected < 50ms",
        t_exp.elapsed()
    );

    // 2) LazyNodeStore cached owner lookup parity.
    assert!(h.state.assets.quest_nodes.has_owner(139_000_025));
    assert!(!h.state.assets.quest_nodes.has_owner(-999_999));

    // 3) Real UDP bind_and_serve handles concurrent/unacked client traffic + immediate KRKCP_SYN reconnect.
    let _ = events.drain_all().count();
    let probe = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind probe");
    let bind_addr = probe.local_addr().expect("probe addr");
    drop(probe);

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(2)
        .build()
        .expect("tokio rt");
    let assets = h.state.assets.clone();
    let fs = h.state.fs.clone();
    let sm = std::sync::Arc::new(crate::network::SessionManager::new());
    let (tx_shut, rx_shut) = tokio::sync::watch::channel(false);
    let srv_handle = rt.spawn(crate::network::bind_and_serve(
        bind_addr, fs, assets, sm, rx_shut,
    ));

    let kcp_req_frame = |seq: u32, rpc: u16, msg_id: u16, payload: &[u8]| -> Vec<u8> {
        let mut hasher = crc32fast::Hasher::new();
        hasher.update(payload);
        let crc = hasher.finalize();
        let mut app = Vec::with_capacity(13 + payload.len());
        app.push(1);
        app.extend_from_slice(&seq.to_le_bytes());
        app.extend_from_slice(&rpc.to_le_bytes());
        app.extend_from_slice(&msg_id.to_le_bytes());
        app.extend_from_slice(&crc.to_le_bytes());
        app.extend_from_slice(payload);
        let len_b = (app.len() as u32).to_le_bytes();
        let mut frame = vec![len_b[0], len_b[1], len_b[2]];
        frame.extend_from_slice(&app);
        frame
    };

    rt.block_on(async {
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        let mut syn = [0u8; 35];
        syn[0] = 0xED;
        let mut buf = [0u8; 4096];

        let cli1 = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        cli1.connect(bind_addr).await.unwrap();
        cli1.send(&syn).await.unwrap();
        let n1 = tokio::time::timeout(std::time::Duration::from_secs(2), cli1.recv(&mut buf))
            .await
            .expect("cli1 syn ack timeout")
            .unwrap();
        assert_eq!(n1, 5);
        assert_eq!(buf[0], 0xEE);
        let conv1 = u32::from_le_bytes(buf[1..5].try_into().unwrap());

        let mut kcp1 = crate::network::kcp::Kcp::new(conv1);
        kcp1.set_mtu(1400).unwrap();
        kcp1.set_nodelay(1, 10, 2, true);
        kcp1.set_wnd_size(512, 512);
        let hb_bytes = sonoro_proto::pb::HeartbeatRequest::default().encode_to_vec();
        // Send a burst of un-ACKed requests and drop cli1 without draining responses.
        for i in 1..=32u32 {
            kcp1.send(&kcp_req_frame(
                i,
                i as u16,
                sonoro_proto::pb::HeartbeatRequest::MSG_ID,
                &hb_bytes,
            ))
            .unwrap();
        }
        let mut pkts = Vec::new();
        kcp1.update(10, &mut |p| pkts.push(p.to_vec()));
        for p in pkts.drain(..) {
            let _ = cli1.send(&p).await;
        }
        drop(cli1);

        // Immediately reconnect with cli2 -> KRKCP_ACK and HeartbeatResponse must arrive promptly.
        let cli2 = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        cli2.connect(bind_addr).await.unwrap();
        let tsyn2 = Instant::now();
        cli2.send(&syn).await.unwrap();
        let n2 = tokio::time::timeout(std::time::Duration::from_secs(2), cli2.recv(&mut buf))
            .await
            .expect("cli2 syn ack timeout")
            .unwrap();
        assert_eq!(n2, 5);
        assert_eq!(buf[0], 0xEE);
        assert!(tsyn2.elapsed() < std::time::Duration::from_secs(1));
        let conv2 = u32::from_le_bytes(buf[1..5].try_into().unwrap());

        let mut kcp2 = crate::network::kcp::Kcp::new(conv2);
        kcp2.set_mtu(1400).unwrap();
        kcp2.set_nodelay(1, 10, 2, true);
        kcp2.set_wnd_size(512, 512);
        kcp2.send(&kcp_req_frame(
            1,
            1,
            sonoro_proto::pb::HeartbeatRequest::MSG_ID,
            &hb_bytes,
        ))
        .unwrap();
        kcp2.update(10, &mut |p| pkts.push(p.to_vec()));
        for p in pkts.drain(..) {
            cli2.send(&p).await.unwrap();
        }
        let mut got_hb2 = false;
        for tick in 1..100u32 {
            if let Ok(Ok(rlen)) =
                tokio::time::timeout(std::time::Duration::from_millis(10), cli2.recv(&mut buf))
                    .await
            {
                let _ = kcp2.input(&buf[..rlen]);
                while let Ok(pkt) = kcp2.recv_vec() {
                    if pkt.len() > 3 {
                        got_hb2 = true;
                    }
                }
                kcp2.update(10 + tick * 10, &mut |p| pkts.push(p.to_vec()));
                for p in pkts.drain(..) {
                    let _ = cli2.send(&p).await;
                }
                if got_hb2 {
                    break;
                }
            }
        }
        assert!(got_hb2, "cli2 heartbeat after unacked burst must succeed");
    });

    let _ = tx_shut.send(true);
    srv_handle.abort();
}

#[test]
fn audit_145_trample_leisure_parkour_stop_and_challenge_unlocks() {
    use crate::network::handlers::{events_misc, map, quest};
    use sonoro_gamesv_logic::helpers::condition;
    use sonoro_proto::enums::{ElevatorState, RangeType, TrampleGearTransition};
    use sonoro_proto::pb::{
        BtGiveUpRequest, EntityAccessRangeRequest, ParkourChallengeRequest,
        ParkourChallengeTransRequest, TrampleGearTransitionNotify,
    };

    let _ = ElevatorState::End;
    let mut h = TestHarness::new("audit_145_trample_parkour", Some(8));
    let mut events = EventQueue::default();
    {
        let sc = h.state.scene.as_mut().expect("scene");
        let role_ent = sc
            .spawn_with_net_id(
                110_201,
                EntityComponentStorage::new(
                    110_201,
                    ConfigComponent {
                        camp: 1,
                        config_id: 1102,
                        entity_type: EntityType::Player,
                        config_type: ConfigType::Character,
                        state: EntityState::Default,
                    },
                ),
            )
            .expect("spawn active role 1102");
        sc.formation_info.cur_formation = 0;
        sc.formation_info.formations[0] = Formation {
            cur_role: 1102,
            name: None,
            roles: [
                Some(FormationRole {
                    role_id: 1102,
                    entity_id: role_ent.net_id,
                    ..Default::default()
                }),
                None,
                None,
            ],
        };
    }
    let _ = events.drain_all().count();
    h.state
        .player_components
        .quest
        .info
        .finished_quests
        .push(quest_engine::PROLOGUE_QUEST_ID);

    // 1. TrampleComponent pressure plate (Gameplay541, 122006969) emits Down/Up transitions cleanly.
    entity_cmd::spawn_with_location(
        &mut events,
        h.state.scene.as_mut().unwrap(),
        &h.state.fs,
        &h.state.assets,
        &mut h.state.conn,
        &h.state.player_components.basic,
        122_006_969,
        Some(false),
        Some(false),
        Some(8),
        None,
        true,
    )
    .expect("spawn trample 122006969");
    let trample_nid = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(122_006_969)
        .expect("trample spawned");
    let role_nid = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .current_role_entity_id();
    assert!(role_nid > 0, "notify_join_scene must spawn active role entity");
    h.drain_count();
    let _ = events.drain_all().count();

    let _ = map::handle_entity_access_range_request(
        &mut h.state,
        &mut events,
        EntityAccessRangeRequest {
            EntityId: trample_nid,
            RangeType: Some(RangeType::RangeEnter),
            EntitiesToCheck: vec![role_nid],
        },
    )
    .expect("trample enter");
    let _ = events.drain_all().count();
    assert!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .entity(trample_nid)
            .unwrap()
            .world_item
            .trample_down,
        "TrampleComponent must enter pressed state on RangeEnter"
    );
    let trample_down_notifs: Vec<TrampleGearTransitionNotify> =
        h.drain_decoded(TrampleGearTransitionNotify::MSG_ID);
    assert!(trample_down_notifs.iter().any(|n| {
        n.TrampleGearEntiyId == trample_nid
            && n.TrampleGearTransition == Some(TrampleGearTransition::Down)
    }));

    let _ = map::handle_entity_access_range_request(
        &mut h.state,
        &mut events,
        EntityAccessRangeRequest {
            EntityId: trample_nid,
            RangeType: Some(RangeType::RangeLeave),
            EntitiesToCheck: vec![role_nid],
        },
    )
    .expect("trample leave non-reset");
    let _ = events.drain_all().count();
    assert!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .entity(trample_nid)
            .unwrap()
            .world_item
            .trample_down,
        "TrampleComponent 122006969 overrides IsResetGear=false and stays pressed on RangeLeave"
    );

    // 1b. Default Gameplay541 (102002394, IsResetGear=true from template) emits both Down and Up transitions.
    entity_cmd::spawn_with_location(
        &mut events,
        h.state.scene.as_mut().unwrap(),
        &h.state.fs,
        &h.state.assets,
        &mut h.state.conn,
        &h.state.player_components.basic,
        102_002_394,
        Some(false),
        Some(false),
        Some(8),
        None,
        true,
    )
    .expect("spawn trample 102002394");
    let reset_trample_nid = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(102_002_394)
        .expect("reset trample spawned");
    h.drain_count();
    let _ = events.drain_all().count();

    let _ = map::handle_entity_access_range_request(
        &mut h.state,
        &mut events,
        EntityAccessRangeRequest {
            EntityId: reset_trample_nid,
            RangeType: Some(RangeType::RangeEnter),
            EntitiesToCheck: vec![role_nid],
        },
    )
    .expect("reset trample enter");
    let _ = events.drain_all().count();
    assert!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .entity(reset_trample_nid)
            .unwrap()
            .world_item
            .trample_down,
        "TrampleComponent 102002394 must enter pressed state on RangeEnter"
    );
    let _ = h.drain_decoded::<TrampleGearTransitionNotify>(TrampleGearTransitionNotify::MSG_ID);

    let _ = map::handle_entity_access_range_request(
        &mut h.state,
        &mut events,
        EntityAccessRangeRequest {
            EntityId: reset_trample_nid,
            RangeType: Some(RangeType::RangeLeave),
            EntitiesToCheck: vec![role_nid],
        },
    )
    .expect("reset trample leave");
    let _ = events.drain_all().count();
    assert!(
        !h.state
            .scene
            .as_ref()
            .unwrap()
            .entity(reset_trample_nid)
            .unwrap()
            .world_item
            .trample_down,
        "TrampleComponent 102002394 must release on RangeLeave"
    );
    let trample_up_notifs: Vec<TrampleGearTransitionNotify> =
        h.drain_decoded(TrampleGearTransitionNotify::MSG_ID);
    assert!(trample_up_notifs.iter().any(|n| {
        n.TrampleGearEntiyId == reset_trample_nid
            && n.TrampleGearTransition == Some(TrampleGearTransition::Up)
    }));

    // 2. 3D LeisureInteract safety covers Bounce/Swing/Slide while keeping Catapult entity-only.
    for opt_type in ["Bounce", "Slide", "Soar2", "PainCoveringHead", "WindProtagonistParkour1"] {
        let act = serde_json::json!({
            "Name": "LeisureInteract",
            "Params": { "Option": { "Type": opt_type } }
        });
        assert!(
            quest_engine::triggers::is_safe_bt_leisure_interact(&act),
            "LeisureInteract {opt_type} must be BT-safe"
        );
    }
    for opt_type in ["Swing", "MotorEnterSlide", "FoxPushBox"] {
        let with_id = serde_json::json!({
            "Name": "LeisureInteract",
            "Params": { "Option": { "Type": opt_type, "EntityId": 12345 } }
        });
        assert!(
            quest_engine::triggers::is_safe_bt_leisure_interact(&with_id),
            "LeisureInteract {opt_type} with EntityId must be BT-safe"
        );
        let without_id = serde_json::json!({
            "Name": "LeisureInteract",
            "Params": { "Option": { "Type": opt_type } }
        });
        assert!(
            !quest_engine::triggers::is_safe_bt_leisure_interact(&without_id),
            "LeisureInteract {opt_type} without EntityId must not be BT-safe"
        );
    }
    let catapult = serde_json::json!({
        "Name": "LeisureInteract",
        "Params": { "Option": { "Type": "Catapult" } }
    });
    assert!(!quest_engine::triggers::is_safe_bt_leisure_interact(&catapult));

    // 3. Parkour challenges & gameplay samples stay locked early game (before Function 10053 + Condition 13000010).
    assert!(!condition::is_parkour_unlocked(&h.state.eval_context()));
    let locked_pk = events_misc::handle_parkour_challenge_request(&mut h.state, ParkourChallengeRequest {})
        .expect("parkour req while locked");
    assert!(locked_pk.Challenges.is_empty());
    let lp_parkour = h
        .state
        .assets
        .tables
        .level_play_data
        .get_data_by_id(&124_000_079)
        .expect("lp 124000079");
    assert!(!misc_logic::is_level_play_open_globally(
        &h.state.eval_context(),
        &lp_parkour,
    ));
    let lp_sample = h
        .state
        .assets
        .tables
        .level_play_data
        .get_data_by_id(&610_000_000)
        .expect("lp 610000000");
    assert!(!misc_logic::is_level_play_open_globally(
        &h.state.eval_context(),
        &lp_sample,
    ));
    assert!(misc_logic::is_entity_blocked_by_locked_level_play(
        &h.state.eval_context(),
        8,
        124_003_592,
    ));
    let mm_locked = misc_logic::build_map_mark_info_notify(
        &h.state.assets,
        &h.state.player_components.map,
        &h.state.player_components.basic,
        &h.state.player_components.quest,
    );
    assert!(
        !mm_locked.ShowMarkIds.iter().any(|m| m.MarkId == 10001),
        "Parkour MapMark 10001 must stay hidden before Parkour unlocks"
    );

    // 4. Unlock Parkour (Func 10053 + Quest 139000029 finished + Lv 14), enter 124000079, and verify GiveUp stops it cleanly.
    h.state
        .player_components
        .basic
        .info
        .attributes
        .level = 14;
    h.state
        .player_components
        .quest
        .info
        .unlocked_systems
        .push(10053);
    h.state
        .player_components
        .quest
        .info
        .finished_quests
        .push(139_000_029);
    assert!(condition::is_parkour_unlocked(&h.state.eval_context()));
    assert!(misc_logic::is_level_play_open_globally(
        &h.state.eval_context(),
        &lp_parkour,
    ));
    let mm_unlocked = misc_logic::build_map_mark_info_notify(
        &h.state.assets,
        &h.state.player_components.map,
        &h.state.player_components.basic,
        &h.state.player_components.quest,
    );
    assert!(mm_unlocked.ShowMarkIds.iter().any(|m| m.MarkId == 10001));

    let trans_resp = events_misc::handle_parkour_challenge_trans_request(
        &mut h.state,
        ParkourChallengeTransRequest { ChallengeId: 2 },
    )
    .expect("parkour trans 2");
    assert_eq!(trans_resp.ErrorCode, Some(ErrorCode::Success));

    {
        let mut sc = h.state.scene.take().unwrap();
        let mut lp_ctx = level_play::LevelPlayContext {
            assets: &h.state.assets,
            fs: &h.state.fs,
            sink: &mut h.state.conn,
            scene: &mut sc,
            scene_comp: Some(&mut h.state.player_components.scene),
            events: &mut events,
            basic_comp: &mut h.state.player_components.basic,
            inventory_comp: &mut h.state.player_components.inventory,
            weapon_comp: &mut h.state.player_components.weapon,
            echo_comp: &mut h.state.player_components.echo,
            map_comp: &mut h.state.player_components.map,
            quest_comp: &mut h.state.player_components.quest,
            role_comp: Some(&mut h.state.player_components.role),
            guide_comp: Some(&mut h.state.player_components.guide),
            mail_comp: Some(&mut h.state.player_components.mail),
            progress_comp: Some(&mut h.state.player_components.progress),
            activity_notify: None,
        };
        level_play::on_player_move(&mut lp_ctx, -37326.62, 114371.23, 4541.35)
            .expect("enter parkour 124000079");
        h.state.scene = Some(sc);
    }
    let _ = events.drain_all().count();
    assert!(
        h.state
            .player_components
            .quest
            .info
            .progress
            .entered_level_plays
            .contains(&124_000_079),
        "Parkour 124000079 must enter once unlocked and triggered"
    );

    quest::handle_bt_give_up_request(
        &mut h.state,
        &mut events,
        BtGiveUpRequest {
            TreeOwnerId: 124_000_079,
            TreeIncId: 0,
            NodeId: 0,
        },
    )
    .expect("give up parkour 124000079");
    let _ = events.drain_all().count();
    assert!(
        !h.state
            .player_components
            .quest
            .info
            .progress
            .entered_level_plays
            .contains(&124_000_079),
        "BtGiveUpRequest must exit Parkour challenge even when SaveConfig checkpoint exists"
    );
    assert!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .suppressed_auto_enter_lps
            .contains(&124_000_079)
    );
}

#[test]
fn audit_146_elevator_airwall_jinzhou_npcs_tower_and_tod_lock() {
    use crate::network::handlers::{scene as scene_handler, tower, world_puzzle};
    use sonoro_proto::enums::{ElevatorState, SceneDateUpdateReason};
    use sonoro_proto::pb::{
        AccessPasserbyNpcSpawnerRequest, ElevatorStateChangeRequest, TowerRequest,
        TowerSeasonUpdateRequest, UpdateSceneDateRequest, VfxNpcPatrolFinishRequest,
    };

    let mut h = TestHarness::new("audit_146_world_fixes", Some(8));
    let mut events = EventQueue::default();
    h.state
        .player_components
        .quest
        .info
        .finished_quests
        .push(quest_engine::PROLOGUE_QUEST_ID);

    // 1. Spawning near Elevator 109002461 fires EntityGroup 109900001 and closes AirWall 109900000.
    {
        let mut sc = h.state.scene.take().unwrap();
        scene_logic::handle_spatial_spawns_check(
            [-31895.0, 120726.0, 4876.0],
            &mut events,
            &mut sc,
            Some(&mut h.state.player_components.scene),
            &h.state.fs,
            &h.state.assets,
            &mut h.state.conn,
            &mut h.state.player_components.basic,
            &mut h.state.player_components.inventory,
            &mut h.state.player_components.weapon,
            &mut h.state.player_components.echo,
            &mut h.state.player_components.map,
            &mut h.state.player_components.quest,
            Some(&mut h.state.player_components.guide),
            Some(&mut h.state.player_components.mail),
            &mut h.state.player_components.progress,
            &mut h.state.player_components.role,
            None,
        )
        .expect("spawn near elevator 109002461");
        h.state.scene = Some(sc);
    }
    let _ = events.drain_all().count();
    let lift_nid = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(109_002_461)
        .expect("lift 109002461 spawned");
    assert!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .find_entity_net_id_by_config_id(109_900_000)
            .is_some(),
        "AirWall 109900000 must spawn near lift"
    );
    assert_eq!(
        h.state
            .player_components
            .quest
            .info
            .get_entity_state(109_900_000),
        Some("关卡.Common.状态.常态"),
        "Elevator Floor 1 must close AirWall 109900000 on spawn"
    );

    world_puzzle::handle_elevator_state_change_request(
        &mut h.state,
        ElevatorStateChangeRequest {
            EntityId: lift_nid,
            TagState: 2,
            State: Some(ElevatorState::End),
        },
    )
    .expect("move elevator to floor 2");
    assert_eq!(
        h.state
            .player_components
            .quest
            .info
            .get_entity_state(109_900_000),
        Some("关卡.Common.状态.激活"),
        "Moving elevator to Floor 2 must activate AirWall 109900000"
    );
    world_puzzle::handle_elevator_state_change_request(
        &mut h.state,
        ElevatorStateChangeRequest {
            EntityId: lift_nid,
            TagState: 1,
            State: Some(ElevatorState::End),
        },
    )
    .expect("move elevator back to floor 1");
    assert_eq!(
        h.state
            .player_components
            .quest
            .info
            .get_entity_state(109_900_000),
        Some("关卡.Common.状态.常态"),
        "Returning elevator to Floor 1 must re-close AirWall 109900000"
    );
    h.drain_count();

    // 2. Jinzhou NPCs (SimpleNPC216 SubEntityType == 1) and Gameplay581 PasserbyNpc spawner (SubEntityType == 2).
    {
        let mut sc = h.state.scene.take().unwrap();
        scene_logic::handle_spatial_spawns_check(
            [-43200.0, 96000.0, 1000.0],
            &mut events,
            &mut sc,
            Some(&mut h.state.player_components.scene),
            &h.state.fs,
            &h.state.assets,
            &mut h.state.conn,
            &mut h.state.player_components.basic,
            &mut h.state.player_components.inventory,
            &mut h.state.player_components.weapon,
            &mut h.state.player_components.echo,
            &mut h.state.player_components.map,
            &mut h.state.player_components.quest,
            Some(&mut h.state.player_components.guide),
            Some(&mut h.state.player_components.mail),
            &mut h.state.player_components.progress,
            &mut h.state.player_components.role,
            None,
        )
        .expect("spawn in Jinzhou");
        h.state.scene = Some(sc);
    }
    let _ = events.drain_all().count();
    let sc_ref = h.state.scene.as_ref().unwrap();
    let simple_nid = sc_ref
        .find_entity_net_id_by_config_id(11_000_339)
        .expect("SimpleNPC216 11000339 must spawn in Jinzhou");
    let simple_pb = sc_ref
        .entity(simple_nid)
        .unwrap()
        .to_proto(&h.state.assets, 0);
    assert_eq!(
        simple_pb.SubEntityType, 1,
        "SimpleNPC216 must emit SubEntityType=1"
    );
    assert!(
        sc_ref
            .entities
            .iter()
            .any(|e| e.world_item.npc_spawn_id == 11_000_704),
        "Jinzhou Gameplay581 spawner 11000704 must auto-spawn PasserbyNpc pedestrians"
    );
    world_puzzle::handle_access_passerby_npc_spawner_request(
        &mut h.state,
        &mut events,
        AccessPasserbyNpcSpawnerRequest {
            EntityId: 11_000_704,
            SplineConfigId: 140_800_452,
            IsSplneNotValid: true,
        },
    )
    .expect("spawn passerby on spline 140800452");
    let walker_nid = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .entities
        .iter()
        .find(|e| e.world_item.npc_spawn_id == 11_000_704 && e.world_item.npc_spline_id == 140_800_452)
        .map(|e| e.net_id)
        .expect("PasserbyNpc spawned for spline 140800452");
    world_puzzle::handle_vfx_npc_patrol_finish_request(
        &mut h.state,
        &mut events,
        VfxNpcPatrolFinishRequest {
            EntityId: walker_nid,
        },
    )
    .expect("finish passerby patrol");
    assert!(h.state.scene.as_ref().unwrap().entity(walker_nid).is_none());
    h.drain_count();

    // 3. Tower MaxUnlockDifficulty stays 0 while Function 10055 is locked, then announces 1 once.
    let t_locked = tower::handle_tower_request(&mut h.state, TowerRequest {}).expect("tower locked");
    assert_eq!(t_locked.TowerInfo.unwrap().MaxUnlockDifficulty, 0);
    let ts_locked = tower::handle_tower_season_update_request(&mut h.state, TowerSeasonUpdateRequest {})
        .expect("season update locked");
    assert_eq!(ts_locked.MaxUnlockDifficulty, 0);

    h.state.player_components.basic.info.attributes.level = 15;
    let ts_first = tower::handle_tower_season_update_request(&mut h.state, TowerSeasonUpdateRequest {})
        .expect("season update first unlock");
    assert_eq!(ts_first.MaxUnlockDifficulty, 1);
    let ts_second = tower::handle_tower_season_update_request(&mut h.state, TowerSeasonUpdateRequest {})
        .expect("season update repeat must not re-open banner");
    assert_eq!(ts_second.MaxUnlockDifficulty, 0);

    // 4. TOD TimeFlowAuto must not darken early-game sky before Function 10018 unlocks, and SetTime defers past PlayFlow.
    let before_hr = h.state.scene.as_ref().unwrap().instance.map_time.hour;
    scene_handler::handle_update_scene_date_request(
        &mut h.state,
        &mut events,
        UpdateSceneDateRequest {
            AddDays: 0,
            Hour: 22,
            Minute: 30,
            Reason: Some(SceneDateUpdateReason::TimeFlowAuto),
        },
    )
    .expect("time flow auto before 10018");
    assert_eq!(
        h.state.scene.as_ref().unwrap().instance.map_time.hour,
        before_hr,
        "TimeFlowAuto drift must stay locked until Function 10018 (TimeOfDay) unlocks"
    );

    if let Some(sc) = h.state.scene.as_mut() {
        sc.clear_active_flow();
        sc.clear_pending_flows();
    }
    let mut cbs = quest_engine::action_callbacks();
    let flow_then_time = vec![
        serde_json::json!({
            "Name": "PlayFlow",
            "Params": { "FlowListName": "剧情_新主线_CE版_序章", "FlowId": 1, "StateId": 18 }
        }),
        serde_json::json!({
            "Name": "SetTime",
            "Params": { "Hour": 19, "Min": 30, "ShowUi": false }
        }),
    ];
    execute_action_list(
        &mut h.state.quest_context(&mut events),
        &mut cbs,
        139_000_027,
        223,
        &flow_then_time,
    )
    .expect("defer SetTime past PlayFlow");
    assert_ne!(
        h.state.scene.as_ref().unwrap().instance.map_time.hour,
        19,
        "SetTime after sync PlayFlow must NOT apply before the flow ends"
    );
    while let Some(sc) = h.state.scene.as_ref()
        && sc.active_flow_inc_id != 0
    {
        let inc = sc.active_flow_inc_id;
        let _ = crate::network::handlers::flow::handle_flow_end_request(
            &mut h.state,
            &mut events,
            sonoro_proto::pb::FlowEndRequest {
                FlowIncId: inc,
                OptionInfos: BTreeMap::new(),
                IsSkip: true,
                ..Default::default()
            },
        )
        .expect("end flow");
        let _ = events.drain_all().count();
    }
    assert_eq!(h.state.scene.as_ref().unwrap().instance.map_time.hour, 19);
}

#[test]
fn audit_147_ch2_cctv_alert_area_sneak_and_delay_state() {
    use crate::network::handlers::{combat_sync, world_puzzle};
    use crate::network::state::State;
    use sonoro_gamesv_logic::helpers::{alert, condition};
    use sonoro_proto::enums::SneakFinishType;
    use sonoro_proto::pb::{
        ChangeEntityStateRequest, EntityCameraAlertRequest, QuickHackSkillRequest, SneakFinishRequest,
        SneakNotify, SneakRequest, SneakTimeRequest,
    };

    let mut h = TestHarness::new("audit_147_ch2_cctv", Some(100));
    let mut events = EventQueue::default();

    // 1) All world gameplay entity types unblocked in spawn table.
    let mut cfg_stub = LevelEntityConfig::default();
    cfg_stub.Id = 1;
    cfg_stub.EntityId = 999_999;
    cfg_stub.MapId = 100;
    for bpt in [
        BpEntityType::Monitor,
        BpEntityType::DaemonHack,
        BpEntityType::DollGrabShowcase,
        BpEntityType::ExhibitBase,
        BpEntityType::Furniture,
        BpEntityType::Chair,
    ] {
        assert!(
            is_spawnable_item_config(&cfg_stub, bpt),
            "{bpt:?} must be spawnable"
        );
    }

    // Spawn real Monitor (36000369) and QuickHack target (39700001) on Map 100.
    let (mon_nid, qh_nid) = {
        let State {
            scene,
            fs,
            assets,
            conn,
            player_components,
            ..
        } = &mut h.state;
        let sc = scene.as_mut().expect("scene");
        let m = entity_cmd::spawn_with_location_and_progress(
            &mut events,
            sc,
            fs,
            assets,
            conn,
            &player_components.basic,
            36_000_369,
            Some(false),
            Some(false),
            Some(100),
            None,
            true,
            &player_components.progress.info,
            false,
            true,
        )
        .expect("spawn Monitor")
        .expect("Monitor handle");
        let q = entity_cmd::spawn_with_location_and_progress(
            &mut events,
            sc,
            fs,
            assets,
            conn,
            &player_components.basic,
            39_700_001,
            Some(false),
            Some(false),
            Some(100),
            None,
            true,
            &player_components.progress.info,
            false,
            true,
        )
        .expect("spawn QuickHack")
        .expect("QuickHack handle");
        (m.net_id, q.net_id)
    };
    let _ = events.drain_all().count();

    // 2) AlertArea + EntityCameraAlertRequest + CompareAlertValue Custom + CheckAlertAreaEnabled.
    let area_id = h
        .state
        .assets
        .alert_area_configs
        .keys()
        .copied()
        .next()
        .unwrap_or(1);
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = quest_engine::action_callbacks();
        let enable_params = serde_json::json!({
            "Option": { "Type": "EnableAlertArea", "AreaId": area_id, "IsEnable": true }
        });
        alert::apply_exec_alert_system_action(&mut qctx, &mut cbs, enable_params.as_object())
            .expect("enable AlertArea");
        let modify_params = serde_json::json!({
            "Option": {
                "Type": "ModifyAlertValue",
                "AreaId": area_id,
                "SetType": { "Type": 3, "CustomValue": 10.0 }
            }
        });
        alert::apply_exec_alert_system_action(&mut qctx, &mut cbs, modify_params.as_object())
            .expect("set AlertArea value");
        assert!(alert::is_alert_area_enabled(
            qctx.progress_comp.as_deref(),
            qctx.scene.as_deref(),
            area_id
        ));
    }
    let alert_resp = world_puzzle::handle_entity_camera_alert_request(
        &mut h.state,
        EntityCameraAlertRequest {
            EntityId: mon_nid,
            IsAlert: true,
        },
    )
    .expect("camera alert");
    assert_eq!(alert_resp.ErrorCode, Some(ErrorCode::Success));
    {
        let sc = h.state.scene.as_ref().unwrap();
        let rt = sc.alert_areas.get(&area_id).expect("AlertArea runtime");
        assert!(rt.alert_value >= 10.0);
        let qctx = h.state.quest_context(&mut events);
        let eval_ctx = qctx.make_eval_context();
        assert!(eval_single_inline_condition(
            &eval_ctx,
            &serde_json::json!({
                "Type": "CompareAlertValue",
                "AreaId": area_id,
                "CompareType": "Ge",
                "CompareValue": { "Type": 2, "CompareValue": 5.0 }
            })
        ));
        assert!(eval_single_inline_condition(
            &eval_ctx,
            &serde_json::json!({
                "Type": "CheckAlertAreaEnabled",
                "AreaId": area_id
            })
        ));
    }

    // 3) QuickHackSkillRequest & Sneak lifecycle.
    let qh_resp = combat_sync::handle_quick_hack_skill_request(
        &mut h.state,
        &mut events,
        QuickHackSkillRequest {
            EntityId: qh_nid,
            SkillId: 1,
        },
    )
    .expect("QuickHack skill");
    assert_eq!(qh_resp.ErrorCode, Some(ErrorCode::Success));

    let sneak_resp = world_puzzle::handle_sneak_request(
        &mut h.state,
        SneakRequest {
            TreeOwnerId: 139_000_025,
            NodeId: 1,
            IsStart: true,
            TreeIncId: 139_000_025,
        },
    )
    .expect("SneakRequest start");
    assert_eq!(sneak_resp.ErrorId, Some(ErrorCode::Success));
    assert!(!h.drain_decoded::<SneakNotify>(SneakNotify::MSG_ID).is_empty());

    let sneak_t = world_puzzle::handle_sneak_time_request(
        &mut h.state,
        SneakTimeRequest {
            TreeIncId: 139_000_025,
            TreeOwnerId: 139_000_025,
        },
    )
    .expect("SneakTimeRequest");
    assert_eq!(sneak_t.ErrorId, Some(ErrorCode::Success));

    let sneak_fin = world_puzzle::handle_sneak_finish_request(
        &mut h.state,
        SneakFinishRequest {
            SneakId: 1,
            FinishType: Some(SneakFinishType::SneakSuccess),
        },
    )
    .expect("SneakFinish");
    assert_eq!(sneak_fin.ErrorCode, Some(ErrorCode::Success));

    // 4) DelayChangeState schedules & transitions state when due.
    let lock_id = gameplay_tags::id_from_name(
        &h.state.assets.tables.gameplay_tag_remap,
        "关卡.Common.状态.锁定",
    )
    .unwrap_or(0);
    if let Some(sc) = h.state.scene.as_mut() {
        sc.upsert_pending_state_change(
            36_000_369,
            String::new(),
            "关卡.Common.状态.锁定".into(),
            0,
        );
        let due = sc.drain_due_state_changes(i64::MAX);
        assert_eq!(due.len(), 1);
    }
    let ch_resp = world_puzzle::handle_change_entity_state_request(
        &mut h.state,
        ChangeEntityStateRequest {
            EntityId: mon_nid as i32,
            StateTagId: lock_id,
        },
    )
    .expect("change state");
    assert_eq!(ch_resp.ErrorCode, Some(ErrorCode::Success));
    let _ = condition::eval_entity_visible_component;
}

#[test]
fn audit_148_step3_beam_fan_jigsaw_foundation_hook_and_timeline() {
    use crate::network::handlers::{combat_sync, events_misc, minimal, world_puzzle};
    use crate::network::state::State;
    use sonoro_proto::enums::EntityBeamReceiveType;
    use sonoro_proto::pb::{
        ActionNotify, AddPlacementNotify, BeamCastHitPlayerRequest, BeControlledRequest,
        BoardGridPositionInfo, EntityBeamReceiveRequest, EntityFollowTrackRequest,
        EntitySendEventRequest, FoundationRequest, HookLockPointFinishRequest,
        ItemRelateFoundationNotify, MovePlacementNotify, MovePlacementRequest,
        PlaceItemOnBoardRequest, PositionAndRotate, PullingFoundationRequest,
        SetBaoziStateRequest, SetFanStateRequest, TimelineTraceControlRequest,
        TimelineTraceStartRequest, TurntableCompleteRequest, VacuumCleanerRequest, Vector,
    };

    let mut h = TestHarness::new("audit_148_puzzles", Some(8));
    let mut events = EventQueue::default();

    let (cast_nid, recv_nid, pull_nid, fnd2_nid, board_nid, track_nid, fan_nid) = {
        let State {
            scene,
            fs,
            assets,
            conn,
            player_components,
            ..
        } = &mut h.state;
        let sc = scene.as_mut().expect("scene");
        let mut spawn_one = |cfg_id: i64| -> i64 {
            entity_cmd::spawn_with_location_and_progress(
                &mut events,
                sc,
                fs,
                assets,
                conn,
                &player_components.basic,
                cfg_id,
                Some(false),
                Some(false),
                Some(8),
                None,
                true,
                &player_components.progress.info,
                false,
                true,
            )
            .expect("spawn ok")
            .expect("handle")
            .net_id
        };
        (
            spawn_one(133_003_485),
            spawn_one(133_003_491),
            spawn_one(106_901_929),
            spawn_one(114_900_011),
            spawn_one(102_002_159),
            spawn_one(102_002_091),
            spawn_one(106_002_504),
        )
    };
    h.drain_count();

    // 1) BeamCast & BeamReceive
    let bc = combat_sync::handle_beam_cast_hit_player_request(
        &mut h.state,
        BeamCastHitPlayerRequest { EntityId: cast_nid },
    )
    .expect("beam cast");
    assert_eq!(bc.Code, Some(ErrorCode::Success));
    let br = world_puzzle::handle_entity_beam_receive_request(
        &mut h.state,
        EntityBeamReceiveRequest {
            EntityId: recv_nid,
            ReceiveType: Some(EntityBeamReceiveType::CompleteAction),
        },
    )
    .expect("beam receive");
    assert_eq!(br.ErrorCode, Some(ErrorCode::Success));

    // 2) Projector SendEvent, Baozi, Fan
    let se = world_puzzle::handle_entity_send_event_request(
        &mut h.state,
        EntitySendEventRequest {
            EntityId: cast_nid,
            EventKey: b"beam_done".to_vec(),
        },
    )
    .expect("send event");
    assert_eq!(se.ErrorCode, Some(ErrorCode::Success));
    assert!(
        h.state
            .player_components
            .progress
            .info
            .has_claim("ent_self_ev:133003485:beam_done"),
        "expected ent_self_ev claim recorded"
    );
    let _ = world_puzzle::handle_set_baozi_state_request(
        &mut h.state,
        SetBaoziStateRequest {
            FanEntityId: fan_nid,
            BaoziEntityId: recv_nid,
            IsActive: 1,
        },
    )
    .expect("baozi");
    let _ = world_puzzle::handle_set_fan_state_request(
        &mut h.state,
        SetFanStateRequest {
            FanEntityId: fan_nid,
            IsActive: 1,
        },
    )
    .expect("fan");

    // 3) Jigsaw PlaceItemOnBoard & MovePlacement (with config_id + PosOnBoard notifies)
    let place = events_misc::handle_place_item_on_board_request(
        &mut h.state,
        PlaceItemOnBoardRequest {
            TargetBoardEntityId: board_nid,
            PlacementEntityId: pull_nid,
            ToPlace: 1,
            PosOnBoard: Some(BoardGridPositionInfo {
                Row: 1,
                Column: 2,
                RotAngle: 0,
            }),
            PosRot: None,
        },
    )
    .expect("place on board");
    assert_eq!(place.ErrCode, Some(ErrorCode::Success));
    let add_n = h.drain_decoded::<AddPlacementNotify>(AddPlacementNotify::MSG_ID);
    assert!(add_n.iter().any(|n| {
        n.BoardEntityConfigId == 102_002_159
            && n.GridInfo
                .as_ref()
                .is_some_and(|g| g.OccupyingEntityConfigId == 106_901_929)
    }));

    let mv = world_puzzle::handle_move_placement_request(
        &mut h.state,
        MovePlacementRequest {
            TargetBoardEntityId: board_nid,
            PlacementEntityId: pull_nid,
            PosOnBoard: Some(BoardGridPositionInfo {
                Row: 0,
                Column: 1,
                RotAngle: 90,
            }),
            PosRot: Some(PositionAndRotate::default()),
        },
    )
    .expect("move placement");
    assert_eq!(mv.ErrCode, Some(ErrorCode::Success));
    let mv_n = h.drain_decoded::<MovePlacementNotify>(MovePlacementNotify::MSG_ID);
    assert!(mv_n.iter().any(|n| n.PosOnBoard.is_some()));

    // 4) PullingObjectFoundation, Foundation, BeControlled, Turntable, Vacuum, FollowTrack, Hook, Timeline
    let _ = events_misc::handle_pulling_foundation_request(
        &mut h.state,
        PullingFoundationRequest {
            EntityId: pull_nid,
            AccusedEntityId: fnd2_nid,
            Pos: Some(Vector::default()),
            Rot: None,
        },
    )
    .expect("pulling foundation");
    let relate_n = h.drain_decoded::<ItemRelateFoundationNotify>(ItemRelateFoundationNotify::MSG_ID);
    assert!(
        relate_n
            .iter()
            .any(|n| n.FoundationEntityId == 106_901_929 && n.ItemEntityId == 114_900_011)
    );

    let _ = events_misc::handle_foundation_request(
        &mut h.state,
        FoundationRequest {
            EntityId: fnd2_nid,
            AccusedEntityId: recv_nid,
            ActiveOperate: 1,
            Pos: Some(Vector::default()),
            Rot: None,
        },
    )
    .expect("foundation");
    let _ = world_puzzle::handle_be_controlled_request(
        &mut h.state,
        BeControlledRequest {
            EntityId: recv_nid,
            IsControl: false,
        },
    )
    .expect("be_controlled detach");
    let _ = events_misc::handle_turntable_complete_request(
        &mut h.state,
        TurntableCompleteRequest { EntityId: fan_nid },
    )
    .expect("turntable");
    let _ = events_misc::handle_vacuum_cleaner_request(
        &mut h.state,
        VacuumCleanerRequest {
            SkillId: 1,
            SceneOwnerId: 0,
            AdsorbEntityIncId: fan_nid,
            EntityIncIds: vec![recv_nid],
            Type: None,
        },
    )
    .expect("vacuum");
    let ft = minimal::handle_entity_follow_track_request(
        &mut h.state,
        EntityFollowTrackRequest {
            EntityId: track_nid,
        },
    )
    .expect("follow track");
    assert_eq!(ft.ErrorCode, Some(ErrorCode::Success));
    let _ = world_puzzle::handle_hook_lock_point_finish_request(
        &mut h.state,
        HookLockPointFinishRequest { EntityId: fan_nid },
    )
    .expect("hook finish");
    let _ = world_puzzle::handle_timeline_trace_start_request(
        &mut h.state,
        TimelineTraceStartRequest {
            EntityId: fan_nid,
            Index: 0,
        },
    )
    .expect("timeline start");
    let _ = world_puzzle::handle_timeline_trace_control_request(
        &mut h.state,
        TimelineTraceControlRequest {
            Forward: true,
            EntityId: fan_nid,
        },
    )
    .expect("timeline control");
    let _ = ActionNotify::MSG_ID;
}

#[test]
fn audit_149_roll_block_grid_physics_and_progression() {
    use crate::network::connection::drain_event_queue_best_effort;
    use crate::network::handlers::events_major;
    use sonoro_gamesv_logic::helpers::roll_block;
    use sonoro_proto::enums::RbGridDirection;
    use sonoro_proto::pb::{
        RbBlockPbStateStateOneof, RbBlockStateChangeNotify, RbInput, RbRollInput,
        RollBlockCloseGamePlayNotify, RollBlockExitGamePlayRequest,
        RollBlockGamePlayReadyRequest, RollBlockInputRequest, RollBlockMovementFinishRequest,
        RollBlockOpenGamePlayNotify, RollBlockResetGamePlayNotify,
        RollBlockResetGamePlayRequest, RollBlockToggleHintRequest,
        RollBlockUpdateAvailableInputsNotify, RollBlockUpdateGamePlayNotify,
    };

    let mut h = TestHarness::new("audit_149_roll_block", Some(100));
    let mut events = EventQueue::default();

    // 1) RollBlock & RollBlockTemplate assets loaded cleanly.
    assert!(h.state.assets.roll_blocks.contains_key(&700_004));
    assert!(h.state.assets.roll_blocks.contains_key(&700_001));
    assert!(h.state.assets.roll_block_templates.contains_key(&100_001));

    // Activate LevelPlay 41000000 node 5 (FinishRollBlock for CenterEntityId 41000018, Group 700004).
    h.state
        .player_components
        .quest
        .info
        .progress
        .entered_level_plays
        .push(41_000_000);
    h.state
        .player_components
        .progress
        .info
        .set_key_int("lp_act:41000000:5", 1);

    let launched = {
        let mut qctx = h.state.quest_context(&mut events);
        roll_block::try_launch_for_trigger(&mut qctx, "Interact", 41_700_031)
            .expect("launch roll block")
    };
    assert!(launched, "FinishRollBlock must launch on Interact trigger");
    drain_event_queue_best_effort(&mut events, &mut h.state);

    let opens = h.drain_decoded::<RollBlockOpenGamePlayNotify>(RollBlockOpenGamePlayNotify::MSG_ID);
    assert_eq!(opens.len(), 1);
    let open_info = opens[0].Info.as_ref().expect("open info");
    let inc_id = open_info.IncId;
    assert_eq!(open_info.GroupId, 700_004);
    assert_eq!(open_info.Difficulty, 1);
    assert!(!open_info.InitInvisibleEntityIds.is_empty());
    let sc = h.state.scene.as_ref().expect("scene");
    assert!(
        open_info
            .InitInvisibleEntityIds
            .iter()
            .all(|nid| sc.entity(*nid).is_some()),
        "RollBlock must spawn board entities into scene"
    );
    assert!(
        sc.entities.iter().any(|e| e.world_item.rb_block.is_some()),
        "RollBlock must spawn at least one RbBlock"
    );
    assert!(
        sc.entities.iter().any(|e| e.world_item.rb_floor.is_some()),
        "RollBlock must spawn at least one RbFloor"
    );

    // 2) Ready -> pushes AvailableInputs.
    events_major::handle_roll_block_game_play_ready_request(
        &mut h.state,
        RollBlockGamePlayReadyRequest { IncId: inc_id },
    )
    .expect("ready");
    let avail = h.drain_decoded::<RollBlockUpdateAvailableInputsNotify>(
        RollBlockUpdateAvailableInputsNotify::MSG_ID,
    );
    assert_eq!(avail.len(), 1);
    assert!(!avail[0].AvailableInputs.is_empty());

    // 3) Replay HintSteps for 700004 Diff 1 -> should solve Diff 1 and push Diff 2 update!
    let blk_nid = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .roll_block_sessions
        .get(&inc_id)
        .unwrap()
        .blocks[0]
        .net_id;
    let hints: Vec<RbGridDirection> = h
        .state
        .assets
        .roll_blocks
        .get(&700_004)
        .unwrap()
        .Levels[0]
        .HintSteps
        .iter()
        .map(|s| match s.Direction.as_str() {
            "Backward" => RbGridDirection::RbBackward,
            "Right" => RbGridDirection::RbRight,
            "Left" => RbGridDirection::RbLeft,
            _ => RbGridDirection::RbForward,
        })
        .collect();
    assert!(!hints.is_empty());

    for (idx, dir) in hints.iter().enumerate() {
        events_major::handle_roll_block_input_request(
            &mut h.state,
            RollBlockInputRequest {
                IncId: inc_id,
                Input: Some(RbInput {
                    Roll: Some(RbRollInput {
                        Direction: Some(*dir),
                    }),
                }),
            },
        )
        .expect("input");
        let st_n = h.drain_decoded::<RbBlockStateChangeNotify>(RbBlockStateChangeNotify::MSG_ID);
        assert!(
            matches!(
                st_n.last().and_then(|n| n.State.as_ref()).and_then(|s| s.State.as_ref()),
                Some(RbBlockPbStateStateOneof::MovingState(_))
            ),
            "step {idx} must emit MovingState"
        );
        events_major::handle_roll_block_movement_finish_request(
            &mut h.state,
            RollBlockMovementFinishRequest {
                IncId: inc_id,
                EntityId: blk_nid,
            },
        )
        .expect("movement finish");
    }

    let updates =
        h.drain_decoded::<RollBlockUpdateGamePlayNotify>(RollBlockUpdateGamePlayNotify::MSG_ID);
    assert_eq!(
        updates.len(),
        1,
        "Completing Difficulty 1 of 700004 must advance to Difficulty 2"
    );
    assert_eq!(updates[0].Info.as_ref().unwrap().Difficulty, 2);

    // 4) Reset, ToggleHint, Exit cleanly.
    events_major::handle_roll_block_toggle_hint_request(
        &mut h.state,
        RollBlockToggleHintRequest {
            IncId: inc_id,
            IsOpen: true,
        },
    )
    .expect("toggle hint");
    events_major::handle_roll_block_reset_game_play_request(
        &mut h.state,
        RollBlockResetGamePlayRequest { IncId: inc_id },
    )
    .expect("reset");
    assert!(
        !h.drain_decoded::<RollBlockResetGamePlayNotify>(RollBlockResetGamePlayNotify::MSG_ID)
            .is_empty()
    );
    events_major::handle_roll_block_exit_game_play_request(
        &mut h.state,
        RollBlockExitGamePlayRequest { IncId: inc_id },
    )
    .expect("exit");
    assert!(
        !h.drain_decoded::<RollBlockCloseGamePlayNotify>(RollBlockCloseGamePlayNotify::MSG_ID)
            .is_empty()
    );
}

#[test]
fn audit_150_doll_grab_exhibit_furniture_and_spring_festival() {
    use crate::network::handlers::{activity, events_major, events_misc, world_puzzle};
    use crate::network::state::State;
    use sonoro_proto::pb::{
        ActivityDataDataOneof, DollDeliveryNotify, DollDeliveryRequest, DollGarbInsertCoinRequest,
        DollGarbStartRequest, DollGrabRequest, DollGrabStopRequest, DollGrabTimeBallRequest,
        EntityItemBundleInfo, ExhibitionItemSaveRequest, FurnitureDiySaveRequest,
        FurnitureDiySlotInfo, SpringFestivalAtmosphereUpdateNotify,
    };

    let mut h = TestHarness::new("audit_150_doll_furn", Some(8));
    let mut events = EventQueue::default();

    // 1) Spawn DollGrabMachine (150750068) on Map 8.
    let doll_machine_nid = {
        let State {
            scene,
            fs,
            assets,
            conn,
            player_components,
            ..
        } = &mut h.state;
        let sc = scene.as_mut().expect("scene");
        let dm = entity_cmd::spawn_with_location_and_progress(
            &mut events,
            sc,
            fs,
            assets,
            conn,
            &player_components.basic,
            150_750_068,
            Some(false),
            Some(false),
            Some(8),
            None,
            true,
            &player_components.progress.info,
            false,
            true,
        )
        .expect("spawn doll machine")
        .expect("dm handle");
        let pb = sc.entity(dm.net_id).unwrap().to_proto(assets, 0);
        assert!(
            pb.ComponentPbs.iter().any(|c| matches!(
                &c.ComponentPb,
                Some(EntityComponentPbComponentPbOneof::DollGrabMachineComponentPb(d))
                    if !d.CanCapturedItems.is_empty()
            )),
            "DollGrabMachine must populate CanCapturedItems from ItemUniId list"
        );
        dm.net_id
    };
    h.drain_count();

    // Grab the 3 parts of combo 350001 (MainItemId=350004, PartItemIds=[350005, 350006]) + timeball!
    let _ = events_major::handle_doll_garb_insert_coin_request(
        &mut h.state,
        DollGarbInsertCoinRequest {
            EntityIncId: doll_machine_nid,
        },
    )
    .expect("coin");
    let _ = events_major::handle_doll_garb_start_request(
        &mut h.state,
        DollGarbStartRequest {
            EntityIncId: doll_machine_nid,
        },
    )
    .expect("start");
    for item_id in [350_004, 350_005, 350_006] {
        let gr = events_major::handle_doll_grab_request(
            &mut h.state,
            DollGrabRequest {
                EntityIncId: doll_machine_nid,
                ItemUniId: item_id,
            },
        )
        .expect("doll grab");
        assert_eq!(gr.ErrorCode, Some(ErrorCode::Success));
        assert!(!gr.GrabItemInfos.is_empty());
    }
    let _ = events_major::handle_doll_grab_time_ball_request(
        &mut h.state,
        DollGrabTimeBallRequest {
            EntityIncId: doll_machine_nid,
            ItemUniId: 750_014,
        },
    )
    .expect("time ball");
    let stop_r = events_major::handle_doll_grab_stop_request(
        &mut h.state,
        DollGrabStopRequest {
            EntityIncId: doll_machine_nid,
        },
    )
    .expect("stop");
    assert!(stop_r.SessionScore >= 45);

    let deliv = events_major::handle_doll_delivery_request(
        &mut h.state,
        DollDeliveryRequest {
            EntityCfgId: 13_750_056,
        },
    )
    .expect("delivery");
    assert!(deliv.ItemIds.contains(&350_004));
    assert!(
        !h.drain_decoded::<DollDeliveryNotify>(DollDeliveryNotify::MSG_ID)
            .is_empty(),
        "DollDelivery must push DollDeliveryNotify"
    );
    assert!(
        h.state
            .player_components
            .progress
            .info
            .get_key_int("doll:combo:13750056")
            >= 1,
        "Combo 350001 must increment doll:combo:13750056 for CheckDollGrabShowcaseItemComboAchieved"
    );

    // 2) ExhibitionItemSaveRequest persists and hydrates ExhibitBase component.
    let ex_resp = events_misc::handle_exhibition_item_save_request(
        &mut h.state,
        ExhibitionItemSaveRequest {
            EntityItemBundleInfos: vec![EntityItemBundleInfo {
                EntityId: 42_750_039,
                ItemId: 60_000_123,
            }],
        },
    )
    .expect("exhibit save");
    assert_eq!(ex_resp.ErrCode, Some(ErrorCode::Success));
    assert_eq!(
        h.state
            .player_components
            .progress
            .info
            .get_key_int("exhibit:42750039"),
        60_000_123
    );

    // 3) FurnitureDiySaveRequest computes real Atmosphere & notifies SpringFestivalActivity.
    let furn_id = *h
        .state
        .assets
        .furniture_configs
        .keys()
        .next()
        .expect("Furniture config");
    let diy_resp = world_puzzle::handle_furniture_diy_save_request(
        &mut h.state,
        FurnitureDiySaveRequest {
            IsOneClickPreset: false,
            ActivityId: 107_900_001,
            AreaId: 101,
            FurnitureDiySlotInfos: vec![FurnitureDiySlotInfo {
                SlotEntityCfgId: 691_750_152,
                RootFurnitureId: furn_id,
                SubFurnitureIds: Vec::new(),
            }],
        },
    )
    .expect("furniture diy save");
    assert_eq!(diy_resp.ErrCode, Some(ErrorCode::Success));
    assert!(diy_resp.Atmosphere > 0);
    assert!(
        !h.drain_decoded::<SpringFestivalAtmosphereUpdateNotify>(
            SpringFestivalAtmosphereUpdateNotify::MSG_ID
        )
        .is_empty()
    );

    let acts = {
        let qctx = h.state.quest_context(&mut events);
        let eval_ctx = qctx.make_eval_context();
        activity::build_activity_list(
            qctx.assets,
            qctx.progress_comp.as_deref().unwrap(),
            Some(&eval_ctx),
        )
    };
    let sf = acts.iter().find_map(|a| match &a.Data {
        Some(ActivityDataDataOneof::SpringFestivalActivityInfo(s)) => Some(s),
        _ => None,
    });
    if let Some(info) = sf {
        assert!(!info.UnlockFurnitures.is_empty());
        assert!(!info.AreaInfos.is_empty());
        assert!(info.Atmosphere > 0);
    }
}

#[test]
fn audit_151_native_protobuf_replaces_jspatch_and_reset_pos_failure_flow() {
    use sonoro_gamesv_logic::commands::js_patches;
    use sonoro_gamesv_logic::helpers::quest_actions;
    use sonoro_gamesv_logic::helpers::quest_engine;
    use sonoro_proto::pb::{
        ActionResetPosPrePerformanceEndRequest, ActionResetPosPrePerformanceNotify,
        JSPatchNotify, TeleportNotify, WeatherNotify,
    };

    let mut h = TestHarness::new("audit_151_native_proto", Some(8));
    h.drain_count();

    // 1) Weather push emits native WeatherNotify and zero JSPatchNotify.
    js_patches::weather::push(&mut h.state.conn, 2).expect("weather push");
    let ids = h.drain_push_msg_ids();
    assert!(ids.contains(&WeatherNotify::MSG_ID));
    assert!(!ids.contains(&JSPatchNotify::MSG_ID));

    // 2) ResetPlayerPosWithPresentation (Type=Failure) emits ActionResetPosPrePerformanceNotify,
    //    then ActionResetPosPrePerformanceEndRequest completes TeleportNotify and clears state.
    let mut events = EventQueue::default();
    let act_val = serde_json::json!({
        "Name": "ResetPlayerPosWithPresentation",
        "Params": {
            "Presentation": { "Type": "Failure", "Duration": 1.0, "GamePlayCues": [643901001] },
            "ResetPosConfig": { "Type": "PosEntity", "Entity": 6700003 }
        }
    });
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = quest_engine::action_callbacks();
        quest_actions::execute_action_list(&mut qctx, &mut cbs, 1, 1, &[act_val])
            .expect("reset pos failure action");
    }
    let pre_notifies = h.drain_decoded::<ActionResetPosPrePerformanceNotify>(
        ActionResetPosPrePerformanceNotify::MSG_ID,
    );
    assert_eq!(pre_notifies.len(), 1);
    let inc_id = pre_notifies[0].IncId;
    assert!(inc_id >= 1);
    let pid = h.state.player_id;
    let end_resp = crate::network::handlers::world_puzzle::handle_action_reset_pos_pre_performance_end_request(
        &mut h.state,
        ActionResetPosPrePerformanceEndRequest {
            PlayerId: pid,
            Index: 0,
            ContinueExecute: true,
            IncId: inc_id,
        },
    )
    .expect("reset pos end");
    assert_eq!(end_resp.Code, Some(ErrorCode::Success));
    let tp_notifies = h.drain_decoded::<TeleportNotify>(TeleportNotify::MSG_ID);
    assert!(!tp_notifies.is_empty(), "ContinueExecute must teleport player");
    assert_eq!(
        h.state
            .player_components
            .progress
            .info
            .get_key_int(&format!("act:reset_pos_target:{inc_id}:0")),
        0,
        "pending reset pos key must be cleared after end"
    );

    // 3) TakePlotPhoto action must NOT falsely set photo:submitted=1.
    let photo_act = serde_json::json!({
        "Name": "TakePlotPhoto",
        "Params": { "PhotoId": 101 }
    });
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = quest_engine::action_callbacks();
        quest_actions::execute_action_list(&mut qctx, &mut cbs, 1, 2, &[photo_act])
            .expect("take plot photo");
    }
    assert_eq!(
        h.state
            .player_components
            .progress
            .info
            .get_key_int("photo:submitted"),
        0,
        "TakePlotPhoto must wait for real submission rather than pre-marking submitted"
    );
}

#[test]
fn audit_152_quest_mode_actions_and_condition_operators() {
    use sonoro_gamesv_logic::helpers::condition;
    use sonoro_gamesv_logic::helpers::quest_actions;
    use sonoro_gamesv_logic::helpers::quest_engine;

    let mut h = TestHarness::new("audit_152_actions_conds", Some(8));
    let mut events = EventQueue::default();

    // Test RogueGotoNextFloor, DangoAbyssGotoNextFloor, HonamiStoryInteractPickUp, RoverRogueActivate
    let actions = vec![
        serde_json::json!({ "Name": "RogueGotoNextFloor", "Params": { "Floor": 2 } }),
        serde_json::json!({ "Name": "DangoAbyssGotoNextFloor", "Params": {} }),
        serde_json::json!({ "Name": "HonamiStoryInteractPickUp", "Params": { "ItemId": 9001 } }),
        serde_json::json!({ "Name": "RoverRogueActivate", "Params": {} }),
    ];
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = quest_engine::action_callbacks();
        quest_actions::execute_action_list(&mut qctx, &mut cbs, 10, 1, &actions)
            .expect("quest mode actions");
    }
    assert!(
        h.state
            .player_components
            .progress
            .info
            .get_key_int("rogue:layer")
            >= 1
    );
    assert!(
        h.state
            .player_components
            .progress
            .info
            .get_key_int("abyss:room")
            >= 1
    );

    // Test inline & table condition evaluation (CheckRoleOwned & LimitParams operators)
    let eval_ctx = {
        use sonoro_gamesv_data::tables::condition::Condition as TableCondition;
        let qctx = h.state.quest_context(&mut events);
        let role_id = *qctx
            .role_comp
            .as_ref()
            .and_then(|r| r.role_map.keys().next())
            .expect("PlayerRoleComponent has starter role");
        let owned_cond = serde_json::json!({
            "Type": 0,
            "Conditions": [{
                "Type": "CheckRoleOwned",
                "RoleId": role_id
            }]
        });
        let ec = qctx.make_eval_context();
        assert!(condition::eval_inline_condition_block(&ec, &owned_cond));
        let owned_tbl = TableCondition {
            Id: 9_999_001,
            Type: "CheckRoleOwned".to_string(),
            NeedNum: 1,
            LimitParams: Some(serde_json::json!({ "RoleId": role_id })),
            LimitParamsOpe: None,
            IsClient: false,
        };
        assert!(condition::eval_condition_record(&ec, &owned_tbl));
        let shop_cond = TableCondition {
            Id: 9_999_002,
            Type: "FishingTechLevel".to_string(),
            NeedNum: 1,
            LimitParams: Some(serde_json::json!({ "Level": 99 })),
            LimitParamsOpe: Some(serde_json::json!({ "Level": "Ge" })),
            IsClient: false,
        };
        !condition::eval_condition_record(&ec, &shop_cond)
    };
    assert!(eval_ctx, "FishingTechLevel >= 99 must be false at level 0");
}

#[test]
fn audit_153_world_controllers_flower_pollution_seq_frame_and_patrol() {
    use crate::network::handlers::{events_misc, world_puzzle};
    use sonoro_gamesv_data::tables::entity_components::extra::ExtraEntry;
    use sonoro_gamesv_logic::helpers::world_controllers;
    use sonoro_proto::pb::{
        FlowerPollutionSplinePush, MonsterPatrolPointReachedRequest,
        SceneItemSequenceFrameEndRequest, SceneItemSequenceFrameStartRequest,
    };

    let mut h = TestHarness::new("audit_153_world_ctrl", Some(8));
    h.drain_count();

    // 1) AssetIndexes must expose world controllers on Map 8 / Map 100.
    let ctrls_m8 = h.state.assets.world_controller_entities(8);
    assert!(
        !ctrls_m8.is_empty(),
        "Map 8 must load cached RefreshGroup/EntityBatchRefresh/TimeSchedule controllers"
    );

    // 2) FlowerPollutionSplinePush persists splines & hydrates FlowerPollutionComponentPb.
    events_misc::handle_flower_pollution_spline_push(
        &mut h.state,
        FlowerPollutionSplinePush {
            ManagerEntityId: 1,
            IsRemovePollution: true,
            SplineConfigId: 101,
        },
    )
    .expect("flower spline push");
    let has_merged_well = h
        .state
        .assets
        .find_level_entity(100, 138_501_78)
        .is_some_and(|cfg| {
            let mut m = cfg.ComponentsData.clone();
            if let Some(tpl) = h.state.assets.find_template_config(&cfg.BlueprintType) {
                tpl.ComponentsData.merge_into(&mut m);
            }
            m.extra
                .iter()
                .chain(m.template_extra.iter())
                .any(|e| matches!(e, ExtraEntry::ElementalWellComponent(_)))
        });
    assert!(has_merged_well, "ElementalWell entity 13850178 must merge template well config");

    // 3) MonsterPatrolPointReachedRequest resolves real SplineComponent point index on 16000135.
    let patrol_resp = world_puzzle::handle_monster_patrol_point_reached_request(
        &mut h.state,
        MonsterPatrolPointReachedRequest {
            EntityId: 16_000_135,
            SplineEntityConfigId: 16_000_135,
            Index: 1,
        },
    )
    .expect("patrol point");
    assert_eq!(patrol_resp.ErrorCode, Some(ErrorCode::Success));
    assert_eq!(
        h.state
            .player_components
            .progress
            .info
            .get_key_int("patrol:pt:16000135"),
        1
    );

    // 4) SequenceFrame start/end executes without error and records frame state.
    let pid = h.state.player_id;
    let seq_start = world_puzzle::handle_scene_item_sequence_frame_start_request(
        &mut h.state,
        SceneItemSequenceFrameStartRequest {
            SeqGuid: b"939cd1ee14294e14bd68c2bfb112ca2e".to_vec(),
            EventName: b"\xe6\x8c\x81\xe6\x9c\x89Tag".to_vec(),
            HostPlayerId: pid,
            EntityId: 13_750_003,
        },
    )
    .expect("seq frame start");
    assert_eq!(seq_start.Code, Some(ErrorCode::Success));
    let seq_end = world_puzzle::handle_scene_item_sequence_frame_end_request(
        &mut h.state,
        SceneItemSequenceFrameEndRequest {
            SeqGuid: b"939cd1ee14294e14bd68c2bfb112ca2e".to_vec(),
            EventName: b"\xe6\x8c\x81\xe6\x9c\x89Tag".to_vec(),
            HostPlayerId: pid,
            EntityId: 13_750_003,
        },
    )
    .expect("seq frame end");
    assert_eq!(seq_end.Code, Some(ErrorCode::Success));

    // 5) World controllers tick cleanly on Map 8.
    let mut events = EventQueue::default();
    {
        let mut qctx = h.state.quest_context(&mut events);
        world_controllers::tick_world_controllers(&mut qctx).expect("tick world controllers");
    }
}

#[test]
fn audit_154_activities_hydrated_from_assets_and_no_fake_fallbacks() {
    use crate::network::handlers::{activity, endgame, roguelike};
    use sonoro_proto::pb::{
        ActivityDataDataOneof, BossRushClaimRewardRequest, RogueWeeklyBlackFlowerRequest,
    };

    let mut h = TestHarness::new("audit_154_act_real", Some(8));

    // 1) build_activity_list hydrates real table rows across activity types.
    let acts = activity::build_activity_list(
        &h.state.assets,
        &h.state.player_components.progress,
        None,
    );
    assert!(!acts.is_empty());
    let has_boss_rush = acts.iter().any(|a| matches!(
        &a.Data,
        Some(ActivityDataDataOneof::BossRushActivityData(br)) if !br.LevelDetailInfo.is_empty()
    ));
    let has_new_tower = acts.iter().any(|a| matches!(
        &a.Data,
        Some(ActivityDataDataOneof::NewTowerClimbingActivityData(nt)) if !nt.Records.is_empty()
    ));
    assert!(has_boss_rush, "BossRushActivityData must be hydrated from BossRushActivity table");
    assert!(has_new_tower, "NewTowerClimbingActivityData must be hydrated from NewTowerLevel table");

    // 2) Claiming an invalid endgame reward ID must NOT inject fake Astrite (item_id=3) / Credit.
    let astrite_before = h
        .state
        .player_components
        .inventory
        .info
        .normal_item_count(3);
    let bad_claim = endgame::handle_boss_rush_claim_reward_request(
        &mut h.state,
        BossRushClaimRewardRequest {
            ActivityId: 100_805_001,
            RewardType: Some(sonoro_proto::enums::BossRushRewardType::Level),
            RewardId: 999_999_999,
        },
    )
    .expect("bad claim succeeds without fallback");
    assert_eq!(bad_claim.ErrorCode, Some(ErrorCode::Success));
    let astrite_after = h
        .state
        .player_components
        .inventory
        .info
        .normal_item_count(3);
    assert_eq!(
        astrite_after, astrite_before,
        "Invalid reward ID must NOT grant hardcoded Astrite fallback"
    );

    // 3) RogueWeekly black flower handles real RogueWeeklyBF SilentAreaDetectionId without fake fallback.
    let bf = roguelike::handle_rogue_weekly_black_flower_request(
        &mut h.state,
        RogueWeeklyBlackFlowerRequest {
            EntityConfigId: 1,
            IsDouble: false,
            Ret: true,
            SilentAreaId: 30_010_001,
        },
    )
    .expect("black flower");
    assert_eq!(bf.ErrorCode, Some(ErrorCode::Success));
    assert_eq!(bf.UseFreeCount, 1);
}

#[test]
fn audit_155_throwable_pilot_throw_attributes_and_timeline_pb() {
    use crate::network::handlers::world_puzzle;
    use sonoro_gamesv_logic::commands::entity as entity_cmd;
    use sonoro_proto::enums::{EControlState, PilotThrowOperationType};
    use sonoro_proto::pb::{
        BeControlledRequest, BeControlledThrowRequest, CombatReceivePackNotify,
        EntityComponentPbComponentPbOneof, MoveSceneItemResetPositionRequest,
        PilotThrowOperationRequest, TimelineTraceControlRequest, TimelineTraceStartRequest,
    };

    let mut h = TestHarness::new("audit_155_throw_attr_tl", Some(8));
    let mut events = EventQueue::default();

    // 1) Spawn real TeleControl2 throwable (122006287, DestroyCfg=[CreateBullet, LetGo]),
    //    hold -> throw (LetGo triggers DestroyCfg hide) -> reset position restores visibility & clears BB.
    {
        let mut sc = h.state.scene.take().unwrap();
        entity_cmd::call(
            &mut events,
            &mut sc,
            &h.state.fs,
            &h.state.assets,
            &mut h.state.conn,
            &h.state.player_components.basic,
            122_006_287,
            None,
            None,
        )
        .expect("spawn throwable 122006287");
        h.state.scene = Some(sc);
    }
    h.drain_count();
    let throw_nid = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(122_006_287)
        .expect("122006287 net id");
    let hold_resp = world_puzzle::handle_be_controlled_request(
        &mut h.state,
        BeControlledRequest {
            EntityId: throw_nid,
            IsControl: true,
        },
    )
    .expect("be controlled hold");
    assert_eq!(hold_resp.ErrorCode, Some(ErrorCode::Success));

    let letgo_resp = world_puzzle::handle_be_controlled_throw_request(
        &mut h.state,
        BeControlledThrowRequest {
            EntityId: throw_nid,
            ControlState: Some(EControlState::LetGo),
            ThrowType: 0,
        },
    )
    .expect("be controlled let go");
    assert_eq!(letgo_resp.ErrorCode, Some(ErrorCode::Success));
    assert_eq!(
        h.state
            .player_components
            .progress
            .info
            .get_key_int("item_bb:122006287:0"),
        11
    );
    assert!(
        h.state
            .player_components
            .progress
            .info
            .has_claim("be_ctrl:destroy:122006287"),
        "LetGo must honor TeleControl2 DestroyCfg"
    );
    assert!(
        !h.drain_decoded::<CombatReceivePackNotify>(CombatReceivePackNotify::MSG_ID)
            .is_empty(),
        "DestroyCfg hide must push CombatReceivePackNotify visibility update"
    );
    let throw_pb = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .entity(throw_nid)
        .unwrap()
        .to_proto(&h.state.assets, 0);
    assert!(throw_pb.ComponentPbs.iter().any(|c| matches!(
        &c.ComponentPb,
        Some(EntityComponentPbComponentPbOneof::BlackboardParamComponent(bb)) if !bb.BlackboardParams.is_empty()
    )));

    let reset_resp = world_puzzle::handle_move_scene_item_reset_position_request(
        &mut h.state,
        MoveSceneItemResetPositionRequest {
            EntityId: throw_nid,
            ResetEntityId: throw_nid,
            SceneOwnerId: 0,
        },
    )
    .expect("reset throwable");
    assert_eq!(reset_resp.ErrorCode, Some(ErrorCode::Success));
    assert_eq!(
        h.state
            .player_components
            .progress
            .info
            .get_key_int("item_bb:122006287:0"),
        0
    );
    assert!(
        !h.state
            .player_components
            .progress
            .info
            .has_claim("be_ctrl:destroy:122006287")
    );

    // 2) PilotThrowOperationRequest clears hook active state and finishes active PilotThrow target.
    {
        let info = &mut h.state.player_components.progress.info;
        info.set_key_int("hook_point:active:122006287", 1);
        info.set_key_int("pilot_throw:hook_net", throw_nid);
        info.set_key_int("pilot_throw:hook_cfg", 122_006_287);
        info.set_key_int("pilot_throw:titan_cfg", 147_750_026);
    }
    let pilot_resp = world_puzzle::handle_pilot_throw_operation_request(
        &mut h.state,
        PilotThrowOperationRequest {
            OpType: Some(PilotThrowOperationType::Ptothrow),
        },
    )
    .expect("pilot throw");
    assert_eq!(pilot_resp.ErrorCode, Some(ErrorCode::Success));
    assert_eq!(
        h.state
            .player_components
            .progress
            .info
            .get_key_int("pilot_throw:hook_cfg"),
        0
    );
    assert_eq!(
        h.state
            .player_components
            .quest
            .info
            .get_entity_state(122_006_287),
        Some("关卡.Common.状态.完成")
    );

    // 3) TimelineTrackComponentPb and SceneItemAttributeComponentPb emit cleanly on spawn & trace control.
    {
        let mut sc = h.state.scene.take().unwrap();
        entity_cmd::call(
            &mut events,
            &mut sc,
            &h.state.fs,
            &h.state.assets,
            &mut h.state.conn,
            &h.state.player_components.basic,
            133_003_532,
            None,
            None,
        )
        .expect("spawn timeline 133003532");
        entity_cmd::call(
            &mut events,
            &mut sc,
            &h.state.fs,
            &h.state.assets,
            &mut h.state.conn,
            &h.state.player_components.basic,
            147_750_026,
            None,
            None,
        )
        .expect("spawn attr entity 147750026");
        h.state.scene = Some(sc);
    }
    let tl_nid = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(133_003_532)
        .expect("133003532 net id");
    let tl_pb = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .entity(tl_nid)
        .unwrap()
        .to_proto(&h.state.assets, 0);
    assert!(tl_pb.ComponentPbs.iter().any(|c| matches!(
        &c.ComponentPb,
        Some(EntityComponentPbComponentPbOneof::TimelineTrackComponentPb(t)) if !t.ControlDatas.is_empty()
    )));
    let attr_nid = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(147_750_026)
        .expect("147750026 net id");
    let attr_pb = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .entity(attr_nid)
        .unwrap()
        .to_proto(&h.state.assets, 0);
    assert!(attr_pb.ComponentPbs.iter().any(|c| matches!(
        &c.ComponentPb,
        Some(EntityComponentPbComponentPbOneof::AttributesIdsComponentPb(a)) if !a.PbSceneItemAttributeIds.is_empty()
    )));

    let tl_start = world_puzzle::handle_timeline_trace_start_request(
        &mut h.state,
        TimelineTraceStartRequest {
            EntityId: tl_nid,
            Index: 0,
        },
    )
    .expect("timeline start");
    assert_eq!(tl_start.Code, Some(ErrorCode::Success));
    let tl_ctrl = world_puzzle::handle_timeline_trace_control_request(
        &mut h.state,
        TimelineTraceControlRequest {
            EntityId: tl_nid,
            Forward: true,
        },
    )
    .expect("timeline forward");
    assert_eq!(tl_ctrl.Code, Some(ErrorCode::Success));
    assert_eq!(tl_ctrl.ControlPoint, 1);

    // 4) EntityRewardItemPb and BubbleComponent emit cleanly for TreasureBox and active play bubbles.
    {
        let mut sc = h.state.scene.take().unwrap();
        sc.add_play_bubble(102_002_186, "test-bubble-guid");
        entity_cmd::call(
            &mut events,
            &mut sc,
            &h.state.fs,
            &h.state.assets,
            &mut h.state.conn,
            &h.state.player_components.basic,
            102_002_186,
            None,
            None,
        )
        .expect("spawn chest 102002186");
        h.state.scene = Some(sc);
    }
    let box_nid = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(102_002_186)
        .expect("102002186 net id");
    let box_pb = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .entity(box_nid)
        .unwrap()
        .to_proto(&h.state.assets, 0);
    assert!(box_pb.ComponentPbs.iter().any(|c| matches!(
        &c.ComponentPb,
        Some(EntityComponentPbComponentPbOneof::EntityRewardItemPb(r)) if r.HasCount == 1
    )));
    assert!(box_pb.ComponentPbs.iter().any(|c| matches!(
        &c.ComponentPb,
        Some(EntityComponentPbComponentPbOneof::BubbleComponent(b)) if !b.BubbleInfos.is_empty()
    )));

    // 5) RoadNetworkComponentPb emits on RoadNetworkNavigationComponent entity and updates on push.
    let mut h_road = TestHarness::new("audit_155_road", Some(100));
    {
        let mut sc = h_road.state.scene.take().unwrap();
        entity_cmd::call(
            &mut events,
            &mut sc,
            &h_road.state.fs,
            &h_road.state.assets,
            &mut h_road.state.conn,
            &h_road.state.player_components.basic,
            36_000_411,
            None,
            None,
        )
        .expect("spawn road nav entity 36000411");
        h_road.state.scene = Some(sc);
    }
    let road_nid = h_road
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(36_000_411)
        .expect("36000411 net id");
    world_puzzle::handle_road_network_entity_update_cur_road_push(
        &mut h_road.state,
        sonoro_proto::pb::RoadNetworkEntityUpdateCurRoadPush {
            EntityId: road_nid,
            CurRoadId: 12,
            CurRoadIndex: 3,
        },
    )
    .expect("road nav push");
    let road_pb = h_road
        .state
        .scene
        .as_ref()
        .unwrap()
        .entity(road_nid)
        .unwrap()
        .to_proto(&h_road.state.assets, 0);
    assert!(road_pb.ComponentPbs.iter().any(|c| matches!(
        &c.ComponentPb,
        Some(EntityComponentPbComponentPbOneof::RoadNetworkComponentPb(rn)) if rn.DestRoadId == 12 && rn.DestIndex == 3
    )));
}

#[test]
fn audit_156_live_store_pay_shop_gifts_and_topup() {
    let mut h = TestHarness::new("audit_156_store", Some(8));

    let shop_resp =
        shop::handle_pay_shop_info_request(&mut h.state, PayShopInfoRequest::default())
            .expect("pay_shop_info");
    assert_eq!(shop_resp.ErrorCode, Some(ErrorCode::Success));

    // 1. Recommended includes MonthCard (Id 1, RecommendType 1) & Feixue (Id 12, RecommendId 106100009),
    // with localized TabNames instead of raw PrefabTextItem_* keys.
    assert!(shop_resp
        .PayShopRecommendData
        .iter()
        .any(|r| r.Id == 1 && r.RecommendType == 1 && !r.PrefabPath.is_empty()));
    let feixue_rec = shop_resp
        .PayShopRecommendData
        .iter()
        .find(|r| r.Id == 12 && r.RecommendId == 106_100_009)
        .expect("Feixue skin recommend entry");
    assert_eq!(feixue_rec.TabImage, b"T_ShopTabRoleFeixue1");
    for rec in &shop_resp.PayShopRecommendData {
        let name = String::from_utf8_lossy(&rec.TabName);
        assert!(
            !name.starts_with("PrefabTextItem_"),
            "raw recommend key leaked: {name}"
        );
    }

    // 2. Subtab labels for core Store tabs are localized instead of raw PayShopTab_* keys.
    for tab in &shop_resp.PayShopTabData {
        if matches!(tab.ShopId, 1 | 3 | 4 | 5 | 6 | 7 | 100) {
            let name = String::from_utf8_lossy(&tab.name);
            assert!(
                !name.starts_with("PayShopTab_"),
                "raw PayShopTab key leaked for shop={} tab={}: {name}",
                tab.ShopId,
                tab.TabId
            );
        }
    }

    // 3. Shop 4 (Item Exchange), Shop 5 (Points Shop), and Shop 6 (Outfits tab 1) have live items.
    let shop4 = shop_resp
        .Infos
        .iter()
        .find(|s| s.Id == 4)
        .expect("Shop 4");
    assert!(shop4.Items.iter().any(|it| it.TabId == 1 && it.ItemId == 10_001_503));
    assert!(shop4.Items.iter().any(|it| it.TabId == 2 && it.ItemId == 43_010_003));
    assert!(shop4.Items.iter().any(|it| it.TabId == 3 && it.Id == 104_300_001));

    let shop5 = shop_resp
        .Infos
        .iter()
        .find(|s| s.Id == 5)
        .expect("Shop 5");
    assert!(shop5.Items.iter().any(|it| it.TabId == 1));
    assert!(shop5.Items.iter().any(|it| it.TabId == 2));
    assert!(shop5.Items.iter().any(|it| it.TabId == 3));

    let shop6 = shop_resp
        .Infos
        .iter()
        .find(|s| s.Id == 6)
        .expect("Shop 6");
    assert!(shop6
        .Items
        .iter()
        .any(|it| it.Id == 106_100_009 && it.ItemId == 53011 && it.TabId == 1));
    assert!(shop6
        .Items
        .iter()
        .all(|it| it.TabId == 1));

    // 4. Embedded PayGiftShopInfo and standalone PayGiftInfoRequest return valid ItemId / ShopId / numeric Amount.
    let gift_shop = shop_resp
        .PayGiftShopInfo
        .as_ref()
        .expect("PayGiftShopInfo must be embedded in PayShopInfoResponse");
    assert!(!gift_shop.Gifts.is_empty());

    let gift_resp =
        qol::handle_pay_gift_info_request(&mut h.state, PayGiftInfoRequest::default())
            .expect("pay_gift_info");
    assert_eq!(gift_resp.ErrorCode, Some(ErrorCode::Success));
    assert_eq!(gift_resp.Infos.len(), gift_shop.Gifts.len());
    for g in &gift_resp.Infos {
        assert!(g.ItemId > 0, "PayGift {} must have ItemId > 0", g.Id);
        assert!(
            matches!(g.ShopId, 0 | 3 | 7),
            "PayGift {} has invalid ShopId {}",
            g.Id,
            g.ShopId
        );
        let amt = String::from_utf8_lossy(&g.Amount);
        assert!(!amt.starts_with('$'), "PayGift {} amount must be numeric: {amt}", g.Id);
        assert!(!g.ProductId.is_empty());
    }
    assert!(gift_resp.Infos.iter().any(|g| g.Id == 42 && g.ItemId == 50011 && g.Type == 1));
    assert!(gift_resp
        .Infos
        .iter()
        .any(|g| g.Id == 105_100_101 && g.ShopId == 0 && g.TabId == 2));

    // 5. Purchase (PayInfoRequest) returns the 6 standard packs with numeric USD amounts.
    let pay_info =
        minimal::handle_pay_info_request(&mut h.state, PayInfoRequest::default())
            .expect("pay_info");
    assert_eq!(pay_info.ErrorCode, Some(ErrorCode::Success));
    assert_eq!(pay_info.Infos.len(), 6);
    let expected_amounts = ["0.99", "4.99", "14.99", "29.99", "49.99", "99.99"];
    for (idx, (info, expected_amt)) in pay_info
        .Infos
        .iter()
        .zip(expected_amounts.iter())
        .enumerate()
    {
        assert_eq!(info.Id, (idx + 1) as i32);
        assert_eq!(String::from_utf8_lossy(&info.Amount), *expected_amt);
    }
}

#[test]
fn audit_157_gm_panel_webview_close_bridge() {
    let html = include_str!("../network/gm_panel.html");
    assert!(html.contains("id=\"closeBtn\" type=\"button\" onclick=\"closeWebView()\""));
    assert!(html.contains("window[handlerName]()"));
    assert!(html.contains("window.WebViewJavascriptBridge"));
    assert!(html.contains("WebViewJavascriptBridgeReady"));
    assert!(html.contains("https://__bridge_loaded__"));
    assert!(html.contains("invokeKuroBridge('close_webview')"));
    assert!(html.contains("invokeKuroBridge('loading_success')"));
    assert!(!html.contains("window.location.href = 'kuro://close'"));
}

#[test]
fn audit_158_role_trial_and_consumptive_asset_exclusions() {
    let h = TestHarness::new("audit_158_act_excl", Some(8));
    // Type 51 ConsumptiveActivity (105100001 / 105100002) uses stripped UiItem_CumulativeShop prefab.
    assert!(!activity::is_activity_unlocked(
        None,
        &h.state.assets,
        105_100_001
    ));
    assert!(!activity::is_activity_unlocked(
        None,
        &h.state.assets,
        105_100_002
    ));
    // Type 21 TowerGuideNew (100300002) remains unlocked.
    assert!(activity::is_activity_unlocked(
        None,
        &h.state.assets,
        100_300_002
    ));
    // Legacy RoleTrial activities 100900001..=100900006 reference RoleTrialInfo Id 1 (missing).
    for legacy_id in 100_900_001..=100_900_006 {
        assert!(
            !activity::is_activity_unlocked(None, &h.state.assets, legacy_id),
            "legacy RoleTrial {legacy_id} must be excluded"
        );
    }
    // Live RoleTrial activities (e.g. 100900007) have valid RoleTrialInfo entries and stay unlocked.
    assert!(activity::is_activity_unlocked(
        None,
        &h.state.assets,
        100_900_007
    ));

    let list = activity::build_activity_list(
        &h.state.assets,
        &h.state.player_components.progress,
        None,
    );
    assert!(!list.iter().any(|a| matches!(a.Id, 105_100_001 | 105_100_002)));
    assert!(list.iter().any(|a| a.Id == 100_300_002));
    assert!(
        !list
            .iter()
            .any(|a| (100_900_001..=100_900_006).contains(&a.Id))
    );
    assert!(list.iter().any(|a| a.Id == 100_900_007));
}

#[test]
fn audit_159_week_card_unbought_and_millisecond_purchase_lifecycle() {
    use sonoro_proto::pb::{EffectiveWeekCardInfoNotify, PayGiftRequest};

    let mut h = TestHarness::new("audit_159_week_card", Some(8));

    // Unbought WeekCards must report BuyTimeStamp/EndTimeStamp == 0 so NewPlayerShop stays open via config.
    let unbought = qol::handle_week_card_info_request(
        &mut h.state,
        WeekCardInfoRequest {
            WeekCardIds: vec![1, 2],
            ..Default::default()
        },
    )
    .expect("unbought week card info");
    assert_eq!(unbought.WeekCardInfos.len(), 2);
    for wc in &unbought.WeekCardInfos {
        assert_eq!(wc.Days, 15);
        assert_eq!(wc.BuyTimeStamp, 0);
        assert_eq!(wc.EndTimeStamp, 0);
        assert_eq!(wc.WeekCardContentInfos.len(), 3);
        for c in &wc.WeekCardContentInfos {
            assert_eq!(c.Status, 0);
            assert_eq!(c.UnlockTimeStamp, 0);
            assert!(!c.RewardContent.is_empty());
        }
    }

    // Purchasing GiftId 48 activates WeekCard 2 with Unix millisecond timestamps and notifies the client.
    let buy_resp = qol::handle_pay_gift_request(
        &mut h.state,
        PayGiftRequest {
            Id: 48,
            ..Default::default()
        },
    )
    .expect("buy week card gift 48");
    assert_eq!(buy_resp.ErrorCode, Some(ErrorCode::Success));

    let notifs: Vec<EffectiveWeekCardInfoNotify> =
        h.drain_decoded(EffectiveWeekCardInfoNotify::MSG_ID);
    assert_eq!(notifs.len(), 1);
    let bought_card = notifs[0]
        .WeekCardInfos
        .iter()
        .find(|w| w.WeekCardId == 2)
        .expect("notified week card 2");
    assert_eq!(bought_card.Days, 15);
    assert!(bought_card.BuyTimeStamp > 1_000_000_000_000);
    assert_eq!(
        bought_card.EndTimeStamp - bought_card.BuyTimeStamp,
        15 * 86_400_000
    );
    assert_eq!(bought_card.WeekCardContentInfos[0].Status, 1);
    assert_eq!(bought_card.WeekCardContentInfos[1].Status, 0);

    let after = qol::handle_week_card_info_request(
        &mut h.state,
        WeekCardInfoRequest {
            WeekCardIds: vec![1, 2],
            ..Default::default()
        },
    )
    .expect("week card info after buy");
    assert_eq!(after.WeekCardInfos[0].EndTimeStamp, 0);
    assert_eq!(after.WeekCardInfos[1].EndTimeStamp, bought_card.EndTimeStamp);
}

#[test]
fn audit_160_level_play_cross_map_cleanup_and_kill_progress_guard() {
    use sonoro_proto::pb::{LeaveLevelPlayNotify, UpdateNodeProgressNotify};

    let mut h = TestHarness::new("audit_160_lp_cleanup", Some(68));
    // Simulate Map 8 Challenge 109000005 (entity 109005370.bytes) still marked entered when entering Map 68.
    h.state
        .player_components
        .quest
        .info
        .progress
        .entered_level_plays
        .push(109_000_005);
    h.drain_count();

    level_play::leave_off_map_level_plays(
        &h.state.assets,
        &h.state.fs,
        &mut h.state.conn,
        h.state.scene.as_mut(),
        &mut h.state.player_components.quest,
        68,
    )
    .expect("leave off-map level plays");

    let left: Vec<LeaveLevelPlayNotify> = h.drain_decoded(LeaveLevelPlayNotify::MSG_ID);
    assert!(
        left.iter().any(|n| n.Id == 109_000_005),
        "cross-map transition to map 68 must leave map 8 LevelPlay 109000005: {left:?}"
    );
    assert!(
        !h.state
            .player_components
            .quest
            .info
            .progress
            .entered_level_plays
            .contains(&109_000_005)
    );

    // On Map 1505, killing a monster referenced by LevelPlay 610800000 must NOT emit UpdateNodeProgressNotify
    // when 610800000's behavior tree has never been sent to the client.
    let mut h2 = TestHarness::new("audit_160_bt_guard", Some(1505));
    let mut events = EventQueue::new();
    entity_cmd::spawn_with_location(
        &mut events,
        h2.state.scene.as_mut().expect("scene"),
        &h2.state.fs,
        &h2.state.assets,
        &mut h2.state.conn,
        &h2.state.player_components.basic,
        139_800_000,
        Some(false),
        Some(false),
        Some(1505),
        None,
        true,
    )
    .expect("spawn ref monster");
    let monster_net_id = h2
        .state
        .scene
        .as_ref()
        .expect("scene")
        .find_entity_net_id_by_config_id(139_800_000)
        .expect("monster net_id");
    h2.drain_count();

    {
        let mut qctx = h2.state.quest_context(&mut events);
        let mut lp_ctx =
            level_play::LevelPlayContext::from_quest_ctx(&mut qctx).expect("lp ctx");
        level_play::on_entity_killed(&mut lp_ctx, monster_net_id, Some(139_800_000))
            .expect("on_entity_killed");
    }

    let updates: Vec<UpdateNodeProgressNotify> =
        h2.drain_decoded(UpdateNodeProgressNotify::MSG_ID);
    assert!(
        !updates.iter().any(|u| u.TreeOwnerId == 610_800_000),
        "must not push UpdateNodeProgressNotify before BehaviorTree 610800000 exists on client: {updates:?}"
    );
}

#[test]
fn audit_161_elevator_after_join_skips_same_floor_move_notify() {
    use sonoro_gamesv_logic::component::entity::small::LiftComponent;
    use sonoro_proto::pb::ElevatorMoveNotify;

    let mut h = TestHarness::new("audit_161_elevator_nan", Some(8));
    let mut events = EventQueue::new();
    entity_cmd::spawn_with_location(
        &mut events,
        h.state.scene.as_mut().expect("scene"),
        &h.state.fs,
        &h.state.assets,
        &mut h.state.conn,
        &h.state.player_components.basic,
        109_002_461,
        Some(false),
        Some(false),
        Some(8),
        None,
        true,
    )
    .expect("spawn elevator");
    let lift_net_id = h
        .state
        .scene
        .as_ref()
        .expect("scene")
        .find_entity_net_id_by_config_id(109_002_461)
        .expect("elevator net_id");

    h.state
        .player_components
        .progress
        .info
        .set_key_int("elevator:109002461", 2);
    if let Some(storage) = h
        .state
        .scene
        .as_mut()
        .expect("scene")
        .entity_mut(lift_net_id)
    {
        storage.world_item.lift = Some(LiftComponent { location: 2 });
    }
    h.drain_count();

    let fs_c = Arc::clone(&h.state.fs);
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut dummy_ev = EventQueue::new();
        scene_logic::after_scene_join(None, &mut dummy_ev, &fs_c, &mut qctx, 1)
            .expect("after_scene_join at floor 2");
    }
    let same_floor: Vec<ElevatorMoveNotify> = h.drain_decoded(ElevatorMoveNotify::MSG_ID);
    assert!(
        !same_floor.iter().any(|m| m.EntityId == lift_net_id),
        "must skip redundant same-floor ElevatorMoveNotify on floor 2: {same_floor:?}"
    );

    if let Some(storage) = h
        .state
        .scene
        .as_mut()
        .expect("scene")
        .entity_mut(lift_net_id)
    {
        storage.world_item.lift = Some(LiftComponent { location: 1 });
    }
    h.drain_count();

    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut dummy_ev = EventQueue::new();
        scene_logic::after_scene_join(None, &mut dummy_ev, &fs_c, &mut qctx, 1)
            .expect("after_scene_join from floor 1 to 2");
    }
    let moved: Vec<ElevatorMoveNotify> = h.drain_decoded(ElevatorMoveNotify::MSG_ID);
    assert!(
        moved
            .iter()
            .any(|m| m.EntityId == lift_net_id && m.Location == 2),
        "must sync ElevatorMoveNotify when elevator is still at floor 1: {moved:?}"
    );
}

#[test]
fn audit_quest_tree_order_phone_message_and_empty_save_block_recovery() {
    let mut h = TestHarness::new("audit_quest_tree_phone_save", Some(8));
    let mut events = EventQueue::new();

    // 1) Duplicate QuestTreeNode wrapper (110070 vs 112000) still allows 125000120 after 880000013.
    {
        let qinfo = &mut h.state.player_components.quest.info;
        qinfo.finish_quest(quest_engine::PROLOGUE_QUEST_ID);
        qinfo.finish_quest(880_000_013);
    }
    quest_engine::tree::refresh_available_quests(&mut h.state.quest_context(&mut events), false)
        .expect("refresh after 880000013");
    assert!(
        h.state
            .player_components
            .quest
            .info
            .has_active_quest(125_000_120),
        "125000120 must still unlock via TN 110070 despite TN 112000 duplicate wrapper"
    );

    // 2) Finishing 114000026 must NOT early-unlock Ch.2 Epilogue 880000044 (PreNode 212000),
    // while finishing 114000029 unlocks Ch.2 Act IV 145000005.
    for q in [114_000_026, 114_000_027, 114_000_028, 114_000_030, 140_000_011] {
        h.state.player_components.quest.info.finish_quest(q);
    }
    quest_engine::tree::refresh_available_quests(&mut h.state.quest_context(&mut events), false)
        .expect("refresh before 114000029");
    assert!(
        !h.state
            .player_components
            .quest
            .info
            .has_active_quest(880_000_044),
        "880000044 must not auto-unlock before PreNode 212000 is finished"
    );

    h.state
        .player_components
        .quest
        .info
        .finish_quest(114_000_029);
    quest_engine::tree::refresh_available_quests(&mut h.state.quest_context(&mut events), false)
        .expect("refresh after 114000029");
    assert!(
        h.state
            .player_components
            .quest
            .info
            .has_active_quest(145_000_005),
        "145000005 (Ch.2 Act IV) must auto-unlock after 114000029"
    );
    assert!(
        !h.state
            .player_components
            .quest
            .info
            .has_active_quest(880_000_044),
        "880000044 must remain locked until Ch.2 Act XII (175000000) finishes"
    );

    // 3) Reading unrelated phone message 37021 must NOT activate Ch.3 PhoneMessage quests
    // (196700000..196700002, 146700000); reading 30015 unlocks only 196700000.
    quest_engine::events::on_phone_message_read(&mut h.state.quest_context(&mut events), 37021)
        .expect("unrelated phone read");
    for q in [196_700_000, 196_700_001, 196_700_002, 146_700_000] {
        assert!(
            !h.state.player_components.quest.info.has_active_quest(q),
            "unrelated SMS 37021 must not activate PhoneMessage quest {q}"
        );
    }
    quest_engine::events::on_phone_message_read(&mut h.state.quest_context(&mut events), 30015)
        .expect("linked phone read 30015");
    assert!(
        h.state
            .player_components
            .quest
            .info
            .has_active_quest(196_700_000),
        "linked SMS 30015 should activate 196700000"
    );
    assert!(
        !h.state
            .player_components
            .quest
            .info
            .has_active_quest(196_700_001)
    );

    // 4) Empty active_nodes on an active SaveConfig quest (145000005 after node 24) recovers on login + SceneLoadingFinish.
    {
        let aq = h
            .state
            .player_components
            .quest
            .info
            .get_or_add_active_quest(145_000_005);
        aq.active_nodes.clear();
        aq.finished_nodes = vec![12, 20, 22, 319, 614, 13, 23, 405, 191, 190, 36, 24];
    }
    quest_engine::sync_on_login(&mut h.state.quest_context(&mut events)).expect("sync_on_login");
    assert!(
        h.state
            .player_components
            .quest
            .login_restore
            .reenter_quests
            .contains(&145_000_005),
        "empty active_nodes quest 145000005 must queue tree re-entry on login"
    );
    quest_engine::on_scene_loading_finish(&mut h.state.quest_context(&mut events))
        .expect("on_scene_loading_finish");
    let aq_after = h
        .state
        .player_components
        .quest
        .info
        .find_active_quest(145_000_005)
        .expect("145000005 active after recovery");
    assert!(
        !aq_after.active_nodes.is_empty(),
        "145000005 active_nodes must recover non-empty after SceneLoadingFinish: {aq_after:?}"
    );
}

#[test]
fn audit_225_event_slot_dreamlink_self_var_fade_and_cross_map_node() {
    use sonoro_proto::pb::{ActivityDataDataOneof, LevelEventNotify};

    let mut h = TestHarness::new("audit_225_event_fade", Some(8));
    let mut events = EventQueue::new();

    // 1) DreamLinkWorldRun Index must match table Id (1..=N, never 0), and Abyss roles have 9 plugin slots.
    let acts = activity::build_activity_list(
        &h.state.assets,
        &h.state.player_components.progress,
        None,
    );
    let dl = acts
        .iter()
        .find_map(|a| match &a.Data {
            Some(ActivityDataDataOneof::DreamLinkActivityData(d)) => Some(d),
            _ => None,
        })
        .expect("DreamLinkActivityData present");
    assert!(!dl.LevelPlayList.is_empty());
    assert!(
        dl.LevelPlayList
            .iter()
            .all(|lp| lp.Index > 0 && lp.Index == lp.LevelPlayId),
        "DreamLink LevelPlayList.Index must match DreamLinkWorldRun.Id: {:?}",
        dl.LevelPlayList
    );

    let abyss = acts
        .iter()
        .find_map(|a| match &a.Data {
            Some(ActivityDataDataOneof::DangoAbyssActivityData(a)) => Some(a),
            _ => None,
        })
        .expect("DangoAbyssActivityData present");
    assert!(!abyss.RoleList.is_empty());
    assert!(
        abyss.RoleList.iter().all(|r| r.EquipItems.len() == 9),
        "Abyss role EquipItems must always contain 9 slots: {:?}",
        abyss.RoleList
    );

    // 2) LevelPlay 145750001 real ride: node 2 -> node 408 -> Wait(0.2) -> SetVar(Self."白屏"=1) -> node 409 CompareVar completes.
    h.state
        .player_components
        .quest
        .info
        .finish_quest(quest_engine::PROLOGUE_QUEST_ID);
    {
        h.state
            .player_components
            .quest
            .info
            .get_or_add_active_quest(145_000_005)
            .mark_node_active(27);
        for pre_nid in [13, 190, 24, 45, 61] {
            h.state
                .player_components
                .quest
                .info
                .mark_node_finished(145_000_005, pre_nid);
        }
    }
    quest_engine::events::on_player_move(
        &mut h.state.quest_context(&mut events),
        871_472.75,
        705_142.8,
        2_838.75,
    )
    .expect("approach gondola LP");
    let train_net_id = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(145_750_138)
        .expect("train net id");
    let _ = crate::network::handlers::scene::handle_entity_dynamic_interact_request(
        &mut h.state,
        &mut events,
        sonoro_proto::pb::EntityDynamicInteractRequest {
            EntityId: train_net_id,
            OptionGuid: b"4cae376712984b8095a277b04d5d0a26".to_vec(),
        },
    )
    .expect("board gondola");
    let t0 = quest_engine::tree::now_ms_pub();
    quest_engine::tree::on_timers_due(&mut h.state.quest_context(&mut events), t0 + 1600)
        .expect("flush node 2 Wait(0.5)+FadeInScreen(0.5)");
    let _ = h.drain_count();

    let t_move = quest_engine::tree::now_ms_pub();
    quest_engine::events::on_player_move(
        &mut h.state.quest_context(&mut events),
        874_590.94,
        708_230.56,
        2_779.5,
    )
    .expect("reach node 408");
    let t_after_move = quest_engine::tree::now_ms_pub();
    // Node 408's FadeInScreen(0.2) + Wait(0.2) must defer SetVar(Self."白屏"=1) so node 409's FadeOutScreen
    // cannot fire synchronously and get dropped while the client is still fading in.
    assert_eq!(
        h.state
            .player_components
            .quest
            .info
            .get_var_int("LpSelf:145750001:白屏"),
        0,
        "Self.白屏 must remain 0 until FadeInScreen + Wait completes"
    );
    assert_eq!(
        h.state
            .player_components
            .progress
            .info
            .get_key_int("lp_node:145750001:409"),
        0,
        "node 409 must wait for deferred Self.白屏 = 1"
    );
    let fade_in_events: Vec<LevelEventNotify> = h.drain_decoded(LevelEventNotify::MSG_ID);
    assert!(
        fade_in_events
            .iter()
            .any(|ev| ev.IncId == 145_750_001 && ev.StartIndex == 0 && ev.EndIndex == 1),
        "node 408 must push FadeInScreen+Wait LevelEventNotify immediately: {fade_in_events:?}"
    );

    quest_engine::tree::on_timers_due(&mut h.state.quest_context(&mut events), t_move + 750)
        .expect("before safe FadeInScreen+Wait margin");
    assert_eq!(
        h.state
            .player_components
            .quest
            .info
            .get_var_int("LpSelf:145750001:白屏"),
        0,
        "Self.白屏 must still wait past client CameraFade overhead (~650ms)"
    );

    quest_engine::tree::on_timers_due(&mut h.state.quest_context(&mut events), t_after_move + 1000)
        .expect("complete deferred FadeInScreen+Wait SetVar");
    assert_eq!(
        h.state
            .player_components
            .quest
            .info
            .get_var_int("LpSelf:145750001:白屏"),
        1
    );
    assert!(
        !level_play::is_lp_node_active_pub(
            Some(&h.state.player_components.progress),
            145_750_001,
            408,
        ) && !level_play::is_lp_node_active_pub(
            Some(&h.state.player_components.progress),
            145_750_001,
            409,
        ) && h.state.player_components.progress.info.get_key_int("lp_node:145750001:409") == 1,
        "node 408 (SetVar Self.白屏=1) must allow node 409 (FadeOutScreen) to finish: dynamic={:?}",
        h.state.player_components.progress.info.dynamic.ints
    );
    let fade_out_events: Vec<LevelEventNotify> = h.drain_decoded(LevelEventNotify::MSG_ID);
    assert!(
        fade_out_events
            .iter()
            .any(|ev| ev.IncId == 145_750_001 && ev.StartIndex == 0 && ev.EndIndex == 0),
        "node 409 completion must push FadeOutScreen LevelEventNotify after FadeInScreen+Wait: {fade_out_events:?}"
    );

    // Also verify CompareVar Self-scope gating directly (0 -> false, 1 -> true).
    h.state
        .player_components
        .quest
        .info
        .set_var_int("Self:145750001:白屏", 0);
    let n409 = h
        .state
        .assets
        .level_play_nodes
        .get_owner_nodes(145_750_001)
        .expect("145750001 nodes")
        .iter()
        .find(|n| n.id == 409)
        .cloned()
        .expect("node 409");
    let c409 = quest_engine::get_child_condition_pub(&n409.data)
        .expect("node 409 cond")
        .clone();
    assert!(
        !quest_engine::triggers::eval_compare_var_list(
            &h.state.quest_context(&mut events),
            145_750_001,
            &c409,
        ),
        "CompareVar(Self.白屏 == 1) must be false when Self:145750001:白屏 == 0"
    );
    h.state
        .player_components
        .quest
        .info
        .set_var_int("Self:145750001:白屏", 1);
    assert!(
        quest_engine::triggers::eval_compare_var_list(
            &h.state.quest_context(&mut events),
            145_750_001,
            &c409,
        ),
        "CompareVar(Self.白屏 == 1) must evaluate true with Self:145750001:白屏 == 1"
    );

    // 3) Finished ChildQuest node 42 (entity 145000008, DungeonId 904) must be omitted on Map 8.
    let aq_snapshot = {
        let aq = h
            .state
            .player_components
            .quest
            .info
            .get_or_add_active_quest(145_000_005);
        aq.active_nodes = vec![454];
        aq.finished_nodes = vec![12, 24, 361, 42];
        aq.clone()
    };
    let tree_map8 = quest_engine::triggers::build_tree_info(
        &h.state.quest_context(&mut events),
        &aq_snapshot,
    );
    assert!(
        !tree_map8.Nodes.contains_key(&42),
        "finished cross-dungeon DoInteract node 42 must be omitted on Map 8"
    );
    h.state.scene = Some(
        sonoro_gamesv_logic::scene::Scene::init(&h.state.fs, 1, 904).expect("scene 904"),
    );
    let tree_map904 = quest_engine::triggers::build_tree_info(
        &h.state.quest_context(&mut events),
        &aq_snapshot,
    );
    assert!(
        tree_map904.Nodes.contains_key(&42),
        "node 42 should still appear inside its matching Dungeon 904"
    );
}

#[test]
fn audit_226_keyword_entself_system_string_copy_and_lp_reach_pre_context() {
    use serde_json::json;

    let mut h = TestHarness::new("audit_226_var_fixes", Some(8));
    let mut events = EventQueue::new();

    // 1) "Keyword" + persisted progress_comp Global vars (e.g. Ch.2 Act V 165000003 node 97).
    let nodes_165 = h
        .state
        .assets
        .quest_nodes
        .get_owner_nodes(165_000_003)
        .expect("165000003 nodes");
    let n97 = nodes_165
        .iter()
        .find(|n| n.id == 97)
        .cloned()
        .expect("165000003 node 97");
    assert!(
        !quest_engine::eval_child_condition_auto(&h.state.quest_context(&mut events), 165_000_003, &n97),
        "165000003 node 97 must be false before 夏空线海边变量1 is set"
    );
    h.state
        .player_components
        .progress
        .info
        .set_key_int("var:夏空线海边变量1", 1);
    assert!(
        quest_engine::eval_child_condition_auto(&h.state.quest_context(&mut events), 165_000_003, &n97),
        "165000003 node 97 must resolve Keyword + Global progress_comp var:夏空线海边变量1"
    );
    h.state
        .player_components
        .progress
        .info
        .set_key_str("var:kw_str_key", "ok");
    let kw_str_cond = json!({
        "Type": "CompareVar",
        "Var1": { "Type": "String", "Source": "Global", "Keyword": "kw_str_key" },
        "Compare": "Eq",
        "Var2": { "Type": "String", "Source": "Constant", "Value": "ok" }
    });
    assert!(
        eval_single_inline_condition(&h.state.quest_context(&mut events).make_eval_context(), &kw_str_cond),
        "String CompareVar must resolve Keyword + Global progress_comp var"
    );

    // 2) EntSelf / self_entity_config_id scoped Self variable lookup.
    let cfg_id = 145_750_138i32;
    h.state
        .player_components
        .quest
        .info
        .set_var_int(&format!("Entity:{cfg_id}:ent_flag"), 7);
    let ent_cond = json!({
        "Type": "CompareVar",
        "Var1": { "Type": "Int", "Source": "Self", "Name": "ent_flag" },
        "Compare": "Eq",
        "Var2": { "Type": "Int", "Source": "Constant", "Value": 7 }
    });
    let qctx = h.state.quest_context(&mut events);
    let mut ent_eval = qctx.make_eval_context();
    ent_eval.self_entity_config_id = cfg_id;
    assert!(
        eval_single_inline_condition(&ent_eval, &ent_cond),
        "Entity trigger CompareVar with Source=Self must resolve self_entity_config_id"
    );

    // 3) apply_set_var copying a Self String variable preserves owner_id scope.
    let mut cbs = ActionCallbacks::default();
    execute_action_list(
        &mut h.state.quest_context(&mut events),
        &mut cbs,
        145_750_001,
        1,
        &[
            json!({
                "Name": "SetVar",
                "Params": {
                    "VarLeft": { "Type": "String", "Source": "Self", "Name": "src_text" },
                    "VarRight": { "Type": "String", "Source": "Constant", "Value": "avinoleum" }
                }
            }),
            json!({
                "Name": "SetVar",
                "Params": {
                    "VarLeft": { "Type": "String", "Source": "Self", "Name": "dst_text" },
                    "VarRight": { "Type": "String", "Source": "Self", "Name": "src_text" }
                }
            }),
        ],
    )
    .expect("execute Self String SetVar copy");
    assert_eq!(
        h.state
            .player_components
            .quest
            .info
            .get_var_str("Self:145750001:dst_text"),
        "avinoleum"
    );

    // 4) System variables: QuestBranchPageId + CommonHostToTargetDistance (SetVar & CompareVar).
    h.state
        .player_components
        .quest
        .info
        .select_quest_branch(1000, 2);
    let nodes_ep = h
        .state
        .assets
        .quest_nodes
        .get_owner_nodes(880_000_045)
        .expect("880000045 nodes");
    let n29 = nodes_ep
        .iter()
        .find(|n| n.id == 29)
        .cloned()
        .expect("880000045 node 29");
    assert!(
        quest_engine::eval_child_condition_auto(&h.state.quest_context(&mut events), 880_000_045, &n29),
        "880000045 node 29 QuestBranchPageId==2 must evaluate true"
    );
    h.state
        .scene
        .as_mut()
        .unwrap()
        .instance
        .players
        .push(ScenePlayer {
            id: 1,
            group_type: 1,
            location: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0],
        });
    execute_action_list(
        &mut h.state.quest_context(&mut events),
        &mut cbs,
        938_750_003,
        74,
        &[json!({
            "Name": "SetVar",
            "Params": {
                "VarLeft": { "Type": "Int", "Source": "Self", "Name": "dist" },
                "VarRight": {
                    "Type": "Int",
                    "Source": "System",
                    "Var": {
                        "Type": "CommonHostToTargetDistance",
                        "Pos": { "X": 300.0, "Y": 400.0, "Z": 9999.0 },
                        "DistanceMeasureMode": "Horizontal"
                    }
                }
            }
        })],
    )
    .expect("execute System CommonHostToTargetDistance SetVar");
    assert_eq!(
        h.state
            .player_components
            .quest
            .info
            .get_var_int("Self:938750003:dist"),
        500,
        "System CommonHostToTargetDistance Horizontal from (0,0) to (300,400) must equal 500"
    );

    // 5) LevelPlayContext::make_eval_context_for_lp evaluates Self vars with owner_quest_id = lp_id.
    h.state
        .player_components
        .quest
        .info
        .set_var_int("Self:170700000:lp_pre_ok", 1);
    let lp_pre_cond = json!({
        "Type": "CompareVar",
        "Var1": { "Type": "Int", "Source": "Self", "Name": "lp_pre_ok" },
        "Compare": "Eq",
        "Var2": { "Type": "Int", "Source": "Constant", "Value": 1 }
    });
    let mut qctx = h.state.quest_context(&mut events);
    let lp_ctx = level_play::LevelPlayContext::from_quest_ctx(&mut qctx).unwrap();
    assert!(!eval_single_inline_condition(&lp_ctx.make_eval_context(), &lp_pre_cond));
    assert!(eval_single_inline_condition(&lp_ctx.make_eval_context_for_lp(170_700_000), &lp_pre_cond));
}

#[test]
fn audit_153_activity_state_enum_destroy_quest_and_wait_level_event_guard() {
    use sonoro_gamesv_logic::helpers::condition;
    use sonoro_proto::enums::{BtType, GameCtxType};
    use sonoro_proto::pb::{EnterLevelPlayNotify, LevelEventNotify, QuestReadyListNotify};

    let mut h = TestHarness::new("audit153", Some(8));
    let mut events = EventQueue::new();

    // 1) CheckActivityState maps open -> 1 (EActivityState::Open) and closed -> 2 (Close).
    {
        h.state
            .player_components
            .quest
            .info
            .progress
            .opened_activities
            .push(111_300_001);
        let qctx = h.state.quest_context(&mut events);
        let ectx = qctx.make_eval_context();
        assert_eq!(condition::eval_activity_state(&ectx, 111_300_001), 1);
        assert_eq!(condition::eval_activity_state(&ectx, -999_999), 2);
    }

    // 2) Quest 244850000 node 22 checks ActivityState == 2 (Close) -> DestroyQuest;
    // when activity 111300001 is open (1), activating quest 244850000 must NOT self-destroy,
    // and explicit DestroyQuest must record session_destroyed_quests to block auto re-activation loops.
    if h.state.assets.tables.quest_data.get_data_by_id(&244_850_000).is_some() {
        h.state.player_components.basic.info.attributes.level = 36;
        assert!(
            quest_engine::tree::activate_quest(&mut h.state.quest_context(&mut events), 244_850_000, true)
                .expect("activate 244850000")
        );
        assert!(
            h.state.player_components.quest.info.has_active_quest(244_850_000),
            "244850000 must stay active when activity 111300001 is Open (=1)"
        );
        let _ = h.drain_count();
        quest_engine::destroy_quest(&mut h.state.quest_context(&mut events), 244_850_000)
            .expect("destroy 244850000");
        assert!(
            !h.state.player_components.quest.info.has_active_quest(244_850_000),
            "DestroyQuest must remove 244850000 without refresh_available_quests looping it back"
        );
    }

    // 3) push_ready_quest_list deduplicates unchanged consecutive lists.
    {
        let _ = h.drain_count();
        h.state
            .player_components
            .quest
            .info
            .finish_quest(quest_engine::PROLOGUE_QUEST_ID);
        let sc = h.state.scene.as_mut().unwrap();
        sc.join_scene_pushed = true;
        sc.last_ready_quest_list = None;
        quest_engine::triggers::push_ready_quest_list(&mut h.state.quest_context(&mut events));
        let first_cnt = h
            .drain_decoded::<QuestReadyListNotify>(QuestReadyListNotify::MSG_ID)
            .len();
        quest_engine::triggers::push_ready_quest_list(&mut h.state.quest_context(&mut events));
        let second_cnt = h
            .drain_decoded::<QuestReadyListNotify>(QuestReadyListNotify::MSG_ID)
            .len();
        assert_eq!(first_cnt, 1, "initial ready list push must emit once");
        assert_eq!(second_cnt, 0, "unchanged ready quest list must be suppressed");
    }

    // 4) Standalone Wait-only spans (LevelPlay 200700001/316700001 `[SetVar, Wait(1)]`) emit 0 LevelEventNotify,
    // while paired `[FadeInScreen, Wait, SetVar]` (`145750001_408`) still emits `[0..=1]`.
    {
        let _ = h.drain_count();
        let lp_wait_acts = vec![
            serde_json::json!({"Name": "SetVar"}),
            serde_json::json!({"Name": "Wait", "Params": {"Time": 1.0}}),
        ];
        quest_engine::triggers::push_bt_level_events_for_type(
            &mut h.state.quest_context(&mut events),
            BtType::BtTypeLevelPlay,
            200_700_001,
            7,
            GameCtxType::ChildQuestNodeFinishAction,
            &lp_wait_acts,
        )
        .expect("push standalone wait");
        let wait_only: Vec<LevelEventNotify> = h.drain_decoded(LevelEventNotify::MSG_ID);
        assert!(
            wait_only.is_empty(),
            "standalone Wait-only span must NOT trigger LevelEventWait ForceReleaseInput: {wait_only:?}"
        );

        let fade_wait_acts = vec![
            serde_json::json!({"Name": "FadeInScreen", "Params": {"ScreenType": "White", "Duration": 0.2}}),
            serde_json::json!({"Name": "Wait", "Params": {"Time": 0.2}}),
            serde_json::json!({"Name": "SetVar"}),
        ];
        quest_engine::triggers::push_bt_level_events_for_type(
            &mut h.state.quest_context(&mut events),
            BtType::BtTypeLevelPlay,
            145_750_001,
            408,
            GameCtxType::ChildQuestNodeFinishAction,
            &fade_wait_acts,
        )
        .expect("push fade+wait");
        let paired: Vec<LevelEventNotify> = h.drain_decoded(LevelEventNotify::MSG_ID);
        assert_eq!(paired.len(), 1);
        assert_eq!((paired[0].StartIndex, paired[0].EndIndex), (0, 1));
    }

    // 5) Repeated level_play::sync_on_login on live Scene skips duplicate EnterLevelPlayNotify pushes.
    if h.state.assets.tables.level_play_data.get_data_by_id(&200_700_001).is_some() {
        let _ = h.drain_count();
        h.state.player_components.quest.info.progress.entered_level_plays = vec![200_700_001];
        {
            let mut qctx = h.state.quest_context(&mut events);
            let mut lctx = level_play::LevelPlayContext::from_quest_ctx(&mut qctx).unwrap();
            level_play::sync_on_login(&mut lctx).expect("first lp sync");
        }
        let enter1: Vec<EnterLevelPlayNotify> = h.drain_decoded(EnterLevelPlayNotify::MSG_ID);
        assert_eq!(enter1.len(), 1);
        {
            let mut qctx = h.state.quest_context(&mut events);
            let mut lctx = level_play::LevelPlayContext::from_quest_ctx(&mut qctx).unwrap();
            level_play::sync_on_login(&mut lctx).expect("second lp sync");
        }
        let enter2: Vec<EnterLevelPlayNotify> = h.drain_decoded(EnterLevelPlayNotify::MSG_ID);
        assert!(
            enter2.is_empty(),
            "repeated sync_on_login must not re-push EnterLevelPlayNotify: {enter2:?}"
        );
    }
}

#[test]
fn audit_154_kcp_stream_window_reconnect_and_nonblocking_syn_under_load() {
    use std::time::{Duration, Instant};
    use sonoro_proto::PbMessage;
    use sonoro_proto::pb::{
        EnterGameRequest, EnterGameResponse, HeartbeatRequest, HeartbeatResponse,
        InstLevelPlayStateReq, LevelPlayStateListRequest, LevelPlayStateListResponse,
        LoginRequest, LoginResponse, MovePackagePush, MovingEntityData, ReconnectRequest,
        ReconnectResponse, SceneLoadingFinishRequest, SceneLoadingFinishResponse,
    };

    let tmp = TempDirGuard::new("audit154");
    let fs = Arc::new(FileSystem::open(&tmp.path).expect("open tmp fs"));
    let assets = super::shared_assets();
    {
        let mut pcs =
            super::PlayerComponentStorage::init(&fs, &assets, 154_000_001).expect("init 154000001");
        pcs.quest.info.finish_quest(quest_engine::PROLOGUE_QUEST_ID);
        pcs.quest.save(&fs).expect("save quest_info");
        fs.write_file(
            "account/154000001",
            br#".{ .user_id = "154000001", .user_name = "154000001", .token = "tok", .sex = -1 }"#,
        )
        .expect("seed account 154000001");
        fs.write_file("account/link/154000001", b".{ .player_id = 154000001 }")
            .expect("seed account link 154000001");
    }

    let probe = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind probe");
    let bind_addr = probe.local_addr().expect("probe addr");
    drop(probe);

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(2)
        .build()
        .expect("tokio rt");
    let sm = Arc::new(crate::network::SessionManager::new());
    let (tx_shut, rx_shut) = tokio::sync::watch::channel(false);
    let srv_handle = rt.spawn(crate::network::bind_and_serve(
        bind_addr,
        Arc::clone(&fs),
        Arc::clone(&assets),
        Arc::clone(&sm),
        rx_shut,
    ));

    let make_req = |seq: u32, rpc: u16, msg_id: u16, payload: &[u8]| -> Vec<u8> {
        crate::network::message::encode_raw_alloc(
            crate::network::message::Header::Request(crate::network::message::RequestHeader {
                seq_no: seq,
                rpc_id: rpc,
                msg_id,
            }),
            payload,
            None,
        )
    };
    let make_push = |seq: u32, msg_id: u16, payload: &[u8]| -> Vec<u8> {
        crate::network::message::encode_raw_alloc(
            crate::network::message::Header::Push(crate::network::message::PushHeader {
                seq_no: seq,
                msg_id,
            }),
            payload,
            None,
        )
    };

    rt.block_on(async {
        tokio::time::sleep(Duration::from_millis(30)).await;
        let mut syn = [0u8; 35];
        syn[0] = 0xED;
        let mut buf = [0u8; 8192];

        // Concurrent KRKCP_SYN probes must respond fast even on 2 worker threads during login/scene load.
        let syn_probe = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let mut worst = Duration::ZERO;
            for _ in 0..8 {
                let s = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
                s.connect(bind_addr).await.unwrap();
                let t = Instant::now();
                s.send(&syn).await.unwrap();
                let r = tokio::time::timeout(
                    Duration::from_millis(500),
                    s.recv(&mut [0u8; 64]),
                )
                .await;
                assert!(r.is_ok(), "concurrent KRKCP_SYN must not stall: {:?}", t.elapsed());
                worst = worst.max(t.elapsed());
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            worst
        });

        let cli1 = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        cli1.connect(bind_addr).await.unwrap();
        cli1.send(&syn).await.unwrap();
        let n1 = tokio::time::timeout(Duration::from_secs(2), cli1.recv(&mut buf))
            .await
            .expect("cli1 syn")
            .unwrap();
        assert_eq!(n1, 5);
        assert_eq!(buf[0], 0xEE);
        let conv1 = u32::from_le_bytes(buf[1..5].try_into().unwrap());
        let mut kcp1 = crate::network::kcp::Kcp::new(conv1);
        kcp1.stream = true;
        kcp1.set_mtu(1000).unwrap();
        kcp1.set_nodelay(1, 10, 2, true);
        kcp1.set_wnd_size(256, 256);

        let mut pkts = Vec::new();
        let mut up_seq = 1u32;
        let mut rpc_id = 1u16;
        let mut recv_buf = Vec::<u8>::new();
        kcp1.send(&make_req(
            up_seq,
            rpc_id,
            LoginRequest::MSG_ID,
            &LoginRequest {
                Account: b"154000001".to_vec(),
                Token: b"tok".to_vec(),
                Id: 154_000_001,
                ..Default::default()
            }
            .encode_to_vec(),
        ))
        .unwrap();
        up_seq += 1;
        rpc_id += 1;

        let mut enter_sent = false;
        let mut slf_done = false;
        let mut reconn_token = Vec::new();
        let player_id = 154_000_001i32;
        let mut last_srv_seq = 0i32;
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(6) && !slf_done {
            kcp1.update(start.elapsed().as_millis() as u32 + 20, &mut |p| {
                pkts.push(p.to_vec())
            });
            for p in pkts.drain(..) {
                let _ = cli1.send(&p).await;
            }
            while let Ok(Ok(rlen)) =
                tokio::time::timeout(Duration::from_millis(5), cli1.recv(&mut buf)).await
            {
                let _ = kcp1.input(&buf[..rlen]);
                while let Ok(chunk) = kcp1.recv_vec() {
                    recv_buf.extend_from_slice(&chunk);
                    while recv_buf.len() >= 3 {
                        let flen =
                            u32::from_le_bytes([recv_buf[0], recv_buf[1], recv_buf[2], 0]) as usize;
                        if recv_buf.len() < 3 + flen {
                            break;
                        }
                        let body = recv_buf[3..3 + flen].to_vec();
                        recv_buf.drain(..3 + flen);
                        let msg = crate::network::message::Message::decode(&body).unwrap();
                        let sn = msg.header.seq_no() as i32;
                        if sn > last_srv_seq {
                            last_srv_seq = sn;
                        }
                        let mid = msg.header.message_id();
                        if mid == LoginResponse::MSG_ID && !enter_sent {
                            let lr = LoginResponse::decode(&msg.payload).unwrap();
                            reconn_token = lr.ReconnectToken;
                            kcp1.send(&make_req(
                                up_seq,
                                rpc_id,
                                EnterGameRequest::MSG_ID,
                                &EnterGameRequest {
                                    SingleInstanceId: 8,
                                    ..Default::default()
                                }
                                .encode_to_vec(),
                            ))
                            .unwrap();
                            up_seq += 1;
                            rpc_id += 1;
                            enter_sent = true;
                        } else if mid == EnterGameResponse::MSG_ID {
                            kcp1.send(&make_req(
                                up_seq,
                                rpc_id,
                                SceneLoadingFinishRequest::MSG_ID,
                                &SceneLoadingFinishRequest::default().encode_to_vec(),
                            ))
                            .unwrap();
                            up_seq += 1;
                            rpc_id += 1;
                        } else if mid == SceneLoadingFinishResponse::MSG_ID {
                            slf_done = true;
                        }
                    }
                }
            }
        }
        assert!(slf_done, "cli1 must complete SceneLoadingFinishResponse over stream KCP");
        let worst_syn = syn_probe.await.unwrap();
        assert!(worst_syn < Duration::from_millis(250), "worst SYN {worst_syn:?}");
        drop(cli1);

        // Silent reconnect over KCP stream=true, mtu=1000, wnd=(256, 256) + 300-request & 55-move burst.
        let cli2 = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        cli2.connect(bind_addr).await.unwrap();
        cli2.send(&syn).await.unwrap();
        let n2 = tokio::time::timeout(Duration::from_secs(2), cli2.recv(&mut buf))
            .await
            .expect("cli2 syn")
            .unwrap();
        assert_eq!(n2, 5);
        let conv2 = u32::from_le_bytes(buf[1..5].try_into().unwrap());
        let mut kcp2 = crate::network::kcp::Kcp::new(conv2);
        kcp2.stream = true;
        kcp2.set_mtu(1000).unwrap();
        kcp2.set_nodelay(1, 10, 2, true);
        kcp2.set_wnd_size(256, 256);

        let mut recv_buf2 = Vec::<u8>::new();
        let mut got_reconn = false;
        let mut lpsl_count = 0usize;
        let mut got_hb2 = false;
        kcp2.send(&make_req(
            up_seq,
            rpc_id,
            ReconnectRequest::MSG_ID,
            &ReconnectRequest {
                PlayerId: player_id,
                LastSvrSeqNo: last_srv_seq,
                ReconnectToken: reconn_token,
                ReconnectTraceId: b"r154".to_vec(),
            }
            .encode_to_vec(),
        ))
        .unwrap();
        up_seq += 1;
        rpc_id += 1;

        let s2 = Instant::now();
        while s2.elapsed() < Duration::from_secs(5) && !(got_reconn && got_hb2 && lpsl_count >= 300) {
            kcp2.update(s2.elapsed().as_millis() as u32 + 20, &mut |p| {
                pkts.push(p.to_vec())
            });
            for p in pkts.drain(..) {
                let _ = cli2.send(&p).await;
            }
            while let Ok(Ok(rlen)) =
                tokio::time::timeout(Duration::from_millis(5), cli2.recv(&mut buf)).await
            {
                let _ = kcp2.input(&buf[..rlen]);
                while let Ok(chunk) = kcp2.recv_vec() {
                    recv_buf2.extend_from_slice(&chunk);
                    while recv_buf2.len() >= 3 {
                        let flen = u32::from_le_bytes([recv_buf2[0], recv_buf2[1], recv_buf2[2], 0])
                            as usize;
                        if recv_buf2.len() < 3 + flen {
                            break;
                        }
                        let body = recv_buf2[3..3 + flen].to_vec();
                        recv_buf2.drain(..3 + flen);
                        let msg = crate::network::message::Message::decode(&body).unwrap();
                        let mid = msg.header.message_id();
                        if mid == ReconnectResponse::MSG_ID && !got_reconn {
                            let rr = ReconnectResponse::decode(&msg.payload).unwrap();
                            assert_eq!(rr.ErrorCode, Some(ErrorCode::Success));
                            got_reconn = true;
                            let lp_req = LevelPlayStateListRequest {
                                InstLevelPlayStateReqs: vec![InstLevelPlayStateReq {
                                    InstId: 8,
                                    LevelPlayIds: vec![200_700_001, 316_700_001, 145_750_001],
                                }],
                            }
                            .encode_to_vec();
                            let mv = MovePackagePush {
                                MovingEntities: vec![MovingEntityData {
                                    EntityId: 9,
                                    MoveInfos: vec![Default::default(); 2],
                                    ..Default::default()
                                }],
                                SceneOwnerId: player_id,
                            }
                            .encode_to_vec();
                            for j in 0..300 {
                                kcp2.send(&make_req(
                                    up_seq,
                                    rpc_id,
                                    LevelPlayStateListRequest::MSG_ID,
                                    &lp_req,
                                ))
                                .unwrap();
                                up_seq += 1;
                                rpc_id += 1;
                                if j < 55 {
                                    kcp2.send(&make_push(up_seq, MovePackagePush::MSG_ID, &mv))
                                        .unwrap();
                                    up_seq += 1;
                                }
                            }
                            kcp2.send(&make_req(up_seq, rpc_id, HeartbeatRequest::MSG_ID, &[]))
                                .unwrap();
                            up_seq += 1;
                            rpc_id += 1;
                        } else if mid == LevelPlayStateListResponse::MSG_ID {
                            lpsl_count += 1;
                        } else if mid == HeartbeatResponse::MSG_ID && got_reconn {
                            got_hb2 = true;
                        }
                    }
                }
            }
        }
        assert!(got_reconn, "ReconnectResponse must arrive");
        assert_eq!(lpsl_count, 300, "all 300 burst responses must arrive cleanly over stream KCP");
        assert!(got_hb2, "HeartbeatResponse after 300+55 burst must not stall");
    });

    let _ = tx_shut.send(true);
    srv_handle.abort();
}

#[test]
fn audit_227_ease_fade_delay_level_play_tree_inc_id_and_teleport_sync() {
    use sonoro_gamesv_logic::helpers::level_play::{self, LevelPlayContext};
    use sonoro_gamesv_logic::helpers::quest_actions;
    use sonoro_gamesv_logic::helpers::quest_types::{
        LEVEL_PLAY_TREE_INC_OFFSET, bt_tree_inc_id, decode_tree_inc_id,
    };
    use sonoro_proto::pb::{BehaviorTreeInfoNotify, SubmitNodeRequest};

    let mut h = TestHarness::new("audit_227", Some(8));
    let mut events = EventQueue::new();

    // 1) Disjoint TreeIncId encoding prevents Quest vs LevelPlay 169750001 collision.
    assert_eq!(bt_tree_inc_id(BtType::BtTypeQuest, 169_750_001), 169_750_001);
    assert_eq!(
        bt_tree_inc_id(BtType::BtTypeLevelPlay, 169_750_001),
        LEVEL_PLAY_TREE_INC_OFFSET + 169_750_001
    );
    assert_eq!(
        decode_tree_inc_id(LEVEL_PLAY_TREE_INC_OFFSET + 169_750_001),
        (true, 169_750_001)
    );
    assert_eq!(decode_tree_inc_id(169_750_001), (false, 169_750_001));

    // Activate BOTH Quest 169750001 and LevelPlay 169750001 concurrently.
    h.state
        .player_components
        .quest
        .info
        .get_or_add_active_quest(169_750_001)
        .mark_node_active(10);
    append_unique_int(
        &mut h.state.player_components.quest.info.progress.entered_level_plays,
        169_750_001,
    );
    if h.state.assets.tables.level_play_data.get_data_by_id(&169_750_001).is_some()
        && h.state.assets.level_play_nodes.get_owner_nodes(169_750_001).is_ok()
    {
        let _ = h.drain_count();
        {
            let mut qctx = h.state.quest_context(&mut events);
            let mut lctx = LevelPlayContext::from_quest_ctx(&mut qctx).unwrap();
            let _ = level_play::sync_on_login(&mut lctx);
        }
        let bt_infos: Vec<BehaviorTreeInfoNotify> =
            h.drain_decoded(BehaviorTreeInfoNotify::MSG_ID);
        assert!(
            bt_infos.iter().flat_map(|b| &b.TreeInfos).any(|ti| {
                ti.BtType == Some(BtType::BtTypeLevelPlay)
                    && ti.TreeOwnerId == 169_750_001
                    && ti.TreeIncId == LEVEL_PLAY_TREE_INC_OFFSET + 169_750_001
            }),
            "LevelPlay 169750001 must use disjoint TreeIncId: {bt_infos:?}"
        );
        // Submitting with the LP TreeIncId must route to LevelPlay, never touching Quest 169750001 node 10.
        let _ = crate::network::handlers::quest::handle_submit_node_request(
            &mut h.state,
            &mut events,
            SubmitNodeRequest {
                TreeOwnerId: 169_750_001,
                TreeIncId: LEVEL_PLAY_TREE_INC_OFFSET + 169_750_001,
                NodeId: 20,
            },
        )
        .expect("submit LP 169750001 node 20");
        assert!(
            h.state
                .player_components
                .quest
                .info
                .find_active_quest(169_750_001)
                .is_some_and(|aq| aq.is_node_active(10)),
            "LP SubmitNodeRequest must never touch active Quest 169750001"
        );
    }

    // 2) Real Ease.Duration in FadeInScreen(White, 0.2) + Wait(0.2) must defer SetVar past 700ms.
    let fade_ease_acts = vec![
        serde_json::json!({
            "Name": "FadeInScreen",
            "Params": {"ScreenType": "White", "Ease": {"Type": 1, "Duration": 0.2}}
        }),
        serde_json::json!({"Name": "Wait", "Params": {"Time": 0.2}}),
        serde_json::json!({
            "Name": "SetVar",
            "Params": {
                "VarLeft": {"Type": "Int", "Source": "Self", "Name": "白屏"},
                "VarRight": {"Type": "Int", "Source": "Constant", "Value": 1}
            }
        }),
    ];
    let t_start = sonoro_gamesv_logic::scene::now_millis();
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = quest_engine::action_callbacks();
        cbs.bt_type = BtType::BtTypeLevelPlay;
        quest_actions::execute_action_list(&mut qctx, &mut cbs, 145_750_001, 408, &fade_ease_acts)
            .expect("execute FadeInScreen(Ease 0.2) + Wait(0.2) + SetVar");
    }
    let t_after = sonoro_gamesv_logic::scene::now_millis();
    assert_eq!(
        h.state.player_components.quest.info.get_var_int("LpSelf:145750001:白屏"),
        0,
        "Self.白屏 must remain 0 immediately after FadeInScreen(Ease 0.2) + Wait(0.2)"
    );
    // At +600ms (which used to trigger prematurely when Ease.Duration was ignored), still deferred.
    {
        let mut qctx = h.state.quest_context(&mut events);
        let _ = quest_engine::tree::on_timers_due(&mut qctx, t_start + 600);
    }
    assert_eq!(
        h.state.player_components.quest.info.get_var_int("LpSelf:145750001:白屏"),
        0,
        "Self.白屏 must STILL remain 0 at +600ms before client FadeInScreen+Wait finish"
    );
    {
        let mut qctx = h.state.quest_context(&mut events);
        let _ = quest_engine::tree::on_timers_due(&mut qctx, t_after + 1000);
    }
    assert_eq!(
        h.state.player_components.quest.info.get_var_int("LpSelf:145750001:白屏"),
        1,
        "Self.白屏 must flip to 1 once Ease.Duration(200) + margin(500) + Wait(200) elapses"
    );

    // 3) Intra-map teleport re-join on already synced instance_id skips redundant world sync flood.
    let _ = h.drain_count();
    {
        let sc = h.state.scene.as_mut().unwrap();
        sc.synced_world_instance_id = Some(8);
        sc.deferred_join_sync_pending = true;
        sc.login_world_synced = false;
    }
    crate::network::handlers::scene::handle_scene_loading_finish_request(
        &mut h.state,
        &mut events,
        SceneLoadingFinishRequest::default(),
    )
    .expect("teleport SceneLoadingFinishRequest");
    let tp_bt_infos = h.drain_decoded::<BehaviorTreeInfoNotify>(BehaviorTreeInfoNotify::MSG_ID);
    assert!(
        tp_bt_infos.is_empty(),
        "same-instance teleport SceneLoadingFinish must not re-push login LevelPlay BehaviorTreeInfoNotify: {tp_bt_infos:?}"
    );
}

#[test]
fn audit_228_bt_type_isolation_shared_id_vars_flows_and_occupations() {
    use sonoro_gamesv_logic::helpers::condition::{EvalContext, eval_single_inline_condition};
    use sonoro_gamesv_logic::helpers::quest_actions;
    use sonoro_gamesv_logic::helpers::quest_engine;
    use sonoro_gamesv_logic::helpers::quest_types::{
        ActionCallbacks, bt_tree_inc_id, scoped_var_key_with_bt,
    };
    use sonoro_gamesv_logic::scene::{ActiveBtTimer, BtOccupation};

    let mut h = TestHarness::new("audit_228", Some(8));
    let mut events = EventQueue::new();
    let shared_id = 200_700_000;

    // 1) Variable key scoping between Quest and LevelPlay sharing identical owner_id.
    let self_var_obj = serde_json::json!({ "Source": "Self", "Name": "flag", "Type": "Boolean" })
        .as_object()
        .unwrap()
        .clone();
    assert_eq!(
        scoped_var_key_with_bt(None, BtType::BtTypeQuest, shared_id, &self_var_obj, "flag"),
        Some("Self:200700000:flag".to_string())
    );
    assert_eq!(
        scoped_var_key_with_bt(
            None,
            BtType::BtTypeLevelPlay,
            shared_id,
            &self_var_obj,
            "flag"
        ),
        Some("LpSelf:200700000:flag".to_string())
    );

    h.state
        .player_components
        .quest
        .info
        .set_var_bool("flag", true);

    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut q_cbs = quest_engine::action_callbacks();
        q_cbs.bt_type = BtType::BtTypeQuest;
        let set_q = serde_json::json!({
            "Name": "SetVar",
            "Params": {
                "VarLeft": { "Source": "Self", "Name": "flag", "Type": "Boolean" },
                "VarRight": { "Source": "Constant", "Type": "Boolean", "Value": true }
            }
        });
        quest_actions::execute_action(&mut qctx, &mut q_cbs, shared_id, 1, &set_q)
            .expect("Quest SetVar");

        let mut lp_cbs = ActionCallbacks {
            bt_type: BtType::BtTypeLevelPlay,
            ..quest_engine::action_callbacks()
        };
        let set_lp = serde_json::json!({
            "Name": "SetVar",
            "Params": {
                "VarLeft": { "Source": "Self", "Name": "flag", "Type": "Boolean" },
                "VarRight": { "Source": "Constant", "Type": "Boolean", "Value": false }
            }
        });
        quest_actions::execute_action(&mut qctx, &mut lp_cbs, shared_id, 1, &set_lp)
            .expect("LP SetVar");
    }

    assert!(
        h.state
            .player_components
            .quest
            .info
            .get_var_bool("Self:200700000:flag")
    );
    assert!(
        !h.state
            .player_components
            .quest
            .info
            .get_var_bool("LpSelf:200700000:flag")
    );

    // 2) resolve_var_value must NOT leak global bool `flag=true` when `LpSelf:...:flag=false` exists.
    let cond = serde_json::json!({
        "Type": "CompareVar",
        "Var1": { "Source": "Self", "Name": "flag", "Type": "Boolean" },
        "Var2": { "Source": "Constant", "Type": "Boolean", "Value": false },
        "Compare": "Eq"
    });
    {
        let mut ectx = EvalContext::new(
            &h.state.player_components.basic,
            &h.state.player_components.echo,
            &h.state.player_components.inventory,
            &h.state.player_components.map,
            &h.state.player_components.quest,
        );
        ectx.owner_quest_id = shared_id;
        ectx.owner_is_level_play = true;
        assert!(
            eval_single_inline_condition(&ectx, &cond),
            "LP Self bool=false must not fall back to global bool=true"
        );
        ectx.owner_is_level_play = false;
        assert!(
            !eval_single_inline_condition(&ectx, &cond),
            "Quest Self bool=true must stay isolated from LP bool=false"
        );
    }

    // 3) Scene active flows, action cursors, save nodes, timers, and occupations are isolated by BtType.
    let sc = h.state.scene.as_mut().expect("scene");
    let lp_inc = bt_tree_inc_id(BtType::BtTypeLevelPlay, shared_id);
    let q_inc = bt_tree_inc_id(BtType::BtTypeQuest, shared_id);
    sc.set_active_flow_for_bt(lp_inc, BtType::BtTypeLevelPlay, shared_id, 5, "FlowA", 1, 1);
    assert!(sc.is_flow_active_for_node(BtType::BtTypeLevelPlay, shared_id, 5));
    assert!(!sc.is_flow_active_for_node(BtType::BtTypeQuest, shared_id, 5));

    sc.set_action_node_next_idx(BtType::BtTypeQuest, shared_id, 9, 2);
    sc.set_action_node_next_idx(BtType::BtTypeLevelPlay, shared_id, 9, 4);
    assert_eq!(
        sc.get_action_node_next_idx(BtType::BtTypeQuest, shared_id, 9),
        Some(2)
    );
    assert_eq!(
        sc.get_action_node_next_idx(BtType::BtTypeLevelPlay, shared_id, 9),
        Some(4)
    );
    sc.clear_action_node_progress_for_bt(BtType::BtTypeQuest, shared_id);
    assert_eq!(
        sc.get_action_node_next_idx(BtType::BtTypeQuest, shared_id, 9),
        None
    );
    assert_eq!(
        sc.get_action_node_next_idx(BtType::BtTypeLevelPlay, shared_id, 9),
        Some(4)
    );

    sc.mark_save_node_entered_for_bt(BtType::BtTypeLevelPlay, shared_id, 77);
    assert!(sc.has_save_node_entered_for_bt(BtType::BtTypeLevelPlay, shared_id, 77));
    assert!(!sc.has_save_node_entered_for_bt(BtType::BtTypeQuest, shared_id, 77));

    sc.bt_timers.push(ActiveBtTimer {
        owner_id: shared_id,
        inc_id: lp_inc,
        node_id: 88,
        timer_type: "TestTimer".to_string(),
        end_time_ms: 999_999,
        pause_time_ms: 0,
        paused: false,
    });
    assert_eq!(sc.find_bt_timer_node_id(shared_id, lp_inc, "TestTimer"), Some(88));
    assert_eq!(sc.find_bt_timer_node_id(shared_id, q_inc, "TestTimer"), None);

    sc.bt_occupations.push(BtOccupation {
        bt_type: BtType::BtTypeQuest,
        owner_id: shared_id,
        inc_id: q_inc,
        node_id: 11,
        resource_name: "res:500".to_string(),
    });
    assert!(
        sc.find_occupation_conflict_for_bt("res:500", BtType::BtTypeLevelPlay, shared_id, lp_inc)
            .is_some()
    );
    assert!(
        sc.find_occupation_conflict_for_bt("res:500", BtType::BtTypeQuest, shared_id, q_inc)
            .is_none()
    );
    sc.release_occupations_for_tree_bt(BtType::BtTypeLevelPlay, shared_id, lp_inc);
    assert_eq!(sc.bt_occupations.len(), 1);
    sc.release_occupations_for_tree_bt(BtType::BtTypeQuest, shared_id, q_inc);
    assert!(sc.bt_occupations.is_empty());
}

#[test]
fn audit_229_client_actions_registered_and_playflow_defers_remaining_actions() {
    use sonoro_gamesv_logic::helpers::quest_actions;
    use sonoro_gamesv_logic::helpers::quest_engine;

    let registered = [
        "AdjustPlayerCameraGravity",
        "CloseWalkingOverlayMontage",
        "EnableTakePhotoClip",
        "ExecBpActorFunc",
        "ModifyActorMaterial",
        "PlayLevelSequence",
        "SendAiEvent",
        "SwitchDataLayers",
        "TriggerDeadeyeMode",
        "VehicleSprint",
    ];
    for name in registered {
        assert!(
            quest_engine::is_client_action_name_registered(name),
            "expected client action `{name}` to be binary-searchable in CLIENT_EXECUTABLE_BT_ACTIONS"
        );
    }

    let mut h = TestHarness::new("audit_229", Some(8));
    let mut events = EventQueue::new();
    let owner_id = 199_001;

    let actions = vec![
        serde_json::json!({
            "Name": "SetVar",
            "Params": {
                "VarLeft": { "Source": "Global", "Name": "before_flow", "Type": "Int" },
                "VarRight": { "Source": "Constant", "Type": "Int", "Value": 1 }
            }
        }),
        serde_json::json!({
            "Name": "PlayFlow",
            "Params": {
                "FlowListName": "TestFlow_Audit229",
                "FlowId": 1,
                "StateId": 1,
                "Async": false
            }
        }),
        serde_json::json!({
            "Name": "SetVar",
            "Params": {
                "VarLeft": { "Source": "Global", "Name": "after_flow", "Type": "Int" },
                "VarRight": { "Source": "Constant", "Type": "Int", "Value": 2 }
            }
        }),
    ];

    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = quest_engine::action_callbacks();
        cbs.bt_type = BtType::BtTypeLevelPlay;
        quest_actions::execute_action_list(&mut qctx, &mut cbs, owner_id, 33, &actions)
            .expect("execute_action_list");
    }

    assert_eq!(h.state.player_components.quest.info.get_var_int("before_flow"), 1);
    assert_eq!(
        h.state.player_components.quest.info.get_var_int("after_flow"),
        0,
        "actions after sync PlayFlow must wait for flow completion"
    );
    let flow_inc_id = {
        let sc = h.state.scene.as_ref().expect("scene");
        assert_eq!(sc.pending_deferred_actions.len(), 1);
        assert_eq!(sc.pending_deferred_actions[0].bt_type, BtType::BtTypeLevelPlay);
        assert_eq!(sc.pending_deferred_actions[0].quest_id, owner_id);
        sc.active_flow_inc_id
    };

    // Completing the flow should dispatch the deferred post-flow action.
    {
        let mut qctx = h.state.quest_context(&mut events);
        quest_engine::events::on_flow_end(&mut qctx, flow_inc_id)
            .expect("on_flow_end");
    }
    assert_eq!(
        h.state.player_components.quest.info.get_var_int("after_flow"),
        2,
        "post-flow SetVar must run once sync PlayFlow ends"
    );
}

#[test]
fn audit_230_level_play_state_child_quest_world_level_and_inline_conditions() {
    use sonoro_gamesv_logic::helpers::condition::{
        EvalContext, eval_activity_state, eval_single_inline_condition,
    };

    let mut h = TestHarness::new("audit_230", Some(8));
    let lpid = 146_900_009;
    let other_lp = 146_900_010;

    fn mk_ctx<'a>(st: &'a crate::network::state::State) -> EvalContext<'a> {
        let mut ectx = EvalContext::new(
            &st.player_components.basic,
            &st.player_components.echo,
            &st.player_components.inventory,
            &st.player_components.map,
            &st.player_components.quest,
        );
        ectx.assets = Some(&st.assets);
        ectx.progress_comp = Some(&st.player_components.progress);
        ectx
    }

    // 1) CheckLevelPlayState: 0=Close, 1=Running/Open, 2=Complete.
    let cond_close = serde_json::json!({"Type": "CheckLevelPlayState", "LevelId": lpid, "Compare": "Eq", "State": 0});
    let cond_run = serde_json::json!({"Type": "CheckLevelPlayState", "LevelId": lpid, "Compare": "Eq", "State": 1});
    let cond_done = serde_json::json!({"Type": "CheckLevelPlayState", "LevelId": lpid, "Compare": "Eq", "State": 2});
    assert!(eval_single_inline_condition(&mk_ctx(&h.state), &cond_close));

    h.state
        .player_components
        .progress
        .info
        .set_key_int(&format!("lp_state:{lpid}"), 2);
    assert!(eval_single_inline_condition(&mk_ctx(&h.state), &cond_run));

    h.state
        .player_components
        .progress
        .info
        .set_key_int(&format!("lp_state:{lpid}"), 0);
    assert!(eval_single_inline_condition(&mk_ctx(&h.state), &cond_close));

    h.state
        .player_components
        .quest
        .info
        .mark_level_play_completed(lpid);
    h.state
        .player_components
        .progress
        .info
        .set_key_int(&format!("lp_state:{lpid}"), 3);
    assert!(eval_single_inline_condition(&mk_ctx(&h.state), &cond_done));

    // 2) CheckLevelPlayChildQuestFinished matches `lp_node:{lp_id}:{nid}` and respects LevelPlayId scoping.
    h.state
        .player_components
        .progress
        .info
        .mark_claim(&format!("lp_node:{lpid}:203"));
    let cq_implicit = serde_json::json!({"Type": "CheckLevelPlayChildQuestFinished", "ChildQuestId": 203, "Compare": "Eq"});
    let cq_same = serde_json::json!({"Type": "CheckLevelPlayChildQuestFinished", "LevelPlayId": lpid, "ChildQuestId": 203, "Compare": "Eq"});
    let cq_other = serde_json::json!({"Type": "CheckLevelPlayChildQuestFinished", "LevelPlayId": other_lp, "ChildQuestId": 203, "Compare": "Eq"});
    assert!(eval_single_inline_condition(&mk_ctx(&h.state), &cq_implicit));
    assert!(eval_single_inline_condition(&mk_ctx(&h.state), &cq_same));
    assert!(!eval_single_inline_condition(&mk_ctx(&h.state), &cq_other));

    // 3) CheckOriginWorldLevel & CheckCurWorldLevel honor Compare operators.
    h.state.player_components.basic.info.attributes.cur_world_level = 3;
    h.state.player_components.basic.info.attributes.origin_world_level = 4;
    assert!(eval_single_inline_condition(
        &mk_ctx(&h.state),
        &serde_json::json!({"Type": "CheckCurWorldLevel", "Level": 3, "Compare": "Eq"})
    ));
    assert!(!eval_single_inline_condition(
        &mk_ctx(&h.state),
        &serde_json::json!({"Type": "CheckCurWorldLevel", "Level": 3, "Compare": "Gt"})
    ));
    assert!(eval_single_inline_condition(
        &mk_ctx(&h.state),
        &serde_json::json!({"Type": "CheckOriginWorldLevel", "Level": 5, "Op": "Lt"})
    ));

    // 4) New inline conditions & activity check.
    h.state
        .player_components
        .quest
        .info
        .world
        .hidden_entities
        .push(143_000_341);
    assert!(eval_single_inline_condition(
        &mk_ctx(&h.state),
        &serde_json::json!({"Type": "CheckEntityIsVisibility", "EntityId": 143000341, "IsVisible": false})
    ));
    h.state
        .player_components
        .progress
        .info
        .mark_claim("rogue:ability_select:3");
    assert!(eval_single_inline_condition(
        &mk_ctx(&h.state),
        &serde_json::json!({"Type": "CheckRogueAbilitySelect", "BoardId": 3, "IsReceived": true})
    ));
    assert!(eval_single_inline_condition(
        &mk_ctx(&h.state),
        &serde_json::json!({"Type": "CheckIsInDollGrabGamePlay", "IsIn": false, "DollGrabEntityId": 150750322})
    ));
    assert!(eval_single_inline_condition(
        &mk_ctx(&h.state),
        &serde_json::json!({"Type": "CheckPlayerCanJoinActivity", "Config": {"Type": "Rogue", "CanJoin": true}})
    ));
    if let Some(first_act) = h.state.assets.tables.activity.items.first() {
        assert_eq!(eval_activity_state(&mk_ctx(&h.state), first_act.Id), 1);
    }
}

#[test]
fn audit_231_wake_delay_login_discard_and_lp_submit_isolation() {
    use sonoro_gamesv_data::lazy_node_store::NodeEntry;
    use sonoro_gamesv_logic::helpers::quest_types::{
        LEVEL_PLAY_TREE_INC_OFFSET, bt_tree_inc_id, repeater_cooldown_key,
    };
    use sonoro_gamesv_logic::helpers::save_block;
    use sonoro_proto::pb::SubmitNodeRequest;

    let mut h = TestHarness::new("audit_231", Some(8));
    let mut events = EventQueue::new();

    // 1) next_quest_wake_delay_ms includes lp_repeater_cooldowns.
    {
        let sc = h.state.scene.as_mut().expect("scene");
        sc.lp_repeater_cooldowns
            .insert(repeater_cooldown_key(123_456, 7), 10_500);
        let delay = sc.next_quest_wake_delay_ms(10_000);
        assert_eq!(delay, Some(500));
    }

    // 2) plan_login_discard_with_extra discards paused Action node in active SaveConfig block.
    let nodes = vec![
        NodeEntry {
            id: 1,
            parent_id: 0,
            node_type: "Sequence".into(),
            count: 0,
            reward_id: 0,
            data: serde_json::json!({"Type": "Sequence", "Id": 1, "Children": [2, 3]}),
        },
        NodeEntry {
            id: 2,
            parent_id: 1,
            node_type: "Sequence".into(),
            count: 0,
            reward_id: 0,
            data: serde_json::json!({"Type": "Sequence", "Id": 2, "SaveConfig": {"Enable": true}, "Children": [5, 4]}),
        },
        NodeEntry {
            id: 5,
            parent_id: 2,
            node_type: "ChildQuest".into(),
            count: 0,
            reward_id: 0,
            data: serde_json::json!({"Type": "ChildQuest", "Id": 5}),
        },
        NodeEntry {
            id: 4,
            parent_id: 2,
            node_type: "Action".into(),
            count: 0,
            reward_id: 0,
            data: serde_json::json!({"Type": "Action", "Id": 4}),
        },
        NodeEntry {
            id: 3,
            parent_id: 1,
            node_type: "ChildQuest".into(),
            count: 0,
            reward_id: 0,
            data: serde_json::json!({"Type": "ChildQuest", "Id": 3}),
        },
    ];
    let discard = save_block::plan_login_discard_with_extra(&nodes, &[], &[5], &[4]);
    assert!(discard.blocks.contains(&2));
    assert!(discard.reenter.contains(&4));
    assert!(discard.unfinish.contains(&5));

    // 3) SubmitNodeRequest with BtTypeLevelPlay TreeIncId never finishes Quest node with identical IDs.
    let shared = 200_700_000;
    h.state
        .player_components
        .quest
        .info
        .get_or_add_active_quest(shared)
        .mark_node_active(10);
    let _ = crate::network::handlers::quest::handle_submit_node_request(
        &mut h.state,
        &mut events,
        SubmitNodeRequest {
            TreeOwnerId: shared,
            TreeIncId: bt_tree_inc_id(BtType::BtTypeLevelPlay, shared),
            NodeId: 10,
        },
    )
    .expect("SubmitNodeRequest LP isolated");
    assert_eq!(
        LEVEL_PLAY_TREE_INC_OFFSET + i64::from(shared),
        bt_tree_inc_id(BtType::BtTypeLevelPlay, shared)
    );
    let aq = h
        .state
        .player_components
        .quest
        .info
        .find_active_quest(shared)
        .expect("quest stays untouched");
    assert!(aq.is_node_active(10));
    assert!(!aq.is_node_finished(10));
}

#[test]
fn audit_232_finish_condition_and_lp_dynamic_interact_respect_bt_type_and_guards() {
    use sonoro_gamesv_logic::helpers::quest_actions;
    use sonoro_gamesv_logic::helpers::quest_engine;
    use sonoro_gamesv_logic::helpers::quest_types::bt_tree_inc_id;
    use sonoro_gamesv_logic::scene::DynamicInteractKind;
    use sonoro_proto::pb::SubmitNodeRequest;

    let mut h = TestHarness::new("audit_232_fc_lp_interact", Some(8));
    let mut events = EventQueue::new();

    // 1) Server FinishCondition completes Quest 109000001 node 31 (DoInteract) even though client SubmitNodeRequest blocks DoInteract.
    {
        h.state
            .player_components
            .quest
            .info
            .get_or_add_active_quest(109000001)
            .mark_node_active(31);
        // Client SubmitNodeRequest must still stay blocked on DoInteract.
        let _ = crate::network::handlers::quest::handle_submit_node_request(
            &mut h.state,
            &mut events,
            SubmitNodeRequest {
                TreeOwnerId: 109000001,
                TreeIncId: 109000001,
                NodeId: 31,
            },
        )
        .expect("client SubmitNodeRequest");
        assert!(
            h.state
                .player_components
                .quest
                .info
                .find_active_quest(109000001)
                .is_some_and(|aq| aq.is_node_active(31)),
            "client SubmitNodeRequest must still block DoInteract node 31"
        );

        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = quest_engine::action_callbacks();
        cbs.bt_type = BtType::BtTypeQuest;
        quest_actions::execute_action_list(
            &mut qctx,
            &mut cbs,
            109000001,
            31,
            &[serde_json::json!({"Name": "FinishCondition", "Params": {}})],
        )
        .expect("server FinishCondition");
        assert!(
            h.state
                .player_components
                .quest
                .info
                .find_active_quest(109000001)
                .is_none_or(|aq| aq.is_node_finished(31) || !aq.is_node_active(31)),
            "server FinishCondition must advance DoInteract node 31"
        );
    }

    // 2) BtTypeLevelPlay DynamicInteractOption dispatched via on_interact_handled must NOT collide with Quest ID 169750002.
    {
        let shared = 169_750_002;
        h.state
            .player_components
            .quest
            .info
            .get_or_add_active_quest(shared)
            .mark_node_active(7);
        let cfg_id = 145_750_138_i32;
        let net_id = i64::from(cfg_id);
        h.state
            .scene
            .as_mut()
            .expect("scene")
            .upsert_dynamic_interact_option_with_bt(
                "4cae376712984b8095a277b04d5d0a26",
                net_id,
                cfg_id,
                BtType::BtTypeLevelPlay,
                145_750_001,
                2,
                DynamicInteractKind::Actions,
                "",
                0,
                0,
                "[]",
                "Board Gondola",
            );
        let handled = {
            let mut qctx = h.state.quest_context(&mut events);
            quest_engine::events::on_interact_handled(&mut qctx, net_id, 1)
                .expect("on_interact_handled")
        };
        assert!(
            handled,
            "on_interact_handled must handle BtTypeLevelPlay DynamicInteractOption cleanly"
        );
        assert!(
            h.state
                .player_components
                .progress
                .info
                .has_claim("lp_node:145750001:2"),
            "LevelPlay 145750001 node 2 must complete via dynamic interact"
        );
        // If someone registers a colliding LP option whose LP ID == Quest ID, Quest 169750002 must stay untouched.
        let collide_net_id = i64::from(shared);
        h.state
            .scene
            .as_mut()
            .expect("scene")
            .upsert_dynamic_interact_option_with_bt(
                "lp-colliding-opt",
                collide_net_id,
                shared,
                BtType::BtTypeLevelPlay,
                shared,
                7,
                DynamicInteractKind::Actions,
                "",
                0,
                0,
                "[]",
                "Colliding",
            );
        let _ = {
            let mut qctx = h.state.quest_context(&mut events);
            quest_engine::events::on_interact_handled(&mut qctx, collide_net_id, 99)
        };
        assert!(
            h.state
                .player_components
                .quest
                .info
                .find_active_quest(shared)
                .is_some_and(|aq| aq.is_node_active(7) && !aq.is_node_finished(7)),
            "Quest {shared} node 7 must remain isolated from BtTypeLevelPlay DynamicInteractOption ({})",
            bt_tree_inc_id(BtType::BtTypeLevelPlay, shared)
        );
    }
}

#[test]
fn audit_trial_role_excluded_from_role_list_and_vision_has_common_passive_skills() {
    use sonoro_proto::PbMessage;
    let mut h = TestHarness::new("audit_trial_role_and_vision", Some(8));
    let mut events = EventQueue::new();

    // apply_trial_roles must push RoleTrialOpenNotify (16075001) and NOT PbGetRoleListNotify.
    h.state.player_components.basic.info.attributes.cur_world_level = 3;
    h.drain_count();
    {
        let mut qctx = h.state.quest_context(&mut events);
        sonoro_gamesv_logic::helpers::quest_actions::apply_trial_roles(
            &mut qctx,
            &[16075001],
            true,
        )
        .expect("apply_trial_roles");
    }

    let mut pushed_trial_in_role_list = false;
    let mut pushed_trial_open = false;
    while let Ok(frame) = h.rx.try_recv() {
        if frame.len() < 3 {
            continue;
        }
        if let Ok(msg) = crate::network::message::Message::decode(&frame[3..]) {
            match msg.header.message_id() {
                sonoro_proto::pb::PbGetRoleListNotify::MSG_ID => {
                    let n = sonoro_proto::pb::PbGetRoleListNotify::decode(&msg.payload)
                        .expect("decode PbGetRoleListNotify");
                    if n.RoleList.iter().any(|r| r.RoleId == 16075001) {
                        pushed_trial_in_role_list = true;
                    }
                }
                sonoro_proto::pb::RoleTrialOpenNotify::MSG_ID => {
                    let n = sonoro_proto::pb::RoleTrialOpenNotify::decode(&msg.payload)
                        .expect("decode RoleTrialOpenNotify");
                    if n.RoleIds.contains(&16075001) {
                        pushed_trial_open = true;
                    }
                }
                _ => {}
            }
        }
    }
    assert!(
        !pushed_trial_in_role_list,
        "apply_trial_roles must not push trial RoleId 16075001 in PbGetRoleListNotify"
    );
    assert!(
        pushed_trial_open,
        "apply_trial_roles must push RoleTrialOpenNotify containing 16075001"
    );
    assert!(
        h.state.player_components.role.is_trial_role(16075001),
        "trial role 16075001 must remain materialized on server"
    );

    // push_data (login) must also keep trial role 16075001 out of PbGetRoleListNotify, favor, and motion.
    h.drain_count();
    role_logic::push_data(
        &mut h.state.conn,
        &h.state.assets,
        &h.state.player_components.basic,
        &mut h.state.player_components.role,
        &mut h.state.player_components.weapon,
        &mut h.state.player_components.echo,
        &h.state.player_components.cosmetic,
        &h.state.player_components.inventory,
        &h.state.player_components.quest,
        &h.state.player_components.progress,
    );
    let mut login_role_list_count = 0usize;
    let mut login_has_invalid_role = false;
    let mut login_has_trial_favor = false;
    let mut login_has_trial_motion = false;
    while let Ok(frame) = h.rx.try_recv() {
        if frame.len() < 3 {
            continue;
        }
        if let Ok(msg) = crate::network::message::Message::decode(&frame[3..]) {
            match msg.header.message_id() {
                sonoro_proto::pb::PbGetRoleListNotify::MSG_ID => {
                    login_role_list_count += 1;
                    let n = sonoro_proto::pb::PbGetRoleListNotify::decode(&msg.payload)
                        .expect("decode PbGetRoleListNotify");
                    if n.RoleList.iter().any(|r| r.RoleId > 1999 || r.RoleId == 16075001) {
                        login_has_invalid_role = true;
                    }
                }
                sonoro_proto::pb::RoleFavorListNotify::MSG_ID => {
                    let n = sonoro_proto::pb::RoleFavorListNotify::decode(&msg.payload)
                        .expect("decode RoleFavorListNotify");
                    if n.FavorList.iter().any(|f| f.RoleId == 16075001) {
                        login_has_trial_favor = true;
                    }
                }
                sonoro_proto::pb::RoleMotionListNotify::MSG_ID => {
                    let n = sonoro_proto::pb::RoleMotionListNotify::decode(&msg.payload)
                        .expect("decode RoleMotionListNotify");
                    if n.MotionList.iter().any(|m| m.RoleId == 16075001) {
                        login_has_trial_motion = true;
                    }
                }
                _ => {}
            }
        }
    }
    assert_eq!(login_role_list_count, 1);
    assert!(
        !login_has_invalid_role,
        "push_data PbGetRoleListNotify must exclude trial RoleId 16075001"
    );
    assert!(
        !login_has_trial_favor,
        "push_data RoleFavorListNotify must exclude trial RoleId 16075001"
    );
    assert!(
        !login_has_trial_motion,
        "push_data RoleMotionListNotify must exclude trial RoleId 16075001"
    );

    // create_vision_entity must attach common vision passive GA skills (2000001, 2000002).
    let summon_skill_id = h
        .state
        .assets
        .tables
        .summon_cfg
        .items
        .iter()
        .find(|cfg| {
            !cfg.BlueprintType.is_empty()
                && h.state
                    .assets
                    .find_template_config(&cfg.BlueprintType)
                    .is_some()
        })
        .map(|cfg| cfg.Id)
        .expect("vision summon cfg");
    let role_info = h
        .state
        .player_components
        .role
        .role_map
        .get(&16075001)
        .cloned()
        .expect("trial role 16075001");
    let inst = h
        .state
        .assets
        .tables
        .instance_dungeon
        .get_data_by_id(&8)
        .expect("instance 8");
    let mut sc = h.state.scene.take().expect("scene");
    let vision_handle = role_entity_templates::create_vision_entity(
        &mut sc,
        h.state.player_id,
        &h.state.assets,
        &role_info,
        &inst,
        summon_skill_id,
        1,
    )
    .expect("create_vision_entity");
    let vision_passive_ids: Vec<i32> = sc.entities[vision_handle.index]
        .passive_ga_skill
        .as_ref()
        .expect("vision passive_ga_skill")
        .skill_component_pb
        .iter()
        .map(|s| s.SkillId)
        .collect();
    assert!(
        vision_passive_ids.contains(&2_000_001) && vision_passive_ids.contains(&2_000_002),
        "vision entity must receive common passive GA skills 2000001/2000002: {vision_passive_ids:?}"
    );
    h.state.scene = Some(sc);
}

#[test]
fn audit_240_explore_skill_preload_portal_and_motor() {
    use sonoro_gamesv_logic::commands::entity as entity_cmd;
    use sonoro_proto::PbMessage;
    use sonoro_proto::enums::{BtType, GameCtxType};
    use sonoro_proto::pb::{
        ActionNotify, AwakeDynamicPortalRequest, AwakeDynamicPortalResponse,
        ExploreSkillActionRequest, ExploreSkillActionResponse, ExploreSkillCustomRequest,
        ExploreSkillCustomResponse, ExploreSkillPullGiantRequest, ExploreSkillPullGiantResponse,
        GameCtxPbCtxInfoOneof, LevelEventNotify, MotorDiyInfoRequest, MotorDiyInfoResponse,
        PortalReplaceNotify,
    };

    let send_req = |h: &mut TestHarness, msg_id: u16, payload: Vec<u8>, rpc_id: u16| -> Vec<(u16, Vec<u8>)> {
        let req_msg = crate::network::message::Message {
            header: crate::network::message::Header::Request(
                crate::network::message::RequestHeader {
                    seq_no: u32::from(rpc_id),
                    rpc_id,
                    msg_id,
                },
            ),
            payload,
        };
        crate::network::handlers::dispatch_message(&mut h.state, &req_msg)
            .expect("dispatch request");
        let mut frames = Vec::new();
        while let Ok(frame) = h.rx.try_recv() {
            if frame.len() < 3 {
                continue;
            }
            if let Ok(msg) = crate::network::message::Message::decode(&frame[3..]) {
                frames.push((msg.header.message_id(), msg.payload));
            }
        }
        frames
    };

    // 1) Map 8: PreloadPhantomCharacterForSkill trigger (145750129) fires LevelEventNotify on enter/exit
    // and ExploreSkillActionRequest (17369) executes Gameplay164 (102002486) Actions + ActionNotify.
    {
        let mut h = TestHarness::new("audit_240_map8", Some(8));
        let mut events = EventQueue::new();
        {
            let mut sc = h.state.scene.take().expect("scene 8");
            for eid in [145_750_129i64, 102_002_486i64] {
                let loc = h
                    .state
                    .assets
                    .find_level_entity(8, eid)
                    .and_then(|c| sonoro_gamesv_data::asset_indexes::entity_world_pos(&c));
                entity_cmd::spawn_with_location(
                    &mut events,
                    &mut sc,
                    &h.state.fs,
                    &h.state.assets,
                    &mut h.state.conn,
                    &h.state.player_components.basic,
                    eid,
                    None,
                    None,
                    Some(8),
                    loc,
                    true,
                )
                .expect("spawn world entity");
            }
            h.state.scene = Some(sc);
        }
        let _ = h.drain_count();

        // Walk inside 145750129 (world pos ~ [989383.25, 819971.06, -6938.34], Radius = 9000)
        quest_engine::events::on_player_move(
            &mut h.state.quest_context(&mut events),
            989_383.25,
            819_971.06,
            -6_938.34,
        )
        .expect("enter preload trigger 145750129");
        let level_evs: Vec<LevelEventNotify> = h.drain_decoded(LevelEventNotify::MSG_ID);
        assert!(
            level_evs.iter().any(|ev| {
                ev.GameCtx.as_ref().is_some_and(|gc| {
                    gc.CtxType == Some(GameCtxType::EntityTrigger)
                        && matches!(
                            &gc.CtxInfo,
                            Some(GameCtxPbCtxInfoOneof::EntityTrigger(et))
                                if et.EntityCtx.as_ref().is_some_and(|ec| ec.ConfigId == 145_750_129)
                        )
                })
            }),
            "145750129 PreloadPhantomCharacterForSkill must emit EntityTrigger LevelEventNotify: {level_evs:?}"
        );

        // Walk outside 145750129 -> must emit EntityLeaveTrigger for RemovePreloadResource
        quest_engine::events::on_player_move(&mut h.state.quest_context(&mut events), 0.0, 0.0, 0.0)
            .expect("leave preload trigger 145750129");
        let leave_evs: Vec<LevelEventNotify> = h.drain_decoded(LevelEventNotify::MSG_ID);
        assert!(
            leave_evs.iter().any(|ev| {
                ev.GameCtx.as_ref().is_some_and(|gc| {
                    gc.CtxType == Some(GameCtxType::EntityLeaveTrigger)
                        && matches!(
                            &gc.CtxInfo,
                            Some(GameCtxPbCtxInfoOneof::EntityLeaveTriggerCtx(et))
                                if et.EntityCtx.as_ref().is_some_and(|ec| ec.ConfigId == 145_750_129)
                        )
                })
            }),
            "145750129 RemovePreloadResource must emit EntityLeaveTrigger LevelEventNotify: {leave_evs:?}"
        );

        let rock_nid = h
            .state
            .scene
            .as_ref()
            .unwrap()
            .find_entity_net_id_by_config_id(102_002_486)
            .expect("102002486 net id");
        let _ = h.drain_count();
        let frames = send_req(
            &mut h,
            ExploreSkillActionRequest::MSG_ID,
            ExploreSkillActionRequest { EntityId: rock_nid }.encode_to_vec(),
            101,
        );
        let resps: Vec<ExploreSkillActionResponse> = frames
            .iter()
            .filter(|(id, _)| *id == ExploreSkillActionResponse::MSG_ID)
            .filter_map(|(_, p)| ExploreSkillActionResponse::decode(p).ok())
            .collect();
        let acts: Vec<ActionNotify> = frames
            .iter()
            .filter(|(id, _)| *id == ActionNotify::MSG_ID)
            .filter_map(|(_, p)| ActionNotify::decode(p).ok())
            .collect();
        assert_eq!(resps.len(), 1);
        assert!(
            acts.iter().any(|a| {
                a.TotalCount == 4
                    && a.EndIndex == 3
                    && a.GameCtx
                        .as_ref()
                        .is_some_and(|gc| gc.CtxType == Some(GameCtxType::ExploreSkillAction))
            }),
            "ExploreSkillActionRequest on 102002486 must emit ActionNotify(4 actions): {acts:?}"
        );
        assert!(
            !h.state.scene.as_ref().unwrap().entity(rock_nid).unwrap().visible,
            "102002486 Option.Actions SetEntityVisible(Visible:false) must hide rock"
        );

        // ExploreSkillCustomRequest (28056) & MotorDiyInfoRequest (16618) dispatch cleanly
        let custom_frames = send_req(
            &mut h,
            ExploreSkillCustomRequest::MSG_ID,
            ExploreSkillCustomRequest { EntityId: rock_nid }.encode_to_vec(),
            102,
        );
        let custom_resps: Vec<ExploreSkillCustomResponse> = custom_frames
            .iter()
            .filter(|(id, _)| *id == ExploreSkillCustomResponse::MSG_ID)
            .filter_map(|(_, p)| ExploreSkillCustomResponse::decode(p).ok())
            .collect();
        let custom_acts: Vec<ActionNotify> = custom_frames
            .iter()
            .filter(|(id, _)| *id == ActionNotify::MSG_ID)
            .filter_map(|(_, p)| ActionNotify::decode(p).ok())
            .collect();
        assert_eq!(custom_resps.len(), 1);
        assert!(
            custom_acts
                .iter()
                .any(|a| a
                    .GameCtx
                    .as_ref()
                    .is_some_and(|gc| gc.CtxType == Some(GameCtxType::ExploreSkillCustomAction))),
            "ExploreSkillCustomRequest must emit ExploreSkillCustomAction ActionNotify; acts={custom_acts:?}, frames={:?}",
            custom_frames.iter().map(|(id, _)| *id).collect::<Vec<_>>()
        );

        let motor_frames = send_req(
            &mut h,
            MotorDiyInfoRequest::MSG_ID,
            MotorDiyInfoRequest::default().encode_to_vec(),
            103,
        );
        assert_eq!(
            motor_frames
                .iter()
                .filter(|(id, _)| *id == MotorDiyInfoResponse::MSG_ID)
                .count(),
            1
        );
    }

    // 2) Map 100: ExploreSkillPullGiantRequest (25809) on 2000462 (PullGiant Option.Actions)
    {
        let mut h = TestHarness::new("audit_240_pull_giant", Some(100));
        let mut events = EventQueue::new();
        {
            let mut sc = h.state.scene.take().expect("scene 100");
            entity_cmd::spawn_with_location(
                &mut events,
                &mut sc,
                &h.state.fs,
                &h.state.assets,
                &mut h.state.conn,
                &h.state.player_components.basic,
                2_000_462,
                None,
                None,
                Some(100),
                None,
                true,
            )
            .expect("spawn 2000462");
            h.state.scene = Some(sc);
        }
        let nid = h
            .state
            .scene
            .as_ref()
            .unwrap()
            .find_entity_net_id_by_config_id(2_000_462)
            .expect("2000462 net id");
        let _ = h.drain_count();
        let pg_frames = send_req(
            &mut h,
            ExploreSkillPullGiantRequest::MSG_ID,
            ExploreSkillPullGiantRequest { EntityId: nid }.encode_to_vec(),
            201,
        );
        let resps: Vec<ExploreSkillPullGiantResponse> = pg_frames
            .iter()
            .filter(|(id, _)| *id == ExploreSkillPullGiantResponse::MSG_ID)
            .filter_map(|(_, p)| ExploreSkillPullGiantResponse::decode(p).ok())
            .collect();
        let acts: Vec<ActionNotify> = pg_frames
            .iter()
            .filter(|(id, _)| *id == ActionNotify::MSG_ID)
            .filter_map(|(_, p)| ActionNotify::decode(p).ok())
            .collect();
        assert_eq!(resps.len(), 1);
        assert!(
            acts.iter().any(|a| {
                a.GameCtx
                    .as_ref()
                    .is_some_and(|gc| gc.CtxType == Some(GameCtxType::ExploreSkillPullGiantAction))
            }),
            "ExploreSkillPullGiantRequest must emit ExploreSkillPullGiantAction ActionNotify: {acts:?}"
        );
    }

    // 3) Map 900: AwakeDynamicPortalRequest (24473) with BulletId 79001001 replaces prior creator & emits PortalReplaceNotify
    {
        let mut h = TestHarness::new("audit_240_portal", Some(900));
        let mut events = EventQueue::new();
        {
            let mut sc = h.state.scene.take().expect("scene 900");
            for eid in [133_750_014i64, 133_750_311i64] {
                entity_cmd::spawn_with_location(
                    &mut events,
                    &mut sc,
                    &h.state.fs,
                    &h.state.assets,
                    &mut h.state.conn,
                    &h.state.player_components.basic,
                    eid,
                    None,
                    None,
                    Some(900),
                    None,
                    true,
                )
                .expect("spawn Gameplay165");
            }
            h.state.scene = Some(sc);
        }
        let sc = h.state.scene.as_ref().unwrap();
        let c1 = sc.find_entity_net_id_by_config_id(133_750_014).expect("c1");
        let c2 = sc.find_entity_net_id_by_config_id(133_750_311).expect("c2");
        let _ = h.drain_count();

        let f1 = send_req(
            &mut h,
            AwakeDynamicPortalRequest::MSG_ID,
            AwakeDynamicPortalRequest {
                BulletId: 79_001_001,
                IsAwake: true,
                EntityId: c1,
            }
            .encode_to_vec(),
            301,
        );
        assert!(
            !f1.iter().any(|(id, _)| *id == PortalReplaceNotify::MSG_ID),
            "Initial AwakeDynamicPortal must not push PortalReplaceNotify"
        );

        let f2 = send_req(
            &mut h,
            AwakeDynamicPortalRequest::MSG_ID,
            AwakeDynamicPortalRequest {
                BulletId: 79_001_001,
                IsAwake: true,
                EntityId: c2,
            }
            .encode_to_vec(),
            302,
        );
        let resps: Vec<AwakeDynamicPortalResponse> = f2
            .iter()
            .filter(|(id, _)| *id == AwakeDynamicPortalResponse::MSG_ID)
            .filter_map(|(_, p)| AwakeDynamicPortalResponse::decode(p).ok())
            .collect();
        let replaces: Vec<PortalReplaceNotify> = f2
            .iter()
            .filter(|(id, _)| *id == PortalReplaceNotify::MSG_ID)
            .filter_map(|(_, p)| PortalReplaceNotify::decode(p).ok())
            .collect();
        assert_eq!(resps.len(), 1);
        assert_eq!(
            replaces,
            vec![PortalReplaceNotify {
                NewCreatorId: c2,
                EntityId: c1,
            }],
            "Replacing TypeA BulletId portal creator must push PortalReplaceNotify"
        );
    }

    let _ = BtType::BtTypeQuest;
}

#[test]
fn audit_241_component_fields_emptyobj_and_followers() {
    use sonoro_gamesv_logic::commands::entity as entity_cmd;
    use sonoro_gamesv_logic::helpers::trial_roles;
    use sonoro_gamesv_logic::templates::player_entity_templates;
    use sonoro_proto::enums::{EPlayerFollower, FollowerType};
    use sonoro_proto::pb::{
        PlayerFollowerNotify, RemoveSummonEntityRequest, SceneItemMoveTargetInfo,
        SceneItemMoveTargetRequest, SummonRequest, SummonRequestInfo, Vector,
    };
    use sonoro_proto::wire::PbEnum;

    // 1) MoveToPointComponent::is_exact & WorldItemState::drop_item_id/count & EmptyObj JSON preservation
    {
        let mut h = TestHarness::new("audit_241_world", Some(8));
        let mut events = EventQueue::new();
        {
            let mut sc = h.state.scene.take().expect("scene 8");
            let moto = player_entity_templates::create_motorcycle_entity(
                &mut sc,
                h.state.player_id,
                &h.state.assets,
                &h.state.player_components.motor,
            )
            .expect("moto");
            let _ = player_entity_templates::create_player_scene_entity(
                &mut sc,
                h.state.player_id,
                &h.state.assets,
                moto.net_id,
            );
            // Spawn a movable world item (102002486) and test SceneItemMoveTargetRequest is_exact
            entity_cmd::spawn_with_location(
                &mut events,
                &mut sc,
                &h.state.fs,
                &h.state.assets,
                &mut h.state.conn,
                &h.state.player_components.basic,
                102_002_486,
                None,
                None,
                Some(8),
                None,
                true,
            )
            .expect("spawn 102002486");
            h.state.scene = Some(sc);
        }

        let item_nid = h
            .state
            .scene
            .as_ref()
            .unwrap()
            .find_entity_net_id_by_config_id(102_002_486)
            .expect("item nid");
        let pid = h.state.player_id;
        let _ = crate::network::handlers::world_puzzle::handle_scene_item_move_target_request(
            &mut h.state,
            SceneItemMoveTargetRequest {
                SceneOwnerId: pid,
                MoveInfo: Some(SceneItemMoveTargetInfo {
                    EntityId: item_nid,
                    Location: Some(Vector {
                        X: 100.0,
                        Y: 200.0,
                        Z: 300.0,
                    }),
                    MoveTime: 2.0,
                    StayTime: 0.0,
                    MaxSpeed: 100.0,
                    Acceleration: 50.0,
                }),
            },
        )
        .expect("scene_item_move_target");
        assert!(
            h.state
                .scene
                .as_ref()
                .unwrap()
                .entity(item_nid)
                .unwrap()
                .world_item
                .move_to_point
                .as_ref()
                .expect("move_to_point")
                .is_exact,
            "SceneItemMoveTargetRequest with MoveTime > 0 must populate MoveToPointComponent::is_exact"
        );

        // SummonRequest with a Floater_* config populates FollowerComponent (EPlayerFollowerAuxiliary) & PlayerFollowerNotify
        let floater_cfg = h
            .state
            .assets
            .tables
            .summon_cfg
            .items
            .iter()
            .find(|s| s.BlueprintType.starts_with("Floater_"))
            .expect("Floater SummonCfg")
            .clone();
        let role_nid = h
            .state
            .scene
            .as_ref()
            .unwrap()
            .current_role_entity_id();
        let _ = h.drain_count();
        let summon_eid = 990_241i64;
        let s_resp = crate::network::handlers::explore::handle_summon_request(
            &mut h.state,
            SummonRequest {
                SummonerEntityId: role_nid,
                SummonInfo: Some(SummonRequestInfo {
                    SummonEntityId: summon_eid,
                    SkillId: 1001,
                    SummonConfigId: floater_cfg.Id,
                    IsVisible: true,
                    ..Default::default()
                }),
            },
        )
        .expect("summon floater");
        assert_eq!(s_resp.ErrorCode, Some(sonoro_proto::enums::ErrorCode::Success));
        let sc = h.state.scene.as_ref().unwrap();
        let pse = player_entity_templates::find_player_scene_entity(sc, h.state.player_id)
            .expect("player scene entity");
        let aux_id = sc.entities[pse.index]
            .follower
            .as_ref()
            .unwrap()
            .list
            .iter()
            .find(|e| e.kind == FollowerType::EPlayerFollowerAuxiliary.to_i32())
            .map(|e| e.entity_id)
            .unwrap_or(0);
        assert_eq!(
            aux_id, summon_eid,
            "SummonRequest Floater must populate EPlayerFollowerAuxiliary"
        );
        let follower_notifies: Vec<PlayerFollowerNotify> =
            h.drain_decoded(PlayerFollowerNotify::MSG_ID);
        assert!(
            follower_notifies.iter().any(|n| {
                n.ListPlayerFollowerPb.iter().any(|f| {
                    f.Type == Some(EPlayerFollower::Auxiliary) && f.EntityId == summon_eid
                })
            }),
            "SummonRequest Floater must emit PlayerFollowerNotify"
        );

        let _ = crate::network::handlers::explore::handle_remove_summon_entity_request(
            &mut h.state,
            RemoveSummonEntityRequest {
                SummonerId: role_nid,
                RemoveENtityIds: vec![summon_eid],
                ..Default::default()
            },
        )
        .expect("remove floater summon");
        let aux_after = h
            .state
            .scene
            .as_ref()
            .unwrap()
            .entities[pse.index]
            .follower
            .as_ref()
            .unwrap()
            .list
            .iter()
            .find(|e| e.kind == FollowerType::EPlayerFollowerAuxiliary.to_i32())
            .map(|e| e.entity_id)
            .unwrap_or(-1);
        assert_eq!(aux_after, 0, "Removing floater must clear follower slot");

        // ChangePhantomFormation (PF 16) populates ConcomitantComponent::phantom_role_id on battle role, RestorePhantomFormation clears it
        let mut sc = h.state.scene.take().expect("scene");
        let inst = h
            .state
            .assets
            .tables
            .instance_dungeon
            .get_data_by_id(&8)
            .expect("inst 8");
        let battle_role_id = 16_075_001i32;
        assert!(trial_roles::materialize_trial_role(
            &h.state.assets,
            &mut h.state.player_components.role,
            &mut h.state.player_components.weapon,
            &mut h.state.player_components.echo,
            battle_role_id,
        ));
        let battle_ent = sonoro_gamesv_logic::templates::role_entity_templates::create_role_entity(
            &h.state.fs,
            &mut sc,
            h.state.player_id,
            &h.state.assets,
            &mut h.state.player_components.role,
            &h.state.player_components.weapon,
            &h.state.player_components.echo,
            &inst,
            battle_role_id,
        )
        .expect("spawn battle role");
        sc.formation_info.formations[0].cur_role = battle_role_id;
        sc.formation_info.formations[0].roles[0] =
            Some(sonoro_gamesv_fs::formation_info::FormationRole {
                role_id: battle_role_id,
                entity_id: battle_ent.net_id,
                on_stage_without_control: false,
            });
        trial_roles::change_phantom_formation(
            &mut sc,
            &h.state.fs,
            &h.state.assets,
            &mut h.state.conn,
            &mut events,
            &mut h.state.player_components.role,
            &mut h.state.player_components.weapon,
            &mut h.state.player_components.echo,
            16,
            &[],
        )
        .expect("change_phantom_formation 16");
        let pr_id = sc
            .entity(battle_ent.net_id)
            .and_then(|s| s.concomitant.as_ref())
            .map(|c| c.phantom_role_id)
            .unwrap_or(0);
        assert!(
            pr_id > 0 && sc.phantom_role_entity_ids.contains(&pr_id),
            "ChangePhantomFormation must populate battle role phantom_role_id: {pr_id}"
        );
        trial_roles::restore_phantom_formation(
            &mut sc,
            &h.state.fs,
            &mut h.state.conn,
            &mut h.state.player_components.role,
            &mut h.state.player_components.weapon,
            &mut h.state.player_components.echo,
            &[],
        );
        let pr_id_after = sc
            .entity(battle_ent.net_id)
            .and_then(|s| s.concomitant.as_ref())
            .map(|c| c.phantom_role_id)
            .unwrap_or(-1);
        assert_eq!(pr_id_after, 0, "RestorePhantomFormation must clear phantom_role_id");
        h.state.scene = Some(sc);
    }

    // 2) Verify HookLockPoint::GazeNextPointAfterInteract preserves full JSON (no longer EmptyObj)
    {
        let h = TestHarness::new("audit_241_extra_json", Some(8));
        let cfg = h
            .state
            .assets
            .find_level_entity(8, 145_750_128)
            .expect("145750128");
        let has_gaze_dist = cfg.ComponentsData.extra.iter().any(|e| match e {
            sonoro_gamesv_data::tables::entity_components::extra::ExtraEntry::HookLockPoint(
                hlp,
            ) => hlp
                .GazeNextPointAfterInteract
                .as_ref()
                .and_then(|v| v.get("GazeCondition"))
                .and_then(|gc| gc.get("GazeInDistance"))
                .and_then(|d| d.as_i64())
                == Some(1000),
            _ => false,
        });
        assert!(
            has_gaze_dist,
            "HookLockPoint::GazeNextPointAfterInteract must deserialize full serde_json::Value instead of EmptyObj"
        );
    }
}

#[test]
fn audit_242_ragdoll_preload_trigger_and_explore_tools() {
    use sonoro_gamesv_logic::commands::entity as entity_cmd;
    use sonoro_gamesv_logic::handlers::scene as scene_logic;
    use sonoro_proto::PbMessage;
    use sonoro_proto::enums::{ESceneRolesGroup, GameCtxType};
    use sonoro_proto::pb::{
        CheckUseSoundBoxSkillRequest, EntityPreloadNotify, ExploreToolAuthorizationNotify,
        GameCtxPbCtxInfoOneof, LevelEventNotify, PbGetRoleListNotify, SwitchSceneGroupNotify,
        TreasureBoxSlotAllInfoNotify, UpdateGroupFormationNotify, UpdateSceneGroupDataRequest,
        UseDetectionSkillRequest, UseSoundBoxSkillRequest, Vector,
    };

    // 1) TriggerComponent explicit null MaxTriggerTimes must NOT inherit MaxTriggerTimes: 1 from Gameplay104
    {
        let h = TestHarness::new("audit_242_trigger_null", Some(8));
        let cfg = h
            .state
            .assets
            .find_level_entity(8, 145_750_129)
            .expect("145750129");
        let tpl = h
            .state
            .assets
            .find_template_config(&cfg.BlueprintType)
            .expect("Gameplay104");
        assert_eq!(
            tpl.ComponentsData
                .TriggerComponent
                .as_ref()
                .and_then(|t| t.MaxTriggerTimes),
            Some(1)
        );
        let mut merged = cfg.ComponentsData.clone();
        merged.merge_from(&tpl.ComponentsData);
        assert_eq!(
            merged.TriggerComponent.as_ref().and_then(|t| t.MaxTriggerTimes),
            None,
            "explicit MaxTriggerTimes: null on 145750129 must stay None after template merge"
        );
    }

    // 2) Pre-existing trig:cnt:145750129 = 1 + on_player_move + PlayerAccessRangeRequest must still emit LevelEventNotify
    {
        let mut h = TestHarness::new("audit_242_preload_reenter", Some(8));
        let mut events = EventQueue::new();
        h.state
            .player_components
            .progress
            .info
            .set_key_int("trig:cnt:145750129", 1);
        let loc = h
            .state
            .assets
            .find_level_entity(8, 145_750_129)
            .and_then(|c| sonoro_gamesv_data::asset_indexes::entity_world_pos(&c));
        {
            let mut sc = h.state.scene.take().expect("scene 8");
            entity_cmd::spawn_with_location(
                &mut events,
                &mut sc,
                &h.state.fs,
                &h.state.assets,
                &mut h.state.conn,
                &h.state.player_components.basic,
                145_750_129,
                None,
                None,
                Some(8),
                loc,
                true,
            )
            .expect("spawn 145750129");
            h.state.scene = Some(sc);
        }
        let nid = h
            .state
            .scene
            .as_ref()
            .unwrap()
            .find_entity_net_id_by_config_id(145_750_129)
            .expect("145750129 net id");
        let _ = h.drain_count();

        // First move into exact range triggers Preload regardless of legacy trig:cnt:145750129
        quest_engine::events::on_player_move(
            &mut h.state.quest_context(&mut events),
            989_383.25,
            819_971.06,
            -6_938.34,
        )
        .expect("move into 145750129");
        let mut preload_order = Vec::new();
        let mut evs1 = Vec::new();
        let mut grp_updates = Vec::new();
        let mut preload_notifies = Vec::new();
        let mut role_list_notifies = Vec::new();
        while let Ok(frame) = h.rx.try_recv() {
            if frame.len() < 3 {
                continue;
            }
            if let Ok(msg) = crate::network::message::Message::decode(&frame[3..]) {
                let mid = msg.header.message_id();
                preload_order.push(mid);
                if mid == LevelEventNotify::MSG_ID
                    && let Ok(ev) = LevelEventNotify::decode(&msg.payload)
                {
                    evs1.push(ev);
                } else if mid == UpdateGroupFormationNotify::MSG_ID
                    && let Ok(g) = UpdateGroupFormationNotify::decode(&msg.payload)
                {
                    grp_updates.push(g);
                } else if mid == EntityPreloadNotify::MSG_ID
                    && let Ok(p) = EntityPreloadNotify::decode(&msg.payload)
                {
                    preload_notifies.push(p);
                } else if mid == PbGetRoleListNotify::MSG_ID
                    && let Ok(r) = PbGetRoleListNotify::decode(&msg.payload)
                {
                    role_list_notifies.push(r);
                }
            }
        }
        assert!(
            evs1.iter().any(|ev| {
                ev.GameCtx.as_ref().is_some_and(|gc| {
                    gc.CtxType == Some(GameCtxType::EntityTrigger)
                        && matches!(
                            &gc.CtxInfo,
                            Some(GameCtxPbCtxInfoOneof::EntityTrigger(et))
                                if et.EntityCtx.as_ref().is_some_and(|ec| ec.ConfigId == 145_750_129)
                        )
                })
            }),
            "on_player_move must emit Preload LevelEventNotify despite legacy trig:cnt: {evs1:?}"
        );
        let add_idx = preload_order
            .iter()
            .position(|&m| m == EntityAddNotify::MSG_ID)
            .expect("PreloadPhantomCharacterForSkill 16 must push EntityAddNotify for 5017001");
        let ep_idx = preload_order
            .iter()
            .position(|&m| m == EntityPreloadNotify::MSG_ID)
            .expect("PreloadPhantomCharacterForSkill 16 must push EntityPreloadNotify");
        let le_idx = preload_order
            .iter()
            .position(|&m| m == LevelEventNotify::MSG_ID)
            .expect("LevelEventNotify");
        assert!(
            add_idx < ep_idx && ep_idx < le_idx,
            "EntityAddNotify -> EntityPreloadNotify must precede LevelEventNotify(Preload): {preload_order:?}"
        );
        assert!(
            role_list_notifies.is_empty(),
            "Preload 16 must not push PbGetRoleListNotify for TrialRole 5017001: {role_list_notifies:?}"
        );
        assert!(
            grp_updates.is_empty(),
            "Preload 16 must not pre-populate Phantom group in UpdateGroupFormationNotify: {grp_updates:?}"
        );
        let phantom_eid = h
            .state
            .scene
            .as_ref()
            .unwrap()
            .phantom_role_entity_id(5_017_001)
            .expect("5017001 preloaded entity");
        assert!(
            preload_notifies
                .iter()
                .any(|p| p.PreloadEntityIds.contains(&phantom_eid)),
            "EntityPreloadNotify must register CreatureDataId {phantom_eid} in client PreloadEntitySet: {preload_notifies:?}"
        );
        assert_eq!(h.state.scene.as_ref().unwrap().phantom_cur_role, 0);

        // UpdateSceneGroupDataRequest switches to Phantom (2) and back to Battle (1)
        let _ = world_puzzle::handle_update_scene_group_data_request(
            &mut h.state,
            UpdateSceneGroupDataRequest {
                TargetGroup: Some(ESceneRolesGroup::Phantom),
                CurEntId: phantom_eid,
                ..Default::default()
            },
        )
        .expect("switch to Phantom group");
        assert_eq!(h.state.scene.as_ref().unwrap().phantom_cur_role, 5_017_001);
        let sw_p: Vec<SwitchSceneGroupNotify> = h.drain_decoded(SwitchSceneGroupNotify::MSG_ID);
        assert!(
            sw_p.iter().any(|s| s.Group == ESceneRolesGroup::Phantom.to_i32()),
            "UpdateSceneGroupDataRequest(Phantom) must push SwitchSceneGroupNotify(Phantom)"
        );

        let _ = world_puzzle::handle_update_scene_group_data_request(
            &mut h.state,
            UpdateSceneGroupDataRequest {
                TargetGroup: Some(ESceneRolesGroup::Battle),
                NeedReserve: true,
                ..Default::default()
            },
        )
        .expect("switch back to Battle group");
        assert_eq!(h.state.scene.as_ref().unwrap().phantom_cur_role, 0);
        let _ = h.drain_count();

        // Leaving 145750129 unloads preloaded 5017001 when not mid-transform
        quest_engine::events::on_player_move(&mut h.state.quest_context(&mut events), 0.0, 0.0, 0.0)
            .expect("leave 145750129");
        assert!(
            h.state
                .scene
                .as_ref()
                .unwrap()
                .phantom_role_entity_id(5_017_001)
                .is_none(),
            "RemovePreloadResourcePhantomCharacter must unload 5017001 on exit"
        );
        let _ = h.drain_count();

        // Even when server enter_fired is already set, PlayerAccessRangeRequest(RangeEnter) must still emit Preload
        let _ = map::handle_player_access_range_request(
            &mut h.state,
            &mut events,
            PlayerAccessRangeRequest {
                RangeEntityId: nid,
                AccessRangeType: Some(AccessRangeType::RangeEnter),
            },
        )
        .expect("PlayerAccessRangeRequest enter");
        let evs2: Vec<LevelEventNotify> = h.drain_decoded(LevelEventNotify::MSG_ID);
        assert!(
            evs2.iter().any(|ev| {
                ev.GameCtx.as_ref().is_some_and(|gc| {
                    gc.CtxType == Some(GameCtxType::EntityTrigger)
                        && matches!(
                            &gc.CtxInfo,
                            Some(GameCtxPbCtxInfoOneof::EntityTrigger(et))
                                if et.EntityCtx.as_ref().is_some_and(|ec| ec.ConfigId == 145_750_129)
                        )
                })
            }),
            "PlayerAccessRangeRequest(RangeEnter) on Preload trigger must emit LevelEventNotify: {evs2:?}"
        );
    }

    // 3) Lootmapper (UseDetectionSkillRequest), Casket Sonar (UseSoundBoxSkillRequest), and join notifications
    {
        let mut h = TestHarness::new("audit_242_explore_tools", Some(8));
        h.state
            .player_components
            .progress
            .info
            .set_key_str("treasure_slots", "1,2,3,4,5");
        let mut events = EventQueue::new();

        {
            let mut sc = h.state.scene.take().expect("scene 8");
            sc.instance
                .players
                .push(sonoro_gamesv_fs::scene_instance::ScenePlayer {
                    id: 1,
                    group_type: 1,
                    location: [989_383.25, 819_971.06, -6_938.34],
                    rotation: [0.0, 0.0, 0.0],
                });
            let pcs = &mut h.state.player_components;
            scene_logic::notify_join_scene(
                None,
                &mut events,
                &h.state.fs,
                &h.state.assets,
                &mut h.state.conn,
                h.state.player_id,
                &mut pcs.scene,
                &pcs.basic,
                &mut pcs.role,
                &mut pcs.weapon,
                &pcs.motor,
                &mut pcs.echo,
                &pcs.inventory,
                &pcs.map,
                &pcs.quest,
                &pcs.progress,
                &mut sc,
                &mut h.state.buff_timers,
            )
            .expect("notify_join_scene");
            h.state.scene = Some(sc);
        }
        {
            let fs_c = std::sync::Arc::clone(&h.state.fs);
            let pid = h.state.player_id;
            let mut dummy_ev = EventQueue::new();
            let mut qctx = h.state.quest_context(&mut events);
            scene_logic::after_scene_join(None, &mut dummy_ev, &fs_c, &mut qctx, pid)
                .expect("after_scene_join");
        }
        let _ = scene::handle_scene_loading_finish_request(
            &mut h.state,
            &mut events,
            SceneLoadingFinishRequest::default(),
        )
        .expect("SceneLoadingFinishRequest");

        let mut auth_notifies = Vec::new();
        let mut slot_notifies = Vec::new();
        while let Ok(frame) = h.rx.try_recv() {
            if frame.len() < 3 {
                continue;
            }
            if let Ok(msg) = crate::network::message::Message::decode(&frame[3..]) {
                let mid = msg.header.message_id();
                if mid == ExploreToolAuthorizationNotify::MSG_ID
                    && let Ok(n) = ExploreToolAuthorizationNotify::decode(&msg.payload)
                {
                    auth_notifies.push(n);
                } else if mid == TreasureBoxSlotAllInfoNotify::MSG_ID
                    && let Ok(n) = TreasureBoxSlotAllInfoNotify::decode(&msg.payload)
                {
                    slot_notifies.push(n);
                }
            }
        }
        assert!(
            auth_notifies
                .iter()
                .any(|n| n.AuthorizationItems.contains(&10806)),
            "ExploreToolAuthorizationNotify must be pushed on join with region tool auth items: {auth_notifies:?}"
        );
        assert!(
            slot_notifies.iter().any(|n| {
                n.AllTreasureBoxSlotInfo.len() == 3
                    && n.AllTreasureBoxSlotInfo.iter().all(|s| s.MarkId == 1)
            }),
            "TreasureBoxSlotAllInfoNotify must sync capped 3 slots with MarkId 1 on join: {slot_notifies:?}"
        );

        // Near RagDoll area [989383.25, 819971.06, -6938.34] -> Lootmapper detects nearby unopened chests
        let resp = explore::handle_use_detection_skill_request(
            &mut h.state,
            UseDetectionSkillRequest {
                Pos: Some(Vector {
                    X: 989_383.25,
                    Y: 819_971.06,
                    Z: -6_938.34,
                }),
                ConfirmUseDetectionSkill: true,
                SkillId: 210_017,
                ..Default::default()
            },
        )
        .expect("UseDetectionSkill near chests");
        assert_eq!(resp.Code, Some(ErrorCode::Success));
        assert!(resp.DetectionSlotId > 0, "expected allocated DetectionSlotId");
        assert!(
            !resp.DetectionEntityPosInfo.is_empty(),
            "expected detected treasure chests near RagDoll point"
        );
        let after_slots: Vec<TreasureBoxSlotAllInfoNotify> =
            h.drain_decoded(TreasureBoxSlotAllInfoNotify::MSG_ID);
        assert!(
            after_slots.iter().any(|n| {
                n.AllTreasureBoxSlotInfo.len() == 3
                    && n.AllTreasureBoxSlotInfo
                        .last()
                        .is_some_and(|s| s.DetectionSlotId == resp.DetectionSlotId && s.MarkId == 1)
            }),
            "UseDetectionSkillRequest must push updated TreasureBoxSlotAllInfoNotify: {after_slots:?}"
        );

        // Far from any chests -> ErrLegalAreaNoTreasureBox
        let empty_resp = explore::handle_use_detection_skill_request(
            &mut h.state,
            UseDetectionSkillRequest {
                Pos: Some(Vector {
                    X: -9_999_999.0,
                    Y: -9_999_999.0,
                    Z: 0.0,
                }),
                ConfirmUseDetectionSkill: true,
                SkillId: 210_017,
                ..Default::default()
            },
        )
        .expect("UseDetectionSkill empty");
        assert_eq!(empty_resp.Code, Some(ErrorCode::ErrLegalAreaNoTreasureBox));

        // SoundBox / Casket Sonar must target Sonance Casket (Gameplay7 / SoundBox)
        let check_sb = combat_sync::handle_check_use_sound_box_skill_request(
            &mut h.state,
            CheckUseSoundBoxSkillRequest::default(),
        )
        .expect("CheckUseSoundBoxSkill");
        assert_eq!(check_sb.Code, Some(ErrorCode::Success));
        let use_sb = combat_sync::handle_use_sound_box_skill_request(
            &mut h.state,
            UseSoundBoxSkillRequest::default(),
        )
        .expect("UseSoundBoxSkill");
        assert_eq!(use_sb.Code, Some(ErrorCode::Success));
        let sb_cfg = use_sb
            .DetectionEntityPosInfo
            .expect("detected casket")
            .ConfigId;
        assert!(
            h.state
                .assets
                .find_level_entity(8, i64::from(sb_cfg))
                .is_some_and(|c| c.BlueprintType == "Gameplay7" || c.BlueprintType.contains("SoundBox")),
            "UseSoundBoxSkillRequest must target a Sonance Casket entity, got {sb_cfg}"
        );
    }
}

#[test]
fn audit_issue16_hide_target_range_teleport_fall_and_quest_order() {
    use sonoro_gamesv_logic::helpers::role_stats;
    use sonoro_proto::pb::TeleportFinishRequest;

    let mut h = TestHarness::new("audit_issue16_quest_tp", Some(8));
    let mut events = EventQueue::new();

    // 1) GitHub #16: HideTargetRange(WorldMonsterAndMonsterTreasure) on 139000392 must NOT hide
    //    InSleep/awakened quest exiles (139800018..139800020) or non-treasure quest SceneItems,
    //    while still hiding non-InSleep open-world monsters in range.
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        execute_action_list(
            &mut qctx,
            &mut cbs,
            139_000_029,
            231,
            &[serde_json::json!({
                "Name": "AwakeEntity",
                "Params": { "EntityIds": [139_800_018, 139_800_019, 139_800_020] }
            })],
        )
        .expect("awake exiles");
    }
    let owl_center = sonoro_gamesv_data::asset_indexes::entity_world_pos(
        &h.state.assets.find_level_entity(8, 139_000_392).expect("139000392"),
    )
    .expect("139000392 pos");
    {
        let sc = h.state.scene.as_mut().unwrap();
        let mut ow_mob = EntityComponentStorage::new(
            0,
            ConfigComponent {
                camp: 1,
                entity_type: EntityType::Monster,
                config_type: ConfigType::Level,
                config_id: 999_001_001,
                state: EntityState::Default,
            },
        );
        ow_mob.position = Some(PositionComponent {
            location: [owl_center[0] + 10.0, owl_center[1], owl_center[2]],
            rotation: [0.0; 3],
        });
        ow_mob.visible = true;
        sc.spawn(ow_mob);

        let mut quest_item = EntityComponentStorage::new(
            0,
            ConfigComponent {
                camp: 0,
                entity_type: EntityType::SceneItem,
                config_type: ConfigType::Level,
                config_id: 139_000_081,
                state: EntityState::Default,
            },
        );
        quest_item.position = Some(PositionComponent {
            location: [owl_center[0], owl_center[1] + 10.0, owl_center[2]],
            rotation: [0.0; 3],
        });
        quest_item.visible = true;
        sc.spawn(quest_item);
    }
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        execute_action_list(
            &mut qctx,
            &mut cbs,
            139_000_029,
            231,
            &[serde_json::json!({
                "Name": "HideTargetRange",
                "Params": {
                    "RangeEntity": 139_000_392,
                    "HideConfig": { "Type": "WorldMonsterAndMonsterTreasure" }
                }
            })],
        )
        .expect("HideTargetRange");
    }
    {
        let sc = h.state.scene.as_ref().unwrap();
        for exile in [139_800_018, 139_800_019, 139_800_020] {
            let nid = sc
                .find_entity_net_id_by_config_id(exile)
                .expect("exile still spawned");
            assert!(
                sc.entity(nid).is_some_and(|s| s.visible),
                "awakened InSleep exile {exile} must stay visible after HideTargetRange"
            );
            assert!(
                !h.state.player_components.quest.info.world.hidden_entities.contains(&exile),
                "awakened exile {exile} must not be marked hidden"
            );
        }
        let ow_nid = sc.find_entity_net_id_by_config_id(999_001_001).unwrap();
        assert!(
            !sc.entity(ow_nid).unwrap().visible,
            "open-world InSleep=false monster in HideTargetRange must be hidden"
        );
        let qi_nid = sc.find_entity_net_id_by_config_id(139_000_081).unwrap();
        assert!(
            sc.entity(qi_nid).unwrap().visible,
            "non-treasure InSleep quest SceneItem must stay visible"
        );
    }

    // 2) Quest ordering: 145000005 node 61 runs 465 before 60 (TeleportDungeon 903),
    //    and 139000030 node 126 runs 116 (0_69) last after 0_60..0_68.
    let qnodes_145 = h
        .state
        .assets
        .quest_nodes
        .get_owner_nodes(145_000_005)
        .expect("145000005 nodes");
    let order_61: Vec<i32> = qnodes_145
        .iter()
        .filter(|n| n.parent_id == 61)
        .map(|n| n.id)
        .collect();
    assert_eq!(order_61, vec![465, 60]);

    let qnodes_139_30 = h
        .state
        .assets
        .quest_nodes
        .get_owner_nodes(139_000_030)
        .expect("139000030 nodes");
    let order_126: Vec<i32> = qnodes_139_30
        .iter()
        .filter(|n| n.parent_id == 126)
        .map(|n| n.id)
        .collect();
    assert_eq!(
        order_126,
        vec![115, 130, 117, 133, 131, 118, 134, 132, 129, 135, 116]
    );

    // 3) Already inside ReachArea auto-completes immediately when ChildQuest enters.
    {
        h.state.scene.as_mut().unwrap().instance.players = vec![ScenePlayer {
            id: 1,
            location: [-32_191.48, 46_003.71, 4_186.53],
            rotation: [0.0; 3],
            group_type: 0,
        }];
        let qnodes_139_29 = h
            .state
            .assets
            .quest_nodes
            .get_owner_nodes(139_000_029)
            .expect("139000029 nodes");
        let idx_231 = qnodes_139_29
            .iter()
            .position(|n| n.id == 231)
            .expect("node 231");
        let prereqs: Vec<i32> = qnodes_139_29[..idx_231]
            .iter()
            .filter(|n| n.parent_id == 1)
            .map(|n| n.id)
            .collect();
        let aq = h
            .state
            .player_components
            .quest
            .info
            .get_or_add_active_quest(139_000_029);
        aq.active_nodes.clear();
        aq.finished_nodes = prereqs;
        let mut qctx = h.state.quest_context(&mut events);
        quest_engine::tree::advance_quest_tree(&mut qctx, 139_000_029, false)
            .expect("advance 139000029");
        let inc = qctx
            .scene
            .as_deref()
            .expect("scene")
            .active_flow_inc_id;
        assert_ne!(
            inc, 0,
            "node 231 must launch sync FinishActions PlayFlow before advancing sibling Kill node 29"
        );
        quest_engine::events::on_flow_end(&mut qctx, inc)
            .expect("on_flow_end 139000029");
        let aq_after = h
            .state
            .player_components
            .quest
            .info
            .find_active_quest(139_000_029)
            .expect("139000029 still active");
        assert!(
            aq_after.is_node_finished(231),
            "ReachArea node 231 must auto-complete when player is already inside: {aq_after:?}"
        );
        assert!(
            aq_after.is_node_active(29),
            "after node 231 completes and sync PlayFlow ends, Kill node 29 should activate: {aq_after:?}"
        );
    }

    // 4) Post-teleport / post-load fall damage immunity & role_stats HP preservation across buff LifeMax changes.
    let role_id = h.state.scene.as_ref().unwrap().formation_info.formations[0].cur_role;
    let base_snap = role_stats::build_snapshot(
        &h.state.assets,
        &mut h.state.player_components.role,
        &h.state.player_components.weapon,
        &h.state.player_components.echo,
        role_id,
    )
    .expect("snap");
    let max_idx = EAttributeType::LifeMax.to_i32() as usize;
    let life_idx = EAttributeType::Life.to_i32() as usize;
    let base_max = base_snap.base_props[max_idx] + base_snap.add_props[max_idx];
    let role_nid = {
        let sc = h.state.scene.as_mut().unwrap();
        sc.entities.retain(|s| s.config.entity_type != EntityType::Player);
        let mut role_st = EntityComponentStorage::new(
            0,
            ConfigComponent {
                camp: 1,
                entity_type: EntityType::Player,
                config_type: ConfigType::Character,
                config_id: role_id,
                state: EntityState::Default,
            },
        );
        role_st.direct_control = true;
        let mut attr = AttributeComponent::create(&base_snap.base_props);
        attr.attributes[max_idx].base = 10_000;
        attr.attributes[max_idx].current = 10_000;
        attr.attributes[life_idx].base = 10_000;
        attr.attributes[life_idx].current = 10_000;
        role_st.attribute = Some(attr);
        sc.spawn(role_st).net_id
    };
    crate::network::handlers::scene::handle_scene_loading_finish_request(
        &mut h.state,
        &mut events,
        SceneLoadingFinishRequest::default(),
    )
    .expect("scene load finish");
    compat_3811::handle_landing_damage_request(
        &mut h.state,
        &mut events,
        LandingDamageRequest {
            EntityId: role_nid,
            SpeedZ: -4000.0,
            TimeExceeding: 1,
            ..Default::default()
        },
    )
    .expect("immune landing dmg");
    assert_eq!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .entity(role_nid)
            .unwrap()
            .attribute
            .as_ref()
            .unwrap()
            .get_current(EAttributeType::Life),
        10_000,
        "SceneLoadingFinishRequest must grant temporary post-load fall damage immunity"
    );

    h.state.scene.as_mut().unwrap().teleport_fall_immune_until_ms = 0;
    crate::network::handlers::teleport::handle_teleport_finish_request(
        &mut h.state,
        &mut events,
        TeleportFinishRequest::default(),
    )
    .expect("tp finish");
    compat_3811::handle_landing_damage_request(
        &mut h.state,
        &mut events,
        LandingDamageRequest {
            EntityId: role_nid,
            SpeedZ: -4000.0,
            ..Default::default()
        },
    )
    .expect("immune after tp finish");
    assert_eq!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .entity(role_nid)
            .unwrap()
            .attribute
            .as_ref()
            .unwrap()
            .get_current(EAttributeType::Life),
        10_000,
        "TeleportFinishRequest must grant temporary post-teleport fall damage immunity"
    );

    // role_stats::refresh_attribute_component must not scale HP down when buff-inflated prev_max > new_max.
    let mut attr_comp = AttributeComponent::create_with_increments(
        &base_snap.base_props,
        &base_snap.add_props,
    );
    attr_comp.attributes[max_idx].current = base_max + 2_000;
    attr_comp.attributes[life_idx].base = base_max;
    attr_comp.attributes[life_idx].current = base_max;
    role_stats::refresh_attribute_component(
        &h.state.assets,
        &mut h.state.player_components.role,
        role_id,
        &h.state.player_components.weapon,
        &h.state.player_components.echo,
        &mut attr_comp,
    )
    .expect("refresh attr");
    assert_eq!(
        attr_comp.get_current(EAttributeType::Life),
        base_max,
        "refresh_attribute_component must preserve HP up to new_max instead of scaling down on buff deltas"
    );
}

#[test]
fn audit_141_login_order_untracked_playflow_and_transition_teleport_guards() {
    use sonoro_proto::pb::{
        ClientStorageIntData, QuestListNotify, TeleportNotify, UpdateNodeStatusNotify,
    };

    // 1) sync_on_login must emit QuestListNotify & BehaviorTreeInfoNotify before any
    //    incremental UpdateNodeStatusNotify/FlowStartNotify, and never start FlowStartNotify when scene is None.
    {
        let mut h = TestHarness::new("audit141_login", None);
        let mut events = EventQueue::new();
        {
            let aq = h
                .state
                .player_components
                .quest
                .info
                .get_or_add_active_quest(154000000);
            aq.active_nodes.push(2);
            h.state.player_components.quest.info.tracked_quest_id = 145000005;
        }
        quest_engine::sync_on_login(&mut h.state.quest_context(&mut events))
            .expect("sync_on_login");
        let push_ids = h.drain_push_msg_ids();
        let ql_pos = push_ids
            .iter()
            .position(|&id| id == QuestListNotify::MSG_ID)
            .expect("QuestListNotify pushed on login");
        let bt_pos = push_ids
            .iter()
            .position(|&id| id == BehaviorTreeInfoNotify::MSG_ID)
            .expect("BehaviorTreeInfoNotify pushed on login");
        assert!(
            ql_pos < bt_pos,
            "QuestListNotify must precede BehaviorTreeInfoNotify: {push_ids:?}"
        );
        assert!(
            !push_ids[..bt_pos].contains(&UpdateNodeStatusNotify::MSG_ID),
            "UpdateNodeStatusNotify must not arrive before BehaviorTreeInfoNotify: {push_ids:?}"
        );
        assert!(
            !push_ids.contains(&FlowStartNotify::MSG_ID),
            "FlowStartNotify must never fire on login with scene == None: {push_ids:?}"
        );
    }

    // 2) Untracked quest PlayFlow must NOT hijack tracked quest on SceneLoadingFinish.
    {
        let mut h = TestHarness::new("audit141_untracked", Some(8));
        let mut events = EventQueue::new();
        {
            let aq_track = h
                .state
                .player_components
                .quest
                .info
                .get_or_add_active_quest(145000005);
            aq_track.active_nodes.push(236); // ReachArea (no pending PlayFlow)
            let aq_comp = h
                .state
                .player_components
                .quest
                .info
                .get_or_add_active_quest(154000000);
            aq_comp.active_nodes.push(2); // PlayFlow on untracked Roccia companion quest
            h.state.player_components.quest.info.tracked_quest_id = 145000005;
            h.state.player_components.quest.info.focus_quest_id = 145000005;
        }
        let fin = crate::network::handlers::scene::handle_scene_loading_finish_request(
            &mut h.state,
            &mut events,
            SceneLoadingFinishRequest::default(),
        )
        .expect("scene loading finish");
        assert_eq!(fin.ErrorCode, Some(ErrorCode::Success));
        let fin_ids = h.drain_push_msg_ids();
        assert!(
            !fin_ids.contains(&FlowStartNotify::MSG_ID),
            "untracked quest 154000000 must not hijack tracked 145000005 with FlowStartNotify: {fin_ids:?}"
        );
    }

    // 3) Pending TeleportDungeon transition suppresses colliding SetPlayerPos TeleportNotify,
    //    and mid-loading scene gates premature ReachArea completion.
    {
        let mut h = TestHarness::new("audit141_transition", Some(8));
        let mut events = EventQueue::new();
        {
            let sc = h.state.scene.as_mut().unwrap();
            sc.pending_transition_instance_id = Some(903);
        }
        let actions: Vec<Value> = vec![serde_json::json!({
            "Name": "SetPlayerPos",
            "Params": {
                "Pos": { "X": -69.91, "Y": 52482.0, "Z": 88490.25, "A": -90.0 }
            }
        })];
        let mut cbs = ActionCallbacks::default();
        execute_action_list(
            &mut h.state.quest_context(&mut events),
            &mut cbs,
            145000005,
            14,
            &actions,
        )
        .expect("SetPlayerPos during transition");
        let tp_ids = h.drain_push_msg_ids();
        assert!(
            !tp_ids.contains(&TeleportNotify::MSG_ID),
            "SetPlayerPos must not emit colliding TeleportNotify while pending_transition_instance_id is set: {tp_ids:?}"
        );

        // Mid-load (join_scene_pushed && !scene_loading_finished) must ignore ReachArea on_player_move.
        {
            let aq = h
                .state
                .player_components
                .quest
                .info
                .get_or_add_active_quest(145000005);
            aq.active_nodes.push(14);
            let sc = h.state.scene.as_mut().unwrap();
            sc.pending_transition_instance_id = None;
            sc.join_scene_pushed = true;
            sc.scene_loading_finished = false;
        }
        quest_engine::events::on_player_move(
            &mut h.state.quest_context(&mut events),
            -147.0,
            52329.0,
            82241.89,
        )
        .expect("on_player_move mid-load");
        let aq_after = h
            .state
            .player_components
            .quest
            .info
            .find_active_quest(145000005)
            .expect("145000005 active");
        assert!(
            aq_after.is_node_active(14) && !aq_after.is_node_finished(14),
            "ReachArea node 14 must not complete before SceneLoadingFinishRequest: {aq_after:?}"
        );
    }

    // 4) StorageInfoUpdateRequest batches multiple ClientStorage entries cleanly.
    {
        let mut h = TestHarness::new("audit141_storage", Some(8));
        let resp = crate::network::handlers::qol::handle_storage_info_update_request(
            &mut h.state,
            StorageInfoUpdateRequest {
                Infos: vec![
                    ClientStorageInfo {
                        SystemId: 990_001,
                        Data: Some(ClientStorageInfoDataOneof::IntData(ClientStorageIntData {
                            Data: 42,
                        })),
                        ..Default::default()
                    },
                    ClientStorageInfo {
                        SystemId: 990_002,
                        Data: Some(ClientStorageInfoDataOneof::IntData(ClientStorageIntData {
                            Data: 145000005,
                        })),
                        ..Default::default()
                    },
                ],
            },
        )
        .expect("storage batch update");
        assert_eq!(resp.ErrorCode, Some(ErrorCode::Success));
        assert_eq!(
            h.state
                .player_components
                .progress
                .info
                .get_key_int("cstorage:i:990001"),
            42
        );
        assert_eq!(
            h.state
                .player_components
                .progress
                .info
                .get_key_int("cstorage:i:990002"),
            145000005
        );
    }

    // 5) HookLockPoint (Kite Echo 151902661): HookActions must not emit ActionNotify for
    //    server-only AddBuffToPlayer/MoveWithSpline, while FinishActions forwards only client
    //    actions like LeisureInteract(Soar). Also Fsm::append_reset_notify orders FsmResetNotify first.
    {
        use sonoro_proto::pb::{
            ActionNotify, CombatNotifyDataMessageOneof, CombatReceiveDataMessageOneof,
            HookLockPointFinishRequest,
        };
        let mut h = TestHarness::new("audit141_kite_and_fsm", Some(8));
        h.state.scene.as_mut().unwrap().scene_loading_finished = true;
        h.state.scene.as_mut().unwrap().deferred_join_sync_pending = false;
        let kite_net = {
            let mut s = EntityComponentStorage::new(
                80151,
                ConfigComponent {
                    camp: 2,
                    config_id: 151_902_661,
                    config_type: ConfigType::Level,
                    entity_type: EntityType::SceneItem,
                    state: EntityState::Default,
                },
            );
            s.position = Some(PositionComponent {
                location: [877_192.0, 485_475.0, 1_475.0],
                rotation: [0.0, 0.0, 0.0],
            });
            h.state.scene.as_mut().unwrap().spawn_with_net_id(80151, s).unwrap().net_id
        };
        let _ = h.drain_push_msg_ids();

        world_puzzle::handle_hook_lock_point_request(
            &mut h.state,
            HookLockPointRequest { EntityId: kite_net },
        )
        .expect("hook kite");
        let hook_actions: Vec<ActionNotify> = h.drain_decoded(ActionNotify::MSG_ID);
        assert!(
            !hook_actions
                .iter()
                .any(|a| a.GameCtx.as_ref().and_then(|g| g.CtxType)
                    == Some(sonoro_proto::enums::GameCtxType::HookLockPointActionCtx)),
            "HookActions [ChangeSelfEntityState, AddBuffToPlayer, MoveWithSpline] must not send HookLockPointActionCtx ActionNotify: {hook_actions:?}"
        );
        assert_eq!(
            h.state
                .scene
                .as_ref()
                .unwrap()
                .entity(kite_net)
                .unwrap()
                .world_item
                .move_spline
                .as_ref()
                .map(|m| m.spline_entity_id),
            Some(151_902_664),
            "HookLockPointRequest must start kite spline 151902664 on server"
        );

        world_puzzle::handle_hook_lock_point_finish_request(
            &mut h.state,
            HookLockPointFinishRequest { EntityId: kite_net },
        )
        .expect("finish kite");
        let act_notifys: Vec<ActionNotify> = h.drain_decoded(ActionNotify::MSG_ID);
        assert_eq!(act_notifys.len(), 1, "FinishActions must forward LeisureInteract slice");
        assert_eq!((act_notifys[0].StartIndex, act_notifys[0].EndIndex), (1, 1));

        // Fsm::append_reset_notify with unset blackboard must emit FsmResetNotify without bogus Key=0 updates.
        let mut fsm = FsmComponent::from_graph(Arc::new(Graph::default()), 1_000).unwrap();
        sonoro_gamesv_logic::fsm::blackboard::set_value(&mut fsm, 1, Some(2), true);
        let mut out = Vec::new();
        fsm.append_reset_notify(391, 2_000, &mut out);
        assert_eq!(out.len(), 2);
        let msg_order: Vec<bool> = out
            .iter()
            .filter_map(|item| match &item.Message {
                Some(CombatReceiveDataMessageOneof::CombatNotifyData(cn)) => match &cn.Message {
                    Some(CombatNotifyDataMessageOneof::FsmResetNotify(_)) => Some(true),
                    Some(CombatNotifyDataMessageOneof::FsmBlackboardNotify(_)) => Some(false),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        assert_eq!(
            msg_order,
            vec![true, false],
            "FsmResetNotify must precede FsmBlackboardNotify"
        );
    }

    // 6) Inverted-gravity Avinoleum spawn/teleport (`Roll = -180` / `GravityAndPosEntityId = 145000240`)
    //    must populate non-zero PositiveZ Gravity on role entities, JoinSceneNotify, and TeleportNotify.
    {
        use sonoro_proto::pb::TeleportNotify;
        let mut h = TestHarness::new("audit141_inverted_gravity", Some(903));
        {
            let sc = h.state.scene.as_mut().unwrap();
            if sc.instance.players.is_empty() {
                sc.instance.players.push(ScenePlayer {
                    id: 1,
                    group_type: 1,
                    location: [-69.91, 52482.0, 88490.25],
                    rotation: [-180.0, 0.0, -90.0],
                });
            } else {
                sc.instance.players[0].location = [-69.91, 52482.0, 88490.25];
                sc.instance.players[0].rotation = [-180.0, 0.0, -90.0];
            }
        }
        let mut events = EventQueue::new();
        {
            let mut sc = h.state.scene.take().unwrap();
            scene_logic::notify_join_scene(
                None,
                &mut events,
                &h.state.fs,
                &h.state.assets,
                &mut h.state.conn,
                1,
                &mut h.state.player_components.scene,
                &h.state.player_components.basic,
                &mut h.state.player_components.role,
                &mut h.state.player_components.weapon,
                &h.state.player_components.motor,
                &mut h.state.player_components.echo,
                &h.state.player_components.inventory,
                &h.state.player_components.map,
                &h.state.player_components.quest,
                &h.state.player_components.progress,
                &mut sc,
                &mut h.state.buff_timers,
            )
            .expect("join scene 903");
            h.state.scene = Some(sc);
        }
        let joins: Vec<JoinSceneNotify> = h.drain_decoded(JoinSceneNotify::MSG_ID);
        assert_eq!(joins.len(), 1);
        let pgrav = joins[0]
            .SceneInfo
            .as_ref()
            .and_then(|si| si.PlayerInfos.first())
            .and_then(|pi| pi.Gravity.as_ref())
            .expect("PlayerInfo Gravity");
        assert!(
            pgrav.Z > 0.99,
            "inverted Roll=-180 spawn must emit PositiveZ gravity in JoinSceneNotify, got {pgrav:?}"
        );
        h.state.scene.as_mut().unwrap().scene_loading_finished = true;
        h.state.scene.as_mut().unwrap().deferred_join_sync_pending = false;

        let tp_actions: Vec<Value> = vec![serde_json::json!({
            "Name": "SetPlayerPos",
            "Params": {
                "TelePortConfig": {
                    "Type": 2,
                    "GravityAndPosEntityId": 145000240
                }
            }
        })];
        let mut cbs = ActionCallbacks::default();
        execute_action_list(
            &mut h.state.quest_context(&mut events),
            &mut cbs,
            145000005,
            14,
            &tp_actions,
        )
        .expect("SetPlayerPos Type 2");
        let tps: Vec<TeleportNotify> = h.drain_decoded(TeleportNotify::MSG_ID);
        assert_eq!(tps.len(), 1);
        let tp_grav = tps[0].Gravity.as_ref().expect("TeleportNotify Gravity");
        assert!(
            tp_grav.Z > 0.99,
            "GravityAndPosEntityId 145000240 TeleportNotify must carry PositiveZ gravity, got {tp_grav:?}"
        );
    }
}

#[test]
fn audit_142_lift_vehicle_quest_rollback_and_3d_fixes() {
    use serde_json::Value;
    use sonoro_gamesv_logic::component::entity::small::LiftComponent;
    use sonoro_gamesv_logic::event_queue::EventQueue;
    use sonoro_gamesv_logic::helpers::quest_actions::{
        collect_client_action_ranges, execute_action_list,
    };
    use sonoro_gamesv_logic::helpers::quest_types::ActionCallbacks;
    use sonoro_gamesv_logic::helpers::{condition, quest_actions, quest_engine};
    use sonoro_proto::enums::{ElevatorState, EnableFunctionType};
    use sonoro_proto::pb::{
        ElevatorMoveNotify, ElevatorStateChangeRequest, FuncOpenUpdateNotify, SceneLoadingFinishRequest,
        TeleportNotify, UpdateEnableFunctionNotify, UpdateEnableSystemNotify,
        VehiclePlatformGetOnRequest, VehicleRequest,
    };

    // 1) Lift fixes:
    //    - sync_world_state_on_join skips duplicate same-floor ElevatorMoveNotify (prevents client NaN / fall-through)
    //    - ElevatorStateChangeRequest(TagState=0 / End) does NOT overwrite saved floor to 0
    //    - Mid-load TeleportNotify is deferred until SceneLoadingFinishRequest
    {
        let mut h = TestHarness::new("audit142_lift_and_tp", Some(903));
        let mut events = EventQueue::new();
        {
            let mut qctx = h.state.quest_context(&mut events);
            quest_actions::ensure_quest_entity_spawned(&mut qctx, 161_750_603);
        }
        let lift_nid = h
            .state
            .scene
            .as_ref()
            .unwrap()
            .find_entity_net_id_by_config_id(161_750_603)
            .expect("lift 161750603 spawned");
        {
            let sc = h.state.scene.as_mut().unwrap();
            sc.entity_mut(lift_nid).unwrap().world_item.lift = Some(LiftComponent { location: 2 });
            h.state
                .player_components
                .progress
                .info
                .set_key_int("lift_target:161750603", 2);
            h.state
                .player_components
                .progress
                .info
                .set_key_int("elevator:161750603", 2);
            sc.join_scene_pushed = true;
            sc.scene_loading_finished = false;
        }
        let _: Vec<ElevatorMoveNotify> = h.drain_decoded(ElevatorMoveNotify::MSG_ID);

        // Trigger mid-load SetPlayerPos -> must defer TeleportNotify until SceneLoadingFinishRequest.
        let tp_actions: Vec<Value> = vec![serde_json::json!({
            "Name": "SetPlayerPos",
            "Params": { "Pos": { "X": 100.0, "Y": 200.0, "Z": 300.0 } }
        })];
        let mut cbs = ActionCallbacks::default();
        execute_action_list(
            &mut h.state.quest_context(&mut events),
            &mut cbs,
            145_000_005,
            14,
            &tp_actions,
        )
        .expect("mid-load SetPlayerPos");
        let mid_tps: Vec<TeleportNotify> = h.drain_decoded(TeleportNotify::MSG_ID);
        assert!(mid_tps.is_empty(), "mid-load TeleportNotify must be deferred");
        assert!(h.state.scene.as_ref().unwrap().deferred_teleport_notify.is_some());

        // sync_world_state_on_join while lift is already at floor 2 must NOT re-emit ElevatorMoveNotify.
        quest_actions::sync_world_state_on_join(&mut h.state.quest_context(&mut events))
            .expect("sync_world_state_on_join");
        let dup_elev: Vec<ElevatorMoveNotify> = h.drain_decoded(ElevatorMoveNotify::MSG_ID);
        assert!(
            dup_elev.iter().all(|m| m.EntityId != lift_nid),
            "must skip duplicate same-floor ElevatorMoveNotify on join: {dup_elev:?}"
        );

        // Finishing scene loading must flush the deferred TeleportNotify.
        crate::network::handlers::scene::handle_scene_loading_finish_request(
            &mut h.state,
            &mut events,
            SceneLoadingFinishRequest::default(),
        )
        .expect("loading finish");
        let flushed_tps: Vec<TeleportNotify> = h.drain_decoded(TeleportNotify::MSG_ID);
        assert_eq!(flushed_tps.len(), 1, "deferred TeleportNotify must flush after load finish");

        // ElevatorStateChangeRequest End with TagState=0 must keep persisted floor 2 intact.
        world_puzzle::handle_elevator_state_change_request(
            &mut h.state,
            ElevatorStateChangeRequest {
                EntityId: lift_nid,
                State: Some(ElevatorState::End),
                TagState: 0,
            },
        )
        .expect("end elevator");
        assert_eq!(
            h.state
                .player_components
                .progress
                .info
                .get_key_int("elevator:161750603"),
            2
        );
        assert_eq!(
            h.state
                .scene
                .as_ref()
                .unwrap()
                .entity(lift_nid)
                .unwrap()
                .world_item
                .lift
                .map(|l| l.location),
            Some(2)
        );
    }

    // 2) Vehicle / Gondola fixes:
    //    - Interact-based VehicleEnter without TargetVehicle resolves self_entity_config_id / flow owner
    //    - VehicleRequest enter does NOT overwrite vehicle world position with player's dock position
    //    - VehiclePlatformGetOnRequest does NOT overwrite "vehicle:cur"
    {
        let mut h = TestHarness::new("audit142_vehicle", Some(903));
        let mut events = EventQueue::new();
        {
            let mut qctx = h.state.quest_context(&mut events);
            quest_actions::ensure_quest_entity_spawned(&mut qctx, 145_750_026);
        }
        let boat_nid = h
            .state
            .scene
            .as_ref()
            .unwrap()
            .find_entity_net_id_by_config_id(145_750_026)
            .expect("gondola 145750026 spawned");
        let boat_orig_pos = {
            let sc = h.state.scene.as_mut().unwrap();
            let pos = sc.entity(boat_nid).unwrap().position.unwrap().location;
            if sc.instance.players.is_empty() {
                sc.instance.players.push(ScenePlayer {
                    id: 1,
                    group_type: 1,
                    location: [pos[0] + 500.0, pos[1] + 500.0, pos[2] + 50.0],
                    rotation: [0.0, 0.0, 0.0],
                });
            } else {
                sc.instance.players[0].location = [pos[0] + 500.0, pos[1] + 500.0, pos[2] + 50.0];
            }
            pos
        };
        let enter_actions: Vec<Value> = vec![serde_json::json!({
            "Name": "VehicleEnter",
            "Params": { "EnteringTarget": { "Type": "Player" }, "Seat": 0 }
        })];
        let mut cbs = ActionCallbacks {
            self_entity_config_id: 145_750_026,
            ..Default::default()
        };
        execute_action_list(
            &mut h.state.quest_context(&mut events),
            &mut cbs,
            0,
            0,
            &enter_actions,
        )
        .expect("self VehicleEnter");
        assert_eq!(
            h.state.player_components.progress.info.get_key_int("vehicle:cur"),
            145_750_026,
            "VehicleEnter without TargetVehicle must resolve self_entity_config_id"
        );

        crate::network::handlers::scene::handle_vehicle_request(
            &mut h.state,
            &mut events,
            VehicleRequest {
                EntityId: boat_nid,
                IsGetOn: true,
                SeatId: 0,
                ..Default::default()
            },
        )
        .expect("VehicleRequest enter");
        let boat_after_pos = h
            .state
            .scene
            .as_ref()
            .unwrap()
            .entity(boat_nid)
            .unwrap()
            .position
            .unwrap()
            .location;
        assert_eq!(
            boat_after_pos, boat_orig_pos,
            "VehicleRequest must not warp boat onto player dock coordinates"
        );

        world_puzzle::handle_vehicle_platform_get_on_request(
            &mut h.state,
            VehiclePlatformGetOnRequest {
                EntityId: 999_999,
                IsGetOn: false,
            },
        )
        .expect("platform exit");
        assert_eq!(
            h.state.player_components.progress.info.get_key_int("vehicle:cur"),
            145_750_026,
            "VehiclePlatformGetOnRequest must not clobber vehicle:cur"
        );
    }

    // 3) Quest 145000005 node 447/67 child ordering + DFS rollback preservation:
    {
        let mut h = TestHarness::new("audit142_quest_rollback", Some(903));
        let nodes = h
            .state
            .assets
            .quest_nodes
            .get_owner_nodes(145_000_005)
            .expect("145000005 nodes");
        let order_447: Vec<i32> = nodes
            .iter()
            .filter(|n| n.parent_id == 447 && n.node_type != "QuestFailed")
            .map(|n| n.id)
            .collect();
        assert_eq!(order_447, vec![326, 62, 611], "145000005 出塔 order fixed");
        let order_67: Vec<i32> = nodes
            .iter()
            .filter(|n| n.parent_id == 67 && n.node_type != "QuestFailed")
            .map(|n| n.id)
            .collect();
        assert_eq!(order_67, vec![247, 445, 472], "145000005 玩法路上 order fixed");

        // Ensure rollback to active SaveConfig block 67 does NOT wipe earlier Chapter 1 finished nodes
        // such as 60, 61, 466, 37 even though their raw table positions were >= 67's index.
        {
            let qi = &mut h.state.player_components.quest.info;
            qi.get_or_add_active_quest(145_000_005);
            qi.mark_node_finished(145_000_005, 2);
            qi.mark_node_finished(145_000_005, 60);
            qi.mark_node_finished(145_000_005, 61);
            qi.mark_node_finished(145_000_005, 531);
            qi.mark_node_finished(145_000_005, 67);
            qi.find_active_quest_mut(145_000_005).unwrap().mark_node_active(62);
        }
        let mut events = EventQueue::new();
        quest_engine::tree::rollback_quest_to_node(
            &mut h.state.quest_context(&mut events),
            145_000_005,
            448,
            sonoro_proto::enums::FailReason::TransferFail,
            false,
        )
        .expect("rollback 145000005");
        let aq = h
            .state
            .player_components
            .quest
            .info
            .find_active_quest(145_000_005)
            .unwrap();
        assert!(aq.is_node_finished(60), "earlier branch node 60 must survive rollback at 67");
        assert!(aq.is_node_finished(61), "earlier branch node 61 must survive rollback at 67");
        assert!(aq.is_node_finished(531), "earlier sibling 531 must survive rollback at 67");
        assert!(aq.is_node_finished(67), "checkpoint node 67 itself must not self-wipe");
    }

    // 4) Function unlocks & ActionNotify filtering:
    {
        let mut h = TestHarness::new("audit142_funcs_and_3d", Some(8));
        let mut events = EventQueue::new();
        let func_actions: Vec<Value> = vec![
            serde_json::json!({
                "Name": "EnableSystem",
                "Params": { "SystemType": 10053, "IsEnable": true }
            }),
            serde_json::json!({
                "Name": "EnableFunction",
                "Params": { "Type": "InteractiveItems", "Enable": true }
            }),
        ];
        let mut cbs = ActionCallbacks::default();
        execute_action_list(
            &mut h.state.quest_context(&mut events),
            &mut cbs,
            0,
            0,
            &func_actions[0..1],
        )
        .expect("enable system");
        let sys_updates: Vec<UpdateEnableSystemNotify> =
            h.drain_decoded(UpdateEnableSystemNotify::MSG_ID);
        assert!(
            sys_updates
                .iter()
                .any(|n| n.FuncInfo.iter().any(|f| f.FuncId == 10053 && f.IsOpen)),
            "EnableSystem must push UpdateEnableSystemNotify"
        );

        let open_test: Vec<Value> = vec![serde_json::json!({
            "Name": "EnableSystem",
            "Params": { "SystemType": 10054, "IsEnable": true }
        })];
        execute_action_list(
            &mut h.state.quest_context(&mut events),
            &mut cbs,
            0,
            0,
            &open_test,
        )
        .expect("enable system 10054");
        let open_updates: Vec<FuncOpenUpdateNotify> = h.drain_decoded(FuncOpenUpdateNotify::MSG_ID);
        assert!(
            open_updates
                .iter()
                .any(|n| n.Func.iter().any(|f| f.Id == 10054 && f.Flag == 2)),
            "new EnableSystem unlock must push FuncOpenUpdateNotify"
        );

        execute_action_list(
            &mut h.state.quest_context(&mut events),
            &mut cbs,
            0,
            0,
            &func_actions[1..2],
        )
        .expect("enable function");
        let func_updates: Vec<UpdateEnableFunctionNotify> =
            h.drain_decoded(UpdateEnableFunctionNotify::MSG_ID);
        assert!(
            func_updates.iter().any(|n| {
                n.FuncInfo
                    .iter()
                    .any(|f| f.Type == Some(EnableFunctionType::IinteractiveItems) && f.IsEnable)
            }),
            "EnableFunction must push UpdateEnableFunctionNotify"
        );
        let ev_ctx = h.state.eval_context();
        assert!(condition::is_function_open(&ev_ctx, 10053));

        let mixed = vec![
            serde_json::json!({ "Name": "AddBuffToPlayer" }),
            serde_json::json!({ "Name": "LeisureInteract" }),
            serde_json::json!({ "Name": "MoveWithSpline" }),
        ];
        assert_eq!(collect_client_action_ranges(&mixed), vec![(1, 1)]);
    }
}

#[test]
fn audit_143_quest_deadlocks_action_resume_condition_selector_and_trial_weapon() {
    use sonoro_gamesv_logic::event_queue::EventQueue;
    use sonoro_gamesv_logic::helpers::quest_engine::{events as qevents, tree as qtree};
    use sonoro_proto::enums::BtType;

    // 1. Multi-PlayFlow Action node (quest 140000011 node 81) must resume on on_flow_end
    let mut h = TestHarness::new("qe_deadlocks", Some(8));
    let mut events = EventQueue::new();
    h.state.player_components.quest.info.finish_quest(139000025);
    if let Some(sc) = h.state.scene.as_mut() {
        sc.release_occupations_for_tree(139000025, 139000025);
        sc.join_scene_pushed = true;
        sc.scene_loading_finished = true;
        sc.deferred_join_sync_pending = false;
        sc.prologue_flow_started = true;
        if sc.instance.players.is_empty() {
            sc.instance.players.push(sonoro_gamesv_fs::scene_instance::ScenePlayer {
                id: 1,
                group_type: 1,
                location: [0.0, 0.0, 0.0],
                rotation: [0.0, 0.0, 0.0],
            });
        }
    }
    {
        let mut qctx = h.state.quest_context(&mut events);
        let _ = qtree::activate_quest(&mut qctx, 140000011, true);
    }
    let nodes = h.state.assets.quest_nodes.get_owner_nodes(140000011).unwrap();
    let to_finish: Vec<i32> = nodes
        .iter()
        .take_while(|n| n.id != 81)
        .filter(|n| n.parent_id == 2 || (n.parent_id == 1 && n.id != 2 && n.node_type != "QuestSucceed"))
        .map(|n| n.id)
        .collect();
    if let Some(aq) = h.state.player_components.quest.info.find_active_quest_mut(140000011) {
        aq.active_nodes.clear();
    }
    for fid in to_finish {
        h.state.player_components.quest.info.mark_node_finished(140000011, fid);
    }
    if let Some(sc) = h.state.scene.as_mut() {
        sc.clear_active_flow();
        sc.clear_pending_flows();
    }
    {
        let mut qctx = h.state.quest_context(&mut events);
        qtree::advance_quest_tree(&mut qctx, 140000011, true).expect("advance to action 81");
    }
    let first_inc = h.state.scene.as_ref().unwrap().active_flow_inc_id;
    assert_ne!(first_inc, 0);
    {
        let mut qctx = h.state.quest_context(&mut events);
        qevents::on_flow_end(&mut qctx, first_inc).expect("end first PlayFlow of node 81");
    }
    let next_idx = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .get_action_node_next_idx(BtType::BtTypeQuest, 140000011, 81);
    assert!(
        next_idx.unwrap_or(99) >= 2,
        "Action node 81 must advance past PlayFlow(0) via on_flow_end even when not in active_nodes, got {next_idx:?}"
    );

    // 2. Single-slot ConditionSelector with unmet condition (147000005 node 19) must complete cleanly
    let mut h2 = TestHarness::new("cs_skip", Some(905));
    let mut ev2 = EventQueue::new();
    {
        let mut qctx = h2.state.quest_context(&mut ev2);
        let _ = qtree::activate_quest(&mut qctx, 147000005, true);
    }
    let nodes_147 = h2.state.assets.quest_nodes.get_owner_nodes(147000005).unwrap();
    let cs19 = nodes_147.iter().find(|n| n.id == 19).unwrap().clone();
    {
        let mut qctx = h2.state.quest_context(&mut ev2);
        let mut steps = 0usize;
        let res = qtree::step_node(&mut qctx, 147000005, &nodes_147, &cs19, true, &mut steps)
            .expect("step cs 19");
        assert_eq!(res, qtree::StepResult::Completed);
    }
    assert!(
        h2.state
            .player_components
            .quest
            .info
            .find_active_quest(147000005)
            .is_some_and(|aq| aq.is_node_finished(19))
    );

    // 3. RemoveTrialCharacter after AddTrialCharacter must ensure weapon & never fail with WeaponNotFound (114000032 node 19)
    let mut h3 = TestHarness::new("trial_wpn", Some(906));
    let mut ev3 = EventQueue::new();
    h3.state.player_components.quest.info.finish_quest(139000025);
    if let Some(sc) = h3.state.scene.as_mut() {
        sc.join_scene_pushed = true;
        sc.scene_loading_finished = true;
        sc.deferred_join_sync_pending = false;
        sc.prologue_flow_started = true;
        sc.instance.players = vec![ScenePlayer {
            id: 1,
            location: [-57_121.3, -550_742.19, 43_206.75],
            rotation: [0.0; 3],
            group_type: 0,
        }];
    }
    {
        let aq = h3
            .state
            .player_components
            .quest
            .info
            .get_or_add_active_quest(114000032);
        aq.finished_nodes.push(11);
    }
    {
        let mut qctx = h3.state.quest_context(&mut ev3);
        qtree::advance_quest_tree(&mut qctx, 114000032, true)
            .expect("advance 114000032 chapter 17");
    }
    let inc_114 = h3.state.scene.as_ref().unwrap().active_flow_inc_id;
    assert_ne!(inc_114, 0);
    {
        let mut qctx = h3.state.quest_context(&mut ev3);
        qevents::on_flow_end(&mut qctx, inc_114).expect("114000032 RemoveTrialCharacter must succeed");
    }
    let aq_114 = h3
        .state
        .player_components
        .quest
        .info
        .find_active_quest(114000032)
        .expect("114000032 active");
    assert!(aq_114.is_node_finished(59), "parent Sequence 59 must finish after node 19");
    assert!(!aq_114.active_nodes.is_empty(), "next ChildQuest must activate cleanly");
}

#[test]
fn audit_150_level_play_deadlocks_fix_get_item_reach_fallback_and_triggers() {
    use sonoro_gamesv_logic::component::entity::EntityComponentStorage;
    use sonoro_gamesv_logic::component::entity::small::{
        ConfigComponent, ConfigType, EntityState, EntityType, PositionComponent,
    };
    use sonoro_gamesv_logic::helpers::quest_actions;
    use sonoro_gamesv_logic::helpers::quest_engine::triggers as qtriggers;
    use sonoro_proto::pb::{
        FishingEntrustHandInRequest, HonamiStoryActivateTalentRequest, MovePackagePush,
        MoveReplaySample, MovingEntityData, Vector,
    };

    let mut h = TestHarness::new("audit_145", Some(8));
    let mut events = EventQueue::new();

    // 1. FixGetItem must grant items via quest_actions::execute_action_list
    let before_qty = h.state.player_components.inventory.info.normal_item_count(3);
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = sonoro_gamesv_logic::helpers::quest_engine::action_callbacks();
        let fix_get_item = serde_json::json!([{
            "Name": "FixGetItem",
            "Params": {
                "Items": [{ "ItemId": 3, "Count": 5 }]
            }
        }]);
        quest_actions::execute_action_list(
            &mut qctx,
            &mut cbs,
            923000000,
            111,
            fix_get_item.as_array().unwrap(),
        )
        .expect("FixGetItem must succeed");
    }
    let after_qty = h.state.player_components.inventory.info.normal_item_count(3);
    assert_eq!(after_qty, before_qty + 5, "FixGetItem must grant exact item count");

    // 2. ReachArea off-map RangeEntityId must fall back to non-zero explicit Pos
    let reach_cond_val = serde_json::json!({
        "Type": "ReachArea",
        "RangeEntityId": 125000007,
        "Range": 1000.0,
        "Pos": { "X": -40000.0, "Y": 110000.0, "Z": 4000.0 }
    });
    let reach_cond = reach_cond_val.as_object().unwrap();
    let empty_node = serde_json::json!({});
    {
        let mut qctx = h.state.quest_context(&mut events);
        assert!(
            qtriggers::matches_reach_area_pub(
                &mut qctx,
                125000120,
                &empty_node,
                reach_cond,
                [-40000.0, 110000.0, 4000.0],
            ),
            "off-map RangeEntityId on Map 8 must fall back to valid Pos"
        );
        assert!(
            !qtriggers::matches_reach_area_pub(
                &mut qctx,
                125000120,
                &empty_node,
                reach_cond,
                [-50000.0, 110000.0, 4000.0],
            ),
            "out-of-range player pos must still fail"
        );
    }

    // Zero Pos with unresolved RangeEntities must NOT match at (0,0,0)
    let bogus_zero_val = serde_json::json!({
        "Type": "ReachArea",
        "RangeEntities": [125000007],
        "Range": 1000.0,
        "Pos": { "X": 0.0, "Y": 0.0, "Z": 0.0 }
    });
    {
        let mut qctx = h.state.quest_context(&mut events);
        assert!(
            !qtriggers::matches_reach_area_pub(
                &mut qctx,
                915000004,
                &empty_node,
                bogus_zero_val.as_object().unwrap(),
                [0.0, 0.0, 0.0],
            ),
            "unresolved RangeEntities must not match placeholder (0,0,0) Pos"
        );
    }

    // 3. Single-slot ConditionSelector in LevelPlay 30000012 must finish cleanly instead of deadlocking
    if let Ok(lp_nodes) = h.state.assets.level_play_nodes.get_owner_nodes(30000012)
        && let Some(cs_node) = lp_nodes.iter().find(|n| {
            n.node_type == "ConditionSelector"
                && n.data
                    .get("Slots")
                    .and_then(|v| v.as_array())
                    .is_some_and(|a| a.len() == 1)
        })
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut lp_ctx =
            sonoro_gamesv_logic::helpers::level_play::LevelPlayContext::from_quest_ctx(&mut qctx)
                .unwrap();
        sonoro_gamesv_logic::helpers::level_play::on_level_play_enabled(
            &mut lp_ctx,
            30000012,
            true,
        )
        .expect("enable LP 30000012");
        sonoro_gamesv_logic::helpers::level_play::step_entered_tree_by_id(&mut lp_ctx, 30000012)
            .expect("step LP 30000012");
        assert!(
            !sonoro_gamesv_logic::helpers::level_play::is_lp_node_active_pub(
                Some(&h.state.player_components.progress),
                30000012,
                cs_node.id,
            ),
            "single-slot ConditionSelector in LevelPlay must not remain deadlocked active"
        );
    }

    // 4. Honami talent activation & multi-count CompleteCertainFishingEntrust
    h.state
        .player_components
        .progress
        .info
        .set_key_int("honami:test", 0);
    crate::network::handlers::events_major::handle_honami_story_activate_talent_request(
        &mut h.state,
        HonamiStoryActivateTalentRequest { TalentId: 90101 },
    )
    .expect("honami talent");
    assert!(
        h.state
            .player_components
            .progress
            .info
            .has_claim("honami:talent:90101")
    );

    let fish_cond = serde_json::json!({
        "Type": "CompleteCertainFishingEntrust",
        "Id": 777,
        "Count": 2
    });
    let _ = crate::network::handlers::fishing::handle_fishing_entrust_hand_in_request(
        &mut h.state,
        &mut events,
        FishingEntrustHandInRequest {
            EntrustId: 777,
            ..Default::default()
        },
    )
    .expect("first entrust handin");
    {
        let qctx = h.state.quest_context(&mut events);
        let ectx = qctx.make_eval_context();
        assert!(!sonoro_gamesv_logic::helpers::condition::eval_inline_condition_block(
            &ectx,
            &serde_json::json!({ "Conditions": [fish_cond.clone()] })
        ));
    }
    let _ = crate::network::handlers::fishing::handle_fishing_entrust_hand_in_request(
        &mut h.state,
        &mut events,
        FishingEntrustHandInRequest {
            EntrustId: 777,
            ..Default::default()
        },
    )
    .expect("second entrust handin");
    {
        let qctx = h.state.quest_context(&mut events);
        let ectx = qctx.make_eval_context();
        assert!(sonoro_gamesv_logic::helpers::condition::eval_inline_condition_block(
            &ectx,
            &serde_json::json!({ "Conditions": [fish_cond] })
        ));
    }

    // 5. Non-player entity MovePackagePush must update scene position cleanly and invoke on_non_player_entity_moves
    let npc_net_id = {
        let sc = h.state.scene.as_mut().unwrap();
        let nid = sc.alloc_next_entity_id();
        let mut st = EntityComponentStorage::new(
            nid,
            ConfigComponent {
                camp: 0,
                state: EntityState::Default,
                entity_type: EntityType::Npc,
                config_type: ConfigType::Level,
                config_id: 999888777,
            },
        );
        st.position = Some(PositionComponent {
            location: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0],
        });
        st.direct_control = false;
        sc.spawn_with_net_id(nid, st).unwrap();
        nid
    };
    crate::network::handlers::scene::handle_move_package_push(
        &mut h.state,
        &mut events,
        MovePackagePush {
            MovingEntities: vec![MovingEntityData {
                EntityId: npc_net_id,
                MoveInfos: vec![MoveReplaySample {
                    Location: Some(Vector {
                        X: 1234.0,
                        Y: 5678.0,
                        Z: 90.0,
                    }),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        },
    )
    .expect("non-player MovePackagePush");
    let moved_loc = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .entity(npc_net_id)
        .unwrap()
        .position
        .unwrap()
        .location;
    assert_eq!(moved_loc, [1234.0, 5678.0, 90.0]);
}

#[test]
fn audit_243_3d_components_level_ai_motion_and_geometry_fixes() {
    use sonoro_gamesv_data::tables::entity_components::range::ShapeConfig;
    use sonoro_gamesv_logic::commands::entity as entity_cmd;
    use sonoro_gamesv_logic::helpers::{condition, destructible, entity_motion, gravity, level_ai};
    use sonoro_gamesv_logic::scene::now_millis;
    use sonoro_proto::pb::{
        AttachEntityRequest, AttachTargetEntityInfo, EntityComponentPbComponentPbOneof, Rotator,
        StopMoveSplineRequest, Vector,
    };

    // 1. Extended EntityComponentPb builders on real Map 8 entities
    let mut h = TestHarness::new("audit_151_comp", Some(8));
    let mut events = EventQueue::new();
    let check_cases: &[(i64, fn(&EntityComponentPbComponentPbOneof) -> bool, &str)] = &[
        (
            148_750_042,
            |c| matches!(c, EntityComponentPbComponentPbOneof::EntityVarComponentPb(_)),
            "EntityVarComponentPb",
        ),
        (
            102_002_495,
            |c| matches!(c, EntityComponentPbComponentPbOneof::DynAttachComponentPb(_)),
            "DynAttachComponentPb",
        ),
        (
            106_900_023,
            |c| matches!(c, EntityComponentPbComponentPbOneof::NPCPerformGroupComponentPb(_)),
            "NPCPerformGroupComponentPb",
        ),
        (
            13_750_048,
            |c| matches!(c, EntityComponentPbComponentPbOneof::StateComponentPb(_)),
            "StateComponentPb",
        ),
        (
            102_750_009,
            |c| matches!(c, EntityComponentPbComponentPbOneof::BulletComponentPb(_)),
            "BulletComponentPb",
        ),
        (
            102_000_727,
            |c| matches!(c, EntityComponentPbComponentPbOneof::AnimalPerformComponentPb(_)),
            "AnimalPerformComponentPb",
        ),
        (
            109_007_994,
            |c| matches!(c, EntityComponentPbComponentPbOneof::PlacementItemPb(_)),
            "PlacementItemPb",
        ),
    ];
    for &(cfg_id, pred, label) in check_cases {
        let mut sc = h.state.scene.take().unwrap();
        let mut sink = sonoro_gamesv_logic::sink::NoopSink;
        let handle = entity_cmd::spawn_with_location_and_progress(
            &mut events,
            &mut sc,
            &h.state.fs,
            &h.state.assets,
            &mut sink,
            &h.state.player_components.basic,
            i64::from(cfg_id),
            None,
            None,
            Some(8),
            None,
            false,
            &h.state.player_components.progress.info,
            false,
            true,
        )
        .unwrap_or_else(|e| panic!("spawn {cfg_id} err: {e}"));
        let net_id = handle
            .map(|eh| eh.net_id)
            .or_else(|| sc.find_entity_net_id_by_config_id(cfg_id as i32))
            .unwrap_or_else(|| panic!("entity {cfg_id} not spawned; events={:?}", events));
        h.state.scene = Some(sc);
        let pb = h
            .state
            .scene
            .as_ref()
            .unwrap()
            .entity(net_id)
            .unwrap()
            .to_proto(&h.state.assets, now_millis());
        assert!(
            pb.ComponentPbs
                .iter()
                .filter_map(|c| c.ComponentPb.as_ref())
                .any(pred),
            "entity {cfg_id} must serialize {label}"
        );
    }

    // 2. Server-side LevelAiComponent.States + Spline motion engine moves 145000069 on Map 8
    {
        let mut sc = h.state.scene.take().unwrap();
        let mut sink = sonoro_gamesv_logic::sink::NoopSink;
        entity_cmd::spawn_with_location_and_progress(
            &mut events,
            &mut sc,
            &h.state.fs,
            &h.state.assets,
            &mut sink,
            &h.state.player_components.basic,
            145_000_069,
            None,
            None,
            Some(8),
            None,
            false,
            &h.state.player_components.progress.info,
            false,
            true,
        )
        .expect("spawn 145000069");
        let net_id_145 = sc
            .find_entity_net_id_by_config_id(145_000_069)
            .expect("145000069 net id");
        h.state.scene = Some(sc);
        let init_pos = h
            .state
            .scene
            .as_ref()
            .unwrap()
            .entity(net_id_145)
            .unwrap()
            .position
            .unwrap()
            .location;
        {
            let mut qctx = h.state.quest_context(&mut events);
            level_ai::evaluate_entity_level_ai(&mut qctx, 145_000_069)
                .expect("evaluate level ai 145000069");
            assert!(
                !qctx.scene.as_deref().unwrap().movement.motions.is_empty(),
                "145000069 State 1 -> State 2 must schedule server-side spline motion"
            );
            entity_motion::fast_forward_active_motions_for_sim(&mut qctx, 64)
                .expect("step spline motion");
        }
        let end_pos = h
            .state
            .scene
            .as_ref()
            .unwrap()
            .entity(net_id_145)
            .unwrap()
            .position
            .unwrap()
            .location;
        let dx = end_pos[0] - init_pos[0];
        let dy = end_pos[1] - init_pos[1];
        assert!(
            dx * dx + dy * dy > 10_000.0,
            "server spline motion must physically move 145000069 away from spawn: init={init_pos:?}, end={end_pos:?}"
        );
    }

    // 3. 3D Geometry: UE Euler/Quat roundtrip, CheckDirection, Cone (vertical Z), Spotlight, CheckEntityPosition BoxRange, Diving
    for rot in [[30.0, 25.0, 120.0], [-180.0, 0.0, 90.0]] {
        let q = gravity::euler_to_quat_ue(rot);
        let round = gravity::quat_to_euler_ue(q);
        let q2 = gravity::euler_to_quat_ue(round);
        assert!(gravity::quat_angular_distance_deg(q, q2) < 0.05);
    }
    let cone_shape = ShapeConfig {
        Type: Some("Cone".to_string()),
        Radius: Some(100.0),
        Height: Some(200.0),
        ..Default::default()
    };
    assert!(condition::is_pos_inside_range_shape(
        [40.0, 0.0, 100.0],
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0],
        &cone_shape,
        100.0,
        0.0
    ));
    assert!(!condition::is_pos_inside_range_shape(
        [80.0, 0.0, 50.0],
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0],
        &cone_shape,
        100.0,
        0.0
    ));
    let spot_shape = ShapeConfig {
        Type: Some("Spotlight".to_string()),
        Height: Some(500.0),
        HalfAngle: Some(30.0),
        Yaw: Some(90.0),
        Pitch: Some(0.0),
        ..Default::default()
    };
    assert!(condition::is_pos_inside_range_shape(
        [0.0, 200.0, 0.0],
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0],
        &spot_shape,
        100.0,
        0.0
    ));
    assert!(!condition::is_pos_inside_range_shape(
        [200.0, 0.0, 0.0],
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0],
        &spot_shape,
        100.0,
        0.0
    ));

    // 4. AttachEntityRequest transforms RelatePos/RelateRot by parent entity world pose
    let parent_net = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(148_750_042)
        .unwrap();
    let child_net = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(102_002_495)
        .unwrap();
    {
        let sc = h.state.scene.as_mut().unwrap();
        sc.set_entity_position(parent_net, [1000.0, 2000.0, 300.0], Some(90.0));
    }
    crate::network::handlers::world_puzzle::handle_attach_entity_request(
        &mut h.state,
        AttachEntityRequest {
            EntityId: child_net,
            AttachEntity: Some(AttachTargetEntityInfo {
                TargetConfigId: 148_750_042,
                ..Default::default()
            }),
            RelatePos: Some(Vector {
                X: 100.0,
                Y: 0.0,
                Z: 50.0,
            }),
            RelateRot: Some(Rotator {
                Roll: 0.0,
                Pitch: 0.0,
                Yaw: 0.0,
            }),
            ..Default::default()
        },
    )
    .expect("attach entity request");
    let attached_pos = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .entity(child_net)
        .unwrap()
        .position
        .unwrap()
        .location;
    assert!(
        (attached_pos[0] - 1000.0).abs() < 1.0
            && (attached_pos[1] - 2100.0).abs() < 1.0
            && (attached_pos[2] - 350.0).abs() < 1.0,
        "AttachEntity must compose parent world pos+yaw with local RelatePos, got {attached_pos:?}"
    );

    // 5. StopMoveSpline(IsInterrupt: true) must NOT teleport to spline endpoint
    let before_interrupt = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .entity(child_net)
        .unwrap()
        .position
        .unwrap()
        .location;
    crate::network::handlers::world_puzzle::handle_stop_move_spline_request(
        &mut h.state,
        StopMoveSplineRequest {
            EntityId: child_net,
            SplineEntityId: 145_000_071,
            IsInterrupt: true,
        },
    )
    .expect("stop spline interrupt");
    let after_interrupt = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .entity(child_net)
        .unwrap()
        .position
        .unwrap()
        .location;
    assert_eq!(after_interrupt, before_interrupt);
    assert_eq!(destructible::initial_durability(Some(100), 55), 55);
}

#[test]
fn audit_244_client_log_gameplay_fixes() {
    use sonoro_gamesv_data::asset_indexes::entity_world_pos;
    use sonoro_gamesv_logic::commands::entity as entity_cmd;
    use sonoro_gamesv_logic::component::entity::small::NpcDriveVehicleComponent;
    use sonoro_gamesv_logic::helpers::{condition, level_play, quest_actions, quest_engine};
    use sonoro_proto::enums::VehicleSource;
    use sonoro_proto::pb::{
        AwakeItemVehicleRequest, EntityRemoveNotify, FlowEndRequest, FlowServerSkipNotify,
        TeleportNotify,
    };

    // 1. SkipPlot when server black screen is closed must NOT push FlowServerSkipNotify,
    //    and distant non-async cutscene end (>50m) must restore pre-flow position.
    {
        let mut h = TestHarness::new("audit_244_flow", Some(8));
        let mut events = EventQueue::new();
        {
            let sc = h.state.scene.as_mut().unwrap();
            sc.instance.players.push(sonoro_gamesv_fs::scene_instance::ScenePlayer {
                id: 1,
                group_type: 0,
                location: [210_000.0, 2000.0, 300.0],
                rotation: [0.0, 0.0, 0.0],
            });
            sc.set_active_flow_for_bt(1, BtType::BtTypeQuest, 145_000_005, 10, "TestFlow", 1, 1);
            sc.pre_flow_player_pos = Some(([1000.0, 2000.0, 300.0], [0.0, 0.0, 45.0]));
        }
        let _ = h.drain_push_msg_ids();
        crate::network::handlers::flow::handle_flow_end_request(
            &mut h.state,
            &mut events,
            FlowEndRequest {
                FlowIncId: 1,
                IsSkip: true,
                ..Default::default()
            },
        )
        .expect("flow end");
        let skips: Vec<FlowServerSkipNotify> = h.drain_decoded(FlowServerSkipNotify::MSG_ID);
        assert!(
            skips.is_empty(),
            "SkipPlot must not open a second black screen when server black screen is already closed"
        );
        let restored_pos = h.state.scene.as_ref().unwrap().instance.players[0].location;
        assert!(
            (restored_pos[0] - 1000.0).abs() < 1.0 && (restored_pos[1] - 2000.0).abs() < 1.0,
            "Distant non-async cutscene must restore pre-flow position, got {restored_pos:?}"
        );
    }

    // 2. NPC spawn Z lifts by +HalfHeight above Transform[0].Z
    {
        let mut h = TestHarness::new("audit_244_npc_z", Some(8));
        let mut events = EventQueue::new();
        let cfg = h
            .state
            .assets
            .find_level_entity(8, 159_900_035)
            .expect("Map 8 NPC 159900035");
        let raw_pos = entity_world_pos(&cfg).unwrap();
        let mut sc = h.state.scene.take().unwrap();
        let mut sink = sonoro_gamesv_logic::sink::NoopSink;
        entity_cmd::spawn_with_location(
            &mut events,
            &mut sc,
            &h.state.fs,
            &h.state.assets,
            &mut sink,
            &h.state.player_components.basic,
            159_900_035,
            None,
            None,
            Some(8),
            Some(raw_pos),
            true,
        )
        .expect("spawn npc");
        let npc_net = sc
            .find_entity_net_id_by_config_id(159_900_035)
            .expect("npc handle");
        let spawned_pos = sc.entity(npc_net).unwrap().position.unwrap().location;
        h.state.scene = Some(sc);
        assert!(
            spawned_pos[2] >= raw_pos[2] + 50.0,
            "NPC spawn Z must include capsule HalfHeight offset (raw={}, got={})",
            raw_pos[2],
            spawned_pos[2]
        );
    }

    // 3. Same-instance gravity change in Move/Scene is reset cleanly by Void fall respawn on Map 903
    {
        let mut h = TestHarness::new("audit_244_void903", Some(903));
        h.state
            .scene
            .as_mut()
            .unwrap()
            .instance
            .players
            .push(sonoro_gamesv_fs::scene_instance::ScenePlayer {
                id: 1,
                group_type: 0,
                location: [1000.0, 1000.0, 0.0],
                rotation: [0.0, 0.0, 0.0],
            });
        let mut events = EventQueue::new();
        let _ = h.drain_push_msg_ids();
        let mut qctx = h.state.quest_context(&mut events);
        quest_engine::events::on_player_move(&mut qctx, 1000.0, 1000.0, -12_000.0)
            .expect("void respawn");
        let tps: Vec<TeleportNotify> = h.drain_decoded(TeleportNotify::MSG_ID);
        assert!(
            !tps.is_empty(),
            "Falling below -8500 on Avinoleum (map 903) must emit TeleportNotify respawn"
        );
        let new_z = h.state.scene.as_ref().unwrap().instance.players[0].location[2];
        assert!(new_z > -8500.0, "Respawn Z should be above void threshold, got {new_z}");
    }

    // 4. Gongduola summon deduplication + synthetic SpecialItem 70140050 spawn + DefaultPassengers + Quest Seat 1 NPC
    {
        let mut h = TestHarness::new("audit_244_gondola", Some(8));
        h.state
            .scene
            .as_mut()
            .unwrap()
            .instance
            .players
            .push(sonoro_gamesv_fs::scene_instance::ScenePlayer {
                id: 1,
                group_type: 0,
                location: [714_400.0, 579_500.0, 0.0],
                rotation: [0.0, 0.0, 0.0],
            });
        let mut events = EventQueue::new();
        let _ = h.drain_push_msg_ids();
        crate::network::handlers::scene::handle_awake_item_vehicle_request(
            &mut h.state,
            &mut events,
            AwakeItemVehicleRequest {
                ItemID: 70_140_050,
                PosEntityId: 0,
                ..Default::default()
            },
        )
        .expect("summon first gondola");
        let first_nid = h
            .state
            .scene
            .as_ref()
            .unwrap()
            .find_entity_net_id_by_config_id(70_140_050)
            .expect("synthetic gondola 70140050 spawned");
        assert_eq!(
            h.state
                .scene
                .as_ref()
                .unwrap()
                .entity(first_nid)
                .and_then(|s| s.vehicle)
                .and_then(|v| v.source),
            Some(VehicleSource::VehicleSourceGongduolaSummon)
        );
        // Summoning a different summoned gondola ID removes prior unoccupied summoned gondola cleanly.
        let _ = h.drain_push_msg_ids();
        crate::network::handlers::scene::handle_awake_item_vehicle_request(
            &mut h.state,
            &mut events,
            AwakeItemVehicleRequest {
                ItemID: 70_140_051,
                PosEntityId: 0,
                ..Default::default()
            },
        )
        .expect("summon replacement gondola");
        assert!(
            h.state
                .scene
                .as_ref()
                .unwrap()
                .find_entity_net_id_by_config_id(70_140_050)
                .is_none(),
            "Prior unoccupied summoned gondola must be despawned"
        );
        let removals: Vec<EntityRemoveNotify> = h.drain_decoded(EntityRemoveNotify::MSG_ID);
        assert!(
            removals
                .iter()
                .any(|n| n.RemoveInfos.iter().any(|r| r.EntityId == first_nid)),
            "EntityRemoveNotify must remove previous summoned gondola"
        );

        // DefaultPassengers on 159900196 (Map 8) auto-spawns & seats 159900504 without setting veh.occupied
        {
            let mut qctx = h.state.quest_context(&mut events);
            quest_actions::ensure_quest_entity_spawned(&mut qctx, 159_900_196);
        }
        let npc_pax = h
            .state
            .scene
            .as_ref()
            .unwrap()
            .find_entity_net_id_by_config_id(159_900_504)
            .expect("DefaultPassengers NPC 159900504 must spawn");
        let veh_196 = h
            .state
            .scene
            .as_ref()
            .unwrap()
            .find_entity_net_id_by_config_id(159_900_196)
            .expect("Vehicle 159900196 must spawn");
        assert_eq!(
            h.state
                .scene
                .as_ref()
                .unwrap()
                .entity(npc_pax)
                .and_then(|e| e.npc_drive_vehicle)
                .map(|nd| (nd.vehicle_entity_id, nd.seat)),
            Some((veh_196, 0))
        );
        assert!(
            !h.state
                .scene
                .as_ref()
                .unwrap()
                .entity(veh_196)
                .unwrap()
                .vehicle
                .unwrap()
                .occupied,
            "NPC DefaultPassenger must not mark player vehicle occupied"
        );
    }

    // 5. Quest gondola Seat 1 NPC on Map 903 must NOT block Seat 0 player boarding condition
    {
        let mut h = TestHarness::new("audit_244_quest_gondola", Some(903));
        let mut events = EventQueue::new();
        {
            let mut qctx = h.state.quest_context(&mut events);
            quest_actions::ensure_quest_entity_spawned(&mut qctx, 145_000_234);
            quest_actions::ensure_quest_entity_spawned(&mut qctx, 145_750_097);
        }
        let sc = h.state.scene.as_mut().unwrap();
        let veh_nid = sc
            .find_entity_net_id_by_config_id(145_000_234)
            .expect("quest gondola 145000234 on Map 903");
        let npc_nid = sc
            .find_entity_net_id_by_config_id(145_750_097)
            .expect("quest NPC 145750097 on Map 903");
        sc.entity_mut(npc_nid).unwrap().npc_drive_vehicle = Some(NpcDriveVehicleComponent {
            vehicle_entity_id: veh_nid,
            seat: 1,
        });
        let qctx = h.state.quest_context(&mut events);
        let ectx = qctx.make_eval_context();
        let seat0_free = condition::eval_single_inline_condition(
            &ectx,
            &serde_json::json!({
                "Type": "UsingVehicle",
                "TargetVehicle": 145_000_234,
                "Seat": 0,
                "CheckIsBeingUsed": false
            }),
        );
        let seat1_used = condition::eval_single_inline_condition(
            &ectx,
            &serde_json::json!({
                "Type": "UsingVehicle",
                "TargetVehicle": 145_000_234,
                "Seat": 1,
                "CheckIsBeingUsed": true
            }),
        );
        assert!(seat0_free, "NPC in Seat 1 must not block Seat 0 UsingVehicle");
        assert!(seat1_used, "NPC in Seat 1 must satisfy Seat 1 UsingVehicle");
    }

    // 6. LevelPlay Challenge client submit & ActiveType == 1 starter entity activation
    {
        assert!(level_play::allows_level_play_client_submit("CheckConditionGroup"));
        assert!(level_play::allows_level_play_client_submit("Kill"));
        assert!(level_play::allows_level_play_client_submit("CompareEntityState"));
        assert!(level_play::allows_level_play_client_submit("DetectCombatState2"));
        assert!(!level_play::allows_level_play_client_submit("DoInteract"));
        assert!(!level_play::allows_level_play_client_submit("PlayFlow"));

        let mut h = TestHarness::new("audit_244_lp", Some(900));
        h.state
            .player_components
            .quest
            .info
            .finished_quests
            .push(sonoro_gamesv_logic::helpers::quest_engine::PROLOGUE_QUEST_ID);
        let mut events = EventQueue::new();
        let _ = h.drain_push_msg_ids();
        let mut qctx = h.state.quest_context(&mut events);
        quest_engine::events::on_entity_state_changed(&mut qctx, 135_000_000, "关卡.Common.状态.激活")
            .expect("activate ActiveType=1 HighSpeedMovement 135000060");
        assert!(
            h.state
                .player_components
                .quest
                .info
                .progress
                .entered_level_plays
                .contains(&135_000_060),
            "Starter entity state change must enter ActiveType=1 HighSpeedMovement LevelPlay"
        );
    }
}

#[test]
fn audit_245_client2_fixes_and_revive_quest_fail() {
    use crate::network::handlers::{buff, fsm, minimal, world_puzzle};
    use sonoro_proto::enums::{EAttributeType, FailReason};
    use sonoro_proto::pb::{
        ActivateBuffNotify, ActivateBuffRequest, ActorVisiblePush,
        BlackScreenStatePush, CombatCommon, CombatNotifyDataMessageOneof,
        CombatReceiveDataMessageOneof, FlowServerSkipNotify,
        PlayerReviveNotify, ReviveRequest,
    };

    let mut h = TestHarness::new("audit_245", Some(8));

    // 1. CheckChildQuestFinished respects Compare ("Ne") AND finished whole quests
    {
        let ne_cond = serde_json::json!({
            "Type": "CheckChildQuestFinished",
            "QuestId": 114000027,
            "ChildQuestId": 24,
            "Compare": "Ne"
        });
        let eq_cond = serde_json::json!({
            "Type": "CheckChildQuestFinished",
            "QuestId": 114000027,
            "ChildQuestId": 24,
            "Compare": "Eq"
        });
        {
            let ctx = h.state.eval_context();
            assert!(
                eval_single_inline_condition(&ctx, &ne_cond),
                "Unfinished quest must satisfy CheckChildQuestFinished Compare=Ne"
            );
            assert!(!eval_single_inline_condition(&ctx, &eq_cond));
        }
        h.state.player_components.quest.info.finish_quest(114000027);
        {
            let ctx = h.state.eval_context();
            assert!(
                !eval_single_inline_condition(&ctx, &ne_cond),
                "Finished quest 114000027 must fail CheckChildQuestFinished Compare=Ne (stops walk-by barrier loop)"
            );
            assert!(eval_single_inline_condition(&ctx, &eq_cond));
        }
    }

    // 2. Plot_LastFadeEnd closes via FlowServerSkipNotify when no flow is running
    {
        let _ = h.drain_push_msg_ids();
        minimal::handle_black_screen_state_push(
            &mut h.state,
            BlackScreenStatePush {
                IsOpen: true,
                BlackScreenReason: b"Plot_LastFadeEnd".to_vec(),
                ..Default::default()
            },
        )
        .expect("Plot_LastFadeEnd push");
        let skips: Vec<FlowServerSkipNotify> = h.drain_decoded(FlowServerSkipNotify::MSG_ID);
        assert!(
            skips.iter().any(|s| s.FadeOutScreen),
            "Plot_LastFadeEnd with idle active_flow_inc_id must push FlowServerSkipNotify FadeOutScreen"
        );
        assert!(!h.state.scene.as_ref().unwrap().client_black_screen_open);
    }

    // 3. PlayerEntity omits ActorVisibleNotify, and local buff owner omits ActivateBuffNotify echo
    {
        let player_ent_nid = {
            let scene = h.state.scene.as_mut().unwrap();
            let mut st = EntityComponentStorage::new(
                0,
                ConfigComponent {
                    camp: 0,
                    config_id: 2,
                    config_type: ConfigType::OldEntity,
                    entity_type: EntityType::PlayerEntity,
                    state: EntityState::Default,
                },
            );
            st.player_id = Some(scene.player_id);
            scene.spawn(st).net_id
        };
        let mut pack = Vec::new();
        assert!(
            h.state
                .scene
                .as_mut()
                .unwrap()
                .set_entity_visibility(player_ent_nid, false, &mut pack)
        );
        assert!(
            !pack.iter().any(|d| matches!(
                &d.Message,
                Some(CombatReceiveDataMessageOneof::CombatNotifyData(cn))
                    if matches!(cn.Message, Some(CombatNotifyDataMessageOneof::ActorVisibleNotify(_)))
            )),
            "PlayerEntity set_entity_visibility must not emit ActorVisibleNotify"
        );

        let mut fsm_pack = Vec::new();
        fsm::handle_actor_visible_push(
            &mut h.state,
            Some(&CombatCommon {
                EntityId: player_ent_nid,
                ..Default::default()
            }),
            &mut fsm_pack,
            ActorVisiblePush {
                Id: player_ent_nid,
                IsActorVisible: true,
            },
        );
        assert!(fsm_pack.is_empty(), "PlayerEntity ActorVisiblePush must not echo ActorVisibleNotify");

        let (cur_role_nid, buff_handle) = {
            let scene = h.state.scene.as_mut().unwrap();
            let mut st = EntityComponentStorage::new(
                0,
                ConfigComponent {
                    camp: 1,
                    config_id: 1102,
                    config_type: ConfigType::Character,
                    entity_type: EntityType::Player,
                    state: EntityState::Default,
                },
            );
            st.player_id = Some(scene.player_id);
            let hdl = scene.spawn(st);
            let mut fc = FightBuffComponent::default();
            let handle = fc.push_buff(1312005002, hdl.net_id, hdl.net_id, false, None);
            scene.entities[hdl.index].buffs = Some(fc);
            (hdl.net_id, handle)
        };
        let mut events = EventQueue::new();
        let mut buff_pack = Vec::new();
        let _ = buff::handle_activate_buff_request(
            &mut h.state,
            &mut events,
            Some(&CombatCommon {
                EntityId: cur_role_nid,
                ..Default::default()
            }),
            &mut buff_pack,
            ActivateBuffRequest {
                Handle: buff_handle,
                On: true,
            },
        );
        assert!(
            !buff_pack.iter().any(|d| matches!(
                &d.Message,
                Some(CombatReceiveDataMessageOneof::CombatNotifyData(cn))
                    if matches!(
                        cn.Message,
                        Some(CombatNotifyDataMessageOneof::ActivateBuffNotify(ActivateBuffNotify { .. }))
                    )
            )),
            "Local buff authority role must not receive redundant ActivateBuffNotify echo"
        );
    }

    // 4. Duplicate doorway 145000260 vs 145750144 (Quest 145000005 node 405) cleanup + progression
    {
        h.state.player_components.quest.info.finish_quest(quest_engine::PROLOGUE_QUEST_ID);
        h.state.player_components.quest.info.world.shown_entities.clear();
        h.state.player_components.quest.info.world.hidden_entities.clear();
        append_unique_int(&mut h.state.player_components.quest.info.world.shown_entities, 145000260);
        append_unique_int(&mut h.state.player_components.quest.info.world.shown_entities, 145750144);
        let mut aq = sonoro_gamesv_fs::quest_info::ActiveQuest {
            quest_id: 145000005,
            ..Default::default()
        };
        aq.mark_node_active(405);
        h.state.player_components.quest.info.active_quests.retain(|q| q.quest_id != 145000005);
        h.state.player_components.quest.info.active_quests.push(aq);

        let mut events = EventQueue::new();
        {
            let mut qctx = h.state.quest_context(&mut events);
            quest_engine::tree::reconcile_do_interact_doorway_visibility(&mut qctx)
                .expect("reconcile active DoInteract doorway");
        }
        assert!(
            !h.state.player_components.quest.info.world.shown_entities.contains(&145000260),
            "Static door 145000260 must be hidden while Quest 145000005 node 405 (145750144) is active"
        );
        assert!(
            h.state.player_components.quest.info.world.shown_entities.contains(&145750144),
            "Active DoInteract entity 145750144 must remain shown while node 405 is active"
        );

        // Even if static door 145000260 is interacted with directly, Quest 145000005 node 405 must advance
        let _ = h.drain_push_msg_ids();
        let door_nid = {
            let scene = h.state.scene.as_mut().unwrap();
            let mut st = EntityComponentStorage::new(
                0,
                ConfigComponent {
                    camp: 0,
                    config_id: 145000260,
                    config_type: ConfigType::Level,
                    entity_type: EntityType::SceneItem,
                    state: EntityState::Default,
                },
            );
            st.position = Some(PositionComponent {
                location: [868960.0, 704170.0, 9097.0],
                rotation: [0.0; 3],
            });
            scene.spawn(st).net_id
        };
        {
            let mut qctx = h.state.quest_context(&mut events);
            let handled = quest_engine::events::on_interact_handled(&mut qctx, door_nid, 0)
                .expect("interact static doorway 145000260");
            assert!(handled, "Static doorway 145000260 interaction must succeed");
        }
        let aq_after = h.state.player_components.quest.info.find_active_quest(145000005);
        assert!(
            aq_after.is_none_or(|q| q.finished_nodes.contains(&405) && !q.active_nodes.contains(&405)),
            "Interacting with static doorway 145000260 must advance active DoInteract node 405"
        );
        assert!(
            !h.state.player_components.quest.info.world.shown_entities.contains(&145750144),
            "Temporary Quest001 doorway 145750144 must be cleaned from shown_entities after node 405 finishes"
        );
    }

    // 5. ReviveRequest emits non-zero Location + ReviveRoleInfos, and CharacterDieFail rollback auto-revives
    {
        let mut h_rev = TestHarness::new("audit_245_rev", Some(8));
        let first_tp_id = h_rev
            .state
            .assets
            .tables
            .teleporter
            .items
            .iter()
            .find(|t| t.MapId == 8 && t.TeleportEntityConfigId > 0)
            .unwrap()
            .Id;
        h_rev
            .state
            .player_components
            .map
            .info
            .unlocked_teleporters
            .push(first_tp_id);
        let cur_eid = {
            let scene = h_rev.state.scene.as_mut().unwrap();
            let mut role_attr = AttributeComponent::default();
            role_attr.set_prop(EAttributeType::LifeMax, 10000);
            role_attr.set_prop(EAttributeType::Life, 0);
            let mut st = EntityComponentStorage::new(
                0,
                ConfigComponent {
                    camp: 1,
                    config_id: 1102,
                    config_type: ConfigType::Character,
                    entity_type: EntityType::Player,
                    state: EntityState::Default,
                },
            );
            st.player_id = Some(scene.player_id);
            st.direct_control = true;
            st.attribute = Some(role_attr);
            st.dead_notified = true;
            let role_ent = scene.spawn(st);
            scene.formation_info.cur_formation = 0;
            scene.formation_info.formations[0].cur_role = 1102;
            scene.formation_info.formations[0].roles[0] = Some(FormationRole {
                role_id: 1102,
                entity_id: role_ent.net_id,
                ..Default::default()
            });
            role_ent.net_id
        };
        let _ = h_rev.drain_push_msg_ids();
        let resp = world_puzzle::handle_revive_request(&mut h_rev.state, ReviveRequest::default())
            .expect("ReviveRequest");
        assert_eq!(resp.ErrorCode, Some(ErrorCode::Success));
        let revives: Vec<PlayerReviveNotify> = h_rev.drain_decoded(PlayerReviveNotify::MSG_ID);
        assert_eq!(revives.len(), 1);
        let loc = revives[0].Location.as_ref().expect("PlayerReviveNotify must carry Location");
        assert!(
            loc.X != 0.0 || loc.Y != 0.0 || loc.Z != 0.0,
            "PlayerReviveNotify Location must never be (0, 0, 0)"
        );
        assert!(
            !revives[0].ReviveRoleInfos.is_empty(),
            "PlayerReviveNotify must populate ReviveRoleInfos"
        );
        let cur_life_after = sonoro_gamesv_logic::helpers::attributes::get_attr_value(
            h_rev
                .state
                .scene
                .as_ref()
                .unwrap()
                .entity(cur_eid)
                .unwrap()
                .attribute
                .as_ref()
                .unwrap(),
            EAttributeType::Life,
        );
        assert!(cur_life_after > 0, "ReviveRequest must restore positive HP");

        // Now test CharacterDieFail quest rollback auto-revive
        {
            let scene = h_rev.state.scene.as_mut().unwrap();
            for e in &mut scene.entities {
                if e.config.entity_type == EntityType::Player && e.config.config_type == ConfigType::Character {
                    if let Some(attr) = e.attribute.as_mut() {
                        sonoro_gamesv_logic::helpers::attributes::set_life_unconditional(attr, 0);
                    }
                }
            }
        }
        let mut aq = sonoro_gamesv_fs::quest_info::ActiveQuest {
            quest_id: 145000005,
            ..Default::default()
        };
        aq.mark_node_active(405);
        h_rev.state.player_components.quest.info.active_quests.push(aq);
        let _ = h_rev.drain_push_msg_ids();
        let mut events = EventQueue::new();
        {
            let mut qctx = h_rev.state.quest_context(&mut events);
            quest_engine::tree::rollback_quest_to_node(
                &mut qctx,
                145000005,
                0,
                FailReason::CharacterDieFail,
                false,
            )
            .expect("CharacterDieFail rollback");
        }
        let rb_revives: Vec<PlayerReviveNotify> = h_rev.drain_decoded(PlayerReviveNotify::MSG_ID);
        assert!(
            !rb_revives.is_empty(),
            "CharacterDieFail quest rollback must auto-revive wiped party with PlayerReviveNotify"
        );
        assert!(!sonoro_gamesv_logic::helpers::role::is_cur_formation_wiped(
            h_rev.state.scene.as_ref().unwrap()
        ));
    }
}

#[test]
fn audit_systemic_client_log_and_multimap_fixes() {
    use sonoro_gamesv_logic::helpers::{condition, entity_motion, quest_actions, quest_engine};
    use sonoro_gamesv_logic::helpers::quest_types::ActionCallbacks;
    use sonoro_proto::pb::{
        ApplySceneClientEntityIncIdRequest, ClientEntityInfoPbDOLLARFyOneof, ItemRewardNotify,
        MovePackageNotify, NormalItemAddNotify,
    };

    // 1. BaseInfoComponent IsClientEntityFlag handles bool, integer (0/1), and null cleanly.
    {
        let bi_int: BaseInfoComponent =
            serde_json::from_str(r#"{"IsClientEntityFlag": 1}"#).expect("int 1");
        assert_eq!(bi_int.IsClientEntityFlag, Some(true));
        let bi_zero: BaseInfoComponent =
            serde_json::from_str(r#"{"IsClientEntityFlag": 0}"#).expect("int 0");
        assert_eq!(bi_zero.IsClientEntityFlag, Some(false));
        let bi_bool: BaseInfoComponent =
            serde_json::from_str(r#"{"IsClientEntityFlag": true}"#).expect("bool true");
        assert_eq!(bi_bool.IsClientEntityFlag, Some(true));
        let bi_null: BaseInfoComponent =
            serde_json::from_str(r#"{"IsClientEntityFlag": null}"#).expect("null");
        assert_eq!(bi_null.IsClientEntityFlag, None);
    }

    // 2. ApplySceneClientEntityIncIdRequest must spawn with the exact IncId returned (no double alloc),
    //    and MovePackageNotify skips EntityType::Npc and always uses positive TimeStamp.
    {
        let mut h = TestHarness::new("audit_sys_incid_movepkg", Some(903));
        let resp = crate::network::handlers::scene::handle_apply_scene_client_entity_inc_id_request(
            &mut h.state,
            ApplySceneClientEntityIncIdRequest {
                EntityConfigId: vec![999_001_001, 999_001_002],
            },
        )
        .expect("apply inc id");
        assert_eq!(resp.ClientEntityInfo.len(), 2);
        for info in &resp.ClientEntityInfo {
            let Some(ClientEntityInfoPbDOLLARFyOneof::IncId(inc_id)) = info.DOLLARFy else {
                panic!("missing IncId in response");
            };
            let sc = h.state.scene.as_ref().unwrap();
            let stored = sc
                .find_entity_net_id_by_config_id(info.EntityConfigId)
                .expect("client entity spawned in scene");
            assert_eq!(stored, inc_id, "server net_id must match returned IncId without off-by-one");
        }

        let sc = h.state.scene.as_mut().unwrap();
        let npc_nid = sc.spawn(EntityComponentStorage::new(
            0,
            ConfigComponent {
                camp: 0,
                state: EntityState::Default,
                entity_type: EntityType::Npc,
                config_type: ConfigType::Level,
                config_id: 999_001_100,
            },
        )).net_id;
        assert!(!entity_motion::entity_supports_move_package(Some(sc), npc_nid));

        let item_nid = sc.spawn(EntityComponentStorage::new(
            0,
            ConfigComponent {
                camp: 2,
                state: EntityState::Default,
                entity_type: EntityType::SceneItem,
                config_type: ConfigType::Level,
                config_id: 999_001_101,
            },
        )).net_id;
        assert!(entity_motion::entity_supports_move_package(Some(sc), item_nid));
        let notify = entity_motion::build_move_package_notify(
            item_nid,
            [100.0, 200.0, 300.0],
            None,
            0,
            true,
        );
        assert!(notify.MovingEntities[0].MoveInfos[0].TimeStamp > 0.0);
    }

    // 3. Multi-map entity state isolation (109000000 in map 903 vs map 904) + HideGroup NotAllowHidedByTargetRange
    //    & ExcludeEntities + Reversible proximity TriggerComponent door non-persistence.
    {
        let mut h = TestHarness::new("audit_sys_multimap_hide", Some(904));
        let mut events = EventQueue::new();
        assert!(quest_actions::is_multi_map_entity(&h.state.assets, 109_000_000));
        h.state.player_components.quest.info.set_entity_state_in_map(
            903,
            109_000_000,
            "关卡.Common.状态.激活",
            true,
        );
        assert_eq!(
            h.state.player_components.quest.info.get_entity_state_in_map(
                904,
                109_000_000,
                true,
            ),
            None,
            "Map 903 state for colliding EntityId 109000000 must NOT leak into Map 904"
        );
        let mut eval_904 = condition::EvalContext::new(
            &h.state.player_components.basic,
            &h.state.player_components.echo,
            &h.state.player_components.inventory,
            &h.state.player_components.map,
            &h.state.player_components.quest,
        );
        eval_904.assets = Some(&h.state.assets);
        eval_904.progress_comp = Some(&h.state.player_components.progress);
        eval_904.role_comp = Some(&h.state.player_components.role);
        eval_904.weapon_comp = Some(&h.state.player_components.weapon);
        eval_904.scene = h.state.scene.as_ref();
        assert!(
            !condition::eval_single_inline_condition(
                &eval_904,
                &serde_json::json!({
                    "Type": "CompareEntityState",
                    "EntityId": 109_000_000,
                    "State": "关卡.Common.状态.激活"
                }),
            ),
            "CompareEntityState on Map 904 must NOT match Map 903 state"
        );

        // HideGroup WorldEntityAndLevelPlay on 904 must protect Gameplay098 (145000007, NotAllowHidedByTargetRange)
        // and ExcludeEntities.
        {
            let mut qctx = h.state.quest_context(&mut events);
            quest_actions::ensure_quest_entity_awakened(&mut qctx, 145_000_007);
            let mut excl_st = EntityComponentStorage::new(
                0,
                ConfigComponent {
                    camp: 2,
                    state: EntityState::Default,
                    entity_type: EntityType::SceneItem,
                    config_type: ConfigType::Level,
                    config_id: 161_750_603,
                },
            );
            excl_st.position = Some(PositionComponent {
                location: [-800.0, -890_200.0, -91_000.0],
                rotation: [0.0, 0.0, 0.0],
            });
            excl_st.visible = true;
            excl_st.actor_visible = true;
            qctx.scene.as_deref_mut().unwrap().spawn(excl_st);
            let hide_action = vec![serde_json::json!({
                "Name": "HideGroup",
                "Params": {
                    "GroupKey": "test_protect_group",
                    "HideConfig": {
                        "Type": "WorldEntityAndLevelPlay",
                        "HideRangeEntities": [145_750_000],
                        "ExcludeEntities": [161_750_603]
                    }
                }
            })];
            let mut cbs = ActionCallbacks::default();
            quest_actions::execute_action_list(&mut qctx, &mut cbs, 145_000_005, 1, &hide_action)
                .expect("HideGroup");
        }
        assert!(
            !h.state.player_components.quest.info.is_entity_hidden_in_map(
                904,
                145_000_007,
                quest_actions::is_multi_map_entity(&h.state.assets, 145_000_007),
            ),
            "Gameplay098 (145000007) has NotAllowHidedByTargetRange and must not be hidden"
        );
        assert!(
            !h.state.player_components.quest.info.is_entity_hidden_in_map(
                904,
                161_750_603,
                quest_actions::is_multi_map_entity(&h.state.assets, 161_750_603),
            ),
            "ExcludeEntities must not be hidden"
        );

        // Reversible proximity trigger entity (106003277 on Map 8) must NOT persist open state.
        let mut h8 = TestHarness::new("audit_sys_jin_door", Some(8));
        let reid = 106_003_277i64;
        assert!(
            quest_actions::is_reversible_proximity_trigger_entity(&h8.state.assets, 8, reid),
            "106003277 must be detected as reversible proximity trigger"
        );
        let nid = h8
            .state
            .scene
            .as_mut()
            .unwrap()
            .spawn(EntityComponentStorage::new(
                0,
                ConfigComponent {
                    camp: 2,
                    state: EntityState::Default,
                    entity_type: EntityType::SceneItem,
                    config_type: ConfigType::Level,
                    config_id: reid as i32,
                },
            ))
            .net_id;
        crate::network::handlers::world_puzzle::handle_change_entity_state_request(
            &mut h8.state,
            sonoro_proto::pb::ChangeEntityStateRequest {
                EntityId: nid as i32,
                StateTagId: 1_966_601_068, // 关卡.Common.状态.激活
            },
        )
        .expect("change state reversible trigger");
        assert!(
            h8.state
                .player_components
                .quest
                .info
                .get_entity_state_in_map(
                    8,
                    reid,
                    quest_actions::is_multi_map_entity(&h8.state.assets, reid),
                )
                .is_none(),
            "Reversible proximity trigger {reid} must not persist active state across reloads"
        );
    }

    // 4. GetItem UiType popup & AddTrialCharacter ActiveRange gating.
    {
        let mut h = TestHarness::new("audit_sys_item_trial_range", Some(903));
        let mut events = EventQueue::new();
        {
            let sc = h.state.scene.as_mut().unwrap();
            sc.instance.players.push(ScenePlayer {
                id: 1,
                group_type: 0,
                location: [0.0, 0.0, 0.0],
                rotation: [0.0, 0.0, 0.0],
            });
            sc.scene_loading_finished = true;
            sc.join_scene_pushed = true;
        }
        h.drain_count();
        {
            let mut qctx = h.state.quest_context(&mut events);
            let mut cbs = ActionCallbacks::default();
            let acts = vec![
                serde_json::json!({
                    "Name": "GetItem",
                    "Params": { "Items": [{"ItemId": 70140016, "Count": 1}], "UiType": 1 }
                }),
                serde_json::json!({
                    "Name": "AddTrialCharacter",
                    "Params": {
                        "CharacterId": 100007,
                        "CharacterGroup": [100007],
                        "ActiveRange": {
                            "CheckPoint": {"X": 50_000.0, "Y": 50_000.0, "Z": 0.0},
                            "CheckEnterRange": 1000.0,
                            "CheckLeaveRange": 2000.0
                        }
                    }
                }),
            ];
            quest_actions::execute_action_list(&mut qctx, &mut cbs, 145_000_005, 294, &acts)
                .expect("GetItem + AddTrialCharacter ActiveRange");
        }
        let item_rewards: Vec<ItemRewardNotify> = h.drain_decoded(ItemRewardNotify::MSG_ID);
        assert!(
            !item_rewards.is_empty(),
            "GetItem with UiType=1 must push ItemRewardNotify popup"
        );
        {
            let mut qctx = h.state.quest_context(&mut events);
            let mut cbs = ActionCallbacks::default();
            let acts2 = vec![serde_json::json!({
                "Name": "GetItem",
                "Params": { "Items": [{"ItemId": 70010029, "Count": 1}], "UiType": 1 }
            })];
            quest_actions::execute_action_list(&mut qctx, &mut cbs, 145_000_005, 294, &acts2)
                .expect("second GetItem UiType=1");
        }
        let add_notifies: Vec<NormalItemAddNotify> = h.drain_decoded(NormalItemAddNotify::MSG_ID);
        assert!(
            add_notifies.iter().any(|n| !n.NoTips),
            "GetItem with UiType=1 must set NoTips=false"
        );
        assert!(
            h.state.player_components.quest.info.env.trial_roles.is_empty(),
            "AddTrialCharacter outside ActiveRange must NOT grant trial character prematurely"
        );

        // Moving inside CheckEnterRange activates the trial role; moving outside CheckLeaveRange removes it.
        {
            let mut qctx = h.state.quest_context(&mut events);
            quest_actions::sync_trial_ranges_at_pos(&mut qctx, 903, [50_100.0, 50_100.0, 0.0])
                .expect("enter trial range");
        }
        assert!(
            !h.state.player_components.quest.info.env.trial_roles.is_empty(),
            "Entering ActiveRange CheckEnterRange must activate trial character"
        );
        {
            let mut qctx = h.state.quest_context(&mut events);
            quest_actions::sync_trial_ranges_at_pos(&mut qctx, 903, [60_000.0, 60_000.0, 0.0])
                .expect("leave trial range");
        }
        assert!(
            h.state.player_components.quest.info.env.trial_roles.is_empty(),
            "Leaving ActiveRange CheckLeaveRange must restore normal team"
        );
        let _: Vec<MovePackageNotify> = h.drain_decoded(MovePackageNotify::MSG_ID);
    }

    // 5. ConditionSelector latches active slot without mid-run destruction & EnterActions SetPlayerPos
    //    must not auto-complete ReachArea on the exact same enter tick.
    {
        let mut h = TestHarness::new("audit_sys_condsel_enter", Some(8));
        let mut events = EventQueue::new();
        {
            let sc = h.state.scene.as_mut().unwrap();
            sc.instance.players.push(ScenePlayer {
                id: 1,
                group_type: 0,
                location: [1000.0, 2000.0, 300.0],
                rotation: [0.0, 0.0, 0.0],
            });
            sc.scene_loading_finished = true;
            sc.join_scene_pushed = true;
        }
        // Test 145000005 Node 14 (has EnterActions SetPlayerPos(145000240) + Condition ReachArea(145000240))
        // must remain Running right after enter instead of 0ms auto-completing!
        let nodes = h.state.assets.quest_nodes.get_owner_nodes(145_000_005).unwrap();
        let node14 = nodes.iter().find(|n| n.id == 14).expect("Node 14 present").clone();
        h.state.player_components.quest.info.active_quests.push(
            sonoro_gamesv_fs::quest_info::ActiveQuest {
                quest_id: 145_000_005,
                ..Default::default()
            },
        );
        let mut steps = 0usize;
        let step_res = {
            let mut qctx = h.state.quest_context(&mut events);
            quest_engine::tree::step_node(&mut qctx, 145_000_005, &nodes, &node14, false, &mut steps)
                .expect("step node 14")
        };
        assert_eq!(
            step_res,
            quest_engine::tree::StepResult::Running,
            "ChildQuest with spatial EnterActions must stay Running on entry tick"
        );

        // Test ConditionSelector keeps an already-active slot latched even if its entry Condition flips mid-run.
        use sonoro_gamesv_data::lazy_node_store::NodeEntry;
        let sel_nodes = vec![
            NodeEntry {
                id: 1,
                parent_id: 0,
                node_type: "ConditionSelector".to_string(),
                count: 0,
                reward_id: 0,
                data: serde_json::json!({
                    "Type": "ConditionSelector",
                    "Id": 1,
                    "Slots": [{
                        "Condition": {
                            "Type": 0,
                            "Conditions": [{
                                "Type": "CompareVar",
                                "Var1": { "Source": "Global", "Name": "gate_var", "Type": "Int" },
                                "Compare": "Eq",
                                "Var2": { "Source": "Constant", "Value": 1, "Type": "Int" }
                            }]
                        },
                        "Node": { "Id": 2, "Type": "ChildQuest" }
                    }]
                }),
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
                    "Condition": { "Type": "DoInteract", "AddOptions": [] }
                }),
            },
        ];
        h.state.player_components.quest.info.set_var_int("gate_var", 1);
        h.state.player_components.quest.info.active_quests.push(
            sonoro_gamesv_fs::quest_info::ActiveQuest {
                quest_id: 9_990_001,
                ..Default::default()
            },
        );
        let mut s1 = 0usize;
        let r1 = {
            let mut qctx = h.state.quest_context(&mut events);
            quest_engine::tree::step_node(&mut qctx, 9_990_001, &sel_nodes, &sel_nodes[0], false, &mut s1)
                .expect("enter selector slot 0")
        };
        assert_eq!(r1, quest_engine::tree::StepResult::Running);
        assert!(
            h.state
                .player_components
                .quest
                .info
                .find_active_quest(9_990_001)
                .unwrap()
                .active_nodes
                .contains(&2)
        );
        // Flip gate_var away from 1 while ChildQuest 2 is running -> must stay active!
        h.state.player_components.quest.info.set_var_int("gate_var", 0);
        let mut s2 = 0usize;
        let r2 = {
            let mut qctx = h.state.quest_context(&mut events);
            quest_engine::tree::step_node(&mut qctx, 9_990_001, &sel_nodes, &sel_nodes[0], false, &mut s2)
                .expect("re-step selector after gate flips")
        };
        assert_eq!(r2, quest_engine::tree::StepResult::Running);
        assert!(
            h.state
                .player_components
                .quest
                .info
                .find_active_quest(9_990_001)
                .unwrap()
                .active_nodes
                .contains(&2),
            "ConditionSelector must latch active child without destroying it mid-run when gate flips"
        );
    }
}

#[test]
fn trigger_component_merge_inherits_exit_config_when_enabled() {
    let mut tpl_comp = Components::default();
    tpl_comp.TriggerComponent = Some(
        serde_json::from_value(serde_json::json!({
            "Disabled": false,
            "ExitConfig": { "Type": "Reset", "Actions": [{"Name": "ChangeEntityState"}] }
        }))
        .unwrap(),
    );
    let mut inst_comp = Components::default();
    inst_comp.TriggerComponent = Some(
        serde_json::from_value(serde_json::json!({ "Disabled": false })).unwrap(),
    );
    inst_comp.merge_from(&tpl_comp);
    let merged = inst_comp.TriggerComponent.as_ref().unwrap();
    assert!(
        !merged.ExitConfig.is_null(),
        "expected ExitConfig inherited from template"
    );

    let mut disabled_comp = Components::default();
    disabled_comp.TriggerComponent = Some(
        serde_json::from_value(serde_json::json!({ "Disabled": true })).unwrap(),
    );
    disabled_comp.merge_from(&tpl_comp);
    assert!(
        disabled_comp
            .TriggerComponent
            .as_ref()
            .unwrap()
            .ExitConfig
            .is_null(),
        "disabled override must not inherit template ExitConfig"
    );
}

#[test]
fn toggle_air_wall_updates_entity_state_and_shown_persistence() {
    let mut h = TestHarness::new("audit_toggle_air_wall", Some(8));
    let mut events = EventQueue::new();
    {
        let sc = h.state.scene.as_mut().unwrap();
        sc.instance.players.push(ScenePlayer {
            id: 1,
            group_type: 0,
            location: [992_513.0, 859_469.0, -230_707.0],
            rotation: [0.0, 0.0, 0.0],
        });
        sc.scene_loading_finished = true;
        sc.join_scene_pushed = true;
    }
    let mut cbs = ActionCallbacks {
        self_entity_config_id: 145_000_202,
        ..Default::default()
    };
    let open_act = serde_json::json!({
        "Name": "ToggleAirWall",
        "Params": { "Option": { "Type": "Open" } }
    });
    {
        let mut qctx = h.state.quest_context(&mut events);
        execute_action(&mut qctx, &mut cbs, 0, 0, &open_act).expect("ToggleAirWall Open");
    }
    assert_eq!(
        h.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(8, 145_000_202, false),
        Some("关卡.Common.状态.激活")
    );
    if h.state.assets.find_level_entity(8, 145_000_202).is_some() {
        assert!(
            h.state
                .player_components
                .quest
                .info
                .is_entity_shown_in_map(8, 145_000_202, false)
        );
    }
    let close_act = serde_json::json!({
        "Name": "ToggleAirWall",
        "Params": { "Option": { "Type": "Close" } }
    });
    {
        let mut qctx = h.state.quest_context(&mut events);
        execute_action(&mut qctx, &mut cbs, 0, 0, &close_act).expect("ToggleAirWall Close");
    }
    assert_eq!(
        h.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(8, 145_000_202, false),
        Some("关卡.Common.状态.常态")
    );
}

#[test]
fn continues_variable_speed_spline_derives_speed_from_total_time() {
    let h = TestHarness::new("audit_spline_total_time", Some(8));
    if h.state.assets.find_level_entity(8, 106_900_806).is_none() {
        return;
    }
    let (wps, _is_loop) =
        sonoro_gamesv_logic::helpers::entity_motion::parse_spline_waypoints(
            &h.state.assets,
            8,
            106_900_806,
        )
        .expect("spline 106900806 parsed");
    assert!(wps.len() >= 2);
    assert!(
        (wps[0].speed_cm_s - 250.0).abs() > 1.0,
        "ContinuesVariableSpeedMovement must derive speed from EntireTimePathConfig.TotalTime instead of 250.0 fallback, got {}",
        wps[0].speed_cm_s
    );
}

#[test]
fn teleport_and_same_tick_reach_area_respect_loading_and_sibling_transitions() {
    use sonoro_gamesv_data::lazy_node_store::NodeEntry;
    let mut h = TestHarness::new("audit_tp_loading_reach", Some(8));
    let initial_pos = [100.0f32, 200.0, 300.0];
    {
        let sc = h.state.scene.as_mut().unwrap();
        sc.instance.players.push(ScenePlayer {
            id: 1,
            group_type: 0,
            location: initial_pos,
            rotation: [0.0, 0.0, 0.0],
        });
        sc.pending_transition_instance_id = Some(904);
    }
    let mut events = EventQueue::new();
    let tp_act = serde_json::json!({
        "Name": "SetPlayerPos",
        "Params": {
            "TelePortConfig": {
                "Type": 0,
                "TargetPos": { "X": 9000.0, "Y": 9000.0, "Z": 500.0, "A": 0.0 }
            }
        }
    });
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        execute_action(&mut qctx, &mut cbs, 0, 0, &tp_act)
            .expect("SetPlayerPos suppressed during pending scene transition");
    }
    assert_eq!(
        h.state.scene.as_ref().unwrap().instance.players[0].location,
        initial_pos,
        "SetPlayerPos must not mutate player coords while scene transition is pending"
    );

    {
        let sc = h.state.scene.as_mut().unwrap();
        sc.pending_transition_instance_id = None;
        sc.scene_loading_finished = true;
        sc.join_scene_pushed = true;
    }
    let nodes = vec![
        NodeEntry {
            id: 1,
            parent_id: 0,
            node_type: "Sequence".to_string(),
            count: 0,
            reward_id: 0,
            data: serde_json::json!({ "Type": "Sequence", "Id": 1 }),
        },
        NodeEntry {
            id: 2,
            parent_id: 1,
            node_type: "Action".to_string(),
            count: 0,
            reward_id: 0,
            data: serde_json::json!({
                "Type": "Action",
                "Id": 2,
                "Actions": [tp_act]
            }),
        },
        NodeEntry {
            id: 3,
            parent_id: 1,
            node_type: "ChildQuest".to_string(),
            count: 0,
            reward_id: 0,
            data: serde_json::json!({
                "Type": "ChildQuest",
                "Id": 3,
                "Condition": {
                    "Type": "ReachArea",
                    "Center": { "X": 9000.0, "Y": 9000.0, "Z": 500.0 },
                    "Radius": 5000.0
                }
            }),
        },
    ];
    h.state.player_components.quest.info.active_quests.push(
        sonoro_gamesv_fs::quest_info::ActiveQuest {
            quest_id: 9_990_002,
            ..Default::default()
        },
    );
    let mut steps = 0usize;
    let res = {
        let mut qctx = h.state.quest_context(&mut events);
        quest_engine::tree::step_node(&mut qctx, 9_990_002, &nodes, &nodes[0], false, &mut steps)
            .expect("step sequence with SetPlayerPos before ReachArea")
    };
    assert_eq!(
        res,
        quest_engine::tree::StepResult::Running,
        "sibling ReachArea must stay active for 1 tick after SetPlayerPos instead of auto-completing immediately"
    );
    let aq = h
        .state
        .player_components
        .quest
        .info
        .find_active_quest(9_990_002)
        .unwrap();
    assert!(aq.active_nodes.contains(&3));
    assert!(!aq.finished_nodes.contains(&3));
}

#[test]
fn level_ai_null_states_and_range_extra_range_merge() {
    use sonoro_gamesv_data::tables::entity_components::{
        components::Components,
        extra::LevelAiComponent,
    };

    let parsed: LevelAiComponent = serde_json::from_str(
        r#"{"BtTreeAsset":"/Game/Aki/AI/AINPC/LevelAiBT/906/BT_119000007.uasset","Disabled":null,"States":null}"#,
    )
    .expect("LevelAiComponent with null States must deserialize");
    assert!(parsed.States.is_empty());

    let mut level_comps: Components = serde_json::from_str(
        r#"{"RangeComponent":{"Shape":{"Type":"Sphere","Radius":300.0},"ExtraRange":150.0}}"#,
    )
    .expect("level RangeComponent");
    let template_comps: Components = serde_json::from_str(
        r#"{"RangeComponent":{"Shape":{"Type":"Box","Size":{"X":500.0,"Y":500.0,"Z":500.0}},"ExtraRange":200.0,"Disabled":false}}"#,
    )
    .expect("template RangeComponent");
    template_comps.merge_into(&mut level_comps);
    let rc = level_comps.RangeComponent.expect("merged RangeComponent");
    assert_eq!(rc.ExtraRange, Some(150.0));
    assert_eq!(rc.Shape.as_ref().and_then(|s| s.Radius), Some(300.0));

    let mut missing_extra: Components = serde_json::from_str(r#"{"RangeComponent":{}}"#).unwrap();
    template_comps.merge_into(&mut missing_extra);
    assert_eq!(missing_extra.RangeComponent.unwrap().ExtraRange, Some(200.0));
}

#[test]
fn unlock_entity_clears_seal_and_set_var_mirrors_self_entity() {
    let mut h = TestHarness::new("unlock_and_self_var", Some(8));
    let mut events = EventQueue::new();

    h.state
        .player_components
        .quest
        .info
        .set_entity_state_in_map(8, 157_750_049, "关卡.Common.状态.封锁", false);
    h.state
        .player_components
        .quest
        .info
        .set_entity_locked_in_map(8, 157_750_049, true, false);

    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = quest_engine::action_callbacks();
        let unlock_act = serde_json::json!({
            "Name": "UnlockEntity",
            "Params": { "EntityIds": [157_750_049] }
        });
        sonoro_gamesv_logic::helpers::quest_actions::execute_action(
            &mut qctx,
            &mut cbs,
            0,
            0,
            &unlock_act,
        )
        .expect("UnlockEntity action");
    }
    assert!(
        !h.state
            .player_components
            .quest
            .info
            .is_entity_locked_in_map(8, 157_750_049, false)
    );
    assert_eq!(
        h.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(8, 157_750_049, false),
        Some("关卡.Common.状态.常态")
    );

    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = quest_engine::action_callbacks();
        cbs.self_entity_config_id = 168_800_005;
        let set_var_act = serde_json::json!({
            "Name": "SetVar",
            "Params": {
                "VarLeft": { "Name": "是否完成对话", "Source": "Self", "Type": "Boolean" },
                "VarRight": { "Source": "Constant", "Type": "Boolean", "Value": true }
            }
        });
        sonoro_gamesv_logic::helpers::quest_actions::execute_action(
            &mut qctx,
            &mut cbs,
            0,
            0,
            &set_var_act,
        )
        .expect("SetVar self entity action");
    }
    assert_eq!(
        h.state
            .player_components
            .quest
            .info
            .get_var_int("Entity:168800005:是否完成对话"),
        1
    );
}

#[test]
fn leave_dungeon_accepts_hub_906_and_compare_lift_resolves_across_maps() {
    let mut h = TestHarness::new("hub_906_and_lift_any_map", Some(2524));
    {
        let sc = h.state.scene.as_mut().unwrap();
        sc.scene_loading_finished = true;
        sc.join_scene_pushed = true;
    }
    let mut events = EventQueue::new();

    // Quest 119000000 node 116 has Condition.Type == "LeaveDungeon".
    h.state.player_components.quest.info.active_quests.push(
        sonoro_gamesv_fs::quest_info::ActiveQuest {
            quest_id: 119_000_000,
            active_nodes: vec![116],
            ..Default::default()
        },
    );
    let progressed_in_2524 = {
        let mut qctx = h.state.quest_context(&mut events);
        quest_engine::tree::recheck_pending_conditions(&mut qctx)
            .expect("recheck LeaveDungeon in dungeon 2524")
    };
    assert!(!progressed_in_2524, "LeaveDungeon must stay pending inside dungeon 2524");

    h.state.scene = Some(sonoro_gamesv_logic::scene::Scene::init(&h.state.fs, 1, 906).unwrap());
    {
        let sc = h.state.scene.as_mut().unwrap();
        sc.scene_loading_finished = true;
        sc.join_scene_pushed = true;
    }
    let progressed_in_906 = {
        let mut qctx = h.state.quest_context(&mut events);
        quest_engine::tree::recheck_pending_conditions(&mut qctx)
            .expect("recheck LeaveDungeon in hub 906")
    };
    assert!(progressed_in_906, "LeaveDungeon must complete on Lahai-Roi world hub 906");

    h.state.scene = Some(sonoro_gamesv_logic::scene::Scene::init(&h.state.fs, 1, 909).unwrap());
    {
        let sc = h.state.scene.as_mut().unwrap();
        sc.scene_loading_finished = true;
        sc.join_scene_pushed = true;
    }
    // Cross-map CompareLift for 693700122 (owned by map 906, InitialFloor = 1) while in 909.
    let lift_block = serde_json::json!({
        "Type": 0,
        "Conditions": [{
            "Type": "CompareLift",
            "EntityId": 693_700_122,
            "Location": 1,
            "Compare": "Eq",
            "IsSelf": false
        }]
    });
    let eval_ctx = h.state.eval_context();
    assert!(
        sonoro_gamesv_logic::helpers::condition::eval_inline_condition_block(
            &eval_ctx,
            &lift_block
        ),
        "CompareLift must resolve InitialFloor=1 via find_level_entity_any_map even from map 909"
    );
}

#[test]
fn extra_range_and_target_gear_merge_progression() {
    use sonoro_gamesv_data::tables::entity_components::range::{ShapeConfig, Vec3 as RangeVec3};
    use sonoro_gamesv_logic::helpers::condition::{
        is_pos_inside_range_shape, is_pos_inside_range_shape_with_extra,
    };

    // 1. Box/Sphere/Cylinder ExtraRange padding (e.g. 915000003 RangeLimiting entity 164700253).
    let box_shape = ShapeConfig {
        Type: Some("Box".to_string()),
        Size: Some(RangeVec3 {
            X: Some(6000.0),
            Y: Some(30000.0),
            Z: Some(2300.0),
        }),
        ..Default::default()
    };
    let center = [0.0, 0.0, 0.0];
    let pt_in_margin = [100.0, 100.0, -2580.4];
    assert!(
        !is_pos_inside_range_shape(pt_in_margin, center, [0.0; 3], &box_shape, 0.0, 500.0),
        "base Box check must exclude point outside Z=2300 without ExtraRange padding"
    );
    assert!(
        is_pos_inside_range_shape_with_extra(pt_in_margin, center, [0.0; 3], &box_shape, 0.0, 0.0, 500.0),
        "Box check with ExtraRange=500 must include point within 2300+500"
    );

    let mut h = TestHarness::new("extra_range_and_target_gear", Some(911));
    let mut events = EventQueue::new();

    // 2. TargetGearHitRequest on entity overriding HitBullet (683000054) must inherit template
    // CycleStates ["激活", "完成"] and advance state from "激活" -> "完成".
    h.state.player_components.quest.info.set_entity_state_in_map(
        911,
        683_000_054,
        "关卡.Common.状态.激活",
        true,
    );
    crate::network::handlers::combat_sync::handle_target_gear_hit_request(
        &mut h.state,
        &mut events,
        sonoro_proto::pb::TargetGearHitRequest {
            EntityId: 683_000_054,
            ..Default::default()
        },
    )
    .expect("target gear hit succeeds");
    assert_eq!(
        h.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(911, 683_000_054, true),
        Some("关卡.Common.状态.完成")
    );
}

#[test]
fn vehicle_teleport_dismount_and_lp_rollback_clean() {
    use sonoro_proto::PbMessage;
    use sonoro_proto::enums::{BtType, ExitVehicleType, MoveStatus};
    use sonoro_proto::pb::{
        BtGiveUpRequest, EntityRemoveNotify, LeaveLevelPlayNotify, MotorSummonAndRidePush,
        RecallTeleportToMarkIdRequest, SceneItemMoveSplineRequest, TeleportNotify,
        VehicleUpdateNotify,
    };

    let mut h = TestHarness::new("vehicle_teleport_dismount", Some(8));
    let mut events = EventQueue::new();
    let drain_raw = |h: &mut TestHarness| -> Vec<(u16, Vec<u8>)> {
        let mut out = Vec::new();
        while let Ok(frame) = h.rx.try_recv() {
            if frame.len() < 3 {
                continue;
            }
            if let Ok(msg) = crate::network::message::Message::decode(&frame[3..]) {
                out.push((msg.header.message_id(), msg.payload));
            }
        }
        out
    };

    // 1. Motorcycle summon+ride persists motor:entity_id; TeleportTransferRequest emits
    //    VehicleUpdateNotify with real EntityId & AllRole before TeleportNotify.
    let motor_inc = 888_001i64;
    crate::network::handlers::motor::handle_motor_summon_and_ride_push(
        &mut h.state,
        &mut events,
        MotorSummonAndRidePush {
            VehicleIncId: motor_inc,
            ..Default::default()
        },
    )
    .expect("motor summon push");
    assert_eq!(
        h.state
            .player_components
            .progress
            .info
            .get_key_int("motor:entity_id"),
        motor_inc
    );

    let tp_id = h
        .state
        .assets
        .tables
        .teleporter
        .items
        .iter()
        .find(|t| t.MapId == 8 && t.TeleportEntityConfigId > 0)
        .expect("map 8 teleporter")
        .Id;
    let _ = h.drain_count();
    let tp_resp = teleport::handle_teleport_transfer_request(
        &mut h.state,
        &mut events,
        TeleportTransferRequest { Id: tp_id },
    )
    .expect("map teleport from motorcycle");
    assert_eq!(tp_resp.ErrorCode, Some(ErrorCode::Success));
    let packets = drain_raw(&mut h);
    let v_idx = packets
        .iter()
        .position(|(m, _)| *m == VehicleUpdateNotify::MSG_ID)
        .expect("VehicleUpdateNotify sent on motorcycle teleport");
    let t_idx = packets
        .iter()
        .position(|(m, _)| *m == TeleportNotify::MSG_ID)
        .expect("TeleportNotify sent");
    assert!(
        v_idx < t_idx,
        "VehicleUpdateNotify must precede TeleportNotify"
    );
    let v_notify = VehicleUpdateNotify::decode(&packets[v_idx].1).unwrap();
    assert_eq!(v_notify.EntityId, motor_inc);
    assert_eq!(v_notify.SeatId, -1);
    assert_eq!(v_notify.ExitType, Some(ExitVehicleType::ExitVehicleTypeAllRole));

    // 2. SceneItemMoveSplineRequest: Stop on already-despawned entity returns Success;
    //    Moving on missing entity still returns ErrSceneEntityNotExist.
    let stop_resp = crate::network::handlers::world_puzzle::handle_scene_item_move_spline_request(
        &mut h.state,
        SceneItemMoveSplineRequest {
            EntityId: 999_223,
            SplineEntityId: 145_750_139,
            MoveStatus: Some(MoveStatus::Stop),
            ..Default::default()
        },
    )
    .expect("spline stop missing entity");
    assert_eq!(stop_resp.ErrorCode, Some(ErrorCode::Success));
    let move_resp = crate::network::handlers::world_puzzle::handle_scene_item_move_spline_request(
        &mut h.state,
        SceneItemMoveSplineRequest {
            EntityId: 999_223,
            SplineEntityId: 145_750_139,
            MoveStatus: Some(MoveStatus::Moving),
            ..Default::default()
        },
    )
    .expect("spline move missing entity");
    assert_eq!(move_resp.ErrorCode, Some(ErrorCode::ErrSceneEntityNotExist));

    // 3. LevelPlay 145750001 GiveUp while riding 145750138: runs Node 278 FinishActions
    //    (skip train -> Node 296 -> Node 3 QuestSucceed TeleportNotify), dismounts BEFORE
    //    EntityRemoveNotify without ExitType=Launch, and emits LeaveLevelPlayNotify cleanly.
    h.state
        .player_components
        .quest
        .info
        .progress
        .entered_level_plays
        .push(145_750_001);
    for done_id in [405, 2] {
        h.state
            .player_components
            .progress
            .info
            .mark_claim(&format!("lp_node:145750001:{done_id}"));
        h.state
            .player_components
            .progress
            .info
            .set_key_int(&format!("lp_act:145750001:{done_id}"), 1);
    }
    h.state
        .player_components
        .progress
        .info
        .set_key_int("lp_node:145750001:263", 1);
    h.state
        .player_components
        .progress
        .info
        .set_key_int("lp_node:145750001:278", 1);
    {
        let mut qctx = h.state.quest_context(&mut events);
        sonoro_gamesv_logic::helpers::quest_actions::ensure_quest_entity_spawned(
            &mut qctx,
            145_750_138,
        );
    }
    let train_nid = h
        .state
        .scene
        .as_mut()
        .and_then(|sc| sc.find_entity_net_id_by_config_id(145_750_138))
        .expect("train 145750138 spawned");
    if let Some(sc) = h.state.scene.as_mut()
        && let Some(st) = sc.entity_mut(train_nid)
    {
        st.vehicle = Some(sonoro_gamesv_logic::component::entity::VehicleComponent {
            occupied: true,
            ..Default::default()
        });
    }
    h.state
        .player_components
        .progress
        .info
        .set_key_int("vehicle:cur", 145_750_138);
    h.state
        .player_components
        .progress
        .info
        .set_key_int("vehicle:seat", 0);
    let _ = h.drain_count();

    let give_up_resp = crate::network::handlers::quest::handle_bt_give_up_request(
        &mut h.state,
        &mut events,
        BtGiveUpRequest {
            TreeOwnerId: 145_750_001,
            TreeIncId: sonoro_gamesv_logic::helpers::quest_types::bt_tree_inc_id(
                BtType::BtTypeLevelPlay,
                145_750_001,
            ),
            NodeId: 278,
        },
    )
    .expect("bt give up lp 145750001");
    assert_eq!(give_up_resp.ErrorId, Some(ErrorCode::Success));
    let lp_pkts = drain_raw(&mut h);
    let veh_leave_idx = lp_pkts
        .iter()
        .position(|(m, _)| *m == VehicleUpdateNotify::MSG_ID)
        .expect("VehicleUpdateNotify sent on GiveUp");
    let v_leave = VehicleUpdateNotify::decode(&lp_pkts[veh_leave_idx].1).unwrap();
    assert_eq!(v_leave.EntityId, train_nid);
    assert_eq!(v_leave.SeatId, -1);
    assert_ne!(
        v_leave.ExitType,
        Some(ExitVehicleType::ExitVehicleTypeLaunch),
        "must never exit with Launch before removal"
    );
    if let Some(rem_idx) = lp_pkts
        .iter()
        .position(|(m, _)| *m == EntityRemoveNotify::MSG_ID)
    {
        assert!(
            veh_leave_idx < rem_idx,
            "VehicleUpdateNotify must arrive before EntityRemoveNotify"
        );
    }
    assert!(
        lp_pkts
            .iter()
            .any(|(m, _)| *m == LeaveLevelPlayNotify::MSG_ID),
        "LeaveLevelPlayNotify emitted on GiveUp"
    );
    assert!(
        lp_pkts
            .iter()
            .any(|(m, _)| *m == TeleportNotify::MSG_ID),
        "Node 278 -> Node 296 -> Node 3 QuestSucceed must emit TeleportNotify to destination"
    );
    assert!(
        h.state
            .player_components
            .quest
            .info
            .completed_level_plays
            .contains(&145_750_001),
        "LevelPlay 145750001 must complete via Node 296 skip path"
    );
    assert!(
        !lp_pkts
            .iter()
            .any(|(m, _)| *m == sonoro_proto::pb::BtRollbackNotify::MSG_ID),
        "must not emit dangling BtRollbackNotify alongside LeaveLevelPlayNotify"
    );

    // 4. RecallTeleportToMarkId resolves MapMark -> TeleportNotify cleanly.
    if let Some(recall_mark) = h
        .state
        .assets
        .tables
        .map_mark
        .items
        .iter()
        .find(|m| m.MapId == 8 && m.EntityConfigId > 0)
        .map(|m| m.MarkId)
    {
        let _ = h.drain_count();
        let rec_resp =
            crate::network::handlers::region_prog::handle_recall_teleport_to_mark_id_request(
                &mut h.state,
                RecallTeleportToMarkIdRequest {
                    MarkId: recall_mark,
                },
            )
            .expect("recall mark teleport");
        assert_eq!(rec_resp.ErrorId, Some(ErrorCode::Success));
        let rec_ids = h.drain_push_msg_ids();
        assert!(
            rec_ids.contains(&TeleportNotify::MSG_ID),
            "RecallTeleportToMarkIdRequest must push TeleportNotify"
        );
    }
}

#[test]
fn audit_145_login_and_indoor_to_outdoor_sync_map_and_npcs() {
    use sonoro_gamesv_data::asset_indexes::entity_world_pos;
    use sonoro_gamesv_fs::map_info::TempTeleport;
    use sonoro_gamesv_logic::events::Event;
    use sonoro_proto::PbMessage;
    use sonoro_proto::pb::{
        ExploreLevelNotify, ExploreProgressRewardIdsNotify, JoinSceneNotify, LevelPlayInfoNotify,
        MapMarkInfoNotify, MapUnlockFieldNotify, MultiMapInfoNotify, SceneLoadingFinishRequest,
        TeleportFinishRequest, TemporaryTeleportAllInfoNotify, TreasureBoxSlotAllInfoNotify,
    };

    let mut h = TestHarness::new("audit145", None);
    let mut events = EventQueue::new();
    sonoro_gamesv_logic::handlers::weapon::ensure_role_weapons(
        &mut events,
        &h.state.fs,
        &h.state.assets,
        &mut h.state.player_components.role,
        &mut h.state.player_components.weapon,
    )
    .expect("ensure starter role weapons");

    h.state.player_components.map.info.unlocked_fogs.push(101);
    h.state
        .player_components
        .map
        .info
        .temp_teleports
        .push(TempTeleport {
            id: 77,
            pos_x: 100.0,
            pos_y: 200.0,
            pos_z: 300.0,
            ..Default::default()
        });
    h.state
        .player_components
        .progress
        .info
        .set_key_str("treasure_slots", "555");

    let outdoor_loc = h
        .state
        .assets
        .tables
        .teleporter
        .items
        .iter()
        .find(|tp| tp.MapId == 8 && tp.TeleportEntityConfigId > 0)
        .and_then(|tp| h.state.assets.find_level_entity(8, tp.TeleportEntityConfigId))
        .and_then(|lcfg| entity_world_pos(&lcfg))
        .expect("map 8 teleporter entity pos");
    let far_loc = h
        .state
        .assets
        .tables
        .teleporter
        .items
        .iter()
        .rev()
        .find(|tp| tp.MapId == 8 && tp.TeleportEntityConfigId > 0)
        .and_then(|tp| h.state.assets.find_level_entity(8, tp.TeleportEntityConfigId))
        .and_then(|lcfg| entity_world_pos(&lcfg))
        .expect("distant map 8 teleporter entity pos");

    // 1. Login PushData must push full map/explore state upfront.
    let _ = h.drain_count();
    events.enqueue(Event::PushData {
        player_id: 1,
        map_config_id: 8,
        instance_id: 8,
    });
    crate::network::connection::drain_event_queue_best_effort(&mut events, &mut h.state);
    let push_ids = h.drain_push_msg_ids();
    for expected in [
        MapMarkInfoNotify::MSG_ID,
        LevelPlayInfoNotify::MSG_ID,
        MultiMapInfoNotify::MSG_ID,
        MapUnlockFieldNotify::MSG_ID,
        TemporaryTeleportAllInfoNotify::MSG_ID,
        ExploreLevelNotify::MSG_ID,
        ExploreProgressRewardIdsNotify::MSG_ID,
        TreasureBoxSlotAllInfoNotify::MSG_ID,
    ] {
        assert!(
            push_ids.contains(&expected),
            "login PushData missing msg_id={expected}"
        );
    }

    // 2. InitialSceneJoin must embed nearby NPC/world entities in JoinSceneNotify.AoiData.Entities
    //    without flooding EntityAddNotify.
    events.enqueue(Event::InitialSceneJoin {
        player_id: 1,
        map_config_id: 8,
        instance_id: 8,
        location: Some(outdoor_loc),
        rotation: None,
        pending_flow: None,
    });
    while let Some(ev) = events.dequeue() {
        let mut rt = h.state.as_runtime(
            &mut events,
            Some(crate::network::handlers::activity::push_activity_update_notify),
        );
        sonoro_gamesv_logic::handlers::dispatch_event(&mut rt, ev)
            .expect("dispatch_event InitialSceneJoin must not error");
    }
    let mut join_entities = Vec::new();
    let mut saw_entity_add = false;
    let mut seen_ids = Vec::new();
    let mut join_decode_err = None;
    while let Ok(frame) = h.rx.try_recv() {
        if frame.len() < 3 {
            continue;
        }
        match crate::network::message::Message::decode(&frame[3..]) {
            Ok(msg) => {
                let mid = msg.header.message_id();
                seen_ids.push(mid);
                if mid == EntityAddNotify::MSG_ID {
                    saw_entity_add = true;
                } else if mid == JoinSceneNotify::MSG_ID {
                    match JoinSceneNotify::decode(&msg.payload) {
                        Ok(js) => {
                            if let Some(aoi) = js.SceneInfo.and_then(|s| s.AoiData) {
                                join_entities = aoi.Entities;
                            }
                        }
                        Err(err) => join_decode_err = Some(format!("{err:?}")),
                    }
                }
            }
            Err(_) => seen_ids.push(u16::MAX),
        }
    }
    assert!(
        !saw_entity_add,
        "InitialSceneJoin must embed initial entities in AoiData instead of emitting EntityAddNotify"
    );
    let sc_cfg_ids: Vec<i32> = h
        .state
        .scene
        .as_ref()
        .map(|s| s.entities.iter().map(|e| e.config.config_id).collect())
        .unwrap_or_default();
    let j_cfg_ids: Vec<i32> = join_entities.iter().map(|e| e.ConfigId).collect();
    assert!(
        join_entities.iter().any(|e| e.ConfigId > 0),
        "JoinSceneNotify.AoiData.Entities must contain nearby open-world entities on login; js_id={} loc={outdoor_loc:?} seen_ids={seen_ids:?} err={join_decode_err:?} j_cfg_ids={j_cfg_ids:?} sc_cfg_ids={sc_cfg_ids:?}",
        JoinSceneNotify::MSG_ID
    );

    // 3. Indoor (904) -> Outdoor (8) transfer populates outdoor AoiData + re-syncs outdoor map data.
    events.enqueue(Event::InitialSceneJoin {
        player_id: 1,
        map_config_id: 904,
        instance_id: 904,
        location: None,
        rotation: None,
        pending_flow: None,
    });
    crate::network::connection::drain_event_queue_best_effort(&mut events, &mut h.state);
    crate::network::handlers::scene::handle_scene_loading_finish_request(
        &mut h.state,
        &mut events,
        SceneLoadingFinishRequest::default(),
    )
    .expect("finish loading indoor 904");
    crate::network::connection::drain_event_queue_best_effort(&mut events, &mut h.state);
    let _ = h.drain_count();

    events.enqueue(Event::InitialSceneJoin {
        player_id: 1,
        map_config_id: 8,
        instance_id: 8,
        location: Some(outdoor_loc),
        rotation: None,
        pending_flow: None,
    });
    while let Some(ev) = events.dequeue() {
        let mut rt = h.state.as_runtime(
            &mut events,
            Some(crate::network::handlers::activity::push_activity_update_notify),
        );
        sonoro_gamesv_logic::handlers::dispatch_event(&mut rt, ev)
            .expect("dispatch_event InitialSceneJoin must not error");
    }
    let out_joins: Vec<JoinSceneNotify> = h.drain_decoded(JoinSceneNotify::MSG_ID);
    assert!(
        out_joins
            .last()
            .and_then(|j| j.SceneInfo.as_ref())
            .and_then(|s| s.AoiData.as_ref())
            .is_some_and(|a| a.Entities.iter().any(|e| e.ConfigId > 0)),
        "indoor->outdoor JoinSceneNotify must include outdoor entities"
    );
    crate::network::handlers::scene::handle_scene_loading_finish_request(
        &mut h.state,
        &mut events,
        SceneLoadingFinishRequest::default(),
    )
    .expect("finish loading outdoor 8");
    crate::network::connection::drain_event_queue_best_effort(&mut events, &mut h.state);
    let finish_ids = h.drain_push_msg_ids();
    assert!(
        finish_ids.contains(&MapMarkInfoNotify::MSG_ID)
            && finish_ids.contains(&MultiMapInfoNotify::MSG_ID)
            && finish_ids.contains(&MapUnlockFieldNotify::MSG_ID),
        "indoor->outdoor SceneLoadingFinish must refresh outdoor map data: {finish_ids:?}"
    );

    // 4. Same-map TeleportFinishRequest immediately triggers SpatialSpawnsCheck at destination.
    if let Some(sc) = h.state.scene.as_mut()
        && let Some(p) = sc.instance.players.first_mut()
    {
        p.location = far_loc;
    }
    let before_count = h.state.scene.as_ref().unwrap().entities.len();
    crate::network::handlers::teleport::handle_teleport_finish_request(
        &mut h.state,
        &mut events,
        TeleportFinishRequest::default(),
    )
    .expect("same-map TeleportFinishRequest");
    crate::network::connection::drain_event_queue_best_effort(&mut events, &mut h.state);
    let after_loc = h.state.scene.as_ref().unwrap().last_spatial_check_loc;
    assert_eq!(after_loc, far_loc);
    assert!(
        h.state.scene.as_ref().unwrap().entities.len() >= before_count.min(1),
        "scene must remain populated after same-map TeleportFinishRequest"
    );
}

#[test]
fn audit_246_pool_of_rising_double_phaom_trial_leave_and_quest_fixes() {
    use sonoro_gamesv_data::lazy_flow_store;
    use sonoro_gamesv_logic::helpers::{phantom_projector, quest_actions};
    use sonoro_proto::pb::{
        ElevatorMoveNotify, EntityRemoveNotify, RemoveSummonEntityRequest,
        SceneChangeDataLayerNotify, SceneLoadingFinishRequest, Summon3Request,
        SummonRequestInfo, Vector, WillSwitchSceneGroupNotify,
    };

    // (a) Pool of Rising (Map 903): PackId isolation, dedup, lift Floor-1 no-NaN, 100_035 preload
    let mut h = TestHarness::new("audit_246_pool", Some(903));
    let mut events = EventQueue::new();
    h.state.player_components.scene.last_scene_info.instance_id = 903;
    role_helper::repair_account_roles_and_weapons(
        &h.state.fs,
        &h.state.assets,
        h.state.scene.as_mut(),
        &mut h.state.player_components.basic,
        &mut h.state.player_components.role,
        &mut h.state.player_components.weapon,
        &mut h.state.player_components.echo,
    )
    .expect("repair default role and formation");

    for id in [317_800_000_i64, 317_800_001, 317_800_025] {
        let cfg = h
            .state
            .assets
            .find_level_entity(903, id)
            .unwrap_or_else(|| panic!("missing entity {id} in 903"));
        assert!(
            !quest_actions::entity_pack_active(&h.state.assets, 903, &cfg),
            "PackId entity {id} must be inactive in overworld Map 903"
        );
        assert!(
            quest_actions::entity_pack_active(&h.state.assets, 1549, &cfg),
            "PackId entity {id} must be active in owning Instance 1549"
        );
    }

    let pool_pos = [16.04_f32, 43_317.61, 89_019.07];
    if let Some(sc) = h.state.scene.as_mut() {
        if let Some(p) = sc.instance.players.first_mut() {
            p.location = pool_pos;
        } else {
            sc.instance.players.push(ScenePlayer {
                id: 1,
                group_type: 1,
                location: pool_pos,
                rotation: [0.0; 3],
            });
        }
    }
    scene_logic::notify_join_scene(
        None,
        &mut events,
        &h.state.fs,
        &h.state.assets,
        &mut h.state.conn,
        1,
        &mut h.state.player_components.scene,
        &h.state.player_components.basic,
        &mut h.state.player_components.role,
        &mut h.state.player_components.weapon,
        &mut h.state.player_components.motor,
        &mut h.state.player_components.echo,
        &mut h.state.player_components.inventory,
        &mut h.state.player_components.map,
        &h.state.player_components.quest,
        &h.state.player_components.progress,
        h.state.scene.as_mut().unwrap(),
        &mut h.state.buff_timers,
    )
    .expect("notify_join_scene 903");
    crate::network::handlers::scene::handle_scene_loading_finish_request(
        &mut h.state,
        &mut events,
        SceneLoadingFinishRequest::default(),
    )
    .expect("finish loading 903");
    crate::network::connection::drain_event_queue_best_effort(&mut events, &mut h.state);
    let _ = h.drain_count();

    for _ in 0..2 {
        let mut rt = h.state.as_runtime(
            &mut events,
            Some(crate::network::handlers::activity::push_activity_update_notify),
        );
        sonoro_gamesv_logic::handlers::dispatch_event(&mut rt, Event::SpatialSpawnsCheck { player_id: 1 })
            .expect("SpatialSpawnsCheck 903");
    }

    let lift_net_id = {
        let sc = h.state.scene.as_ref().expect("scene");
        for blocked_id in [317_800_000_i32, 317_800_001, 317_800_025] {
            assert!(
                !sc.entities.iter().any(|e| e.config.config_id == blocked_id),
                "PackId entity {blocked_id} must not spawn in Map 903"
            );
        }
        assert_eq!(
            sc.entities
                .iter()
                .filter(|e| e.config.config_id == 109_750_109)
                .count(),
            1,
            "Gameplay098 109750109 must spawn once without duplicate"
        );
        let lift = sc
            .entities
            .iter()
            .find(|e| e.config.config_id == 161_750_603)
            .expect("Pool of Rising lift 161750603 must spawn");
        assert_eq!(
            lift.world_item.lift.as_ref().map(|l| l.location),
            Some(1),
            "Pool of Rising lift must initialize at floor 1"
        );
        assert!(
            sc.entities.iter().any(|e| {
                e.config.entity_type == EntityType::Player
                    && e.player_id == Some(1)
                    && e.passive_ga_skill
                        .as_ref()
                        .is_some_and(|p| p.skill_component_pb.iter().any(|s| s.SkillId == 100_035))
            }),
            "role entity must preload passive skill 100_035 (LEAVE_VEHICLE_BOUNCE_SKILL_ID)"
        );
        lift.net_id
    };
    let elev_moves: Vec<ElevatorMoveNotify> = h.drain_decoded(ElevatorMoveNotify::MSG_ID);
    assert!(
        !elev_moves
            .iter()
            .any(|m| m.EntityId == lift_net_id && m.Location == 1),
        "must not emit redundant Floor-1 ElevatorMoveNotify for lift {lift_net_id}: {elev_moves:?}"
    );

    // (b) Double Phaom: Quest 145000005 Flow 5 State 2 pre-awakes dummy 145750268 only, not 145750026
    let flow_5_2 = h
        .state
        .assets
        .flow_states
        .get_flow_state("剧情_2_2_阿维纽林主线", 5, 2)
        .expect("read flow 5:2")
        .expect("missing flow 5:2");
    let mut initial_awake = Vec::new();
    lazy_flow_store::collect_initial_awake_entity_ids(&flow_5_2, &mut initial_awake);
    assert!(
        initial_awake.contains(&145_750_268),
        "expected dummy 145750268 in initial awake list: {initial_awake:?}"
    );
    assert!(
        !initial_awake.contains(&145_750_026),
        "post-cutscene Phaom 145750026 must NOT be pre-awakened before ShowTalk: {initial_awake:?}"
    );

    // (c) Double Phantom Summon: Summon3Request.IsVisible + RemoveSummonEntityRequest owner mismatch + concomitant guard
    let (role_net_id, player_net_id, concomitant_ids) = {
        let sc = h.state.scene.as_ref().expect("scene");
        let role_ent = sc
            .entities
            .iter()
            .find(|e| e.config.entity_type == EntityType::Player && e.player_id == Some(1))
            .expect("role entity");
        let player_ent = sc
            .entities
            .iter()
            .find(|e| e.config.entity_type == EntityType::PlayerEntity && e.player_id == Some(1))
            .expect("player entity");
        let cids: Vec<i64> = role_ent
            .concomitant
            .as_ref()
            .map(|c| {
                c.vision_entity_id
                    .iter()
                    .chain(c.custom_entity_ids.iter())
                    .copied()
                    .collect()
            })
            .unwrap_or_default();
        (role_ent.net_id, player_ent.net_id, cids)
    };
    let monster_id = h
        .state
        .assets
        .tables
        .calabash_develop_reward
        .items
        .iter()
        .find(|r| phantom_projector::is_unlocked_monster(&h.state.assets, r.MonsterId))
        .map(|r| r.MonsterId)
        .expect("at least one unlocked projector monster");
    for (sid, vis) in [(900_000_001_i64, false), (900_000_002_i64, true)] {
        let resp = crate::network::handlers::explore::handle_summon3_request(
            &mut h.state,
            Summon3Request {
                SummonerEntityId: role_net_id,
                SummonInfo: Some(SummonRequestInfo {
                    SummonEntityId: sid,
                    SkillId: 0,
                    SummonConfigId: monster_id,
                    Pos: Some(Vector {
                        X: pool_pos[0],
                        Y: pool_pos[1],
                        Z: pool_pos[2],
                    }),
                    Rot: None,
                    IsVisible: vis,
                }),
            },
        )
        .expect("Summon3Request");
        assert_eq!(resp.ErrorCode, Some(ErrorCode::Success), "summon {sid}");
    }
    {
        let sc = h.state.scene.as_ref().expect("scene");
        assert!(!sc.entity(900_000_001).expect("900000001").actor_visible);
        assert!(sc.entity(900_000_002).expect("900000002").actor_visible);
    }
    let mut rm_ids = vec![900_000_001_i64];
    rm_ids.extend_from_slice(&concomitant_ids);
    let rm_resp = crate::network::handlers::explore::handle_remove_summon_entity_request(
        &mut h.state,
        RemoveSummonEntityRequest {
            SummonerId: player_net_id,
            SkillId: 0,
            RemoveType: None,
            RemoveENtityIds: rm_ids,
        },
    )
    .expect("RemoveSummonEntityRequest");
    assert_eq!(rm_resp.ErrorCode, Some(ErrorCode::Success));
    {
        let sc = h.state.scene.as_ref().expect("scene");
        assert!(
            sc.entity(900_000_001).is_none(),
            "old phantom summon must be removed even when SummonerId is PlayerEntity"
        );
        assert!(
            sc.entity(900_000_002).is_some(),
            "active phantom summon must stay"
        );
        for cid in &concomitant_ids {
            assert!(
                sc.entity(*cid).is_some(),
                "role concomitant entity {cid} must never be removed by RemoveSummonEntityRequest"
            );
        }
    }

    // (d) Trial Resonator leave WillSwitchSceneGroupNotify ordering & DataLayer transition safety/idempotency
    let _ = h.drain_count();
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        let add_acts = vec![serde_json::json!({
            "Name": "AddTrialCharacter",
            "Params": {
                "CharacterId": 100007,
                "CharacterGroup": [100007],
                "CreateTempTeam": true
            }
        })];
        execute_action_list(&mut qctx, &mut cbs, 145_000_005, 1, &add_acts)
            .expect("AddTrialCharacter");
    }
    let _ = h.drain_count();
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        let rem_acts = vec![serde_json::json!({
            "Name": "RemoveTrialCharacter",
            "Params": {
                "CharacterId": 100007,
                "CharacterGroup": [100007]
            }
        })];
        execute_action_list(&mut qctx, &mut cbs, 145_000_005, 2, &rem_acts)
            .expect("RemoveTrialCharacter");
    }
    let trial_leave_ids = h.drain_push_msg_ids();
    let will_pos = trial_leave_ids
        .iter()
        .position(|&id| id == WillSwitchSceneGroupNotify::MSG_ID)
        .expect("WillSwitchSceneGroupNotify must be emitted before removing trial role");
    let rem_pos = trial_leave_ids
        .iter()
        .position(|&id| id == EntityRemoveNotify::MSG_ID)
        .expect("EntityRemoveNotify must be emitted when trial role leaves team");
    assert!(
        will_pos < rem_pos,
        "WillSwitchSceneGroupNotify must precede EntityRemoveNotify: {trial_leave_ids:?}"
    );

    if let Some(sc) = h.state.scene.as_mut() {
        sc.scene_loading_finished = false;
    }
    {
        let mut qctx = h.state.quest_context(&mut events);
        quest_actions::apply_data_layer_change(&mut qctx, &[999_111], &[])
            .expect("apply_data_layer_change during transition");
    }
    let dl_during_load: Vec<SceneChangeDataLayerNotify> =
        h.drain_decoded(SceneChangeDataLayerNotify::MSG_ID);
    assert!(
        dl_during_load.is_empty(),
        "must suppress SceneChangeDataLayerNotify while scene is loading/transitioning"
    );
    assert!(
        h.state
            .player_components
            .quest
            .info
            .world
            .loaded_datalayers
            .contains(&999_111),
        "loaded_datalayers must still persist during transition"
    );

    if let Some(sc) = h.state.scene.as_mut() {
        sc.scene_loading_finished = true;
        sc.deferred_join_sync_pending = false;
    }
    {
        let mut qctx = h.state.quest_context(&mut events);
        quest_actions::apply_data_layer_change(&mut qctx, &[999_111], &[])
            .expect("idempotent apply_data_layer_change");
    }
    let dl_idempotent: Vec<SceneChangeDataLayerNotify> =
        h.drain_decoded(SceneChangeDataLayerNotify::MSG_ID);
    assert!(
        dl_idempotent.is_empty(),
        "re-applying already loaded data layer must not re-emit SceneChangeDataLayerNotify"
    );
    {
        let mut qctx = h.state.quest_context(&mut events);
        quest_actions::apply_data_layer_change(&mut qctx, &[999_222], &[])
            .expect("fresh apply_data_layer_change");
    }
    let dl_fresh: Vec<SceneChangeDataLayerNotify> =
        h.drain_decoded(SceneChangeDataLayerNotify::MSG_ID);
    assert_eq!(dl_fresh.len(), 1);
    assert_eq!(dl_fresh[0].LoadDataLayers, vec![999_222]);
}

#[test]
fn audit_247_quest_camera_phaom_rollback_trial_stashing_and_log_fixes() {
    use sonoro_gamesv_data::asset_indexes::entity_world_pos;
    use sonoro_gamesv_fs::quest_info::ActiveQuest;
    use sonoro_gamesv_logic::component::entity::small::NpcDriveVehicleComponent;
    use sonoro_gamesv_logic::helpers::{entity_motion, quest_actions};
    use sonoro_proto::enums::{FailReason, MoveStatus};
    use sonoro_proto::pb::{
        EntityRemoveNotify, LevelEventNotify, MovePackagePush, MoveReplaySample,
        MoveSplineStatusNotify, MovingEntityData, PlayerAccessRangeRequest,
        SceneLoadingFinishRequest, Vector, VehicleFinishRequest, VehicleUpdateEntityNotify,
        VehicleUpdateNotify, WillSwitchSceneGroupNotify,
    };

    let mut h = TestHarness::new("audit_247_regression", Some(903));
    let mut events = EventQueue::new();
    h.state.player_components.scene.last_scene_info.instance_id = 903;
    role_helper::repair_account_roles_and_weapons(
        &h.state.fs,
        &h.state.assets,
        h.state.scene.as_mut(),
        &mut h.state.player_components.basic,
        &mut h.state.player_components.role,
        &mut h.state.player_components.weapon,
        &mut h.state.player_components.echo,
    )
    .expect("repair default role");

    let range_pos = entity_world_pos(
        &h.state
            .assets
            .find_level_entity(903, 145_750_135)
            .expect("missing range entity 145750135 in Map 903"),
    )
    .expect("range entity 145750135 world pos");
    if let Some(sc) = h.state.scene.as_mut() {
        if let Some(p) = sc.instance.players.first_mut() {
            p.location = range_pos;
        } else {
            sc.instance.players.push(ScenePlayer {
                id: 1,
                group_type: 1,
                location: range_pos,
                rotation: [0.0; 3],
            });
        }
    }

    scene_logic::notify_join_scene(
        None,
        &mut events,
        &h.state.fs,
        &h.state.assets,
        &mut h.state.conn,
        1,
        &mut h.state.player_components.scene,
        &h.state.player_components.basic,
        &mut h.state.player_components.role,
        &mut h.state.player_components.weapon,
        &mut h.state.player_components.motor,
        &mut h.state.player_components.echo,
        &mut h.state.player_components.inventory,
        &mut h.state.player_components.map,
        &h.state.player_components.quest,
        &h.state.player_components.progress,
        h.state.scene.as_mut().unwrap(),
        &mut h.state.buff_timers,
    )
    .expect("notify_join_scene 903");
    scene::handle_scene_loading_finish_request(
        &mut h.state,
        &mut events,
        SceneLoadingFinishRequest::default(),
    )
    .expect("scene loading finish");
    crate::network::connection::drain_event_queue_best_effort(&mut events, &mut h.state);
    let _ = h.drain_count();

    // 1. Flow 5,2 post-boundary pre-spawn hidden -> awake / interrupt cleanup
    {
        let mut qctx = h.state.quest_context(&mut events);
        quest_engine::triggers::prepare_flow_state_entities(
            &mut qctx,
            "剧情_2_2_阿维纽林主线",
            5,
            2,
        );
    }
    let boat_net_id = {
        let sc = h.state.scene.as_ref().unwrap();
        assert!(
            sc.flow_deferred_awake_ids.contains(&145_750_026),
            "post-boundary 145750026 must be tracked in flow_deferred_awake_ids"
        );
        let boat = sc
            .entities
            .iter()
            .find(|e| e.config.config_id == 145_750_026)
            .expect("145750026 pre-spawned hidden");
        assert!(!boat.visible && !boat.actor_visible);
        assert!(
            !h.state
                .player_components
                .quest
                .info
                .is_entity_hidden_in_map(903, 145_750_026, true),
            "hidden pre-spawn must not blacklist 145750026 in hidden_entities"
        );
        boat.net_id
    };
    let _ = h.drain_count();

    // Case A: Awake flips visible & clears flow_deferred_awake_ids
    {
        let mut qctx = h.state.quest_context(&mut events);
        quest_actions::ensure_quest_entity_awakened(&mut qctx, 145_750_026);
        quest_actions::send_quest_entity_visibility(&mut qctx, &[145_750_026], true)
            .expect("reveal awakened boat");
    }
    {
        let sc = h.state.scene.as_ref().unwrap();
        let boat = sc.entity(boat_net_id).expect("boat stays spawned");
        assert!(boat.visible && boat.actor_visible);
        assert!(!sc.flow_deferred_awake_ids.contains(&145_750_026));
    }

    // 2. Vehicle occupancy (even if storage.vehicle == None) + MovePackagePush + VehicleFinishRequest + PlayerAccessRange camera restore
    if let Some(sc) = h.state.scene.as_mut()
        && let Some(boat) = sc.entity_mut(boat_net_id)
    {
        boat.vehicle = None;
        if boat.position.is_none() {
            boat.position = Some(PositionComponent {
                location: range_pos,
                rotation: [0.0; 3],
            });
        }
    }
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        let enter_act: Value = serde_json::from_str(
            r#"{"Name":"VehicleEnter","Params":{"VehicleEntityId":145750026,"Seat":0}}"#,
        )
        .unwrap();
        execute_action(&mut qctx, &mut cbs, 145_000_005, 365, &enter_act)
            .expect("VehicleEnter 145750026");
    }
    assert!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .entity(boat_net_id)
            .unwrap()
            .vehicle
            .is_some_and(|v| v.occupied),
        "VehicleEnter must set occupied = true on boat 145750026"
    );
    let moved_boat_pos = [range_pos[0] + 50.0, range_pos[1] - 40.0, range_pos[2]];
    scene::handle_move_package_push(
        &mut h.state,
        &mut events,
        MovePackagePush {
            MovingEntities: vec![MovingEntityData {
                EntityId: boat_net_id,
                MoveInfos: vec![MoveReplaySample {
                    Location: Some(Vector {
                        X: moved_boat_pos[0],
                        Y: moved_boat_pos[1],
                        Z: moved_boat_pos[2],
                    }),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        },
    )
    .expect("boat MovePackagePush");
    assert_eq!(
        h.state.scene.as_ref().unwrap().instance.players[0].location,
        moved_boat_pos,
        "player location must track occupied vehicle MovePackagePush"
    );

    // Ensure range entity 145750135 is spawned, activate node 364, and test PlayerAccessRange(RangeLeave)
    {
        let mut qctx = h.state.quest_context(&mut events);
        quest_actions::ensure_quest_entity_spawned(&mut qctx, 145_750_135);
    }
    let range_net_id = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(145_750_135)
        .expect("range entity 145750135 spawned");
    h.state.player_components.quest.info.active_quests.push(ActiveQuest {
        quest_id: 145_000_005,
        finished_nodes: vec![67],
        active_nodes: vec![364],
        ..Default::default()
    });
    let _ = h.drain_count();
    map::handle_player_access_range_request(
        &mut h.state,
        &mut events,
        PlayerAccessRangeRequest {
            RangeEntityId: range_net_id,
            AccessRangeType: Some(AccessRangeType::RangeLeave),
        },
    )
    .expect("PlayerAccessRange RangeLeave");
    assert_eq!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .player_reported_range_state
            .get(&145_750_135),
        Some(&false),
        "RangeLeave must record authoritative player_reported_range_state"
    );
    assert!(
        h.state
            .player_components
            .quest
            .info
            .find_active_quest(145_000_005)
            .is_some_and(|aq| aq.finished_nodes.contains(&364)),
        "ChildQuest 364 (CheckInRange InRange=false -> RestorePlayerCameraAdjustment) must finish on RangeLeave"
    );
    assert!(
        !h.drain_decoded::<LevelEventNotify>(LevelEventNotify::MSG_ID)
            .is_empty(),
        "finishing ChildQuest 364 must push LevelEventNotify (RestorePlayerCameraAdjustment)"
    );

    // VehicleFinishRequest acknowledges enter-perform without dismounting or pushing VehicleUpdateNotify
    let _ = h.drain_count();
    let finish_resp = scene::handle_vehicle_finish_request(
        &mut h.state,
        VehicleFinishRequest {
            EntityId: boat_net_id,
        },
    )
    .expect("VehicleFinishRequest");
    assert_eq!(finish_resp.ErrorCode, Some(ErrorCode::Success));
    let finish_v: Vec<VehicleUpdateNotify> = h.drain_decoded(VehicleUpdateNotify::MSG_ID);
    assert!(
        finish_v.is_empty(),
        "VehicleFinishRequest must not push VehicleUpdateNotify dismount: {finish_v:?}"
    );
    assert_eq!(
        h.state
            .player_components
            .progress
            .info
            .get_key_int("vehicle:cur"),
        145_750_026,
        "VehicleFinishRequest must preserve vehicle:cur"
    );
    assert!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .entity(boat_net_id)
            .unwrap()
            .vehicle
            .is_some_and(|v| v.occupied),
        "VehicleFinishRequest must keep boat occupied = true"
    );

    // 3. entity_has_state_tag persisted authority & BtRollback cleanup (NPC passenger + occupied boat + Phaom)
    let npc_net_id = {
        let mut qctx = h.state.quest_context(&mut events);
        quest_actions::ensure_quest_entity_awakened(&mut qctx, 145_750_091);
        let sc = qctx.scene.as_deref_mut().unwrap();
        let active_id =
            gameplay_tags::id_from_name(&qctx.assets.tables.gameplay_tag_remap, "关卡.Common.状态.激活")
                .unwrap();
        if let Some(boat) = sc.entity_mut(boat_net_id) {
            boat.vehicle.get_or_insert_with(Default::default).occupied = true;
            let tags = boat.tag.get_or_insert_with(Default::default);
            tags.entity_common_tags.push(active_id);
            tags.set_tag_count(active_id, 1);
        }
        let npc_net_id = sc
            .find_entity_net_id_by_config_id(145_750_091)
            .expect("145750091 spawned");
        if let Some(npc) = sc.entity_mut(npc_net_id) {
            npc.npc_drive_vehicle = Some(NpcDriveVehicleComponent {
                vehicle_entity_id: boat_net_id,
                seat: 1,
            });
        }
        qctx.progress_comp
            .as_deref_mut()
            .unwrap()
            .info
            .set_key_int("vehicle:cur", 145_750_026);
        qctx.quest_comp.info.set_entity_state_in_map(
            903,
            145_750_026,
            "关卡.Common.状态.常态",
            true,
        );
        assert!(
            quest_engine::tree::entity_has_state_tag(&qctx, 145_750_026, "关卡.Common.状态.常态"),
            "persisted 常态 must be authoritative"
        );
        assert!(
            !quest_engine::tree::entity_has_state_tag(&qctx, 145_750_026, "关卡.Common.状态.激活"),
            "persisted 常态 must override stale 激活 tag"
        );
        npc_net_id
    };
    if let Some(aq) = h.state.player_components.quest.info.find_active_quest_mut(145_000_005) {
        aq.finished_nodes.push(611);
        aq.active_nodes.push(365);
    }
    let _ = h.drain_count();
    {
        let mut qctx = h.state.quest_context(&mut events);
        quest_engine::tree::rollback_quest_to_node(
            &mut qctx,
            145_000_005,
            365,
            FailReason::DefaultFail,
            false,
        )
        .expect("rollback_quest_to_node 365");
    }
    let mut npc_veh_updates: Vec<VehicleUpdateEntityNotify> = Vec::new();
    let mut rb_removals: Vec<EntityRemoveNotify> = Vec::new();
    while let Ok(frame) = h.rx.try_recv() {
        if frame.len() < 3 {
            continue;
        }
        if let Ok(msg) = crate::network::message::Message::decode(&frame[3..]) {
            let mid = msg.header.message_id();
            if mid == VehicleUpdateEntityNotify::MSG_ID
                && let Ok(n) = <VehicleUpdateEntityNotify as sonoro_proto::PbMessage>::decode(&msg.payload)
            {
                npc_veh_updates.push(n);
            } else if mid == EntityRemoveNotify::MSG_ID
                && let Ok(r) = <EntityRemoveNotify as sonoro_proto::PbMessage>::decode(&msg.payload)
            {
                rb_removals.push(r);
            }
        }
    }
    assert!(
        npc_veh_updates
            .iter()
            .any(|u| !u.IsEntering && u.EntityId == npc_net_id && u.VehicleCreatureId == 0 && u.Seat == -1),
        "BtRollback must detach NPC passengers from occupied boat: {npc_veh_updates:?}"
    );
    assert_eq!(
        h.state
            .player_components
            .progress
            .info
            .get_key_int("vehicle:cur"),
        0,
        "BtRollback must dismount occupied player vehicle"
    );
    assert!(
        rb_removals
            .iter()
            .flat_map(|r| r.RemoveInfos.iter())
            .any(|i| i.EntityId == boat_net_id),
        "BtRollback must despawn rolled-back boat 145750026"
    );
    {
        let qi = &h.state.player_components.quest.info;
        assert!(
            !qi.is_entity_shown_in_map(903, 145_750_026, true)
                && !qi.is_entity_hidden_in_map(903, 145_750_026, true),
            "145750026 shown cleared without blacklisting"
        );
        assert!(
            !qi.is_entity_shown_in_map(903, 145_750_091, true)
                && !qi.is_entity_hidden_in_map(903, 145_750_091, true),
            "145750091 shown cleared without blacklisting"
        );
    }

    // Case B: Flow interrupt before AwakeEntity removes post-boundary pre-spawned boat cleanly
    {
        let mut qctx = h.state.quest_context(&mut events);
        qctx.scene
            .as_deref_mut()
            .unwrap()
            .set_active_flow(99, 145_000_005, 365, "剧情_2_2_阿维纽林主线", 5, 2);
        quest_engine::triggers::prepare_flow_state_entities(
            &mut qctx,
            "剧情_2_2_阿维纽林主线",
            5,
            2,
        );
        let _ = quest_engine::interrupt_active_flow_for_bt(
            &mut qctx,
            BtType::BtTypeQuest,
            145_000_005,
        );
    }
    let flow_interrupt_rems: Vec<EntityRemoveNotify> = h.drain_decoded(EntityRemoveNotify::MSG_ID);
    assert!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .find_entity_net_id_by_config_id(145_750_026)
            .is_none(),
        "interrupting flow before AwakeEntity must remove unawakened pre-spawned boat"
    );
    assert!(
        !flow_interrupt_rems.is_empty(),
        "interrupting flow must emit EntityRemoveNotify for unawakened entity"
    );
    assert!(
        !h.state
            .player_components
            .quest
            .info
            .is_entity_hidden_in_map(903, 145_750_026, true),
        "interrupting flow must not blacklist 145750026"
    );

    // 4. Fast Trial Resonator Enter/Leave: owned role stashing preserves exact net_id with zero cold despawn/respawn
    let owned_snapshot: Vec<(i32, i64)> = {
        let sc = h.state.scene.as_ref().unwrap();
        let cur_idx = sc.formation_info.cur_formation as usize;
        sc.formation_info.formations[cur_idx]
            .roles
            .iter()
            .flatten()
            .map(|r| (r.role_id, r.entity_id))
            .collect()
    };
    assert!(!owned_snapshot.is_empty(), "expected at least one owned role in formation");
    let _ = h.drain_count();
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        let add_acts = vec![serde_json::json!({
            "Name": "AddTrialCharacter",
            "Params": {
                "CharacterId": 100007,
                "CharacterGroup": [100007],
                "CreateTempTeam": true
            }
        })];
        execute_action_list(&mut qctx, &mut cbs, 145_000_005, 1, &add_acts)
            .expect("AddTrialCharacter");
    }
    let enter_rems: Vec<EntityRemoveNotify> = h.drain_decoded(EntityRemoveNotify::MSG_ID);
    for &(rid, old_nid) in &owned_snapshot {
        assert_eq!(
            h.state.scene.as_ref().unwrap().stashed_role_entities.get(&rid),
            Some(&old_nid),
            "owned role {rid} must be stashed with net_id {old_nid}"
        );
        let ent = h.state.scene.as_ref().unwrap().entity(old_nid).expect("stashed role stays in scene");
        assert!(!ent.visible && !ent.actor_visible);
        assert!(
            !enter_rems
                .iter()
                .flat_map(|r| r.RemoveInfos.iter())
                .any(|info| info.EntityId == old_nid),
            "must not emit EntityRemoveNotify for stashed owned role {rid}"
        );
    }
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        let rem_acts = vec![serde_json::json!({
            "Name": "RemoveTrialCharacter",
            "Params": {
                "CharacterId": 100007,
                "CharacterGroup": [100007]
            }
        })];
        execute_action_list(&mut qctx, &mut cbs, 145_000_005, 2, &rem_acts)
            .expect("RemoveTrialCharacter");
    }
    let leave_msgs = {
        let mut will_idx = None;
        let mut rem_idx = None;
        let mut add_ids = Vec::new();
        let mut idx = 0usize;
        while let Ok(frame) = h.rx.try_recv() {
            if frame.len() < 3 {
                continue;
            }
            if let Ok(msg) = crate::network::message::Message::decode(&frame[3..])
                && matches!(msg.header, crate::network::message::Header::Push(_))
            {
                let mid = msg.header.message_id();
                if mid == WillSwitchSceneGroupNotify::MSG_ID && will_idx.is_none() {
                    will_idx = Some(idx);
                } else if mid == EntityRemoveNotify::MSG_ID && rem_idx.is_none() {
                    rem_idx = Some(idx);
                } else if mid == EntityAddNotify::MSG_ID
                    && let Ok(add) = <EntityAddNotify as sonoro_proto::PbMessage>::decode(&msg.payload)
                {
                    add_ids.extend(add.EntityPbs.iter().map(|e| e.Id));
                }
                idx += 1;
            }
        }
        (will_idx, rem_idx, add_ids)
    };
    assert!(
        leave_msgs.0.is_some() && leave_msgs.1.is_some() && leave_msgs.0 < leave_msgs.1,
        "WillSwitchSceneGroupNotify must precede trial EntityRemoveNotify: {:?}",
        (leave_msgs.0, leave_msgs.1)
    );
    for &(rid, old_nid) in &owned_snapshot {
        let sc = h.state.scene.as_ref().unwrap();
        let cur_idx = sc.formation_info.cur_formation as usize;
        let cur_nid = sc.formation_info.formations[cur_idx]
            .roles
            .iter()
            .flatten()
            .find(|r| r.role_id == rid)
            .map(|r| r.entity_id);
        assert_eq!(cur_nid, Some(old_nid), "owned role {rid} must reuse stashed net_id {old_nid}");
        assert!(
            !h.state.scene.as_ref().unwrap().stashed_role_entities.contains_key(&rid),
            "unstashed owned role {rid} must leave stashed_role_entities"
        );
        assert!(
            !leave_msgs.2.contains(&old_nid),
            "must not emit EntityAddNotify for reused stashed owned role {rid}"
        );
    }

    // 5. notify_join_scene: clears stashed_role_entities & player_reported_range_state,
    //    and emits JoinSceneNotify strictly before MoveSplineStatusNotify
    h.state
        .player_components
        .quest
        .info
        .set_entity_shown_in_map(903, 145_750_135, true);
    entity_motion::set_scoped_progress_int(
        &mut h.state.player_components.progress.info,
        Some(&h.state.assets),
        903,
        "scene_item_spline_active",
        145_750_135,
        "",
        1,
    );
    entity_motion::set_scoped_progress_int(
        &mut h.state.player_components.progress.info,
        Some(&h.state.assets),
        903,
        "scene_item_spline_status",
        145_750_135,
        "",
        i64::from(MoveStatus::Moving.to_i32()),
    );
    entity_motion::set_scoped_progress_int(
        &mut h.state.player_components.progress.info,
        Some(&h.state.assets),
        903,
        "scene_item_spline_cfg",
        145_750_135,
        "",
        123,
    );
    if let Some(sc) = h.state.scene.as_mut() {
        sc.stashed_role_entities.insert(9999, 8888);
        sc.player_reported_range_state.insert(145_750_135, true);
    }
    let _ = h.drain_count();
    scene_logic::notify_join_scene(
        None,
        &mut events,
        &h.state.fs,
        &h.state.assets,
        &mut h.state.conn,
        1,
        &mut h.state.player_components.scene,
        &h.state.player_components.basic,
        &mut h.state.player_components.role,
        &mut h.state.player_components.weapon,
        &mut h.state.player_components.motor,
        &mut h.state.player_components.echo,
        &mut h.state.player_components.inventory,
        &mut h.state.player_components.map,
        &h.state.player_components.quest,
        &h.state.player_components.progress,
        h.state.scene.as_mut().unwrap(),
        &mut h.state.buff_timers,
    )
    .expect("re-join scene with move_spline");
    assert!(
        h.state.scene.as_ref().unwrap().player_reported_range_state.is_empty(),
        "notify_join_scene must clear player_reported_range_state"
    );
    assert!(
        h.state.scene.as_ref().unwrap().stashed_role_entities.is_empty(),
        "notify_join_scene must clear stashed_role_entities"
    );
    let join_push_ids = h.drain_push_msg_ids();
    let join_idx = join_push_ids
        .iter()
        .position(|&m| m == JoinSceneNotify::MSG_ID)
        .expect("JoinSceneNotify emitted");
    let spline_idx = join_push_ids
        .iter()
        .position(|&m| m == MoveSplineStatusNotify::MSG_ID)
        .expect("MoveSplineStatusNotify emitted for active spline entity");
    assert!(
        join_idx < spline_idx,
        "JoinSceneNotify must precede MoveSplineStatusNotify: {join_push_ids:?}"
    );
}

#[test]
fn audit_260_client_compat_and_permanent_events() {
    use sonoro_gamesv_logic::helpers::{client_compat, phantom_projector};
    use sonoro_proto::enums::{ActivityOpenType, SkinRewardActivityRewardState};
    use sonoro_proto::pb::{
        AchievementInfoRequest, ActivityDataDataOneof, MonsterDetectionInfoRequest,
        PlayerHeadDataRequest, PlayerTitleRequest, SkinRewardInfoUpdateNotify, SkinRewardRequest,
        SlashAndTowerInfoRequest,
    };

    let mut h = TestHarness::new("audit_260_compat_perm_events", Some(8));
    let pid = h.state.player_id;
    struct CompatGuard(i32);
    impl Drop for CompatGuard {
        fn drop(&mut self) {
            sonoro_gamesv_logic::helpers::client_compat::clear_player_compat(self.0);
        }
    }
    let _guard = CompatGuard(pid);

    h.state
        .player_components
        .quest
        .info
        .finish_quest(quest_engine::PROLOGUE_QUEST_ID);
    h.state.player_components.basic.info.attributes.level = 36;
    h.state.player_components.quest.info.unlock_system(10053);

    // 4.0 mode preserves 4.0-only records
    client_compat::set_player_pre_4_0(pid, false);
    let eval_4_0 = h.state.eval_context();
    let acts_4_0 = crate::network::handlers::activity::build_activity_list(
        &h.state.assets,
        &h.state.player_components.progress,
        Some(&eval_4_0),
    );
    assert!(acts_4_0.iter().any(|a| a.Id == 101_200_011));
    assert!(acts_4_0.iter().any(|a| a.Id == 103_400_017));
    let pg_4_0 = crate::network::handlers::qol::build_pay_gift_shop_info(&h.state, Vec::new());
    assert!(pg_4_0.Gifts.iter().any(|g| g.Id == 107_100_109));

    // Pre-4.0 (3.8.0) mode gates 4.0-only items across all endpoints
    client_compat::set_player_pre_4_0(pid, true);
    let eval_3_8 = h.state.eval_context();
    let acts_3_8 = crate::network::handlers::activity::build_activity_list(
        &h.state.assets,
        &h.state.player_components.progress,
        Some(&eval_3_8),
    );
    for v4_id in [
        100_700_047,
        101_200_011,
        103_400_017,
        112_100_001,
        112_200_001,
        112_300_001,
    ] {
        assert!(
            !acts_3_8.iter().any(|a| a.Id == v4_id),
            "4.0 activity {v4_id} must be hidden for 3.8 client"
        );
    }
    for bad_id in [
        100_100_017,
        100_100_018,
        103_800_001,
        104_000_001,
        104_000_002,
        105_500_002,
        106_300_001,
        110_500_002,
    ] {
        assert!(
            !acts_3_8.iter().any(|a| a.Id == bad_id),
            "stripped legacy limited activity {bad_id} must be excluded"
        );
    }

    // All 26 3.8 permanent events are unlocked with ActivityOpenType::Permanent
    for perm_id in [
        104_500_001,
        105_500_001,
        105_800_001,
        106_200_001,
        107_000_001,
        107_100_001,
        107_200_001,
        107_500_002,
        107_500_003,
        107_600_001,
        109_400_001,
        109_500_001,
        110_500_001,
        111_700_001,
    ] {
        let entry = acts_3_8
            .iter()
            .find(|a| a.Id == perm_id)
            .unwrap_or_else(|| panic!("permanent activity {perm_id} missing from 3.8 list"));
        assert_eq!(entry.ActivityOpenType, Some(ActivityOpenType::Permanent));
    }

    // Check critical minigame sub-payloads
    let rogue_res = acts_3_8
        .iter()
        .find_map(|a| match &a.Data {
            Some(ActivityDataDataOneof::ActivityPermanentRogueData(d)) if a.Id == 104_500_001 => Some(d),
            _ => None,
        })
        .expect("RogueRes payload");
    assert!(
        rogue_res
            .RogueResTaskData
            .as_ref()
            .and_then(|t| t.PermanentRogueData.as_ref())
            .is_some()
    );

    let floro = acts_3_8
        .iter()
        .find_map(|a| match &a.Data {
            Some(ActivityDataDataOneof::FloroRanchActivityData(d)) => Some(d),
            _ => None,
        })
        .expect("FloroRanch payload");
    let fd = floro.FloroRangeData.as_ref().expect("FloroRangeData");
    assert!(!fd.ConditionTask.is_empty());
    assert!(!fd.FloroRanchCardData.is_empty());
    assert!(!fd.FloroRanchToyData.is_empty());
    assert!(!fd.FloroRanchSkillData.is_empty());
    assert!(!fd.FloroRanchSubDungeonData.is_empty());

    let trap = acts_3_8
        .iter()
        .find_map(|a| match &a.Data {
            Some(ActivityDataDataOneof::ActivityTrapDefenseData(d)) => Some(d),
            _ => None,
        })
        .expect("TrapDefense payload");
    assert!(!trap.SpecialReward.is_empty());

    let honami = acts_3_8
        .iter()
        .find_map(|a| match &a.Data {
            Some(ActivityDataDataOneof::HonamiStoryActivityData(d)) => Some(d),
            _ => None,
        })
        .expect("HonamiStory payload");
    assert!(
        honami
            .PlayerBagInfo
            .as_ref()
            .and_then(|b| b.Warehouse.as_ref())
            .is_some()
    );
    assert!(!honami.PermanentTaskData.is_empty());
    assert!(!honami.LimitTaskData.is_empty());
    assert!(!honami.ItemCollectionInfos.is_empty());

    let pb_guide = acts_3_8
        .iter()
        .find_map(|a| match &a.Data {
            Some(ActivityDataDataOneof::PhantomBattleGuideActivity(d)) => Some(d),
            _ => None,
        })
        .expect("PhantomBattleGuideActivity payload");
    assert_eq!(pb_guide.RecordActId, 107_000_001);

    let kurotato = acts_3_8
        .iter()
        .find_map(|a| match &a.Data {
            Some(ActivityDataDataOneof::KurotatoActivityData(d)) => Some(d),
            _ => None,
        })
        .expect("Kurotato payload");
    assert!(!kurotato.KurotatoLevelInfos.is_empty());
    assert!(!kurotato.KurotatoRoleInfos.is_empty());
    assert!(!kurotato.UnlockWeapons.is_empty());
    assert!(!kurotato.LimitTasks.is_empty());

    let pinball = acts_3_8
        .iter()
        .find_map(|a| match &a.Data {
            Some(ActivityDataDataOneof::PinballActivityData(d)) => Some(d),
            _ => None,
        })
        .expect("Pinball payload");
    assert!(!pinball.Roles.as_ref().expect("Pinball roles").Roles.is_empty());
    assert!(
        !pinball
            .Weapons
            .as_ref()
            .expect("Pinball weapons")
            .PinballWeaponList
            .is_empty()
    );

    let realm = acts_3_8
        .iter()
        .find_map(|a| match &a.Data {
            Some(ActivityDataDataOneof::RealmBetweenActivityInfo(d)) => Some(d),
            _ => None,
        })
        .expect("RealmBetween payload");
    assert!(!realm.ActivityTasks.is_empty());
    assert!(!realm.UnLockAreas.is_empty());

    let roadbook = acts_3_8
        .iter()
        .find_map(|a| match &a.Data {
            Some(ActivityDataDataOneof::RoadBookActivityInfo(d)) => Some(d),
            _ => None,
        })
        .expect("RoadBook payload");
    assert!(!roadbook.ActivityTasks.is_empty());

    let solar = acts_3_8
        .iter()
        .find_map(|a| match &a.Data {
            Some(ActivityDataDataOneof::SolarSchoolActivityPb(d)) => Some(d),
            _ => None,
        })
        .expect("SolarSchool payload");
    assert!(!solar.TaskType.is_empty());
    assert!(!solar.Gallery.is_empty());

    // SkinRewardRequest with SkinRewardActivityReward Id=1
    let _ = h.drain_count();
    let sr = crate::network::handlers::skin::handle_skin_reward_request(
        &mut h.state,
        SkinRewardRequest { RewardId: 1 },
    )
    .expect("skin reward req");
    assert_eq!(sr.ErrorCode, Some(ErrorCode::Success));
    let sr_pushes = h.drain_push_msg_ids();
    assert!(sr_pushes.contains(&SkinRewardInfoUpdateNotify::MSG_ID));
    let acts_after_skin = crate::network::handlers::activity::build_activity_list(
        &h.state.assets,
        &h.state.player_components.progress,
        Some(&h.state.eval_context()),
    );
    let skin_act = acts_after_skin
        .iter()
        .find_map(|a| match &a.Data {
            Some(ActivityDataDataOneof::SkinRewardActivityData(d)) => Some(d),
            _ => None,
        })
        .expect("SkinRewardActivityData");
    assert_eq!(
        skin_act.RewardInfos[0].State,
        Some(SkinRewardActivityRewardState::TaskRewarded)
    );

    // Other pre-4.0 data filters
    let pg_3_8 = crate::network::handlers::qol::build_pay_gift_shop_info(&h.state, Vec::new());
    assert!(!pg_3_8.Gifts.iter().any(|g| g.Id == 107_100_109));
    let ach_3_8 = crate::network::handlers::achievement::handle_achievement_info_request(
        &mut h.state,
        AchievementInfoRequest::default(),
    )
    .expect("ach info");
    assert!(
        !ach_3_8
            .AchievementGroupInfoList
            .iter()
            .flat_map(|g| &g.AchievementEntryList)
            .any(|e| client_compat::is_v4_only_achievement(e.Id))
    );
    let head_3_8 = crate::network::handlers::profile::handle_player_head_data_request(
        &mut h.state,
        PlayerHeadDataRequest::default(),
    )
    .expect("head info");
    assert!(!head_3_8.PlayerHeadDataIds.contains(&82_000_021));
    let title_3_8 = crate::network::handlers::profile::handle_player_title_request(
        &mut h.state,
        PlayerTitleRequest::default(),
    )
    .expect("title info");
    assert!(
        !title_3_8
            .PlayerTitleInfo
            .iter()
            .any(|t| t.PlayerTitleId == 100_075)
    );
    let slash_3_8 = crate::network::handlers::endgame::handle_slash_and_tower_info_request(
        &mut h.state,
        SlashAndTowerInfoRequest::default(),
    )
    .expect("slash info");
    assert!(
        !slash_3_8
            .SlashLevelPlayInfo
            .iter()
            .any(|p| p.Id == 157)
    );
    let det_3_8 = crate::network::handlers::minimal::handle_monster_detection_info_request(
        &mut h.state,
        MonsterDetectionInfoRequest::default(),
    )
    .expect("detection info");
    assert!(
        !det_3_8
            .DetectionTarget
            .iter()
            .any(|d| d.Id == 310_001_050 || d.Id == 20_010_701 || d.Id == 30_020_025)
    );
    let proj = phantom_projector::build_unlock_notify_for_player(
        &h.state.assets,
        pid,
        &h.state.player_components.echo.calabash_info,
        &h.state.player_components.cosmetic.info,
    );
    assert!(
        !proj
            .UnlockIllustratedPhantoms
            .iter()
            .any(|p| client_compat::is_v4_only_calabash_monster(p.MonsterId))
    );
}

#[test]
fn audit_261_guest_cleanup_and_untracked_coop_disable_online() {
    use sonoro_proto::pb::RemoveGuestNotify;

    let mut h = TestHarness::new("audit_261_guest_coop", Some(8));
    let mut events = EventQueue::new();

    // 1) Stuck guest 1001 must be removed when 145000005 is only at node 12 (unreached future 365/369)
    h.state
        .player_components
        .quest
        .info
        .get_or_add_active_quest(145_000_005)
        .mark_node_active(12);
    h.state
        .player_components
        .quest
        .info
        .world
        .active_guests
        .push(1001);
    let _ = h.drain_count();
    {
        let mut qctx = h.state.quest_context(&mut events);
        quest_engine::cleanup_orphaned_quest_environment(&mut qctx, false)
            .expect("cleanup orphaned guest");
    }
    assert!(
        !h.state
            .player_components
            .quest
            .info
            .world
            .active_guests
            .contains(&1001),
        "guest 1001 from unreached future nodes must be cleared"
    );
    let pushes = h.drain_push_msg_ids();
    assert!(pushes.contains(&RemoveGuestNotify::MSG_ID));

    // 2) Untracked quest 143000000 at node 64 must NOT emit DisableOnline ancestor container 17
    {
        let aq = h
            .state
            .player_components
            .quest
            .info
            .get_or_add_active_quest(143_000_000);
        aq.active_nodes.clear();
        aq.mark_node_active(64);
    }
    h.state.player_components.quest.info.tracked_quest_id = 145_000_005;
    {
        let aq_snap = h
            .state
            .player_components
            .quest
            .info
            .find_active_quest(143_000_000)
            .unwrap()
            .clone();
        let qctx = h.state.quest_context(&mut events);
        let tree_untracked = quest_engine::triggers::build_tree_info(&qctx, &aq_snap);
        assert!(
            !tree_untracked.Nodes.contains_key(&17),
            "untracked 143000000 must skip DisableOnline ancestor node 17: {:?}",
            tree_untracked.Nodes.keys().collect::<Vec<_>>()
        );
    }
    h.state.player_components.quest.info.tracked_quest_id = 143_000_000;
    {
        let aq_snap = h
            .state
            .player_components
            .quest
            .info
            .find_active_quest(143_000_000)
            .unwrap()
            .clone();
        let qctx = h.state.quest_context(&mut events);
        let tree_tracked = quest_engine::triggers::build_tree_info(&qctx, &aq_snap);
        assert!(
            tree_tracked.Nodes.contains_key(&17),
            "tracked 143000000 keeps ancestor node 17"
        );
    }
}

#[test]
fn audit_262_coop_gravity_broken_activities_pre4_manual_vehicle_and_post_load() {
    use sonoro_gamesv_logic::component::entity::small::VehicleComponent;
    use sonoro_gamesv_logic::helpers::{client_compat, quest_actions};
    use sonoro_proto::pb::{
        AdventureManualRequest, LevelPlayInfoNotify, Vector, VehicleUpdateEntityNotify,
    };

    let mut h = TestHarness::new("audit_262_fixes", Some(8));
    let mut events = EventQueue::new();
    let pid = h.state.player_id;
    struct CompatGuard(i32);
    impl Drop for CompatGuard {
        fn drop(&mut self) {
            client_compat::clear_player_compat(self.0);
        }
    }
    let _guard = CompatGuard(pid);
    client_compat::set_player_pre_4_0(pid, true);
    h.state.player_components.quest.info.unlock_system(10053);

    // 1. Upright player in JoinSceneNotify receives normal gravity (0, 0, -1), not (0, 0, 0)
    sonoro_gamesv_logic::handlers::weapon::ensure_role_weapons(
        &mut events,
        &h.state.fs,
        &h.state.assets,
        &mut h.state.player_components.role,
        &mut h.state.player_components.weapon,
    )
    .expect("ensure starter role weapons");
    if let Some(sc) = h.state.scene.as_mut() {
        if let Some(p) = sc.instance.players.first_mut() {
            p.rotation = [0.0, 0.0, 45.0];
        } else {
            sc.instance.players.push(ScenePlayer {
                id: pid,
                group_type: 1,
                location: [0.0; 3],
                rotation: [0.0, 0.0, 45.0],
            });
        }
    }
    let _ = h.drain_count();
    scene_logic::notify_join_scene(
        None,
        &mut events,
        &h.state.fs,
        &h.state.assets,
        &mut h.state.conn,
        pid,
        &mut h.state.player_components.scene,
        &h.state.player_components.basic,
        &mut h.state.player_components.role,
        &mut h.state.player_components.weapon,
        &mut h.state.player_components.motor,
        &mut h.state.player_components.echo,
        &mut h.state.player_components.inventory,
        &mut h.state.player_components.map,
        &h.state.player_components.quest,
        &h.state.player_components.progress,
        h.state.scene.as_mut().unwrap(),
        &mut h.state.buff_timers,
    )
    .expect("notify_join_scene upright gravity");
    let joins: Vec<JoinSceneNotify> = h.drain_decoded(JoinSceneNotify::MSG_ID);
    let grav = joins
        .last()
        .and_then(|j| j.SceneInfo.as_ref())
        .and_then(|s| s.PlayerInfos.first())
        .and_then(|p| p.Gravity.clone())
        .expect("PlayerInfo Gravity present");
    assert_eq!(
        grav,
        Vector {
            X: 0.0,
            Y: 0.0,
            Z: -1.0,
        },
        "upright player must receive normal (0, 0, -1) gravity for co-op"
    );

    // 2. PhotoFight & broken legacy OpenType=0 UI activities are filtered while permanent events stay
    {
        let eval_ctx = h.state.eval_context();
        for broken in [
            106_400_001,
            106_400_002,
            100_600_001,
            101_000_001,
            101_000_002,
            101_200_001,
            102_000_005,
            104_200_002,
        ] {
            assert!(
                !activity::is_activity_unlocked(Some(&eval_ctx), &h.state.assets, broken),
                "broken legacy activity {broken} must be filtered"
            );
        }
        for perm in [102_600_001, 109_500_001, 111_800_001] {
            assert!(
                activity::is_activity_unlocked(Some(&eval_ctx), &h.state.assets, perm),
                "permanent OpenType 1/2 activity {perm} must remain unlocked"
            );
        }
    }

    // 3. PayGift v4.0 items and AdventureManualRequest pre-4.0 detection filtering
    let pg = qol::build_pay_gift_shop_info(&h.state, Vec::new());
    for bad_gift in [103_103_034, 103_103_063, 103_103_080, 107_100_109] {
        assert!(
            !pg.Gifts.iter().any(|g| g.Id == bad_gift),
            "v4-only PayGift {bad_gift} must be omitted for pre-4.0 client"
        );
    }
    assert!(
        pg.Gifts.iter().any(|g| g.Id == 103_103_090)
            && pg.Gifts.iter().any(|g| g.Id == 107_100_108),
        "pre-4.0 PayGift entries 103103090/107100108 must stay"
    );

    let adv = crate::network::handlers::adventure::handle_adventure_manual_request(
        &mut h.state,
        AdventureManualRequest::default(),
    )
    .expect("AdventureManualRequest");
    assert!(
        !adv.DetectionTarget
            .iter()
            .any(|d| matches!(d.DetectionId, 310_001_050 | 20_010_701 | 30_020_025)),
        "v4-only DetectionTarget IDs must be omitted from AdventureManualResponse"
    );
    assert!(
        !adv.DungeonDetections
            .iter()
            .any(|d| client_compat::is_v4_only_dungeon_detection(d.Id))
            && !adv
                .SilenceAreaConfigs
                .iter()
                .any(|s| client_compat::is_v4_only_silent_area_detection(s.Id)),
        "v4-only DungeonDetections and SilenceAreaConfigs must be omitted"
    );

    // 4. Vehicle 159900142 dedupes duplicate Seat 0 default passengers
    let _ = h.drain_count();
    let veh_net_id = {
        let sc = h.state.scene.as_mut().unwrap();
        let mut veh = EntityComponentStorage::new(
            0,
            ConfigComponent {
                camp: 0,
                config_id: 159_900_142,
                config_type: ConfigType::Level,
                entity_type: EntityType::SceneItem,
                state: EntityState::Default,
            },
        );
        veh.vehicle = Some(VehicleComponent {
            source: None,
            occupied: false,
        });
        let vh = sc.spawn(veh);
        quest_actions::spawn_default_passengers_for_vehicle(
            &mut events,
            sc,
            &h.state.fs,
            &h.state.assets,
            &mut h.state.conn,
            &h.state.player_components.basic,
            &h.state.player_components.quest.info,
            159_900_142,
            vh.net_id,
            Some(8),
        );
        vh.net_id
    };
    let veh_updates: Vec<VehicleUpdateEntityNotify> =
        h.drain_decoded(VehicleUpdateEntityNotify::MSG_ID);
    let seat0_updates: Vec<_> = veh_updates
        .iter()
        .filter(|u| u.VehicleCreatureId == veh_net_id && u.Seat == 0 && u.IsEntering)
        .collect();
    assert_eq!(
        seat0_updates.len(),
        1,
        "vehicle 159900142 must seat at most one default NPC in Seat 0: {seat0_updates:?}"
    );

    // 5. Fresh login InitialSceneJoin -> SceneLoadingFinishRequest skips duplicate map sync & defers world sync
    h.state.scene = None;
    events.clear();
    events.enqueue(Event::InitialSceneJoin {
        player_id: pid,
        map_config_id: 8,
        instance_id: 8,
        location: None,
        rotation: None,
        pending_flow: None,
    });
    crate::network::connection::drain_event_queue_best_effort(&mut events, &mut h.state);
    assert!(
        h.state
            .scene
            .as_ref()
            .is_some_and(|s| s.initial_login_map_synced),
        "fresh login to Map 8 must set initial_login_map_synced"
    );
    let _ = h.drain_count();
    let slf_msg = crate::network::message::Message {
        header: crate::network::message::Header::Request(crate::network::message::RequestHeader {
            seq_no: 10,
            rpc_id: 88,
            msg_id: SceneLoadingFinishRequest::MSG_ID,
        }),
        payload: sonoro_proto::PbMessage::encode_to_vec(&SceneLoadingFinishRequest::default()),
    };
    crate::network::handlers::dispatch_message(&mut h.state, &slf_msg)
        .expect("fresh login SceneLoadingFinishRequest");
    let push_ids = h.drain_push_msg_ids();
    assert!(
        !push_ids.contains(&LevelPlayInfoNotify::MSG_ID)
            && !push_ids.contains(&EntityAddNotify::MSG_ID),
        "fresh login SceneLoadingFinishRequest must not push LevelPlayInfoNotify/EntityAddNotify ahead of mask4 RPCs: {push_ids:?}"
    );
    let now_ms = sonoro_gamesv_logic::scene::now_millis();
    let (run_ws, skip_map) = h
        .state
        .scene
        .as_mut()
        .unwrap()
        .take_due_deferred_post_load_sync(now_ms + 1_000)
        .expect("deferred post-load sync scheduled");
    assert!(run_ws && skip_map);
    crate::network::handlers::scene::run_deferred_post_load_sync(
        &mut h.state,
        &mut events,
        run_ws,
        skip_map,
    )
    .expect("run_deferred_post_load_sync");
    let post_push_ids = h.drain_push_msg_ids();
    assert!(
        !post_push_ids.contains(&LevelPlayInfoNotify::MSG_ID),
        "initial login post-load sync must skip duplicate LevelPlayInfoNotify: {post_push_ids:?}"
    );
}

#[test]
fn audit_121_overworld_eviction_hidegroup_and_blackcoast_activity() {
    use sonoro_gamesv_data::asset_indexes::entity_world_pos;
    use sonoro_gamesv_logic::helpers::{client_compat, quest_actions};
    use sonoro_proto::enums::{ActivityOpenType, ActivityType};
    use sonoro_proto::pb::ActivityData;

    let mut h = TestHarness::new("audit_121_fixes", Some(8));
    let mut events = EventQueue::new();
    let pid = h.state.player_id;
    struct CompatGuard(i32);
    impl Drop for CompatGuard {
        fn drop(&mut self) {
            client_compat::clear_player_compat(self.0);
        }
    }
    let _guard = CompatGuard(pid);
    client_compat::set_player_pre_4_0(pid, true);
    h.state.player_components.quest.info.unlock_system(10053);

    // 1. Overworld scene cap starvation regression: 425 distant (>350m) Map-8 spawnable entities
    //    marked in shown_entities / entity_states must be evicted so nearby Porto-Veno NPCs & chests spawn.
    let porto_pos = [871_915.0f32, 706_741.0, 8_965.0];
    let distant_candidates: Vec<(i32, [f32; 3])> = h
        .state
        .assets
        .indexes
        .spawnable_indices_for_map(8)
        .iter()
        .filter_map(|&idx| {
            let meta = h.state.assets.indexes.quick_entity_meta(idx)?;
            let cid = i32::try_from(meta.entity_id).ok()?;
            if cid <= 0 || meta.in_sleep || meta.is_hidden {
                return None;
            }
            let cfg = h.state.assets.get_level_entity_by_idx(idx)?;
            let pos = entity_world_pos(&cfg)?;
            let dx = pos[0] - porto_pos[0];
            let dy = pos[1] - porto_pos[1];
            let dz = pos[2] - porto_pos[2];
            if dx * dx + dy * dy + dz * dz < 60_000.0 * 60_000.0 {
                return None;
            }
            Some((cid, pos))
        })
        .take(425)
        .collect();
    assert_eq!(
        distant_candidates.len(),
        425,
        "expected >=425 spawnable Map-8 entities >600m from Porto-Veno"
    );

    {
        let sc = h.state.scene.as_mut().unwrap();
        if let Some(p) = sc.instance.players.first_mut() {
            p.location = porto_pos;
        } else {
            sc.instance.players.push(ScenePlayer {
                id: pid,
                group_type: 1,
                location: porto_pos,
                rotation: [0.0; 3],
            });
        }
        for (i, &(cid, pos)) in distant_candidates.iter().enumerate() {
            let mut s = EntityComponentStorage::new(
                0,
                ConfigComponent {
                    camp: 0,
                    config_id: cid,
                    config_type: ConfigType::Level,
                    entity_type: EntityType::Npc,
                    state: EntityState::Default,
                },
            );
            s.position = Some(PositionComponent {
                location: pos,
                rotation: [0.0; 3],
            });
            sc.spawn(s);
            if i % 2 == 0 {
                h.state
                    .player_components
                    .quest
                    .info
                    .set_entity_shown_in_map(8, cid, false);
            } else {
                h.state.player_components.quest.info.set_entity_state_in_map(
                    8,
                    i64::from(cid),
                    "关卡.Common.状态.激活",
                    false,
                );
            }
        }
        assert!(sc.entities.len() >= 425);
    }

    h.state
        .player_components
        .quest
        .info
        .completed_level_plays
        .push(135_900_013);
    let mut sc = h.state.scene.take().unwrap();
    scene_logic::handle_spatial_spawns_check(
        porto_pos,
        &mut events,
        &mut sc,
        Some(&mut h.state.player_components.scene),
        &h.state.fs,
        &h.state.assets,
        &mut h.state.conn,
        &mut h.state.player_components.basic,
        &mut h.state.player_components.inventory,
        &mut h.state.player_components.weapon,
        &mut h.state.player_components.echo,
        &mut h.state.player_components.map,
        &mut h.state.player_components.quest,
        Some(&mut h.state.player_components.guide),
        Some(&mut h.state.player_components.mail),
        &mut h.state.player_components.progress,
        &mut h.state.player_components.role,
        None,
    )
    .expect("handle_spatial_spawns_check at Porto-Veno");
    assert!(
        sc.entities.len() < 420,
        "distant Map-8 kept entities must evict below SCENE_PRIORITY_CAP (got {})",
        sc.entities.len()
    );
    assert!(
        sc.find_entity_net_id_by_config_id(142_900_593).is_some(),
        "Porto-Veno standalone Treasure034 (142900593) must spawn once distant kept entities evict"
    );
    assert!(
        sc.find_entity_net_id_by_config_id(135_901_335).is_some(),
        "Porto-Veno Treasure_2_0_01 (135901335) must spawn once distant kept entities evict"
    );
    assert!(
        sc.find_entity_net_id_by_config_id(135_900_986).is_some(),
        "Porto-Veno NPC_Shenghai1 (135900986) must spawn once distant kept entities evict"
    );
    h.state.scene = Some(sc);

    // 2. HideGroup / ShowHidedGroup must not pin distant default-visible entities in shown_entities
    //    or force-spawn them when the player is >250m away.
    let windmill_npc = 106_901_130i32;
    assert!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .find_entity_net_id_by_config_id(windmill_npc)
            .is_none()
    );
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        let hide_acts = vec![serde_json::json!({
            "Name": "HideGroup",
            "Params": {
                "GroupKey": "audit_121_hide_windmill_npc",
                "HideConfig": {
                    "Type": "SpecifyEntity",
                    "EntityIds": [windmill_npc]
                }
            }
        })];
        quest_actions::execute_action_list(&mut qctx, &mut cbs, 145_000_005, 1, &hide_acts)
            .expect("HideGroup windmill npc");
    }
    assert!(
        h.state
            .player_components
            .quest
            .info
            .is_entity_hidden_in_map(8, windmill_npc, false)
    );
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        let show_acts = vec![serde_json::json!({
            "Name": "ShowHidedGroup",
            "Params": {
                "GroupKey": "audit_121_hide_windmill_npc"
            }
        })];
        quest_actions::execute_action_list(&mut qctx, &mut cbs, 145_000_005, 1, &show_acts)
            .expect("ShowHidedGroup windmill npc");
    }
    assert!(
        !h.state
            .player_components
            .quest
            .info
            .is_entity_hidden_in_map(8, windmill_npc, false),
        "ShowHidedGroup must remove windmill_npc from hidden_entities"
    );
    assert!(
        !h.state
            .player_components
            .quest
            .info
            .is_entity_shown_in_map(8, windmill_npc, false),
        "ShowHidedGroup must NOT pin default-visible windmill_npc in shown_entities"
    );
    assert!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .find_entity_net_id_by_config_id(windmill_npc)
            .is_none(),
        "ShowHidedGroup must NOT force-spawn windmill_npc >1.2km from player"
    );

    // 3. BlackCoastTheme (102500001) must be blocked and OpenType=1/2 activities normalized Permanent.
    let eval_ctx = h.state.eval_context();
    assert!(
        !activity::is_activity_unlocked(Some(&eval_ctx), &h.state.assets, 102_500_001),
        "BlackCoastTheme 102500001 (missing 3.8 unlock tip prefab) must be blocked"
    );
    let mut act_list = vec![
        ActivityData {
            Id: 102_500_001,
            Type: Some(ActivityType::BlackCoastTheme),
            IsUnlock: false,
            ActivityOpenType: Some(ActivityOpenType::TimeLimited),
            ..Default::default()
        },
        ActivityData {
            Id: 109_400_001,
            Type: Some(ActivityType::RoverRogue),
            IsUnlock: false,
            ActivityOpenType: Some(ActivityOpenType::TimeLimited),
            ..Default::default()
        },
    ];
    activity::normalize_activity_list(&h.state.assets, &eval_ctx, &mut act_list);
    assert!(
        !act_list.iter().any(|a| a.Id == 102_500_001),
        "normalize_activity_list must remove BlackCoastTheme 102500001"
    );
    let rover = act_list
        .iter()
        .find(|a| a.Id == 109_400_001)
        .expect("permanent RoverRogue 109400001 retained");
    assert!(rover.IsUnlock);
    assert_eq!(rover.ActivityOpenType, Some(ActivityOpenType::Permanent));
}

#[test]
fn audit_122_vehicle_finish_train_distance_gacha_pre40_and_lp_rollback_dedupe() {
    use sonoro_gamesv_data::asset_indexes::entity_world_pos;
    use sonoro_gamesv_logic::helpers::{client_compat, quest_actions, quest_types};
    use sonoro_gamesv_logic::schedulers::quest_timer_queue::QuestTimerQueue;
    use sonoro_proto::enums::BtType;
    use sonoro_proto::pb::{
        BtRollbackNotify, BtRollbackRequest, GachaInfoRequest, GachaPoolDetailRequest,
        GachaRequest, GachaUsePoolRequest, LeaveLevelPlayNotify, MovePackagePush, MoveReplaySample,
        MovingEntityData, Vector, VehicleFinishRequest, VehicleUpdateNotify,
    };

    let mut h = TestHarness::new("audit_122_veh_gacha_rollback", Some(8));
    let mut events = EventQueue::new();
    let pid = h.state.player_id;
    struct CompatGuard(i32);
    impl Drop for CompatGuard {
        fn drop(&mut self) {
            sonoro_gamesv_logic::helpers::client_compat::clear_player_compat(self.0);
        }
    }
    let _guard = CompatGuard(pid);

    role_helper::repair_account_roles_and_weapons(
        &h.state.fs,
        &h.state.assets,
        h.state.scene.as_mut(),
        &mut h.state.player_components.basic,
        &mut h.state.player_components.role,
        &mut h.state.player_components.weapon,
        &mut h.state.player_components.echo,
    )
    .expect("repair default role");
    h.state
        .player_components
        .progress
        .info
        .set_key_int("gacha:unlocked", 1);

    // 1. Echo Train 145750138: VehicleEnter + VehicleFinishRequest + MovePackagePush + EntityDistanceLimiting
    let train_cfg = 145_750_138i32;
    let train_start = entity_world_pos(
        &h.state
            .assets
            .find_level_entity(8, i64::from(train_cfg))
            .expect("train 145750138 in Map 8"),
    )
    .expect("train 145750138 world pos");
    if let Some(sc) = h.state.scene.as_mut() {
        if let Some(p) = sc.instance.players.first_mut() {
            p.location = train_start;
        } else {
            sc.instance.players.push(ScenePlayer {
                id: pid,
                group_type: 1,
                location: train_start,
                rotation: [0.0; 3],
            });
        }
    }
    scene_logic::notify_join_scene(
        None,
        &mut events,
        &h.state.fs,
        &h.state.assets,
        &mut h.state.conn,
        pid,
        &mut h.state.player_components.scene,
        &h.state.player_components.basic,
        &mut h.state.player_components.role,
        &mut h.state.player_components.weapon,
        &mut h.state.player_components.motor,
        &mut h.state.player_components.echo,
        &mut h.state.player_components.inventory,
        &mut h.state.player_components.map,
        &mut h.state.player_components.quest,
        &mut h.state.player_components.progress,
        h.state.scene.as_mut().unwrap(),
        &mut h.state.buff_timers,
    )
    .expect("notify_join_scene 8");
    scene::handle_scene_loading_finish_request(
        &mut h.state,
        &mut events,
        SceneLoadingFinishRequest::default(),
    )
    .expect("scene loading finish");
    crate::network::connection::drain_event_queue_best_effort(&mut events, &mut h.state);

    let role_nid = {
        let mut qctx = h.state.quest_context(&mut events);
        quest_actions::ensure_quest_entity_spawned(&mut qctx, train_cfg);
        let mut cbs = ActionCallbacks::default();
        let enter_act: Value = serde_json::from_str(
            r#"{"Name":"VehicleEnter","Params":{"VehicleEntityId":145750138,"Seat":0}}"#,
        )
        .unwrap();
        execute_action(&mut qctx, &mut cbs, 145_750_001, 2, &enter_act)
            .expect("VehicleEnter train 145750138");
        let sc = qctx.scene.as_mut().unwrap();
        let nid = sc.current_role_entity_id();
        assert!(nid > 0, "current_role_entity_id must be valid after join");
        nid
    };
    let train_nid = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(train_cfg)
        .expect("train spawned");

    let _ = h.drain_count();
    let finish_resp = scene::handle_vehicle_finish_request(
        &mut h.state,
        VehicleFinishRequest {
            EntityId: train_nid,
        },
    )
    .expect("VehicleFinishRequest train");
    assert_eq!(finish_resp.ErrorCode, Some(ErrorCode::Success));
    assert!(
        h.drain_decoded::<VehicleUpdateNotify>(VehicleUpdateNotify::MSG_ID)
            .is_empty(),
        "VehicleFinishRequest on train must NOT emit VehicleUpdateNotify dismount"
    );
    assert_eq!(
        h.state
            .player_components
            .progress
            .info
            .get_key_int("vehicle:cur"),
        i64::from(train_cfg)
    );
    assert!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .entity(train_nid)
            .unwrap()
            .vehicle
            .is_some_and(|v| v.occupied)
    );

    // Move player role entity >150m (> MaxDistance 10000) while riding spline train
    let far_pos = [
        train_start[0] + 15_000.0,
        train_start[1] + 5_000.0,
        train_start[2],
    ];
    scene::handle_move_package_push(
        &mut h.state,
        &mut events,
        MovePackagePush {
            MovingEntities: vec![MovingEntityData {
                EntityId: role_nid,
                MoveInfos: vec![MoveReplaySample {
                    Location: Some(Vector {
                        X: far_pos[0],
                        Y: far_pos[1],
                        Z: far_pos[2],
                    }),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        },
    )
    .expect("MovePackagePush player on train");

    assert_eq!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .entity(train_nid)
            .unwrap()
            .position
            .unwrap()
            .location,
        far_pos,
        "occupied train position must follow direct-controlled player MovePackagePush"
    );

    let lp_nodes = h
        .state
        .assets
        .level_play_nodes
        .get_owner_nodes(145_750_001)
        .expect("LevelPlay 145750001 nodes");
    let fail_node_278 = lp_nodes
        .iter()
        .find(|n| n.id == 278)
        .cloned()
        .expect("LevelPlay 145750001 node 278");
    let mut fail_timers = QuestTimerQueue::default();
    let fail_res = {
        let mut qctx = h.state.quest_context(&mut events);
        quest_engine::eval_quest_failed_condition_for_bt_pub(
            &mut qctx,
            BtType::BtTypeLevelPlay,
            145_750_001,
            &fail_node_278,
            Some(far_pos),
            &mut fail_timers,
        )
        .expect("eval node 278 failed condition")
    };
    assert_eq!(
        fail_res, None,
        "riding train 145750138 must satisfy EntityDistanceLimiting"
    );
    assert!(
        !fail_timers.contains(145_750_001, 278),
        "riding train 145750138 must not start OverMaxCountdown timer"
    );

    // 2. Gacha pre_4_0 filtering
    client_compat::set_player_pre_4_0(pid, true);
    let gacha_3_8 = gacha::handle_gacha_info_request(&mut h.state, GachaInfoRequest { Language: 0 })
        .expect("gacha info 3.8");
    assert_eq!(gacha_3_8.ErrorCode, Some(ErrorCode::Success));
    for v4_gid in (100_087..=100_093).chain(200_087..=200_092) {
        assert!(
            !gacha_3_8.GachaInfos.iter().any(|g| g.Id == v4_gid),
            "v4-only gacha {v4_gid} must be filtered for pre_4_0 client"
        );
    }
    for v38_gid in [1, 2, 100_001, 100_086] {
        assert!(
            gacha_3_8.GachaInfos.iter().any(|g| g.Id == v38_gid),
            "3.8 gacha {v38_gid} must remain visible for pre_4_0 client"
        );
    }
    let use_v4 = gacha::handle_gacha_use_pool_request(
        &mut h.state,
        GachaUsePoolRequest {
            GachaId: 100_087,
            PoolId: 100_087,
        },
    )
    .expect("use v4 pool in 3.8");
    assert_eq!(
        use_v4.ErrorCode,
        Some(ErrorCode::ErrGachaPoolConfigNotFound)
    );
    let detail_v4 = gacha::handle_gacha_pool_detail_request(
        &mut h.state,
        GachaPoolDetailRequest { PoolId: 100_087 },
    )
    .expect("detail v4 pool in 3.8");
    assert_eq!(
        detail_v4.ErrorCode,
        Some(ErrorCode::ErrGachaPoolConfigNotFound)
    );
    let roll_v4 = gacha::handle_gacha_request(
        &mut h.state,
        GachaRequest {
            GachaId: 100_087,
            GachaTimes: 1,
        },
    )
    .expect("roll v4 gacha in 3.8");
    assert_eq!(roll_v4.ErrorCode, Some(ErrorCode::ErrGachaConfigNotFound));

    client_compat::set_player_pre_4_0(pid, false);
    let gacha_4_0 = gacha::handle_gacha_info_request(&mut h.state, GachaInfoRequest { Language: 0 })
        .expect("gacha info 4.0");
    assert!(gacha_4_0.GachaInfos.iter().any(|g| g.Id == 100_087));
    assert!(gacha_4_0.GachaInfos.iter().any(|g| g.Id == 200_087));

    // 3. LevelPlay 169000002 client BtRollbackRequest echo dedupe within 2000ms
    let lp_id = 169_000_002i32;
    let lp_inc = quest_types::bt_tree_inc_id(BtType::BtTypeLevelPlay, lp_id);
    if !h
        .state
        .player_components
        .quest
        .info
        .progress
        .entered_level_plays
        .contains(&lp_id)
    {
        h.state
            .player_components
            .quest
            .info
            .progress
            .entered_level_plays
            .push(lp_id);
    }
    if let Some(sc) = h.state.scene.as_mut() {
        sc.last_lp_rollback = (lp_id, 98, sonoro_gamesv_logic::scene::now_millis());
    }
    let _ = h.drain_count();
    let rb_resp = quest::handle_bt_rollback_request(
        &mut h.state,
        &mut events,
        BtRollbackRequest {
            TreeOwnerId: lp_id,
            TreeIncId: lp_inc,
            Select: 2,
        },
    )
    .expect("deduped LP bt rollback");
    assert_eq!(rb_resp.ErrorId, Some(ErrorCode::Success));
    assert!(
        h.drain_decoded::<BtRollbackNotify>(BtRollbackNotify::MSG_ID)
            .is_empty(),
        "recent LevelPlay rollback echo must not emit duplicate BtRollbackNotify"
    );
    assert!(
        h.drain_decoded::<LeaveLevelPlayNotify>(LeaveLevelPlayNotify::MSG_ID)
            .is_empty(),
        "recent LevelPlay rollback echo must not force LeaveLevelPlayNotify"
    );
    assert!(
        h.state
            .player_components
            .quest
            .info
            .progress
            .entered_level_plays
            .contains(&lp_id),
        "LevelPlay 169000002 must stay entered after deduped echo"
    );
}

#[test]
fn audit_163_avinoleum_flow_vehicle_gondola_lift_and_lp_rollback() {
    use sonoro_gamesv_data::asset_indexes::entity_world_pos;
    use sonoro_gamesv_logic::component::entity::small::LiftComponent;
    use sonoro_gamesv_logic::helpers::condition::eval_player_motion_state;
    use sonoro_gamesv_logic::helpers::entity_motion;
    use sonoro_gamesv_logic::helpers::quest_actions;
    use sonoro_gamesv_logic::schedulers::quest_timer_queue::{QuestTimerEntry, QuestTimerQueue};
    use sonoro_proto::enums::{ERemoveEntityType, FailReason};
    use sonoro_proto::pb::{
        BtRollbackInfoNotify, BtRollbackNotify, BtRollbackStartNotify, ElevatorMoveNotify,
        EntityIsVisibleNotify, EntityRemoveNotify, TeleportNotify,
    };

    let mut h = TestHarness::new("audit_163_avinoleum", Some(903));
    let mut events = EventQueue::new();
    let pid = h.state.player_id;

    role_helper::repair_account_roles_and_weapons(
        &h.state.fs,
        &h.state.assets,
        h.state.scene.as_mut(),
        &mut h.state.player_components.basic,
        &mut h.state.player_components.role,
        &mut h.state.player_components.weapon,
        &mut h.state.player_components.echo,
    )
    .expect("repair default role");

    let start_pos = entity_world_pos(
        &h.state
            .assets
            .find_level_entity(903, 145_000_240)
            .expect("145000240 in Map 903"),
    )
    .expect("145000240 world pos");
    if let Some(sc) = h.state.scene.as_mut() {
        if let Some(p) = sc.instance.players.first_mut() {
            p.location = start_pos;
        } else {
            sc.instance.players.push(ScenePlayer {
                id: pid,
                group_type: 1,
                location: start_pos,
                rotation: [0.0; 3],
            });
        }
    }
    scene_logic::notify_join_scene(
        None,
        &mut events,
        &h.state.fs,
        &h.state.assets,
        &mut h.state.conn,
        pid,
        &mut h.state.player_components.scene,
        &h.state.player_components.basic,
        &mut h.state.player_components.role,
        &mut h.state.player_components.weapon,
        &mut h.state.player_components.motor,
        &mut h.state.player_components.echo,
        &mut h.state.player_components.inventory,
        &mut h.state.player_components.map,
        &mut h.state.player_components.quest,
        &mut h.state.player_components.progress,
        h.state.scene.as_mut().unwrap(),
        &mut h.state.buff_timers,
    )
    .expect("notify_join_scene 903");
    scene::handle_scene_loading_finish_request(
        &mut h.state,
        &mut events,
        SceneLoadingFinishRequest::default(),
    )
    .expect("scene loading finish 903");
    crate::network::connection::drain_event_queue_best_effort(&mut events, &mut h.state);
    let _ = h.drain_count();

    let qid = 145_000_005i32;
    let q_nodes = h
        .state
        .assets
        .quest_nodes
        .get_owner_nodes(qid)
        .expect("Quest 145000005 nodes");
    let node_474 = q_nodes.iter().find(|n| n.id == 474).cloned().unwrap();
    let node_68 = q_nodes.iter().find(|n| n.id == 68).cloned().unwrap();

    // (a) Node 474 FinishActions starts sync Flow 5/4: tree must stay paused until Flow 5/4 ends,
    //     and Node 68 distance fail/timer must not trigger during active flow or once 145750026 is gone.
    {
        let qi = &mut h.state.player_components.quest.info;
        let _ = qi.get_or_add_active_quest(qid);
        let pos_3 = q_nodes.iter().position(|n| n.id == 3).unwrap();
        let pos_67 = q_nodes.iter().position(|n| n.id == 67).unwrap();
        for (idx, n) in q_nodes.iter().enumerate() {
            if (n.parent_id == 1 && idx < pos_3) || (n.parent_id == 3 && idx < pos_67) {
                qi.mark_node_finished(qid, n.id);
            }
        }
        for fid in [60, 61, 531, 326, 62, 611, 447, 247, 365, 372] {
            qi.mark_node_finished(qid, fid);
        }
        let aq = qi.get_or_add_active_quest(qid);
        for aid in [1, 3, 67, 445, 64, 474] {
            aq.mark_node_active(aid);
        }
    }
    {
        let mut qctx = h.state.quest_context(&mut events);
        quest_actions::ensure_quest_entity_spawned(&mut qctx, 145_750_026);
        if let Some(sc) = qctx.scene.as_deref_mut() {
            sc.mark_save_node_entered_for_bt(BtType::BtTypeQuest, qid, 68 + 1_500_000_000);
        }
        quest_engine::tree::complete_child_quest(&mut qctx, qid, &q_nodes, &node_474)
            .expect("complete node 474");
        quest_engine::tree::finalize_progression(&mut qctx)
            .expect("finalize while Flow 5/4 active");
    }
    let flow_5_4_inc = {
        let sc = h.state.scene.as_ref().unwrap();
        assert_eq!(sc.active_flow_quest_id, qid);
        assert_eq!(sc.active_flow_node_id, 474);
        assert_eq!(sc.active_flow_id, 5);
        assert_eq!(sc.active_flow_state_id, 4);
        sc.active_flow_inc_id
    };
    assert!(flow_5_4_inc > 0, "Flow 5/4 must be active after Node 474 finishes");
    {
        let aq = h
            .state
            .player_components
            .quest
            .info
            .find_active_quest(qid)
            .unwrap();
        assert!(aq.is_node_finished(474));
        assert!(
            !aq.is_node_active(63) && !aq.is_node_finished(63),
            "Node 63 must wait until blocking Flow 5/4 ends, active={:?}",
            aq.active_nodes
        );
    }

    // Distance eval + fail timer for Node 68 must be suppressed while Flow 5/4 is active
    {
        let mut timers = QuestTimerQueue::default();
        let mut qctx = h.state.quest_context(&mut events);
        let res = quest_engine::eval_quest_failed_condition_for_bt_pub(
            &mut qctx,
            BtType::BtTypeQuest,
            qid,
            &node_68,
            Some([999_999.0, 999_999.0, 0.0]),
            &mut timers,
        )
        .expect("eval node 68 during flow");
        assert_eq!(res, None, "Node 68 must not fail during active Flow 5/4");
        assert!(!timers.contains(qid, 68), "Node 68 fail timer must not arm during Flow 5/4");
    }
    h.state.scene.as_mut().unwrap().fail_timers.upsert(QuestTimerEntry {
        quest_id: qid,
        node_id: 68,
        due_ms: 1,
    });
    let _ = h.drain_count();
    {
        let mut qctx = h.state.quest_context(&mut events);
        quest_engine::tree::on_timers_due(&mut qctx, sonoro_gamesv_logic::scene::now_millis() + 1)
            .expect("on_timers_due during Flow 5/4");
    }
    assert!(
        h.drain_decoded::<BtRollbackStartNotify>(BtRollbackStartNotify::MSG_ID)
            .is_empty(),
        "Node 68 fail timer must not roll back Quest 145000005 during active Flow 5/4"
    );

    // Even outside flow, once 145750026 is removed/hidden after tracking, Node 68 distance fail cancels cleanly
    {
        let mut qctx = h.state.quest_context(&mut events);
        let saved_inc = qctx.scene.as_deref_mut().unwrap().active_flow_inc_id;
        qctx.scene.as_deref_mut().unwrap().active_flow_inc_id = 0;
        let destroy_act: Value = serde_json::json!({
            "Name": "DestroyEntity",
            "Params": { "EntityId": 145_750_026 }
        });
        let mut cbs = ActionCallbacks::default();
        execute_action(&mut qctx, &mut cbs, qid, 0, &destroy_act).expect("destroy 145750026");
        let mut timers = QuestTimerQueue::default();
        let res = quest_engine::eval_quest_failed_condition_for_bt_pub(
            &mut qctx,
            BtType::BtTypeQuest,
            qid,
            &node_68,
            Some([999_999.0, 999_999.0, 0.0]),
            &mut timers,
        )
        .expect("eval node 68 when 145750026 destroyed");
        assert_eq!(res, None, "destroyed 145750026 must not trigger Node 68 distance fail");
        assert!(!timers.contains(qid, 68));
        qctx.scene.as_deref_mut().unwrap().active_flow_inc_id = saved_inc;
    }

    // Ending Flow 5/4 resumes finished Node 474 -> 472 -> Node 63
    quest_engine::on_flow_end_with_options(
        &mut h.state.quest_context(&mut events),
        flow_5_4_inc,
        &BTreeMap::new(),
        false,
    )
    .expect("end Flow 5/4");
    {
        let aq = h
            .state
            .player_components
            .quest
            .info
            .find_active_quest(qid)
            .unwrap();
        assert!(
            aq.is_node_active(63),
            "Node 63 must activate after Flow 5/4 ends, active={:?}",
            aq.active_nodes
        );
    }

    // (b) Ground motion state must be false while riding Gondola 145750027,
    //     and sync_player_vehicle_position_state toggles role position_state 5 <-> 0.
    {
        let mut qctx = h.state.quest_context(&mut events);
        quest_actions::ensure_quest_entity_spawned(&mut qctx, 145_750_027);
    }
    h.state
        .player_components
        .progress
        .info
        .set_key_int("vehicle:cur", 145_750_027);
    {
        let sc = h.state.scene.as_mut().unwrap();
        let rnid = sc.current_role_entity_id();
        if let Some(role) = sc.entity_mut(rnid) {
            let ls = role.logic_state.get_or_insert_with(Default::default);
            ls.position_state = 0;
            ls.position_sub_state = 0;
        }
    }
    assert_eq!(
        eval_player_motion_state(&h.state.eval_context(), "Ground"),
        Some(false),
        "riding 145750027 must suppress Ground condition even if client position_state==0"
    );
    {
        let sc = h.state.scene.as_mut().unwrap();
        role_helper::sync_player_vehicle_position_state(sc, true);
        let rnid = sc.current_role_entity_id();
        assert_eq!(
            sc.entity(rnid).unwrap().logic_state.as_ref().unwrap().position_state,
            5
        );
        role_helper::sync_player_vehicle_position_state(sc, false);
        assert_eq!(
            sc.entity(rnid).unwrap().logic_state.as_ref().unwrap().position_state,
            0
        );
    }
    h.state
        .player_components
        .progress
        .info
        .dynamic
        .ints
        .retain(|e| e.key != "vehicle:cur");
    if let Some(sc) = h.state.scene.as_mut() {
        for e in &mut sc.entities {
            if let Some(v) = e.vehicle.as_mut() {
                v.occupied = false;
            }
        }
    }
    assert_eq!(
        eval_player_motion_state(&h.state.eval_context(), "Ground"),
        Some(true),
        "after exiting vehicle, Ground condition must match position_state==0"
    );

    // (c) Rollback in Node 426 (429 active) with Node 67 finished must NOT teleport to 145750138
    //     and must keep finished nodes inside Node 67's SaveConfig block.
    let node426_pos = [-35_107.0_f32, 39_534.1, 63_173.7];
    {
        let mut qctx = h.state.quest_context(&mut events);
        qctx.scene.as_deref_mut().unwrap().clear_save_nodes_for_bt(BtType::BtTypeQuest, qid);
        {
            let aq = qctx.quest_comp.info.get_or_add_active_quest(qid);
            aq.active_nodes.clear();
            aq.finished_nodes.clear();
        }
        for fid in [60, 61, 531, 326, 62, 611, 447, 247, 445, 474, 472, 63, 67] {
            qctx.quest_comp.info.mark_node_finished(qid, fid);
        }
        qctx.quest_comp.info.get_or_add_active_quest(qid).mark_node_active(429);
        update_player_scene_state(&mut qctx, node426_pos, None).expect("set pos for node 426");
    }
    let _ = h.drain_count();
    quest_engine::tree::rollback_quest_to_node(
        &mut h.state.quest_context(&mut events),
        qid,
        429,
        FailReason::TransferFail,
        false,
    )
    .expect("rollback node 429 inside 426");
    assert!(
        h.drain_decoded::<TeleportNotify>(TeleportNotify::MSG_ID)
            .is_empty(),
        "rollback inside Node 426 must not teleport player back to finished Node 67's 145750138"
    );
    let pos_after_429_rb = h.state.scene.as_ref().unwrap().instance.players[0].location;
    assert!(
        (pos_after_429_rb[0] - node426_pos[0]).abs() < 1.0
            && (pos_after_429_rb[1] - node426_pos[1]).abs() < 1.0,
        "player must remain near Node 426, got {pos_after_429_rb:?}"
    );
    {
        let aq = h
            .state
            .player_components
            .quest
            .info
            .find_active_quest(qid)
            .unwrap();
        for fid in [326, 62, 611, 67] {
            assert!(aq.is_node_finished(fid), "node {fid} inside finished block 67 must stay finished");
        }
    }

    // (d) Skipping Flow 5/2 must NOT re-enable 145750268/145750016/145750017,
    //     must emit RemoveTypeForce for 145750268, and must leave 145750026 spawned & visible.
    let gon_268_nid = {
        let mut qctx = h.state.quest_context(&mut events);
        let destroy_act: Value = serde_json::json!({
            "Name": "DestroyEntity",
            "Params": { "EntityId": 145_750_026 }
        });
        let mut cbs = ActionCallbacks::default();
        execute_action(&mut qctx, &mut cbs, qid, 0, &destroy_act).expect("destroy old 145750026");
        for cid in [145_750_268i32, 145_750_016, 145_750_017, 145_750_026] {
            let multi = quest_actions::is_multi_map_entity(qctx.assets, i64::from(cid));
            qctx.quest_comp
                .info
                .clear_entity_visibility_in_map(903, cid, multi);
        }
        quest_actions::ensure_quest_entity_spawned(&mut qctx, 145_750_268);
        let nid = qctx
            .scene
            .as_deref()
            .unwrap()
            .find_entity_net_id_by_config_id(145_750_268)
            .expect("145750268 pre-spawned");
        qctx.scene.as_deref_mut().unwrap().executed_flow_action_ids.clear();
        {
            let aq = qctx.quest_comp.info.get_or_add_active_quest(qid);
            aq.active_nodes.clear();
            aq.finished_nodes.clear();
        }
        for fid in [60, 61, 531, 326, 62] {
            qctx.quest_comp.info.mark_node_finished(qid, fid);
        }
        qctx.quest_comp.info.get_or_add_active_quest(qid).mark_node_active(611);
        qctx.scene.as_deref_mut().unwrap().set_active_flow_for_bt(
            9001,
            BtType::BtTypeQuest,
            qid,
            611,
            "剧情_2_2_阿维纽林主线",
            5,
            2,
        );
        nid
    };
    let _ = h.drain_count();
    quest_engine::on_flow_end_with_options(
        &mut h.state.quest_context(&mut events),
        9001,
        &BTreeMap::new(),
        true,
    )
    .expect("skip Flow 5/2");
    let removes: Vec<EntityRemoveNotify> = h.drain_decoded(EntityRemoveNotify::MSG_ID);
    let added: Vec<EntityAddNotify> = h.drain_decoded(EntityAddNotify::MSG_ID);
    let vis_updates: Vec<EntityIsVisibleNotify> = h.drain_decoded(EntityIsVisibleNotify::MSG_ID);
    assert!(
        removes.iter().any(|r| {
            r.RemoveInfos.iter().any(|info| {
                info.EntityId == gon_268_nid
                    && info.Type == Some(ERemoveEntityType::RemoveTypeForce)
            })
        }),
        "skipping Flow 5/2 must emit RemoveTypeForce for actor gondola 145750268: {removes:?}"
    );
    for (nid_added, pb_cfg) in added
        .iter()
        .flat_map(|a| a.EntityPbs.iter().map(|e| (e.Id, e.ConfigId)))
    {
        assert!(
            ![145_750_268, 145_750_016, 145_750_017].contains(&pb_cfg),
            "skipped Flow 5/2 must not re-add {pb_cfg} (nid={nid_added})"
        );
    }
    let bad_vis_ids: Vec<i64> = vis_updates
        .iter()
        .filter(|v| v.IsVisible && v.Id == gon_268_nid)
        .map(|v| v.Id)
        .collect();
    assert!(
        bad_vis_ids.is_empty(),
        "skipped Flow 5/2 must not re-show actor gondola 145750268: {vis_updates:?}"
    );
    for cid in [145_750_268i32, 145_750_016, 145_750_017] {
        let multi = quest_actions::is_multi_map_entity(&h.state.assets, i64::from(cid));
        assert!(
            h.state
                .player_components
                .quest
                .info
                .is_entity_hidden_in_map(903, cid, multi),
            "skipped Flow 5/2 must mark {cid} hidden in Map 903"
        );
    }
    {
        let sc = h.state.scene.as_ref().unwrap();
        assert!(
            sc.find_entity_net_id_by_config_id(145_750_268).is_none(),
            "actor gondola 145750268 must be removed from scene"
        );
        let boat_nid = sc
            .find_entity_net_id_by_config_id(145_750_026)
            .expect("driveable gondola 145750026 must remain spawned");
        assert!(sc.entity(boat_nid).unwrap().visible);
    }

    // (e.1) Quest rollback clears stale lift 161750603 target/floor and emits ElevatorMoveNotify.
    let lift_nid = {
        let mut qctx = h.state.quest_context(&mut events);
        quest_actions::ensure_quest_entity_spawned(&mut qctx, 161_750_603);
        let pc = qctx.progress_comp.as_deref_mut().unwrap();
        pc.info.set_key_int("lift_target:m903:161750603", 2);
        pc.info.set_key_int("elevator:m903:161750603", 2);
        let sc = qctx.scene.as_deref_mut().unwrap();
        let nid = sc
            .find_entity_net_id_by_config_id(161_750_603)
            .expect("161750603 spawned");
        sc.entity_mut(nid).unwrap().world_item.lift = Some(LiftComponent { location: 2 });
        {
            let aq = qctx.quest_comp.info.get_or_add_active_quest(qid);
            aq.active_nodes.clear();
            aq.finished_nodes.clear();
        }
        for fid in [60, 61, 531, 67] {
            qctx.quest_comp.info.mark_node_finished(qid, fid);
        }
        qctx.quest_comp.info.get_or_add_active_quest(qid).mark_node_active(326);
        nid
    };
    let expected_lift_floor =
        entity_motion::resolve_initial_lift_floor(&h.state.assets, 903, 161_750_603).unwrap_or(1);
    let _ = h.drain_count();
    quest_engine::tree::rollback_quest_to_node(
        &mut h.state.quest_context(&mut events),
        qid,
        326,
        FailReason::TransferFail,
        false,
    )
    .expect("rollback node 326 with lift 161750603");
    let elev_notifies: Vec<ElevatorMoveNotify> = h.drain_decoded(ElevatorMoveNotify::MSG_ID);
    assert!(
        elev_notifies
            .iter()
            .any(|m| m.EntityId == lift_nid && m.Location == expected_lift_floor),
        "rollback must reset lift 161750603 via ElevatorMoveNotify to floor {expected_lift_floor}: {elev_notifies:?}"
    );
    assert_eq!(
        h.state
            .player_components
            .progress
            .info
            .get_key_int("elevator:m903:161750603"),
        0,
        "rollback must clear stale elevator:m903:161750603 state"
    );
    assert_ne!(
        h.state
            .player_components
            .progress
            .info
            .get_key_int("lift_target:m903:161750603"),
        2,
        "rollback must clear stale floor 2 target on lift 161750603"
    );
    assert_eq!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .entity(lift_nid)
            .unwrap()
            .world_item
            .lift
            .map(|l| l.location),
        Some(expected_lift_floor)
    );

    // (e.2) LevelPlay 169000002 OutRangeFail (Node 98) while out of range must suppress
    //       auto-reenter and leave cleanly without emitting BtRollbackStartNotify.
    let lp_169 = 169_000_002i32;
    {
        let mut qctx = h.state.quest_context(&mut events);
        update_player_scene_state(&mut qctx, [9_000_000.0, 9_000_000.0, 0.0], None)
            .expect("move far out of 169000002 range");
        let sc = qctx.scene.as_deref_mut().unwrap();
        sc.last_lp_rollback = (0, 0, 0);
        sc.suppressed_auto_enter_lps.remove(&lp_169);
        if !qctx
            .quest_comp
            .info
            .progress
            .entered_level_plays
            .contains(&lp_169)
        {
            qctx.quest_comp.info.progress.entered_level_plays.push(lp_169);
        }
        qctx.progress_comp
            .as_deref_mut()
            .unwrap()
            .info
            .set_key_int("lp_node:169000002:18", 1);
    }
    let _ = h.drain_count();
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut lp_ctx = level_play::LevelPlayContext::from_quest_ctx(&mut qctx).unwrap();
        level_play::on_bt_rollback_with_select(
            &mut lp_ctx,
            lp_169,
            98,
            FailReason::OutRangeFail,
            2,
        )
        .expect("LP 169000002 OutRangeFail");
    }
    assert!(
        h.drain_decoded::<BtRollbackStartNotify>(BtRollbackStartNotify::MSG_ID)
            .is_empty(),
        "out-of-range LevelPlay 169000002 must not emit BtRollbackStartNotify"
    );
    assert!(
        h.drain_decoded::<BtRollbackNotify>(BtRollbackNotify::MSG_ID)
            .is_empty(),
        "out-of-range LevelPlay 169000002 must not emit BtRollbackNotify"
    );
    assert!(
        h.drain_decoded::<BtRollbackInfoNotify>(BtRollbackInfoNotify::MSG_ID)
            .is_empty(),
        "out-of-range LevelPlay 169000002 must not emit BtRollbackInfoNotify"
    );
    assert!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .suppressed_auto_enter_lps
            .contains(&lp_169),
        "out-of-range LevelPlay 169000002 must suppress auto-reenter"
    );
    assert!(
        !h.state
            .player_components
            .quest
            .info
            .progress
            .entered_level_plays
            .contains(&lp_169),
        "out-of-range LevelPlay 169000002 must leave entered_level_plays cleanly"
    );
}

#[test]
fn audit_164_avinoleum_lift_noop_state_lp169000002_offmap_login_and_leveld_gravity() {
    use sonoro_gamesv_data::asset_indexes::entity_world_pos;
    use sonoro_gamesv_logic::helpers::gameplay_tags;
    use sonoro_gamesv_logic::helpers::quest_actions;
    use sonoro_proto::enums::{BtType, TeleportReason};
    use sonoro_proto::pb::{
        EntityAddNotify, EntityCommonTagNotify, EntityComponentPbComponentPbOneof,
        EntityStateReadyNotify, FlowEndRequest, FlowStartNotify, JoinSceneNotify, TeleportNotify,
    };

    let mut h = TestHarness::new("audit_164_avinoleum_fixes", Some(903));
    let mut events = EventQueue::new();
    let pid = h.state.player_id;

    role_helper::repair_account_roles_and_weapons(
        &h.state.fs,
        &h.state.assets,
        h.state.scene.as_mut(),
        &mut h.state.player_components.basic,
        &mut h.state.player_components.role,
        &mut h.state.player_components.weapon,
        &mut h.state.player_components.echo,
    )
    .expect("repair default role");

    let seq_cfg_id = 109_750_109i32;
    let normal_tag_id = gameplay_tags::id_from_name(
        &h.state.assets.tables.gameplay_tag_remap,
        "关卡.Common.状态.常态",
    )
    .expect("normal state tag id");
    let active_tag_id = gameplay_tags::id_from_name(
        &h.state.assets.tables.gameplay_tag_remap,
        "关卡.Common.状态.激活",
    )
    .expect("active state tag id");

    // 1. Saved-state world spawn of 109750109 carries StateTagComponentPb in EntityAddNotify
    //    without emitting a duplicate EntityStateReadyNotify, and same-state ChangeEntityState
    //    is a no-op until the state actually changes.
    let seq_pos = entity_world_pos(
        &h.state
            .assets
            .find_level_entity(903, i64::from(seq_cfg_id))
            .expect("109750109 in Map 903"),
    )
    .expect("109750109 world pos");
    h.state
        .player_components
        .quest
        .info
        .set_entity_state_in_map(903, i64::from(seq_cfg_id), "关卡.Common.状态.常态", false);
    if let Some(sc) = h.state.scene.as_mut() {
        sc.instance.players.push(ScenePlayer {
            id: pid,
            group_type: 1,
            location: seq_pos,
            rotation: [0.0; 3],
        });
    }
    let _ = h.drain_count();
    scene_logic::notify_join_scene(
        None,
        &mut events,
        &h.state.fs,
        &h.state.assets,
        &mut h.state.conn,
        pid,
        &mut h.state.player_components.scene,
        &h.state.player_components.basic,
        &mut h.state.player_components.role,
        &mut h.state.player_components.weapon,
        &mut h.state.player_components.motor,
        &mut h.state.player_components.echo,
        &mut h.state.player_components.inventory,
        &mut h.state.player_components.map,
        &mut h.state.player_components.quest,
        &mut h.state.player_components.progress,
        h.state.scene.as_mut().unwrap(),
        &mut h.state.buff_timers,
    )
    .expect("notify_join_scene near 109750109");

    let joins: Vec<JoinSceneNotify> = h.drain_decoded(JoinSceneNotify::MSG_ID);
    let seq_pb = joins
        .iter()
        .filter_map(|j| j.SceneInfo.as_ref())
        .filter_map(|si| si.AoiData.as_ref())
        .flat_map(|aoi| aoi.Entities.iter())
        .find(|e| e.ConfigId == seq_cfg_id)
        .expect("109750109 must be spawned in JoinSceneNotify AoiData");
    let seq_nid = seq_pb.Id;
    let spawned_state_tag = seq_pb.ComponentPbs.iter().find_map(|c| {
        if let Some(EntityComponentPbComponentPbOneof::StateTagComponentPb(st)) = &c.ComponentPb {
            Some(st.StateTagId)
        } else {
            None
        }
    });
    assert_eq!(
        spawned_state_tag,
        Some(normal_tag_id),
        "JoinSceneNotify AoiData for 109750109 must bake saved 常态 state"
    );
    let spawn_ready: Vec<EntityStateReadyNotify> = h.drain_decoded(EntityStateReadyNotify::MSG_ID);
    assert!(
        !spawn_ready.iter().any(|n| n.EntityId == seq_nid),
        "JoinSceneNotify must not emit redundant EntityStateReadyNotify for {seq_nid}: {spawn_ready:?}"
    );
    let _ = h.drain_count();

    {
        let mut qctx = h.state.quest_context(&mut events);
        quest_actions::sync_world_state_on_join(&mut qctx).expect("sync_world_state_on_join");
    }
    let sync_ready: Vec<EntityStateReadyNotify> = h.drain_decoded(EntityStateReadyNotify::MSG_ID);
    assert!(
        !sync_ready.iter().any(|n| n.EntityId == seq_nid),
        "sync_world_state_on_join must not emit duplicate EntityStateReadyNotify when already 常态: {sync_ready:?}"
    );
    let _ = h.drain_count();

    {
        let sc = h.state.scene.as_mut().unwrap();
        sc.remove(&h.state.fs, seq_nid)
            .expect("remove 109750109 for spatial respawn check");
        sc.last_spatial_check_loc = [0.0; 3];
    }
    scene_logic::handle_spatial_spawns_check(
        seq_pos,
        &mut events,
        h.state.scene.as_mut().unwrap(),
        Some(&mut h.state.player_components.scene),
        &h.state.fs,
        &h.state.assets,
        &mut h.state.conn,
        &mut h.state.player_components.basic,
        &mut h.state.player_components.inventory,
        &mut h.state.player_components.weapon,
        &mut h.state.player_components.echo,
        &mut h.state.player_components.map,
        &mut h.state.player_components.quest,
        Some(&mut h.state.player_components.guide),
        Some(&mut h.state.player_components.mail),
        &mut h.state.player_components.progress,
        &mut h.state.player_components.role,
        None,
    )
    .expect("spatial respawn of 109750109");
    let adds: Vec<EntityAddNotify> = h.drain_decoded(EntityAddNotify::MSG_ID);
    let spatial_pb = adds
        .iter()
        .flat_map(|a| a.EntityPbs.iter())
        .find(|e| e.ConfigId == seq_cfg_id)
        .expect("109750109 must respawn in EntityAddNotify");
    let seq_nid = spatial_pb.Id;
    let spatial_state_tag = spatial_pb.ComponentPbs.iter().find_map(|c| {
        if let Some(EntityComponentPbComponentPbOneof::StateTagComponentPb(st)) = &c.ComponentPb {
            Some(st.StateTagId)
        } else {
            None
        }
    });
    assert_eq!(
        spatial_state_tag,
        Some(normal_tag_id),
        "EntityAddNotify for 109750109 must bake saved 常态 state"
    );
    let spatial_ready: Vec<EntityStateReadyNotify> = h.drain_decoded(EntityStateReadyNotify::MSG_ID);
    assert!(
        !spatial_ready.iter().any(|n| n.EntityId == seq_nid),
        "spatial spawn must not emit redundant EntityStateReadyNotify for {seq_nid}: {spatial_ready:?}"
    );
    let _ = h.drain_count();

    let noop_act = serde_json::json!({
        "Name": "ChangeEntityState",
        "Params": {
            "EntityId": seq_cfg_id,
            "State": "关卡.Common.状态.常态",
            "Type": "Directly"
        }
    });
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        quest_actions::execute_action(&mut qctx, &mut cbs, 145_000_005, 326, &noop_act)
            .expect("same-state ChangeEntityState");
    }
    let noop_ready: Vec<EntityStateReadyNotify> = h.drain_decoded(EntityStateReadyNotify::MSG_ID);
    let noop_tags: Vec<EntityCommonTagNotify> = h.drain_decoded(EntityCommonTagNotify::MSG_ID);
    assert!(
        !noop_ready.iter().any(|n| n.EntityId == seq_nid),
        "same-state ChangeEntityState must not emit EntityStateReadyNotify: {noop_ready:?}"
    );
    assert!(
        !noop_tags.iter().any(|n| n.Id == seq_nid),
        "same-state ChangeEntityState must not emit EntityCommonTagNotify: {noop_tags:?}"
    );

    let activate_act = serde_json::json!({
        "Name": "ChangeEntityState",
        "Params": {
            "EntityId": seq_cfg_id,
            "State": "关卡.Common.状态.激活",
            "Type": "Directly"
        }
    });
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        quest_actions::execute_action(&mut qctx, &mut cbs, 145_000_005, 326, &activate_act)
            .expect("activating ChangeEntityState");
    }
    let act_ready: Vec<EntityStateReadyNotify> = h.drain_decoded(EntityStateReadyNotify::MSG_ID);
    assert!(
        act_ready
            .iter()
            .any(|n| n.EntityId == seq_nid && n.TagId == active_tag_id && n.Ready),
        "actual state transition must still emit EntityStateReadyNotify: {act_ready:?}"
    );

    // 2. LP 169000002: disabling clears stale lp_awake_node, and entering LP 169000002 stops
    //    at DoInteract Node 80 without auto-completing Node 82 or locking time to 19:00.
    let lp_169 = 169_000_002i32;
    {
        let mut qctx = h.state.quest_context(&mut events);
        qctx.quest_comp.info.env.time_locked = true;
        qctx.quest_comp.info.env.time_lock_hour = 12;
        qctx.quest_comp.info.env.time_lock_minute = 0;
        let pc = qctx.progress_comp.as_deref_mut().unwrap();
        pc.info.set_key_int("lp_awake_node:169000002", 82);
        pc.info.set_key_int("lp_state:169000002", 2);
        let mut lp_ctx = level_play::LevelPlayContext::from_quest_ctx(&mut qctx).unwrap();
        level_play::on_level_play_enabled(&mut lp_ctx, lp_169, false)
            .expect("disable LP 169000002");
    }
    assert_eq!(
        h.state
            .player_components
            .progress
            .info
            .get_key_int("lp_awake_node:169000002"),
        0,
        "disabling LP 169000002 must clear stale lp_awake_node"
    );
    h.state
        .scene
        .as_mut()
        .unwrap()
        .suppressed_auto_enter_lps
        .remove(&lp_169);
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut lp_ctx = level_play::LevelPlayContext::from_quest_ctx(&mut qctx).unwrap();
        level_play::on_level_play_enabled(&mut lp_ctx, lp_169, true)
            .expect("enter LP 169000002");
    }
    assert_eq!(
        h.state
            .player_components
            .progress
            .info
            .get_key_int("lp_act:169000002:80"),
        1,
        "LP 169000002 must activate DoInteract Node 80 first"
    );
    assert_eq!(
        h.state
            .player_components
            .progress
            .info
            .get_key_int("lp_act:169000002:82"),
        0,
        "LP 169000002 must NOT activate Node 82 before Node 80 DoInteract completes"
    );
    assert_eq!(
        h.state
            .player_components
            .progress
            .info
            .get_key_int("lp_node:169000002:82"),
        0,
        "LP 169000002 must NOT finish Node 82 automatically"
    );
    assert_eq!(
        h.state.player_components.quest.info.env.time_lock_hour, 12,
        "LP 169000002 must NOT overwrite noon 12:00 with Node 82 SetTime 19:00"
    );

    // 3. Cross-map login in Map 903 must NOT re-enter save blocks or play flows for off-map
    //    side quests (196700000 / 196700001 in Map 906, 151000000 in Map 8).
    {
        let qi = &mut h.state.player_components.quest.info;
        qi.tracked_quest_id = 145_000_005;
        let _ = qi.get_or_add_active_quest(145_000_005);
        let q0 = qi.get_or_add_active_quest(196_700_000);
        q0.active_nodes = vec![2];
        let q1 = qi.get_or_add_active_quest(196_700_001);
        q1.active_nodes = vec![6];
        let q2 = qi.get_or_add_active_quest(151_000_000);
        q2.active_nodes.clear();
        h.state.player_components.scene.last_scene_info.instance_id = 903;
    }
    let saved_scene = h.state.scene.take();
    quest_engine::sync_on_login(&mut h.state.quest_context(&mut events)).expect("sync_on_login 903");
    h.state.scene = saved_scene;
    for off_qid in [196_700_000i32, 196_700_001, 151_000_000] {
        assert!(
            !h.state
                .player_components
                .quest
                .login_restore
                .reenter_quests
                .contains(&off_qid),
            "off-map quest {off_qid} must not queue save-block re-entry while in Map 903"
        );
    }
    let _ = h.drain_count();
    quest_engine::on_scene_loading_finish(&mut h.state.quest_context(&mut events))
        .expect("on_scene_loading_finish 903");
    let login_flows: Vec<FlowStartNotify> = h.drain_decoded(FlowStartNotify::MSG_ID);
    assert!(
        !login_flows.iter().any(|f| {
            let name = String::from_utf8_lossy(&f.FlowListName);
            name.contains("拦路任务") || name.contains("黑海岸洄游鱼")
        }),
        "off-map side quests must not start FlowStartNotify in Map 903: {login_flows:?}"
    );

    // 4a. LevelD flow ending >50m away must NOT trigger BtRollbackFailed teleport.
    let _ = h.drain_count();
    let free_flow_inc = {
        let mut qctx = h.state.quest_context(&mut events);
        qctx.quest_comp.info.active_quests.clear();
        let sc = qctx.scene.as_deref_mut().unwrap();
        sc.scene_loading_finished = true;
        sc.deferred_join_sync_pending = false;
        sc.pending_transition_instance_id = None;
        sc.deferred_teleport_notify = None;
        sc.clear_active_flow();
        sc.flow_teleported_player = false;
        assert!(!sc.is_scene_loading_or_transitioning());
        sc.set_current_role_gravity([0.0, 0.0, 1.0]);
        sc.instance.players[0].location = [1_000.0, 2_000.0, 300.0];
        quest_engine::triggers::start_flow_params_bt(
            &mut qctx,
            196_700_001,
            6,
            BtType::BtTypeQuest,
            "剧情_3_0_支线_拦路任务",
            4,
            1,
            false,
            false,
        )
        .expect("start LevelD flow");
        qctx.scene.as_deref().unwrap().active_flow_inc_id
    };
    {
        let sc = h.state.scene.as_mut().unwrap();
        sc.instance.players[0].location = [210_000.0, 2_000.0, 300.0];
    }
    let _ = h.drain_count();
    crate::network::handlers::flow::handle_flow_end_request(
        &mut h.state,
        &mut events,
        FlowEndRequest {
            FlowIncId: free_flow_inc,
            ..Default::default()
        },
    )
    .expect("end LevelD flow");
    let leveld_tps: Vec<TeleportNotify> = h.drain_decoded(TeleportNotify::MSG_ID);
    assert!(
        leveld_tps.is_empty()
            && h.state
                .scene
                .as_ref()
                .unwrap()
                .deferred_teleport_notify
                .is_none(),
        "LevelD flow must not rollback-teleport free-moving player: {leveld_tps:?}"
    );
    assert!(
        (h.state.scene.as_ref().unwrap().instance.players[0].location[0] - 210_000.0).abs() < 1.0,
        "player must keep moved position after LevelD flow ends"
    );

    // 4b. Non-LevelD cutscene flow >50m rollback in inverted gravity must preserve Gravity (0,0,+1).
    let cutscene_inc = {
        let mut qctx = h.state.quest_context(&mut events);
        let sc = qctx.scene.as_deref_mut().unwrap();
        sc.clear_active_flow();
        sc.set_current_role_gravity([0.0, 0.0, 1.0]);
        sc.instance.players[0].location = [1_000.0, 2_000.0, 300.0];
        quest_engine::triggers::start_flow_params_bt(
            &mut qctx,
            145_000_005,
            10,
            BtType::BtTypeQuest,
            "TestFlow",
            1,
            1,
            false,
            false,
        )
        .expect("start cutscene flow");
        qctx.scene.as_deref().unwrap().active_flow_inc_id
    };
    {
        let sc = h.state.scene.as_mut().unwrap();
        sc.instance.players[0].location = [210_000.0, 2_000.0, 300.0];
    }
    let _ = h.drain_count();
    crate::network::handlers::flow::handle_flow_end_request(
        &mut h.state,
        &mut events,
        FlowEndRequest {
            FlowIncId: cutscene_inc,
            ..Default::default()
        },
    )
    .expect("end cutscene flow");
    let cutscene_tps: Vec<TeleportNotify> = h.drain_decoded(TeleportNotify::MSG_ID);
    let rb_tp = cutscene_tps
        .iter()
        .find(|tp| tp.Reason == Some(TeleportReason::BtRollbackFailed))
        .expect("cutscene >50m rollback must emit TeleportNotify");
    let grav = rb_tp
        .Gravity
        .as_ref()
        .expect("cutscene rollback TeleportNotify must preserve Gravity");
    assert!(
        grav.X.abs() < 1e-4 && grav.Y.abs() < 1e-4 && (grav.Z - 1.0).abs() < 1e-4,
        "cutscene rollback Gravity must stay (0, 0, +1), got {grav:?}"
    );
}

#[test]
fn audit_207_map903_buff_handle_vehicle_destructible_and_refresh_fixes() {
    use sonoro_gamesv_data::asset_indexes::entity_world_pos;
    use sonoro_gamesv_logic::helpers::{quest_actions, world_controllers};
    use sonoro_proto::enums::ExitVehicleType;
    use sonoro_proto::pb::{
        ApplyGameplayEffectPush, BeControlledDestroyRequest, EntityRemoveNotify,
        RemoveGameplayEffectPush, ThrowDamageRequest, VehicleRequest, VehicleUpdateNotify,
    };

    let mut h = TestHarness::new("audit_207_map903_fixes", Some(903));
    let mut events = EventQueue::default();

    // Setup active role entity in Map 903 scene.
    let role_nid = {
        let sc = h.state.scene.as_mut().expect("scene");
        let role_ent = sc
            .spawn_with_net_id(
                110_201,
                EntityComponentStorage::new(
                    110_201,
                    ConfigComponent {
                        camp: 1,
                        config_id: 1102,
                        entity_type: EntityType::Player,
                        config_type: ConfigType::Character,
                        state: EntityState::Default,
                    },
                ),
            )
            .expect("spawn active role 1102");
        let nid = role_ent.net_id;
        if let Some(st) = sc.entity_mut(nid) {
            st.buffs = Some(FightBuffComponent::default());
            st.attribute = Some(AttributeComponent::default());
        }
        sc.formation_info.cur_formation = 0;
        sc.formation_info.formations[0] = Formation {
            cur_role: 1102,
            name: None,
            roles: [
                Some(FormationRole {
                    role_id: 1102,
                    entity_id: nid,
                    ..Default::default()
                }),
                None,
                None,
            ],
        };
        sc.instance.players = vec![ScenePlayer {
            id: 1,
            location: [-37_543.58, 37_174.37, 62_998.93],
            rotation: [0.0, 0.0, 0.0],
            ..Default::default()
        }];
        nid
    };

    // (a) Client-predicted buff handle sync (1101009002) and UsingVehicle self-scoping.
    combat_sync::handle_apply_gameplay_effect_push(
        &mut h.state,
        &mut events,
        ApplyGameplayEffectPush {
            Id: 1_101_009_002,
            InstigatorId: role_nid,
            Handle: 268_435_490,
            IsActive: true,
            StackCount: 1,
            Level: 1,
            ..Default::default()
        },
    )
    .expect("apply client buff 1101009002");
    crate::network::connection::drain_event_queue_best_effort(&mut events, &mut h.state);
    {
        let sc = h.state.scene.as_ref().unwrap();
        let buffs = sc.entity(role_nid).unwrap().buffs.as_ref().unwrap();
        let info = buffs
            .get_by_buff_id(1_101_009_002)
            .expect("buff 1101009002 present on active role");
        assert_eq!(
            info.HandleId, 268_435_490,
            "server must preserve client buff handle 268435490"
        );
    }
    let has_buff_ne = serde_json::json!({
        "Type": "HasBuff",
        "BuffId": 1_101_009_002,
        "Compare": "Ne"
    });
    {
        let qctx = h.state.quest_context(&mut events);
        let ectx = qctx.make_eval_context();
        assert!(
            !eval_single_inline_condition(&ectx, &has_buff_ne),
            "HasBuff(1101009002, Ne) must be false while buff is active"
        );
    }
    combat_sync::handle_remove_gameplay_effect_push(
        &mut h.state,
        &mut events,
        RemoveGameplayEffectPush {
            EntityId: role_nid,
            Handle: 268_435_490,
            InstigatorId: role_nid,
            ..Default::default()
        },
    )
    .expect("remove client buff 1101009002");
    crate::network::connection::drain_event_queue_best_effort(&mut events, &mut h.state);
    {
        let sc = h.state.scene.as_ref().unwrap();
        let buffs = sc.entity(role_nid).unwrap().buffs.as_ref().unwrap();
        assert!(
            buffs.get_by_buff_id(1_101_009_002).is_none(),
            "RemoveGameplayEffectPush with client handle must remove buff 1101009002"
        );
        let qctx = h.state.quest_context(&mut events);
        let ectx = qctx.make_eval_context();
        assert!(
            eval_single_inline_condition(&ectx, &has_buff_ne),
            "HasBuff(1101009002, Ne) must be true after removing buff"
        );
    }

    // Spawn gondolas 145750027 and 145750125 on Map 903.
    for gid in [145_750_027i64, 145_750_125i64] {
        entity_cmd::spawn_with_location(
            &mut events,
            h.state.scene.as_mut().unwrap(),
            &h.state.fs,
            &h.state.assets,
            &mut h.state.conn,
            &h.state.player_components.basic,
            gid,
            Some(false),
            Some(false),
            Some(903),
            None,
            true,
        )
        .expect("spawn gondola");
    }
    let gondola_027_nid = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(145_750_027)
        .expect("145750027 net id");
    h.state
        .player_components
        .progress
        .info
        .set_key_int("vehicle:cur", 145_750_027);
    let using_self_cond = serde_json::json!({
        "Type": "CheckVehicleCondition",
        "Condition": {
            "Type": "UsingVehicle",
            "CheckIsBeingUsed": true,
            "Seat": 0
        }
    });
    {
        let qctx = h.state.quest_context(&mut events);
        let mut ectx = qctx.make_eval_context();
        ectx.self_entity_config_id = 145_750_125;
        assert!(
            !eval_single_inline_condition(&ectx, &using_self_cond),
            "UsingVehicle without TargetVehicle on 145750125 must be false when riding 145750027"
        );
    }
    h.state
        .player_components
        .progress
        .info
        .set_key_int("vehicle:cur", 145_750_125);
    {
        let qctx = h.state.quest_context(&mut events);
        let mut ectx = qctx.make_eval_context();
        ectx.self_entity_config_id = 145_750_125;
        assert!(
            eval_single_inline_condition(&ectx, &using_self_cond),
            "UsingVehicle without TargetVehicle on 145750125 must be true when riding 145750125"
        );
    }
    h.state
        .player_components
        .progress
        .info
        .set_key_int("vehicle:cur", 0);

    // (b) Stale/mismatched VehicleRequest(IsGetOn=false) must not eject from current gondola.
    scene::handle_vehicle_request(
        &mut h.state,
        &mut events,
        VehicleRequest {
            EntityId: gondola_027_nid,
            IsGetOn: true,
            SeatId: 0,
            ..Default::default()
        },
    )
    .expect("enter gondola 145750027");
    assert_eq!(
        h.state.player_components.progress.info.get_key_int("vehicle:cur"),
        145_750_027
    );
    let _ = h.drain_count();
    scene::handle_vehicle_request(
        &mut h.state,
        &mut events,
        VehicleRequest {
            EntityId: 999_999,
            IsGetOn: false,
            ExitType: Some(ExitVehicleType::ExitVehicleTypeLaunch),
            ClientPredicted: true,
            ..Default::default()
        },
    )
    .expect("stale leave request");
    assert_eq!(
        h.state.player_components.progress.info.get_key_int("vehicle:cur"),
        145_750_027,
        "stale leave for nonexistent vehicle must not clear active gondola"
    );
    assert!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .entity(gondola_027_nid)
            .unwrap()
            .vehicle
            .as_ref()
            .unwrap()
            .occupied,
        "gondola occupied flag must stay true after stale leave"
    );
    assert!(
        h.drain_decoded::<VehicleUpdateNotify>(VehicleUpdateNotify::MSG_ID)
            .is_empty(),
        "stale leave must not emit VehicleUpdateNotify"
    );
    scene::handle_vehicle_request(
        &mut h.state,
        &mut events,
        VehicleRequest {
            EntityId: gondola_027_nid,
            IsGetOn: false,
            ExitType: Some(ExitVehicleType::ExitVehicleTypeNormal),
            ClientPredicted: false,
            ..Default::default()
        },
    )
    .expect("normal leave gondola 145750027");
    assert_eq!(
        h.state.player_components.progress.info.get_key_int("vehicle:cur"),
        0
    );
    assert!(
        !h.state
            .scene
            .as_ref()
            .unwrap()
            .entity(gondola_027_nid)
            .unwrap()
            .vehicle
            .as_ref()
            .unwrap()
            .occupied,
        "gondola occupied must clear on normal leave"
    );
    let leave_notifies: Vec<VehicleUpdateNotify> = h.drain_decoded(VehicleUpdateNotify::MSG_ID);
    assert_eq!(leave_notifies.len(), 1);
    assert_eq!(leave_notifies[0].EntityId, gondola_027_nid);
    assert_eq!(leave_notifies[0].SeatId, -1);

    scene::handle_vehicle_request(
        &mut h.state,
        &mut events,
        VehicleRequest {
            EntityId: gondola_027_nid,
            IsGetOn: false,
            ExitType: Some(ExitVehicleType::ExitVehicleTypeNormal),
            ClientPredicted: false,
            ..Default::default()
        },
    )
    .expect("duplicate leave gondola");
    assert!(
        h.drain_decoded::<VehicleUpdateNotify>(VehicleUpdateNotify::MSG_ID)
            .is_empty(),
        "duplicate leave must not emit VehicleUpdateNotify"
    );

    // (c) Destructible barrier 161750356 executes DurabilityStates DestroySelf and blocks respawn.
    let res_356 = level_play::resolve_entity_config(&h.state.assets, 903, 161_750_356)
        .expect("resolve 161750356");
    let di_356 = res_356
        .components
        .DestructibleItem
        .as_ref()
        .expect("161750356 DestructibleItem");
    assert_eq!(
        di_356
            .DurabilityStateConfig
            .get("NonDestructable")
            .and_then(|v| v.as_bool()),
        Some(true),
        "161750356 must merge template DurabilityStateConfig"
    );
    let multi_356 = quest_actions::is_multi_map_entity(&h.state.assets, 161_750_356);
    h.state
        .player_components
        .quest
        .info
        .set_entity_shown_in_map(903, 161_750_356, multi_356);
    entity_cmd::spawn_with_location(
        &mut events,
        h.state.scene.as_mut().unwrap(),
        &h.state.fs,
        &h.state.assets,
        &mut h.state.conn,
        &h.state.player_components.basic,
        161_750_356,
        Some(false),
        Some(false),
        Some(903),
        None,
        true,
    )
    .expect("spawn 161750356");
    let nid_356 = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(161_750_356)
        .expect("161750356 net id");
    combat_sync::handle_throw_damage_request(
        &mut h.state,
        &mut events,
        ThrowDamageRequest {
            EntityId: nid_356,
            ..Default::default()
        },
    )
    .expect("throw damage 161750356");
    assert!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .find_entity_net_id_by_config_id(161_750_356)
            .is_none(),
        "161750356 must be removed via DurabilityStates DestroySelf"
    );
    assert!(
        h.state
            .player_components
            .quest
            .info
            .is_entity_hidden_in_map(903, 161_750_356, multi_356),
        "161750356 must be marked hidden in Map 903"
    );
    assert!(
        h.state
            .player_components
            .progress
            .info
            .has_claim("durability_empty:m903:161750356"),
        "161750356 must mark durability_empty claim"
    );

    // Even if hidden_entities was never recorded (pre-fix save), durability_empty blocks spatial respawn.
    h.state
        .player_components
        .quest
        .info
        .clear_entity_visibility_in_map(903, 161_750_356, multi_356);
    h.state
        .player_components
        .quest
        .info
        .set_entity_shown_in_map(903, 161_750_356, multi_356);
    let pos_356 = h
        .state
        .assets
        .find_level_entity(903, 161_750_356)
        .and_then(|c| entity_world_pos(&c))
        .expect("161750356 world pos");
    {
        let mut sc = h.state.scene.take().unwrap();
        sc.instance.players[0].location = pos_356;
        scene_logic::handle_spatial_spawns_check(
            pos_356,
            &mut events,
            &mut sc,
            Some(&mut h.state.player_components.scene),
            &h.state.fs,
            &h.state.assets,
            &mut h.state.conn,
            &mut h.state.player_components.basic,
            &mut h.state.player_components.inventory,
            &mut h.state.player_components.weapon,
            &mut h.state.player_components.echo,
            &mut h.state.player_components.map,
            &mut h.state.player_components.quest,
            Some(&mut h.state.player_components.guide),
            Some(&mut h.state.player_components.mail),
            &mut h.state.player_components.progress,
            &mut h.state.player_components.role,
            None,
        )
        .expect("spatial check near 161750356");
        assert!(
            sc.find_entity_net_id_by_config_id(161_750_356).is_none(),
            "destroyed 161750356 must not respawn on spatial check"
        );
        h.state.scene = Some(sc);
    }

    // NonDestructable=true without DestroySelf (109008235, branch2.2_Gameplay010) stays alive at 0 durability.
    let multi_235 = quest_actions::is_multi_map_entity(&h.state.assets, 109_008_235);
    h.state
        .player_components
        .quest
        .info
        .set_entity_shown_in_map(903, 109_008_235, multi_235);
    h.state
        .player_components
        .progress
        .info
        .set_key_int("durability:m903:109008235", 1);
    h.state
        .player_components
        .progress
        .info
        .set_key_int("durability:109008235", 1);
    entity_cmd::spawn_with_location(
        &mut events,
        h.state.scene.as_mut().unwrap(),
        &h.state.fs,
        &h.state.assets,
        &mut h.state.conn,
        &h.state.player_components.basic,
        109_008_235,
        Some(false),
        Some(false),
        Some(903),
        None,
        true,
    )
    .expect("spawn 109008235");
    let nid_235 = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(109_008_235)
        .expect("109008235 net id");
    combat_sync::handle_throw_damage_request(
        &mut h.state,
        &mut events,
        ThrowDamageRequest {
            EntityId: nid_235,
            ..Default::default()
        },
    )
    .expect("throw damage 109008235");
    assert!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .find_entity_net_id_by_config_id(109_008_235)
            .is_some(),
        "NonDestructable=true item without DestroySelf must remain in scene"
    );
    let pos_235 = h
        .state
        .assets
        .find_level_entity(903, 109_008_235)
        .and_then(|c| entity_world_pos(&c))
        .expect("109008235 world pos");
    {
        let mut sc = h.state.scene.take().unwrap();
        let _ = sc.remove(&h.state.fs, nid_235);
        sc.instance.players[0].location = pos_235;
        scene_logic::handle_spatial_spawns_check(
            pos_235,
            &mut events,
            &mut sc,
            Some(&mut h.state.player_components.scene),
            &h.state.fs,
            &h.state.assets,
            &mut h.state.conn,
            &mut h.state.player_components.basic,
            &mut h.state.player_components.inventory,
            &mut h.state.player_components.weapon,
            &mut h.state.player_components.echo,
            &mut h.state.player_components.map,
            &mut h.state.player_components.quest,
            Some(&mut h.state.player_components.guide),
            Some(&mut h.state.player_components.mail),
            &mut h.state.player_components.progress,
            &mut h.state.player_components.role,
            None,
        )
        .expect("spatial check near 109008235");
        assert!(
            sc.find_entity_net_id_by_config_id(109_008_235).is_some(),
            "NonDestructable=true item without DestroySelf must not be blocked from spawning"
        );
        h.state.scene = Some(sc);
    }

    // (d) BeControlledDestroyRequest removes fireball 161750449 and RefreshGroup 161750359 respects awake/destroyed state.
    let pos_359 = h
        .state
        .assets
        .find_level_entity(903, 161_750_359)
        .and_then(|c| entity_world_pos(&c))
        .expect("161750359 world pos");
    h.state.scene.as_mut().unwrap().instance.players[0].location = pos_359;
    for eid in [161_750_359i64, 161_750_449i64] {
        entity_cmd::spawn_with_location(
            &mut events,
            h.state.scene.as_mut().unwrap(),
            &h.state.fs,
            &h.state.assets,
            &mut h.state.conn,
            &h.state.player_components.basic,
            eid,
            Some(false),
            Some(false),
            Some(903),
            None,
            true,
        )
        .expect("spawn 161750359 / 161750449");
    }
    let ctrl_359_nid = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(161_750_359)
        .expect("161750359 net id");
    let fire_449_nid = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(161_750_449)
        .expect("161750449 net id");
    let _ = h.drain_count();

    world_puzzle::handle_be_controlled_destroy_request(
        &mut h.state,
        BeControlledDestroyRequest {
            EntityId: fire_449_nid,
            ..Default::default()
        },
    )
    .expect("destroy fireball 161750449");
    assert!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .find_entity_net_id_by_config_id(161_750_449)
            .is_none(),
        "BeControlledDestroyRequest must remove 161750449 from scene"
    );
    let fire_removes: Vec<EntityRemoveNotify> = h.drain_decoded(EntityRemoveNotify::MSG_ID);
    assert!(
        fire_removes
            .iter()
            .any(|n| n.RemoveInfos.iter().any(|r| r.EntityId == fire_449_nid)),
        "BeControlledDestroyRequest must push EntityRemoveNotify"
    );
    let multi_449 = quest_actions::is_multi_map_entity(&h.state.assets, 161_750_449);
    assert!(
        h.state
            .player_components
            .quest
            .info
            .is_entity_hidden_in_map(903, 161_750_449, multi_449)
    );
    let _ = h.drain_count();
    world_puzzle::handle_be_controlled_destroy_request(
        &mut h.state,
        BeControlledDestroyRequest {
            EntityId: fire_449_nid,
            ..Default::default()
        },
    )
    .expect("duplicate destroy fireball 161750449");
    assert_eq!(
        h.drain_count(),
        0,
        "duplicate BeControlledDestroyRequest must be a silent no-op"
    );

    // First tick performs initial wake; second schedules refresh:due:161750359.
    {
        let mut qctx = h.state.quest_context(&mut events);
        world_controllers::tick_world_controllers(&mut qctx).expect("tick 1 initial wake");
        world_controllers::tick_world_controllers(&mut qctx).expect("tick 2 schedule due");
    }
    assert!(
        h.state
            .player_components
            .progress
            .info
            .get_key_int("refresh:due:161750359")
            > 0,
        "awake RefreshGroup 161750359 must schedule refresh due when child 161750449 is destroyed"
    );
    h.state
        .player_components
        .progress
        .info
        .set_key_int("refresh:due:161750359", 1);
    {
        let mut qctx = h.state.quest_context(&mut events);
        world_controllers::tick_world_controllers(&mut qctx).expect("tick 3 respawn child");
    }
    let fire_449_respawned = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(161_750_449)
        .expect("161750449 must respawn after RefreshGroup CD expires");
    assert!(
        !h.state
            .player_components
            .progress
            .info
            .has_claim("be_ctrl:destroy:161750449"),
        "RefreshGroup respawn must clear be_ctrl:destroy:161750449"
    );
    assert!(
        !h.state
            .player_components
            .quest
            .info
            .is_entity_hidden_in_map(903, 161_750_449, multi_449),
        "RefreshGroup respawn must clear hidden flag on 161750449"
    );

    // Destroy controller 161750359 and child 161750449: sleeping/destroyed controller must NOT respawn child.
    let multi_359 = quest_actions::is_multi_map_entity(&h.state.assets, 161_750_359);
    {
        let sc = h.state.scene.as_mut().unwrap();
        let _ = sc.remove(&h.state.fs, ctrl_359_nid);
    }
    h.state
        .player_components
        .quest
        .info
        .set_entity_hidden_in_map(903, 161_750_359, multi_359);
    world_puzzle::handle_be_controlled_destroy_request(
        &mut h.state,
        BeControlledDestroyRequest {
            EntityId: fire_449_respawned,
            ..Default::default()
        },
    )
    .expect("destroy respawned fireball");
    h.state
        .player_components
        .progress
        .info
        .set_key_int("refresh:due:161750359", 1);
    {
        let mut qctx = h.state.quest_context(&mut events);
        world_controllers::tick_world_controllers(&mut qctx)
            .expect("tick while controller destroyed");
    }
    assert!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .find_entity_net_id_by_config_id(161_750_449)
            .is_none(),
        "destroyed/asleep RefreshGroup 161750359 must NOT respawn 161750449"
    );
}

#[test]
fn world_puzzle_template_foundation_and_destructible_mechanics() {
    use sonoro_proto::enums::{EControlState, ErrorCode};
    use sonoro_proto::pb::{
        BeControlledPosInFoundationNotify, BeControlledRequest, BeControlledThrowRequest,
        EntityCameraAlertRequest, EntityComponentPbComponentPbOneof, FoundationRequest,
        ThrowDamageNotify, ThrowDamageRequest,
    };

    // 1. Template extra fallback: MonitorComponent inherited from template Gameplay806 (map 100, eid 36000046).
    let mut h = TestHarness::new("wp_tpl_found_destr", Some(100));
    let mut events = EventQueue::new();
    let cam_resp = world_puzzle::handle_entity_camera_alert_request(
        &mut h.state,
        EntityCameraAlertRequest {
            EntityId: 36_000_046,
            IsAlert: true,
        },
    )
    .expect("camera alert request");
    assert_eq!(cam_resp.ErrorCode, Some(ErrorCode::Success));
    assert_eq!(
        h.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(
                100,
                36_000_046,
                sonoro_gamesv_logic::helpers::quest_actions::is_multi_map_entity(
                    &h.state.assets,
                    36_000_046,
                ),
            ),
        Some("关卡.Common.状态.激活")
    );

    // 2. TeleControl2 DestroyCfg with DelayTime > 0 (Gameplay346: 29000180) must NOT destroy immediately on Throw,
    //    and LockBaseThrowing sets scene_item manipulatable_state = 7.
    {
        let mut sc = h.state.scene.take().unwrap();
        entity_cmd::call(
            &mut events,
            &mut sc,
            &h.state.fs,
            &h.state.assets,
            &mut h.state.conn,
            &h.state.player_components.basic,
            29_000_180,
            None,
            None,
        )
        .expect("spawn 29000180");
        h.state.scene = Some(sc);
    }
    let seed_nid = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(29_000_180)
        .expect("seed net_id");
    let seed_pb = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .entity(seed_nid)
        .unwrap()
        .to_proto(&h.state.assets, 0);
    assert!(seed_pb.ComponentPbs.iter().any(|c| matches!(
        &c.ComponentPb,
        Some(EntityComponentPbComponentPbOneof::BeControlledComponentPb(bc)) if bc.ConstateId == 29_000_180
    )));
    world_puzzle::handle_be_controlled_throw_request(
        &mut h.state,
        BeControlledThrowRequest {
            EntityId: seed_nid,
            ControlState: Some(EControlState::LockBaseThrowing),
            ThrowType: 1,
        },
    )
    .expect("throw LockBaseThrowing");
    assert_eq!(
        h.state
            .player_components
            .progress
            .info
            .get_key_int("item_bb:29000180:0"),
        7
    );
    assert!(
        !h.state
            .player_components
            .progress
            .info
            .has_claim("be_ctrl:destroy:29000180"),
        "Throw with DelayTime=2 must not destroy immediately before projectile hit"
    );

    // 3. ItemFoundation2 RangeAdsorption (map 100: 14000575 Gameplay037 + 14000418 Gameplay378).
    let fad_resp = events_misc::handle_foundation_request(
        &mut h.state,
        FoundationRequest {
            EntityId: 14_000_575,
            AccusedEntityId: 14_000_418,
            ActiveOperate: 1,
            ..Default::default()
        },
    )
    .expect("range adsorption foundation attach");
    assert_eq!(fad_resp.ErrorCode, Some(ErrorCode::Success));
    assert_eq!(
        h.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(
                100,
                14_000_575,
                sonoro_gamesv_logic::helpers::quest_actions::is_multi_map_entity(
                    &h.state.assets,
                    14_000_575,
                ),
            ),
        Some("关卡.Common.状态.激活")
    );

    // 4. DestructibleItem SkillDamage (branch2.2_Gameplay004: 109000053, WeaponDamage=None, SkillDamage=100)
    //    + RecoverDurability restoring full durability & clearing empty claims.
    {
        let mut sc = h.state.scene.take().unwrap();
        entity_cmd::call(
            &mut events,
            &mut sc,
            &h.state.fs,
            &h.state.assets,
            &mut h.state.conn,
            &h.state.player_components.basic,
            109_000_053,
            None,
            None,
        )
        .expect("spawn 109000053");
        h.state.scene = Some(sc);
    }
    let bramble_nid = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(109_000_053)
        .expect("bramble nid");
    let _ = h.drain_count();
    combat_sync::handle_throw_damage_request(
        &mut h.state,
        &mut events,
        ThrowDamageRequest {
            EntityId: bramble_nid,
            CalculateId: 200_000_023,
            ..Default::default()
        },
    )
    .expect("throw damage on bramble barrier");
    assert_eq!(
        h.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(
                100,
                109_000_053,
                sonoro_gamesv_logic::helpers::quest_actions::is_multi_map_entity(
                    &h.state.assets,
                    109_000_053,
                ),
            ),
        Some("物体.物体阶段.完全破坏")
    );
    assert!(
        h.state
            .player_components
            .progress
            .info
            .has_claim("durability_empty:m100:109000053")
    );

    let mut events_rec = EventQueue::new();
    {
        let mut sc = h.state.scene.take().unwrap();
        entity_cmd::call(
            &mut events_rec,
            &mut sc,
            &h.state.fs,
            &h.state.assets,
            &mut h.state.conn,
            &h.state.player_components.basic,
            109_000_053,
            None,
            None,
        )
        .expect("respawn 109000053 for recover");
        h.state.scene = Some(sc);
    }
    let _ = h.drain_count();
    {
        let mut qctx = h.state.quest_context(&mut events_rec);
        let mut cbs = quest_engine::action_callbacks();
        execute_action(
            &mut qctx,
            &mut cbs,
            0,
            0,
            &serde_json::json!({
                "Name": "RecoverDurability",
                "Params": { "EntityId": 109_000_053 }
            }),
        )
        .expect("RecoverDurability");
    }
    assert!(
        !h.state
            .player_components
            .progress
            .info
            .has_claim("durability_empty:m100:109000053")
    );
    assert!(
        h.drain_decoded::<ThrowDamageNotify>(ThrowDamageNotify::MSG_ID)
            .iter()
            .any(|n| n.Durability == 1)
    );

    // 5. Map 8 Category+State matching on ItemFoundation2 (134000755) + live BeControlledComponentPb + discharge on throw.
    let mut h8 = TestHarness::new("wp_found_cat_m8", Some(8));
    let mut ev8 = EventQueue::new();
    {
        let mut sc = h8.state.scene.take().unwrap();
        entity_cmd::call(
            &mut ev8,
            &mut sc,
            &h8.state.fs,
            &h8.state.assets,
            &mut h8.state.conn,
            &h8.state.player_components.basic,
            109_005_540,
            None,
            None,
        )
        .expect("spawn battery 109005540");
        h8.state.scene = Some(sc);
    }
    let bat_nid = h8
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(109_005_540)
        .expect("battery nid");
    // Match 2nd slot (高压) when battery state is 高压, and 1st slot (低压 -> 激活) when 低压!
    let bat_multi = sonoro_gamesv_logic::helpers::quest_actions::is_multi_map_entity(
        &h8.state.assets,
        109_005_540,
    );
    h8.state.player_components.quest.info.set_entity_state_in_map(
        8,
        109_005_540,
        "关卡.Common.状态.高压",
        bat_multi,
    );
    let _ = h8.drain_count();
    events_misc::handle_foundation_request(
        &mut h8.state,
        FoundationRequest {
            EntityId: 134_000_755,
            AccusedEntityId: bat_nid,
            ActiveOperate: 1,
            ..Default::default()
        },
    )
    .expect("attach high voltage battery");
    let notifies = h8.drain_decoded::<BeControlledPosInFoundationNotify>(
        BeControlledPosInFoundationNotify::MSG_ID,
    );
    assert_eq!(notifies.last().map(|n| n.MatchIndex), Some(2));
    let bat_pb = h8
        .state
        .scene
        .as_ref()
        .unwrap()
        .entity(bat_nid)
        .unwrap()
        .to_proto(&h8.state.assets, 0);
    assert!(bat_pb.ComponentPbs.iter().any(|c| matches!(
        &c.ComponentPb,
        Some(EntityComponentPbComponentPbOneof::BeControlledComponentPb(bc))
            if bc.RelationId == 134_000_755 && bc.MatchIndex == 2 && bc.ConstateId == 109_005_540
    )));
    // Throwing discharges foundation and clears RelationId/MatchIndex.
    world_puzzle::handle_be_controlled_throw_request(
        &mut h8.state,
        BeControlledThrowRequest {
            EntityId: bat_nid,
            ControlState: Some(EControlState::FreeThrowing),
            ThrowType: 1,
        },
    )
    .expect("throw from foundation");
    assert_eq!(
        h8.state
            .scene
            .as_ref()
            .unwrap()
            .entity(bat_nid)
            .unwrap()
            .world_item
            .be_controlled_relation_id,
        0
    );
    assert_eq!(
        h8.state
            .player_components
            .progress
            .info
            .get_key_int("controlled_foundation:109005540"),
        0
    );
    let disc = h8.drain_decoded::<BeControlledPosInFoundationNotify>(
        BeControlledPosInFoundationNotify::MSG_ID,
    );
    assert!(disc.iter().any(|n| n.MatchIndex == -1));
    // Re-pick sanity: harmless call.
    let _ = world_puzzle::handle_be_controlled_request(
        &mut h8.state,
        BeControlledRequest {
            EntityId: bat_nid,
            IsControl: false,
        },
    );
}

#[test]
fn world_puzzle_gears_buffs_casket_and_area_mechanics() {
    use sonoro_proto::enums::{AccessRangeType, BuffOperateType, ErrorCode};
    use sonoro_proto::pb::{
        AttachEntityRequest, AttachTargetEntityInfo, ConnectEntityInfo, ConnectEntityTarget,
        ConnectorConnectEntityRequest, DeadeyeShootHitRequest, EntityAttachChangeNotify,
        EntityBuffProducerOperateRequest, EntityBuffProducerRequest,
        EntityComponentPbComponentPbOneof, FlowerPollutionRequest, FoundationCoreOperateRequest,
        PlayerAccessCasketRequest, PlayerAccessRangeRequest, PlayerHandFoundationCoreChangeNotify,
        ProgressBarFinishRequest, SceneItemAttributeChangeNotify, TargetGearHitRequest, Vector,
    };

    // 1. Map 8: TargetGear (ChangeNextAndLockTargetState), TargetGearGroup, BuffConsumer, EffectArea BuffArea.
    let mut h8 = TestHarness::new("wp_gears_buff_m8", Some(8));
    let mut events = EventQueue::new();
    {
        let mut sc = h8.state.scene.take().unwrap();
        let mut role_storage = EntityComponentStorage::new(
            110_201,
            ConfigComponent {
                camp: 1,
                config_id: 1102,
                config_type: ConfigType::Character,
                entity_type: EntityType::Player,
                state: EntityState::Default,
            },
        );
        role_storage.direct_control = true;
        let role_ent = sc.spawn_with_net_id(110_201, role_storage).unwrap();
        sc.formation_info.cur_formation = 0;
        sc.formation_info.formations[0].cur_role = 1102;
        sc.formation_info.formations[0].roles[0] = Some(FormationRole {
            role_id: 1102,
            entity_id: role_ent.net_id,
            ..Default::default()
        });
        entity_cmd::call(
            &mut events,
            &mut sc,
            &h8.state.fs,
            &h8.state.assets,
            &mut h8.state.conn,
            &h8.state.player_components.basic,
            106_003_277,
            None,
            None,
        )
        .expect("spawn BuffConsumer 106003277");
        h8.state.scene = Some(sc);
    }

    // ChangeNextAndLockTargetState (102001708) advances "启动" -> "闭合", then stays locked on subsequent hit!
    let tg_lock_multi = sonoro_gamesv_logic::helpers::quest_actions::is_multi_map_entity(
        &h8.state.assets,
        102_001_708,
    );
    h8.state.player_components.quest.info.set_entity_state_in_map(
        8,
        102_001_708,
        "关卡.屏障生成机关.启动",
        tg_lock_multi,
    );
    combat_sync::handle_target_gear_hit_request(
        &mut h8.state,
        &mut events,
        TargetGearHitRequest {
            EntityId: 102_001_708,
            BulletTypes: vec![2],
            ..Default::default()
        },
    )
    .expect("lock gear 1st hit");
    assert_eq!(
        h8.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(8, 102_001_708, tg_lock_multi),
        Some("关卡.屏障生成机关.闭合")
    );
    combat_sync::handle_target_gear_hit_request(
        &mut h8.state,
        &mut events,
        TargetGearHitRequest {
            EntityId: 102_001_708,
            BulletTypes: vec![2],
            ..Default::default()
        },
    )
    .expect("lock gear 2nd hit stays locked");
    assert_eq!(
        h8.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(8, 102_001_708, tg_lock_multi),
        Some("关卡.屏障生成机关.闭合")
    );

    // TargetGearGroup (102002537 watching [102002269, 102002270, 102002271] all in "关卡.打击机关.状态5").
    for eid in [102_002_269, 102_002_270] {
        let m = sonoro_gamesv_logic::helpers::quest_actions::is_multi_map_entity(
            &h8.state.assets,
            i64::from(eid),
        );
        h8.state.player_components.quest.info.set_entity_state_in_map(
            8,
            i64::from(eid),
            "关卡.打击机关.状态5",
            m,
        );
    }
    let m271 = sonoro_gamesv_logic::helpers::quest_actions::is_multi_map_entity(
        &h8.state.assets,
        102_002_271,
    );
    h8.state.player_components.quest.info.set_entity_state_in_map(
        8,
        102_002_271,
        "关卡.打击机关.状态1",
        m271,
    );
    {
        let mut qctx = h8.state.quest_context(&mut events);
        let cbs = quest_engine::action_callbacks();
        sonoro_gamesv_logic::helpers::quest_actions::apply_entity_state_change(
            &mut qctx,
            &cbs,
            102_002_271,
            "关卡.打击机关.状态5",
        )
        .expect("complete last member of TargetGearGroup");
    }
    assert_eq!(
        h8.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(
                8,
                102_002_537,
                sonoro_gamesv_logic::helpers::quest_actions::is_multi_map_entity(
                    &h8.state.assets,
                    102_002_537,
                ),
            ),
        Some("关卡.Common.状态.完成"),
        "TargetGearGroup 102002537 must complete when all members reach 状态5"
    );

    // BuffConsumer ConstateId + Operate (640003001) + ProducerRequest completes 106003277.
    let bc_nid = h8
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(106_003_277)
        .unwrap();
    let bc_pb = h8
        .state
        .scene
        .as_ref()
        .unwrap()
        .entity(bc_nid)
        .unwrap()
        .to_proto(&h8.state.assets, 0);
    assert!(bc_pb.ComponentPbs.iter().any(|c| matches!(
        &c.ComponentPb,
        Some(EntityComponentPbComponentPbOneof::BuffConsumerComponentPb(b)) if b.ConstateId == 106_003_277
    )));
    events.clear();
    combat_sync::handle_entity_buff_producer_operate_request(
        &mut h8.state,
        &mut events,
        EntityBuffProducerOperateRequest {
            OpEntityId: bc_nid,
            OpType: Some(BuffOperateType::RemoveBuff),
        },
    )
    .expect("operate BuffConsumer remove buff");
    assert!(
        events
            .drain_all()
            .any(|e| matches!(e, Event::BuffRemovalById { buff_id: 640_003_001, .. }))
    );
    combat_sync::handle_entity_buff_producer_request(
        &mut h8.state,
        EntityBuffProducerRequest {
            BuffConsumerId: bc_nid,
        },
    )
    .expect("complete BuffConsumer");
    assert_eq!(
        h8.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(8, 106_003_277, true),
        Some("关卡.Common.状态.完成")
    );

    // ProgressBarFinishRequest completes ProgressBar entity (111900130).
    let pb_resp = world_puzzle::handle_progress_bar_finish_request(
        &mut h8.state,
        ProgressBarFinishRequest {
            EntityId: 111_900_130,
        },
    )
    .expect("progress bar finish");
    assert_eq!(pb_resp.ErrorCode, Some(ErrorCode::Success));
    assert_eq!(
        h8.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(8, 111_900_130, true),
        Some("关卡.Common.状态.完成")
    );

    // EffectAreaComponent BuffArea (2000046, inherits Type="BuffArea" from template, State="激活" -> Buff 631060003).
    let area_multi = sonoro_gamesv_logic::helpers::quest_actions::is_multi_map_entity(
        &h8.state.assets,
        2_000_046,
    );
    h8.state.player_components.quest.info.set_entity_state_in_map(
        8,
        2_000_046,
        "关卡.Common.状态.激活",
        area_multi,
    );
    events.clear();
    map::handle_player_access_range_request(
        &mut h8.state,
        &mut events,
        PlayerAccessRangeRequest {
            RangeEntityId: 2_000_046,
            AccessRangeType: Some(AccessRangeType::RangeEnter),
        },
    )
    .expect("enter BuffArea");
    let area_enter: Vec<_> = events.drain_all().collect();
    assert!(
        area_enter.iter().any(|e| matches!(
            e,
            Event::BuffAddition { buffs, .. } if buffs.iter().any(|b| b.id == 631_060_003)
        )),
        "entering active BuffArea 2000046 must enqueue BuffAddition(631060003)"
    );
    map::handle_player_access_range_request(
        &mut h8.state,
        &mut events,
        PlayerAccessRangeRequest {
            RangeEntityId: 2_000_046,
            AccessRangeType: Some(AccessRangeType::RangeLeave),
        },
    )
    .expect("exit BuffArea");
    let area_exit: Vec<_> = events.drain_all().collect();
    assert!(
        area_exit.iter().any(|e| matches!(
            e,
            Event::BuffRemovalById { buff_id: 631_060_003, .. }
        )),
        "exiting BuffArea 2000046 must enqueue BuffRemovalById(631060003)"
    );

    // 2. Map 100: ChangeByPartHit + SceneItemAttributeChangeNotify, ChangeTargetState, ElementalBoxFoundation,
    //    ElementalEffect, FlowerPollution, Connector, AttachEntity, Deadeye.
    let mut h100 = TestHarness::new("wp_m100_puzzles", Some(100));
    let mut ev100 = EventQueue::new();
    {
        let mut sc = h100.state.scene.take().unwrap();
        entity_cmd::call(
            &mut ev100,
            &mut sc,
            &h100.state.fs,
            &h100.state.assets,
            &mut h100.state.conn,
            &h100.state.player_components.basic,
            36_750_001,
            None,
            None,
        )
        .expect("spawn 36750001");
        h100.state.scene = Some(sc);
    }
    let part_nid = h100
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(36_750_001)
        .unwrap();
    let _ = h100.drain_count();
    combat_sync::handle_target_gear_hit_request(
        &mut h100.state,
        &mut ev100,
        TargetGearHitRequest {
            EntityId: part_nid,
            BulletTypes: vec![2],
            HitParts: vec![b"Collision1".to_vec()],
            ..Default::default()
        },
    )
    .expect("ChangeByPartHit Collision1");
    assert!(
        h100.drain_decoded::<SceneItemAttributeChangeNotify>(SceneItemAttributeChangeNotify::MSG_ID)
            .iter()
            .any(|n| n.EntityId == part_nid && n.IsAdd && n.AttributeId == -800_575_087),
        "ChangeByPartHit Collision1 must run ModifySceneItemAttributeTag and push SceneItemAttributeChangeNotify"
    );

    // ChangeTargetState (17850125) requires CompareEntitySelfState == 激活 -> 完成.
    let tg_multi = sonoro_gamesv_logic::helpers::quest_actions::is_multi_map_entity(
        &h100.state.assets,
        17_850_125,
    );
    h100.state.player_components.quest.info.set_entity_state_in_map(
        100,
        17_850_125,
        "关卡.Common.状态.激活",
        tg_multi,
    );
    combat_sync::handle_target_gear_hit_request(
        &mut h100.state,
        &mut ev100,
        TargetGearHitRequest {
            EntityId: 17_850_125,
            BulletTypes: vec![2],
            ..Default::default()
        },
    )
    .expect("ChangeTargetState hit");
    assert_eq!(
        h100.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(100, 17_850_125, tg_multi),
        Some("关卡.Common.状态.完成")
    );

    // FoundationCoreOperate (13850174): TakeOut -> PlayerHandFoundationCoreChangeNotify + OnObtainNucleusActions -> 激活;
    // return -> OnReturnNucleusActions -> 常态.
    let _ = h100.drain_count();
    events_misc::handle_foundation_core_operate_request(
        &mut h100.state,
        FoundationCoreOperateRequest {
            FoundationEntityIncId: 13_850_174,
            IsTakeOut: true,
        },
    )
    .expect("take out nucleus");
    assert!(
        h100.drain_decoded::<PlayerHandFoundationCoreChangeNotify>(
            PlayerHandFoundationCoreChangeNotify::MSG_ID
        )
        .iter()
        .any(|n| n.FromFoundationEntityId == 13_850_174 && n.FoundationCoreInfo.is_some())
    );
    assert_eq!(
        h100.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(100, 13_850_174, true),
        Some("关卡.Common.状态.激活")
    );
    events_misc::handle_foundation_core_operate_request(
        &mut h100.state,
        FoundationCoreOperateRequest {
            FoundationEntityIncId: 13_850_174,
            IsTakeOut: false,
        },
    )
    .expect("return nucleus");
    assert_eq!(
        h100.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(100, 13_850_174, true),
        Some("关卡.Common.状态.常态")
    );

    // ElementalEffect (40850037): PlayerAccessCasket enter -> OnActiveEffectActions (激活), exit -> OnLoseEffectActions (常态).
    explore::handle_player_access_casket_request(
        &mut h100.state,
        PlayerAccessCasketRequest {
            AccessEntityIncIds: vec![40_850_037],
            IsEnter: true,
            ..Default::default()
        },
    )
    .expect("enter elemental casket");
    assert_eq!(
        h100.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(100, 40_850_037, true),
        Some("关卡.Common.状态.激活")
    );
    explore::handle_player_access_casket_request(
        &mut h100.state,
        PlayerAccessCasketRequest {
            AccessEntityIncIds: vec![40_850_037],
            IsEnter: false,
            ..Default::default()
        },
    )
    .expect("exit elemental casket");
    assert_eq!(
        h100.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(100, 40_850_037, true),
        Some("关卡.Common.状态.常态")
    );

    // ConnectorConnectEntityRequest (17850157 connects -> level "激活" -> ConditionListener -> "解锁";
    // disconnecting inherits template DisconnectedState "常态").
    world_puzzle::handle_connector_connect_entity_request(
        &mut h100.state,
        ConnectorConnectEntityRequest {
            ConnectEntityInfo: Some(ConnectEntityInfo {
                SrcEntityId: 17_850_156,
                TargetEntityInfos: vec![ConnectEntityTarget {
                    TargetId: 17_850_157,
                    ConnectPortalIds: Vec::new(),
                }],
                IsConnect: true,
            }),
        },
    )
    .expect("connector connect");
    let conn_multi = sonoro_gamesv_logic::helpers::quest_actions::is_multi_map_entity(
        &h100.state.assets,
        17_850_157,
    );
    assert_eq!(
        h100.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(100, 17_850_157, conn_multi),
        Some("关卡.Common.状态.解锁")
    );
    world_puzzle::handle_connector_connect_entity_request(
        &mut h100.state,
        ConnectorConnectEntityRequest {
            ConnectEntityInfo: Some(ConnectEntityInfo {
                SrcEntityId: 17_850_156,
                TargetEntityInfos: vec![ConnectEntityTarget {
                    TargetId: 17_850_157,
                    ConnectPortalIds: Vec::new(),
                }],
                IsConnect: false,
            }),
        },
    )
    .expect("connector disconnect");
    assert_eq!(
        h100.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(100, 17_850_157, conn_multi),
        Some("关卡.Common.状态.常态")
    );

    // FlowerPollutionRequest applies SwitchToTargetState.
    events_misc::handle_flower_pollution_request(
        &mut h100.state,
        FlowerPollutionRequest {
            SourceEntityId: 17_850_156,
            TargetEntityId: 17_850_157,
            ManagerEntityId: 124_339,
            SwitchToTargetState: "关卡.Common.状态.完成".as_bytes().to_vec(),
        },
    )
    .expect("flower pollution");
    assert_eq!(
        h100.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(100, 17_850_157, true),
        Some("关卡.Common.状态.完成")
    );

    // AttachEntityRequest pushes EntityAttachChangeNotify.
    let _ = h100.drain_count();
    world_puzzle::handle_attach_entity_request(
        &mut h100.state,
        AttachEntityRequest {
            EntityId: part_nid,
            AttachEntity: Some(AttachTargetEntityInfo {
                TargetConfigId: 17_850_156,
                Actor: Vec::new(),
            }),
            RelatePos: Some(Vector {
                X: 10.0,
                Y: 20.0,
                Z: 30.0,
            }),
            ..Default::default()
        },
    )
    .expect("attach entity");
    assert!(
        h100.drain_decoded::<EntityAttachChangeNotify>(EntityAttachChangeNotify::MSG_ID)
            .iter()
            .any(|n| n.EntityId == part_nid)
    );

    // DeadeyeShootHitRequest advances hit entities (36000046).
    let de_multi = sonoro_gamesv_logic::helpers::quest_actions::is_multi_map_entity(
        &h100.state.assets,
        36_000_046,
    );
    h100.state.player_components.quest.info.set_entity_state_in_map(
        100,
        36_000_046,
        "关卡.Common.状态.常态",
        de_multi,
    );
    combat_sync::handle_deadeye_shoot_hit_request(
        &mut h100.state,
        DeadeyeShootHitRequest {
            InstId: 100,
            EntityIds: vec![36_000_046],
        },
    )
    .expect("deadeye shoot hit");
    assert_eq!(
        h100.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(100, 36_000_046, de_multi),
        Some("关卡.Common.状态.封锁")
    );
}

#[test]
fn world_puzzle_complete_mechanics_and_respawn_audit() {
    use sonoro_gamesv_data::tables::entity_components::extra::{
        AttachTargetComponent, FanComponent, HookLockPoint, JigsawFoundation,
    };
    use sonoro_gamesv_logic::component::entity::populate_extended_world_item_from_components;
    use sonoro_proto::PbMessage;
    use sonoro_proto::enums::GravityGearOperate;
    use sonoro_proto::pb::{
        ActiveDragonPoolRequest, ActiveDragonPoolResponse, AddReviveRegionRequest,
        AddReviveRegionResponse, AttributeInitRequest, AttributeInitResponse,
        BeControlledDestroyRequest, BoardGridPositionInfo, CheckGearRequest, CheckGearResponse,
        CommitBoardRequest, CommitBoardResponse, CommitBoardSuccessNotify,
        ExploreSkillActionRequest, ExploreSkillActionResponse, FarmGoldLevelPlayRequest,
        FarmGoldLevelPlayResponse, FarmGoldPointRequest, FarmGoldPointResponse,
        GameplayAttributeData, GetTraceQuestYuXueModeRequest, GetTraceQuestYuXueModeResponse,
        GetYuXueModeInfoRequest, GetYuXueModeInfoResponse, GravityGearRequest,
        GravityGearResponse, GridPlacementPbInfo, MapTravelSoarRewardRequest,
        MapTravelSoarRewardResponse, MapTravelTaskRewardRequest, MapTravelTaskRewardResponse,
        MontagePlayRequest, MontagePlayResponse, MovePlacementRequest,
        PartComponentInitRequest, PartComponentInitResponse, PartComponentPb, PartInformation,
        PolluteGridCellRequest, PolluteGridCellResponse, RemoveInstanceTimerRequest,
        RemoveInstanceTimerResponse, RemoveReviveRegionRequest, RemoveReviveRegionResponse,
        RoleQuestPointStateRequest, RoleQuestPointStateResponse, ScheduleNpcUpdatePosRequest,
        ScheduleNpcUpdatePosResponse, SetAlertUiVisibleRequest, SetAlertUiVisibleResponse,
        SetBtObjYuXueModeRequest, SetBtObjYuXueModeResponse, SetPlayerYuXueModeRequest,
        SetPlayerYuXueModeResponse, SpecialItemEquipRequest, SpecialItemEquipResponse,
        SpecialItemNotify, SpecialItemUnEquipRequest, SpecialItemUnEquipResponse,
        UnlockInstEntranceRequest, UnlockInstEntranceResponse, YuXueModeInfoNotify,
    };

    let send_req = |h: &mut TestHarness, msg_id: u16, payload: Vec<u8>, rpc_id: u16| -> Vec<(u16, Vec<u8>)> {
        let req_msg = crate::network::message::Message {
            header: crate::network::message::Header::Request(
                crate::network::message::RequestHeader {
                    seq_no: u32::from(rpc_id),
                    rpc_id,
                    msg_id,
                },
            ),
            payload,
        };
        crate::network::handlers::dispatch_message(&mut h.state, &req_msg)
            .expect("dispatch request");
        let mut frames = Vec::new();
        while let Ok(frame) = h.rx.try_recv() {
            if frame.len() < 3 {
                continue;
            }
            if let Ok(msg) = crate::network::message::Message::decode(&frame[3..]) {
                frames.push((msg.header.message_id(), msg.payload));
            }
        }
        frames
    };

    // 1) Template vs Level override precedence on spawn, persisted restore, and extended world_item.
    let mut tpl_comps = Components::default();
    tpl_comps.extra.push(ExtraEntry::AttachTargetComponent(Box::new(
        AttachTargetComponent {
            Disabled: Some(false),
            AttachTarget: Some(serde_json::json!({ "EntityId": 42 })),
            ..Default::default()
        },
    )));
    tpl_comps.extra.push(ExtraEntry::HookLockPoint(Box::new(HookLockPoint {
        Disabled: Some(true),
        DisableAtCreateStage: Some(true),
        ..Default::default()
    })));
    tpl_comps.extra.push(ExtraEntry::FanComponent(Box::new(FanComponent {
        InitCircle: Some(2),
        ..Default::default()
    })));
    tpl_comps.extra.push(ExtraEntry::JigsawFoundation(Box::new(
        JigsawFoundation {
            InitMatchList: vec![serde_json::json!({
                "EntityId": 1001,
                "Index": { "RowIndex": 0, "ColumnIndex": 0 }
            })],
            ..Default::default()
        },
    )));

    let mut lvl_comps = Components::default();
    lvl_comps.extra.push(ExtraEntry::AttachTargetComponent(Box::new(
        AttachTargetComponent {
            Disabled: Some(true),
            ..Default::default()
        },
    )));
    lvl_comps.extra.push(ExtraEntry::HookLockPoint(Box::new(HookLockPoint {
        Disabled: Some(false),
        DisableAtCreateStage: Some(false),
        ..Default::default()
    })));
    lvl_comps.extra.push(ExtraEntry::FanComponent(Box::new(FanComponent {
        InitCircle: None,
        ..Default::default()
    })));
    lvl_comps.extra.push(ExtraEntry::JigsawFoundation(Box::new(
        JigsawFoundation {
            InitMatchList: vec![serde_json::json!({
                "EntityId": 2002,
                "Index": { "RowIndex": 1, "ColumnIndex": 1 }
            })],
            ..Default::default()
        },
    )));
    tpl_comps.merge_into(&mut lvl_comps);
    let mut test_storage = EntityComponentStorage::new(
        999,
        ConfigComponent {
            camp: 0,
            config_id: 999,
            config_type: ConfigType::Level,
            entity_type: EntityType::SceneItem,
            state: EntityState::Default,
        },
    );
    populate_extended_world_item_from_components(&mut test_storage, 999, &lvl_comps, None);
    assert!(
        test_storage.world_item.dyn_attach.is_none(),
        "level AttachTargetComponent.Disabled=true must suppress template AttachTarget"
    );
    assert_eq!(lvl_comps.find_extra_entry_pair(ExtraKind::HookLockPoint).0.is_some(), true);

    let mut h8 = TestHarness::new("wp_complete_m8", Some(8));
    let mut ev8 = EventQueue::new();
    sonoro_gamesv_logic::handlers::weapon::ensure_role_weapons(
        &mut ev8,
        &h8.state.fs,
        &h8.state.assets,
        &mut h8.state.player_components.role,
        &mut h8.state.player_components.weapon,
    )
    .expect("ensure starter role weapons");
    let fan_pos = sonoro_gamesv_data::asset_indexes::entity_world_pos(
        &h8.state.assets.find_level_entity(8, 106_002_504).unwrap(),
    );
    {
        let mut sc = h8.state.scene.take().unwrap();
        // Real entity 106002504 (Gameplay162): template InitCircle=0, level InitCircle=1.
        entity_cmd::call(
            &mut ev8,
            &mut sc,
            &h8.state.fs,
            &h8.state.assets,
            &mut h8.state.conn,
            &h8.state.player_components.basic,
            106_002_504,
            None,
            None,
        )
        .expect("spawn 106002504");
        let fan_nid_init = sc.find_entity_net_id_by_config_id(106_002_504).unwrap();
        assert_eq!(
            sc.entity(fan_nid_init).unwrap().world_item.fan_turns,
            Some(1),
            "level FanComponent.InitCircle=1 must override template InitCircle=0 on spawn"
        );
        sc.save(&h8.state.fs).expect("save scene");
        h8.state.scene = Some(sc);
    }
    h8.state
        .player_components
        .quest
        .info
        .set_entity_shown_in_map(8, 106_002_504, false);
    {
        let mut ev_join = EventQueue::new();
        ev_join.enqueue(Event::InitialSceneJoin {
            player_id: 1,
            map_config_id: 8,
            instance_id: 8,
            location: fan_pos,
            rotation: None,
            pending_flow: None,
        });
        while let Some(ev) = ev_join.dequeue() {
            let mut rt = h8.state.as_runtime(
                &mut ev_join,
                Some(crate::network::handlers::activity::push_activity_update_notify),
            );
            sonoro_gamesv_logic::handlers::dispatch_event(&mut rt, ev)
                .expect("rejoin map8 event");
        }
    }
    {
        let mut sc = h8.state.scene.take().unwrap();
        for cfg_id in [109_700_617i64, 109_005_458i64, 111_005_398i64, 134_000_796i64] {
            entity_cmd::call(
                &mut ev8,
                &mut sc,
                &h8.state.fs,
                &h8.state.assets,
                &mut h8.state.conn,
                &h8.state.player_components.basic,
                cfg_id,
                None,
                None,
            )
            .expect("spawn map8 entity");
        }
        h8.state.scene = Some(sc);
    }
    let fan_nid = h8
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(106_002_504)
        .unwrap();
    assert_eq!(
        h8.state.scene.as_ref().unwrap().entity(fan_nid).unwrap().world_item.fan_turns,
        Some(1),
        "apply_stored_world_entity_overrides must preserve level FanComponent.InitCircle=1 on rejoin"
    );

    // 2) JigsawFoundation: Place(ToPlace=1 -> Actions), MovePlacement(UnmatchedActions + Actions),
    //    Place(ToPlace=0 -> UnmatchedActions), CommitBoard(StateChangeBehaviors on 激活).
    let board_multi = sonoro_gamesv_logic::helpers::quest_actions::is_multi_map_entity(
        &h8.state.assets,
        111_901_225,
    );
    events_misc::handle_place_item_on_board_request(
        &mut h8.state,
        PlaceItemOnBoardRequest {
            TargetBoardEntityId: 111_005_398,
            PlacementEntityId: 111_005_406,
            PosOnBoard: Some(BoardGridPositionInfo {
                Row: 2,
                Column: 1,
                RotAngle: 0,
            }),
            ToPlace: 1,
            ..Default::default()
        },
    )
    .expect("place jigsaw piece");
    assert_eq!(
        h8.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(8, 111_901_225, board_multi),
        Some("关卡.Common.状态.激活")
    );
    world_puzzle::handle_move_placement_request(
        &mut h8.state,
        MovePlacementRequest {
            TargetBoardEntityId: 111_005_398,
            PlacementEntityId: 111_005_406,
            PosOnBoard: Some(BoardGridPositionInfo {
                Row: 2,
                Column: 2,
                RotAngle: 0,
            }),
            ..Default::default()
        },
    )
    .expect("move jigsaw piece");
    assert_eq!(
        h8.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(8, 111_901_225, board_multi),
        Some("关卡.Common.状态.常态"),
        "MovePlacementRequest leaving matched cell must execute UnmatchedActions"
    );
    assert_eq!(
        h8.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(8, 111_901_226, true),
        Some("关卡.Common.状态.激活")
    );
    events_misc::handle_place_item_on_board_request(
        &mut h8.state,
        PlaceItemOnBoardRequest {
            TargetBoardEntityId: 111_005_398,
            PlacementEntityId: 111_005_406,
            PosOnBoard: Some(BoardGridPositionInfo {
                Row: 2,
                Column: 2,
                RotAngle: 0,
            }),
            ToPlace: 0,
            ..Default::default()
        },
    )
    .expect("remove jigsaw piece");
    assert_eq!(
        h8.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(8, 111_901_226, true),
        Some("关卡.Common.状态.常态"),
        "PlaceItemOnBoard(ToPlace=0) must execute UnmatchedActions"
    );

    let _ = h8.drain_count();
    let commit_frames = send_req(
        &mut h8,
        CommitBoardRequest::MSG_ID,
        CommitBoardRequest {
            BoardEntityId: 134_000_796,
        }
        .encode_to_vec(),
        201,
    );
    assert!(
        commit_frames
            .iter()
            .any(|(id, p)| *id == CommitBoardSuccessNotify::MSG_ID
                && CommitBoardSuccessNotify::decode(p).is_ok())
    );
    assert!(
        commit_frames
            .iter()
            .any(|(id, p)| *id == CommitBoardResponse::MSG_ID
                && CommitBoardResponse::decode(p).is_ok())
    );
    assert_eq!(
        h8.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(8, 134_000_920, true),
        Some("关卡.Common.状态.激活"),
        "CommitBoardRequest must run StateChangeBehaviors for 激活"
    );

    // 3) Timed RefreshGroupComponent exploding-fruit respawn (109700617 watching 109005458, Cd=2).
    let fruit_nid = h8
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(109_005_458)
        .unwrap();
    let before_destroy_ms = sonoro_gamesv_logic::scene::now_millis();
    world_puzzle::handle_be_controlled_destroy_request(
        &mut h8.state,
        BeControlledDestroyRequest {
            EntityId: fruit_nid,
        },
    )
    .expect("destroy fruit");
    assert!(
        h8.state
            .scene
            .as_ref()
            .unwrap()
            .find_entity_net_id_by_config_id(109_005_458)
            .is_none()
    );
    let now_ms = sonoro_gamesv_logic::scene::now_millis();
    let due_ms = h8
        .state
        .scene
        .as_ref()
        .unwrap()
        .world_controller_next_due_ms
        .expect("BeControlledDestroyRequest must arm world_controller_next_due_ms for RefreshGroup");
    assert!(
        due_ms >= before_destroy_ms + 1500 && due_ms <= now_ms + 2500,
        "unexpected RefreshGroup due_ms={due_ms} (before={before_destroy_ms}, now={now_ms})"
    );
    assert!(
        h8.state
            .scene
            .as_ref()
            .unwrap()
            .next_quest_wake_delay_ms(due_ms - 500)
            .is_some_and(|d| d <= 500),
        "next_quest_wake_delay_ms must wake on or before world_controller_next_due_ms"
    );
    h8.state
        .player_components
        .progress
        .info
        .set_key_int("refresh:due:109700617", now_ms - 10);
    h8.state
        .scene
        .as_mut()
        .unwrap()
        .world_controller_next_due_ms = Some(now_ms - 1);
    {
        let mut ev = EventQueue::new();
        let mut qctx = h8.state.quest_context(&mut ev);
        quest_engine::tree::on_timers_due(&mut qctx, now_ms).expect("world controller due");
    }
    let respawned_fruit_nid = h8
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(109_005_458)
        .expect("fruit must respawn when RefreshGroup timer expires");
    assert!(
        h8.state
            .scene
            .as_ref()
            .unwrap()
            .entity(respawned_fruit_nid)
            .unwrap()
            .visible
    );
    assert!(
        !h8.state
            .player_components
            .progress
            .info
            .has_claim("be_ctrl:destroy:109005458")
    );

    // 4) Map 100: ExploreSkillInteractGroupComponent (36000422 FollowShooterInteractPoint -> ArrivedConditionActions)
    //    and FollowShooterLeisureInteract action.
    let mut h100 = TestHarness::new("wp_complete_m100", Some(100));
    {
        let sc100 = h100.state.scene.as_mut().unwrap();
        assert_eq!(sc100.next_quest_wake_delay_ms(due_ms - 500), None);
        sc100.world_controller_next_due_ms = Some(due_ms);
        assert_eq!(
            sc100.next_quest_wake_delay_ms(due_ms - 500),
            Some(500),
            "clean Scene::next_quest_wake_delay_ms must reflect world_controller_next_due_ms"
        );
        sc100.world_controller_next_due_ms = None;
    }
    let mut ev100 = EventQueue::new();
    {
        let mut sc = h100.state.scene.take().unwrap();
        entity_cmd::call(
            &mut ev100,
            &mut sc,
            &h100.state.fs,
            &h100.state.assets,
            &mut h100.state.conn,
            &h100.state.player_components.basic,
            36_000_422,
            None,
            None,
        )
        .expect("spawn 36000422");
        h100.state.scene = Some(sc);
    }
    let floater_nid = h100
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(36_000_422)
        .unwrap();
    let _ = h100.drain_count();
    let esg_frames = send_req(
        &mut h100,
        ExploreSkillActionRequest::MSG_ID,
        ExploreSkillActionRequest {
            EntityId: floater_nid,
        }
        .encode_to_vec(),
        301,
    );
    assert!(
        esg_frames
            .iter()
            .any(|(id, p)| *id == ExploreSkillActionResponse::MSG_ID
                && ExploreSkillActionResponse::decode(p)
                    .is_ok_and(|r| r.Code == Some(ErrorCode::Success)))
    );
    assert_eq!(
        h100.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(100, 36_000_422, true),
        Some("关卡.Common.状态.激活"),
        "ExploreSkillInteractGroupComponent ArrivedConditionActions must activate 36000422"
    );
    {
        let mut ev = EventQueue::new();
        let mut qctx = h100.state.quest_context(&mut ev);
        let mut cbs = quest_engine::action_callbacks();
        execute_action(
            &mut qctx,
            &mut cbs,
            0,
            0,
            &serde_json::json!({
                "Name": "FollowShooterLeisureInteract",
                "Params": {
                    "Id": 24_000_042,
                    "InteractType": { "Type": "ResetToPlayer" }
                }
            }),
        )
        .expect("FollowShooterLeisureInteract");
    }
    assert_eq!(
        h100.state
            .player_components
            .progress
            .info
            .get_key_int("follow_shooter:leisure:24000042"),
        0
    );

    // 5) Full dispatch coverage of all 24 newly registered world/puzzle/gameplay RPCs.
    let f1 = send_req(
        &mut h8,
        CheckGearRequest::MSG_ID,
        CheckGearRequest {
            EntityId: 106_002_504,
        }
        .encode_to_vec(),
        401,
    );
    assert!(f1.iter().any(|(id, p)| *id == CheckGearResponse::MSG_ID
        && CheckGearResponse::decode(p).is_ok_and(|r| r.ErrorCode == Some(ErrorCode::Success))));

    let f2 = send_req(
        &mut h8,
        GravityGearRequest::MSG_ID,
        GravityGearRequest {
            GravityGearOperate: Some(GravityGearOperate::Active),
            EntityConfId: 106_002_504,
        }
        .encode_to_vec(),
        402,
    );
    assert!(f2.iter().any(|(id, p)| *id == GravityGearResponse::MSG_ID
        && GravityGearResponse::decode(p).is_ok_and(|r| r.ErrorCode == Some(ErrorCode::Success))));
    assert_eq!(
        h8.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(8, 106_002_504, true),
        Some("关卡.Common.状态.激活")
    );

    let f3 = send_req(
        &mut h8,
        ActiveDragonPoolRequest::MSG_ID,
        ActiveDragonPoolRequest { DragonPoolId: 1 }.encode_to_vec(),
        403,
    );
    assert!(f3.iter().any(|(id, p)| *id == ActiveDragonPoolResponse::MSG_ID
        && ActiveDragonPoolResponse::decode(p)
            .is_ok_and(|r| r.ErrorCode == Some(ErrorCode::Success) && r.ActiveStatus == 1)));

    let f4 = send_req(
        &mut h8,
        PolluteGridCellRequest::MSG_ID,
        PolluteGridCellRequest {
            TrapGridPlacementPbInfo: Some(GridPlacementPbInfo {
                ActorGuide: b"cell_a".to_vec(),
                X: 2,
                Y: 3,
                ..Default::default()
            }),
            IsPolluted: true,
        }
        .encode_to_vec(),
        404,
    );
    assert!(f4.iter().any(|(id, p)| *id == PolluteGridCellResponse::MSG_ID
        && PolluteGridCellResponse::decode(p).is_ok_and(|r| r.ErrorCode == Some(ErrorCode::Success))));

    let f5 = send_req(
        &mut h8,
        AddReviveRegionRequest::MSG_ID,
        AddReviveRegionRequest { ReviveId: 12 }.encode_to_vec(),
        405,
    );
    assert!(f5.iter().any(|(id, p)| *id == AddReviveRegionResponse::MSG_ID
        && AddReviveRegionResponse::decode(p).is_ok_and(|r| r.ErrorCode == Some(ErrorCode::Success))));
    let f6 = send_req(
        &mut h8,
        RemoveReviveRegionRequest::MSG_ID,
        RemoveReviveRegionRequest { ReviveId: 12 }.encode_to_vec(),
        406,
    );
    assert!(f6.iter().any(|(id, p)| *id == RemoveReviveRegionResponse::MSG_ID
        && RemoveReviveRegionResponse::decode(p).is_ok_and(|r| r.ErrorCode == Some(ErrorCode::Success))));

    let f7 = send_req(
        &mut h8,
        SpecialItemEquipRequest::MSG_ID,
        SpecialItemEquipRequest { ItemId: 70_140_001 }.encode_to_vec(),
        407,
    );
    assert!(f7.iter().any(|(id, p)| *id == SpecialItemEquipResponse::MSG_ID
        && SpecialItemEquipResponse::decode(p).is_ok_and(|r| r.ErrorCode == Some(ErrorCode::Success))));
    assert!(f7.iter().any(|(id, p)| *id == SpecialItemNotify::MSG_ID
        && SpecialItemNotify::decode(p).is_ok_and(|n| n.EquipItemId == 70_140_001)));

    let f8 = send_req(
        &mut h8,
        SpecialItemUnEquipRequest::MSG_ID,
        SpecialItemUnEquipRequest {}.encode_to_vec(),
        408,
    );
    assert!(f8.iter().any(|(id, p)| *id == SpecialItemUnEquipResponse::MSG_ID
        && SpecialItemUnEquipResponse::decode(p).is_ok_and(|r| r.ErrorCode == Some(ErrorCode::Success))));
    assert!(f8.iter().any(|(id, p)| *id == SpecialItemNotify::MSG_ID
        && SpecialItemNotify::decode(p).is_ok_and(|n| n.EquipItemId == 0)));

    let f9 = send_req(
        &mut h8,
        UnlockInstEntranceRequest::MSG_ID,
        UnlockInstEntranceRequest { EntranceId: 8700 }.encode_to_vec(),
        409,
    );
    assert!(f9.iter().any(|(id, p)| *id == UnlockInstEntranceResponse::MSG_ID
        && UnlockInstEntranceResponse::decode(p).is_ok_and(|r| r.ErrorCode == Some(ErrorCode::Success))));

    let f10 = send_req(
        &mut h8,
        RemoveInstanceTimerRequest::MSG_ID,
        RemoveInstanceTimerRequest { TimerId: 7 }.encode_to_vec(),
        410,
    );
    assert!(f10.iter().any(|(id, p)| *id == RemoveInstanceTimerResponse::MSG_ID
        && RemoveInstanceTimerResponse::decode(p)
            .is_ok_and(|r| r.ErrorCode == Some(ErrorCode::Success) && r.TimerId == 7)));

    let f11 = send_req(
        &mut h8,
        ScheduleNpcUpdatePosRequest::MSG_ID,
        ScheduleNpcUpdatePosRequest {
            EntityId: fan_nid,
            InstId: 8,
        }
        .encode_to_vec(),
        411,
    );
    assert!(f11.iter().any(|(id, p)| *id == ScheduleNpcUpdatePosResponse::MSG_ID
        && ScheduleNpcUpdatePosResponse::decode(p).is_ok_and(|r| r.ErrCode == Some(ErrorCode::Success))));

    let f12 = send_req(
        &mut h8,
        PartComponentInitRequest::MSG_ID,
        PartComponentInitRequest {
            EntityId: fan_nid,
            PartComponent: Some(PartComponentPb {
                PartLifeInfos: vec![PartInformation {
                    PartIndex: 1,
                    LifeValue: 500.0,
                    LifeMax: 500.0,
                    Activated: true,
                    PartTag: 0,
                }],
            }),
        }
        .encode_to_vec(),
        412,
    );
    assert!(f12.iter().any(|(id, p)| *id == PartComponentInitResponse::MSG_ID
        && PartComponentInitResponse::decode(p).is_ok()));
    assert_eq!(
        h8.state
            .scene
            .as_ref()
            .unwrap()
            .entity(fan_nid)
            .unwrap()
            .part
            .as_ref()
            .unwrap()
            .parts
            .len(),
        1
    );

    let f13 = send_req(
        &mut h8,
        AttributeInitRequest::MSG_ID,
        AttributeInitRequest {
            Id: fan_nid,
            Attributes: vec![GameplayAttributeData {
                AttributeType: Some(EAttributeType::Life),
                BaseValue: 1234,
                CurrentValue: 1200,
            }],
        }
        .encode_to_vec(),
        413,
    );
    assert!(f13.iter().any(|(id, p)| *id == AttributeInitResponse::MSG_ID
        && AttributeInitResponse::decode(p).is_ok_and(|r| r.Success && r.Id == fan_nid)));

    let f14 = send_req(
        &mut h8,
        MontagePlayRequest::MSG_ID,
        MontagePlayRequest { MontageIndex: 3 }.encode_to_vec(),
        414,
    );
    assert!(f14.iter().any(|(id, p)| *id == MontagePlayResponse::MSG_ID
        && MontagePlayResponse::decode(p).is_ok_and(|r| r.MontageIndex == 3)));

    let f15 = send_req(
        &mut h8,
        SetAlertUiVisibleRequest::MSG_ID,
        SetAlertUiVisibleRequest {
            AreaId: 100,
            Visible: true,
        }
        .encode_to_vec(),
        415,
    );
    assert!(f15.iter().any(|(id, p)| *id == SetAlertUiVisibleResponse::MSG_ID
        && SetAlertUiVisibleResponse::decode(p).is_ok_and(|r| r.ErrorCode == Some(ErrorCode::Success))));

    let f16 = send_req(
        &mut h8,
        SetPlayerYuXueModeRequest::MSG_ID,
        SetPlayerYuXueModeRequest { GlobalSetting: 1 }.encode_to_vec(),
        416,
    );
    assert!(f16.iter().any(|(id, p)| *id == SetPlayerYuXueModeResponse::MSG_ID
        && SetPlayerYuXueModeResponse::decode(p).is_ok_and(|r| r.ErrorCode == Some(ErrorCode::Success))));
    assert!(f16.iter().any(|(id, p)| *id == YuXueModeInfoNotify::MSG_ID
        && YuXueModeInfoNotify::decode(p).is_ok_and(|n| n.GlobalSetting == 1)));

    let f17 = send_req(
        &mut h8,
        SetBtObjYuXueModeRequest::MSG_ID,
        SetBtObjYuXueModeRequest {
            BtObjSetting: 1,
            BtType: Some(BtType::BtTypeQuest),
            BtObjId: 139_000_025,
        }
        .encode_to_vec(),
        417,
    );
    assert!(f17.iter().any(|(id, p)| *id == SetBtObjYuXueModeResponse::MSG_ID
        && SetBtObjYuXueModeResponse::decode(p).is_ok_and(|r| r.ErrorCode == Some(ErrorCode::Success))));

    let f18 = send_req(
        &mut h8,
        GetYuXueModeInfoRequest::MSG_ID,
        GetYuXueModeInfoRequest {}.encode_to_vec(),
        418,
    );
    assert!(f18.iter().any(|(id, p)| *id == GetYuXueModeInfoResponse::MSG_ID
        && GetYuXueModeInfoResponse::decode(p).is_ok_and(|r| r.ErrorCode == Some(ErrorCode::Success))));

    let f19 = send_req(
        &mut h8,
        GetTraceQuestYuXueModeRequest::MSG_ID,
        GetTraceQuestYuXueModeRequest {}.encode_to_vec(),
        419,
    );
    assert!(f19.iter().any(|(id, p)| *id == GetTraceQuestYuXueModeResponse::MSG_ID
        && GetTraceQuestYuXueModeResponse::decode(p).is_ok_and(|r| r.InYuXueMode)));

    let f20 = send_req(
        &mut h8,
        RoleQuestPointStateRequest::MSG_ID,
        RoleQuestPointStateRequest {}.encode_to_vec(),
        420,
    );
    assert!(f20.iter().any(|(id, p)| *id == RoleQuestPointStateResponse::MSG_ID
        && RoleQuestPointStateResponse::decode(p)
            .is_ok_and(|r| r.MaxPoint == 3 && r.CurrPoint == 3)));

    let f21 = send_req(
        &mut h8,
        MapTravelSoarRewardRequest::MSG_ID,
        MapTravelSoarRewardRequest { TaskId: 1 }.encode_to_vec(),
        421,
    );
    assert!(f21.iter().any(|(id, p)| *id == MapTravelSoarRewardResponse::MSG_ID
        && MapTravelSoarRewardResponse::decode(p).is_ok_and(|r| r.ErrorCode == Some(ErrorCode::Success))));

    let f22 = send_req(
        &mut h8,
        MapTravelTaskRewardRequest::MSG_ID,
        MapTravelTaskRewardRequest { TaskId: 1 }.encode_to_vec(),
        422,
    );
    assert!(f22.iter().any(|(id, p)| *id == MapTravelTaskRewardResponse::MSG_ID
        && MapTravelTaskRewardResponse::decode(p).is_ok_and(|r| r.ErrorCode == Some(ErrorCode::Success))));

    let f23 = send_req(
        &mut h8,
        FarmGoldLevelPlayRequest::MSG_ID,
        FarmGoldLevelPlayRequest {
            ActivityId: 103_300_001,
            InstId: 8701,
        }
        .encode_to_vec(),
        423,
    );
    assert!(f23.iter().any(|(id, p)| *id == FarmGoldLevelPlayResponse::MSG_ID
        && FarmGoldLevelPlayResponse::decode(p).is_ok_and(|r| r.ErrorCode == Some(ErrorCode::Success))));

    let f24 = send_req(
        &mut h8,
        FarmGoldPointRequest::MSG_ID,
        FarmGoldPointRequest {
            ActivityId: 103_300_001,
            Id: 1,
        }
        .encode_to_vec(),
        424,
    );
    assert!(f24.iter().any(|(id, p)| *id == FarmGoldPointResponse::MSG_ID
        && FarmGoldPointResponse::decode(p).is_ok_and(|r| r.ErrorCode == Some(ErrorCode::Success))));
}

#[test]
fn async_flow_set_player_pos_and_black_screen_audit() {
    use sonoro_gamesv_fs::scene_instance::ScenePlayer;
    use sonoro_gamesv_logic::event_queue::EventQueue;
    use sonoro_gamesv_logic::helpers::quest_engine;
    use sonoro_proto::enums::{BtType, GameCtxType, TeleportReason};
    use sonoro_proto::pb::{
        BlackScreenStatePush, FlowActionRequest, FlowEndRequest, FlowServerSkipNotify,
        FlowStartNotify, GameCtxPbCtxInfoOneof, TeleportNotify,
    };

    let mut h = TestHarness::new("async_flow_set_player_pos_and_black_screen_audit", Some(903));
    let mut events = EventQueue::new();
    {
        let sc = h.state.scene.as_mut().unwrap();
        sc.scene_loading_finished = true;
        sc.join_scene_pushed = true;
        if sc.instance.players.is_empty() {
            sc.instance.players.push(ScenePlayer {
                id: 1,
                group_type: 0,
                location: [-48310.0, 52584.0, 63100.0],
                rotation: [0.0, 0.0, 0.0],
            });
        }
    }
    let _ = h.drain_push_msg_ids();

    // 1. Async LevelA flow (剧情_2_2_阿维纽林主线, FlowId=5, StateId=29, Quest 145000005 Node 139)
    //    records active_async_blocking_flow_inc_id and suppresses premature black-screen clear.
    {
        let mut qctx = h.state.quest_context(&mut events);
        quest_engine::triggers::start_flow_params_bt(
            &mut qctx,
            145_000_005,
            139,
            BtType::BtTypeQuest,
            "剧情_2_2_阿维纽林主线",
            5,
            29,
            false,
            true,
        )
        .expect("start async blocking flow");
    }
    let starts: Vec<FlowStartNotify> = h.drain_decoded(FlowStartNotify::MSG_ID);
    assert_eq!(starts.len(), 1);
    assert!(starts[0].aAsync, "expected aAsync=true on async PlayFlow");
    let inc_id = starts[0].FlowIncId;
    assert_ne!(inc_id, 0);
    {
        let sc = h.state.scene.as_ref().unwrap();
        assert_eq!(sc.active_flow_inc_id, 0);
        assert_eq!(sc.active_async_blocking_flow_inc_id, inc_id);
    }

    for reason in [
        b"FlowActionSetPlotMode_WaitFadeIn".as_slice(),
        b"Plot_LastFadeEnd".as_slice(),
    ] {
        crate::network::handlers::minimal::handle_black_screen_state_push(
            &mut h.state,
            BlackScreenStatePush {
                IsOpen: true,
                BlackScreenReason: reason.to_vec(),
                ..Default::default()
            },
        )
        .expect("black screen push during blocking async flow");
    }
    let early_skips: Vec<FlowServerSkipNotify> = h.drain_decoded(FlowServerSkipNotify::MSG_ID);
    assert!(
        early_skips.is_empty(),
        "must not push FlowServerSkipNotify while async LevelA flow {inc_id} is active: {early_skips:?}"
    );

    // 2. FlowActionRequest(inc_id, 5000272 = SetPlayerPos) must attach FlowActionCtx so client finishes!
    crate::network::handlers::flow::handle_flow_action_request(
        &mut h.state,
        &mut events,
        FlowActionRequest {
            FlowIncId: inc_id,
            ActionId: 5_000_272,
        },
    )
    .expect("handle async FlowActionRequest SetPlayerPos");
    let tps: Vec<TeleportNotify> = h.drain_decoded(TeleportNotify::MSG_ID);
    assert_eq!(tps.len(), 1, "expected 1 TeleportNotify from SetPlayerPos");
    assert_eq!(tps[0].Reason, Some(TeleportReason::FlowAction));
    let gctx = tps[0]
        .GameCtx
        .as_ref()
        .expect("SetPlayerPos in async flow must include GameCtx");
    assert_eq!(gctx.CtxType, Some(GameCtxType::FlowActionCtx));
    match gctx.CtxInfo.as_ref() {
        Some(GameCtxPbCtxInfoOneof::FlowAction(fa)) => {
            assert_eq!(
                String::from_utf8_lossy(&fa.FlowListName),
                "剧情_2_2_阿维纽林主线"
            );
            assert_eq!(fa.FlowId, 5);
            assert_eq!(fa.StateId, 29);
            assert_eq!(fa.ActionId, 5_000_272);
        }
        other => panic!("expected FlowActionCtx, got {other:?}"),
    }

    // 3. SkipPlot close (IsOpen=false) clears active_async_blocking_flow_inc_id so later orphaned Plot_LastFadeEnd closes cleanly.
    crate::network::handlers::minimal::handle_black_screen_state_push(
        &mut h.state,
        BlackScreenStatePush {
            IsOpen: false,
            BlackScreenReason: "SkipPlot_剧情_2_2_阿维纽林主线,5,29"
                .as_bytes()
                .to_vec(),
            ..Default::default()
        },
    )
    .expect("SkipPlot false push");
    assert_eq!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .active_async_blocking_flow_inc_id,
        0
    );

    crate::network::handlers::minimal::handle_black_screen_state_push(
        &mut h.state,
        BlackScreenStatePush {
            IsOpen: true,
            BlackScreenReason: b"Plot_LastFadeEnd".to_vec(),
            ..Default::default()
        },
    )
    .expect("orphaned Plot_LastFadeEnd push");
    let late_skips: Vec<FlowServerSkipNotify> = h.drain_decoded(FlowServerSkipNotify::MSG_ID);
    assert!(
        late_skips.iter().any(|s| s.FadeOutScreen),
        "orphaned Plot_LastFadeEnd after async blocking flow finishes must push FlowServerSkipNotify"
    );

    // 4. Ending the async flow later must NOT duplicate already-executed SetPlayerPos (5000272).
    let _ = h.drain_push_msg_ids();
    crate::network::handlers::flow::handle_flow_end_request(
        &mut h.state,
        &mut events,
        FlowEndRequest {
            FlowIncId: inc_id,
            ..Default::default()
        },
    )
    .expect("end async flow");
    let dup_tps: Vec<TeleportNotify> = h.drain_decoded(TeleportNotify::MSG_ID);
    assert!(
        dup_tps.is_empty(),
        "already-executed SetPlayerPos 5000272 must not re-fire on async FlowEndRequest: {dup_tps:?}"
    );

    // 5. Async LevelD flow (剧情_2_2_阿维纽林主线, FlowId=5, StateId=37) must NOT set active_async_blocking_flow_inc_id.
    {
        let mut qctx = h.state.quest_context(&mut events);
        quest_engine::triggers::start_flow_params_bt(
            &mut qctx,
            145_000_005,
            579,
            BtType::BtTypeQuest,
            "剧情_2_2_阿维纽林主线",
            5,
            37,
            false,
            true,
        )
        .expect("start async LevelD flow");
    }
    let level_d_starts: Vec<FlowStartNotify> = h.drain_decoded(FlowStartNotify::MSG_ID);
    assert_eq!(level_d_starts.len(), 1);
    assert_eq!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .active_async_blocking_flow_inc_id,
        0
    );
}

#[test]
fn audit_180_calibrator_109008679_and_world_interact_buttons() {
    let mut h = TestHarness::new("audit180", Some(903));
    let mut events = EventQueue::new();
    let pid = h.state.player_id;

    role_helper::repair_account_roles_and_weapons(
        &h.state.fs,
        &h.state.assets,
        h.state.scene.as_mut(),
        &mut h.state.player_components.basic,
        &mut h.state.player_components.role,
        &mut h.state.player_components.weapon,
        &mut h.state.player_components.echo,
    )
    .expect("repair default role");

    let normal_tag_id = gameplay_tags::id_from_name(
        &h.state.assets.tables.gameplay_tag_remap,
        "关卡.Common.状态.常态",
    )
    .expect("normal state tag id");
    let lock_tag_id = gameplay_tags::id_from_name(
        &h.state.assets.tables.gameplay_tag_remap,
        "关卡.Common.属性.锁定",
    )
    .expect("lock attr tag id");
    assert_ne!(normal_tag_id, 0);
    assert_ne!(lock_tag_id, 0);

    // 1. LevelPlay blocking rules: monitor LP 109750010, Recall LPs (回顾_*), and Quest LPs
    //    referencing permanent (!InSleep && !IsHidden) open-world entities must NOT block
    //    109008679 / 109008403 / 109750267 / 109008689 / 169750420; meanwhile InSleep=true child
    //    109008335 IS blocked before 109000062 and unblocked once 109000062 is entered (despite 251700010).
    append_unique_int(
        &mut h.state.player_components.quest.info.progress.entered_level_plays,
        109_000_060,
    );
    for eid in [109_008_679i64, 109_008_403, 109_750_267, 109_008_689, 169_750_420] {
        let cfg = h
            .state
            .assets
            .find_level_entity(903, eid)
            .unwrap_or_else(|| panic!("entity {eid} in Map 903"));
        assert!(
            !scene_logic::is_blocked_world_entity_config(
                &h.state.assets,
                &h.state.player_components.quest.info,
                903,
                &cfg,
                false,
                false,
            ),
            "open-world entity {eid} must not be blocked by monitor/recall LPs"
        );
    }

    let sleep_calibrator = h
        .state
        .assets
        .find_level_entity(903, 109_008_335)
        .expect("109008335");
    assert!(
        scene_logic::is_blocked_world_entity_config(
            &h.state.assets,
            &h.state.player_components.quest.info,
            903,
            &sleep_calibrator,
            false,
            false,
        ),
        "InSleep child 109008335 must stay blocked before entering LP 109000062"
    );
    append_unique_int(
        &mut h.state.player_components.quest.info.progress.entered_level_plays,
        109_000_062,
    );
    assert!(
        !scene_logic::is_blocked_world_entity_config(
            &h.state.assets,
            &h.state.player_components.quest.info,
            903,
            &sleep_calibrator,
            false,
            false,
        ),
        "InSleep child 109008335 must unblock once LP 109000062 is entered despite Recall LP 251700010"
    );

    // 2. Persist hint tag 1937741205 on 109008679 and persisted Flow interact option on an unspawned entity,
    //    then notify_join_scene at (-51891.39, 55414.875, 64645.8125).
    h.state
        .player_components
        .progress
        .info
        .set_key_int("tag_ent:109008679:1937741205", 1);
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        let add_flow_opt: Value = serde_json::from_str(
            r#"{
                "Name": "AddFlowInteractOption",
                "Params": {
                    "EntityId": 109008679,
                    "Option": {
                        "Guid": "audit180-flow-opt-guid",
                        "TidContent": "Audit180Opt",
                        "Type": {
                            "Type": "Flow",
                            "Flow": {
                                "FlowListName": "剧情_2_2_阿维纽林主线",
                                "FlowId": 5,
                                "StateId": 1
                            }
                        }
                    }
                }
            }"#,
        )
        .unwrap();
        execute_action(&mut qctx, &mut cbs, 145_000_005, 136, &add_flow_opt)
            .expect("persist AddFlowInteractOption before spawn");
    }

    if let Some(sc) = h.state.scene.as_mut() {
        sc.instance.players.push(ScenePlayer {
            id: pid,
            group_type: 0,
            location: [-51_891.39, 55_414.875, 64_645.8125],
            rotation: [0.0; 3],
        });
    }
    let _ = h.drain_count();
    scene_logic::notify_join_scene(
        None,
        &mut events,
        &h.state.fs,
        &h.state.assets,
        &mut h.state.conn,
        pid,
        &mut h.state.player_components.scene,
        &h.state.player_components.basic,
        &mut h.state.player_components.role,
        &mut h.state.player_components.weapon,
        &mut h.state.player_components.motor,
        &mut h.state.player_components.echo,
        &mut h.state.player_components.inventory,
        &mut h.state.player_components.map,
        &mut h.state.player_components.quest,
        &mut h.state.player_components.progress,
        h.state.scene.as_mut().unwrap(),
        &mut h.state.buff_timers,
    )
    .expect("notify_join_scene near 109008679");

    crate::network::connection::drain_event_queue_best_effort(&mut events, &mut h.state);
    assert!(
        h.state.scene.as_ref().unwrap().current_role_entity_id() > 0,
        "notify_join_scene + UpdateFormations must spawn active role entity"
    );

    let joins: Vec<JoinSceneNotify> = h.drain_decoded(JoinSceneNotify::MSG_ID);
    let cal_pb = joins
        .iter()
        .filter_map(|j| j.SceneInfo.as_ref())
        .filter_map(|si| si.AoiData.as_ref())
        .flat_map(|aoi| aoi.Entities.iter())
        .find(|e| e.ConfigId == 109_008_679)
        .expect("109008679 must spawn in JoinSceneNotify AoiData at (-51891.39, 55414.875, 64645.8125)");
    let cal_nid = cal_pb.Id;

    let mut saw_gravity_down = false;
    let mut saw_normal_state_tag = false;
    let mut saw_hint_attr = false;
    let mut saw_normal_in_tags = false;
    let mut saw_hint_in_tags = false;
    let mut saw_lock_in_tags = false;
    let mut saw_flow_opt = false;

    for comp in &cal_pb.ComponentPbs {
        match comp.ComponentPb.as_ref() {
            Some(EntityComponentPbComponentPbOneof::GravityFlipComponent(gf)) => {
                saw_gravity_down = gf.Direction == Some(sonoro_proto::enums::DirectionType::GravityDown);
            }
            Some(EntityComponentPbComponentPbOneof::StateTagComponentPb(st)) => {
                assert_eq!(
                    st.StateTagId, normal_tag_id,
                    "109008679 StateTagId must be 常态 ({normal_tag_id}), not overwritten"
                );
                saw_normal_state_tag = true;
            }
            Some(EntityComponentPbComponentPbOneof::AttributesIdsComponentPb(attr)) => {
                saw_hint_attr = attr.PbSceneItemAttributeIds.contains(&1_937_741_205);
            }
            Some(EntityComponentPbComponentPbOneof::TagComponent(tc)) => {
                saw_normal_in_tags = tc.EntityCommonTags.contains(&normal_tag_id)
                    || tc.GameplayTags.iter().any(|t| t.Id == normal_tag_id && t.TagCount > 0);
                saw_hint_in_tags = tc.EntityCommonTags.contains(&1_937_741_205)
                    || tc.GameplayTags.iter().any(|t| t.Id == 1_937_741_205 && t.TagCount > 0);
                saw_lock_in_tags = tc.EntityCommonTags.contains(&lock_tag_id)
                    || tc.GameplayTags.iter().any(|t| t.Id == lock_tag_id && t.TagCount > 0);
            }
            Some(EntityComponentPbComponentPbOneof::InteractComponent(ic)) => {
                saw_flow_opt = ic
                    .DynamicInteractInfos
                    .iter()
                    .any(|d| d.OptionGuid == b"audit180-flow-opt-guid");
            }
            _ => {}
        }
    }
    assert!(saw_gravity_down, "109008679 must have GravityDown");
    assert!(saw_normal_state_tag, "109008679 must have 常态 StateTagComponentPb");
    assert!(saw_hint_attr, "109008679 must restore attribute 1937741205");
    assert!(saw_normal_in_tags, "109008679 TagComponent must contain 常态");
    assert!(saw_hint_in_tags, "109008679 TagComponent must contain 1937741205");
    assert!(!saw_lock_in_tags, "109008679 must NOT carry 锁定 tag");
    assert!(saw_flow_opt, "persisted AddFlowInteractOption must attach on spawn");

    // 3. RemoveFlowInteractOption clears persisted + live option.
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        let rm_flow_opt: Value = serde_json::from_str(
            r#"{"Name":"RemoveFlowInteractOption","Params":{"EntityId":109008679,"Flow":{"FlowListName":"剧情_2_2_阿维纽林主线","FlowId":5}}}"#,
        )
        .unwrap();
        execute_action(&mut qctx, &mut cbs, 145_000_005, 136, &rm_flow_opt)
            .expect("RemoveFlowInteractOption");
    }
    assert!(
        sonoro_gamesv_logic::helpers::quest_actions::load_persisted_flow_interact_options(
            &h.state.player_components.progress.info,
            109_008_679,
        )
        .is_empty(),
        "RemoveFlowInteractOption must clear persisted option"
    );

    // 4. ModifySceneItemAttributeTag preserves 常态 StateTagId while adding tag 1937741205.
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        let modify_tag: Value = serde_json::from_str(
            r#"{"Name":"ModifySceneItemAttributeTag","Params":{"Type":"Target","IsAddTag":true,"EntityIds":[109008679],"PerformanceTag":[1937741205]}}"#,
        )
        .unwrap();
        execute_action(&mut qctx, &mut cbs, 109_000_060, 12, &modify_tag)
            .expect("ModifySceneItemAttributeTag");
    }
    let st_after = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .entity(cal_nid)
        .unwrap()
        .state_tag
        .map(|st| st.state_tag_id);
    assert_eq!(
        st_after,
        Some(normal_tag_id),
        "ModifySceneItemAttributeTag must preserve 常态 state_tag_id"
    );

    // 5. LockEntity / UnlockEntity syncs 关卡.Common.属性.锁定 live + notifies + persists across rejoin.
    let _ = h.drain_count();
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        let lock_act: Value =
            serde_json::from_str(r#"{"Name":"LockEntity","Params":{"EntityIds":[109008679]}}"#)
                .unwrap();
        execute_action(&mut qctx, &mut cbs, 109_000_060, 12, &lock_act).expect("LockEntity");
    }
    let lock_notifies: Vec<sonoro_proto::pb::EntityCommonTagNotify> =
        h.drain_decoded(sonoro_proto::pb::EntityCommonTagNotify::MSG_ID);
    assert!(
        lock_notifies.iter().any(|n| n.Id == cal_nid
            && n.Tags.iter().any(|t| t.TagId == lock_tag_id && t.RemoveTagIds)),
        "LockEntity must push EntityCommonTagNotify adding 锁定: {lock_notifies:?}"
    );
    {
        let sc = h.state.scene.as_ref().unwrap();
        let tc = sc.entity(cal_nid).unwrap().tag.as_ref().unwrap();
        assert!(tc.tag_count(lock_tag_id) > 0);
    }

    // Rejoin while locked must keep 关卡.Common.属性.锁定 in JoinSceneNotify AoiData.
    let _ = h.drain_count();
    scene_logic::notify_join_scene(
        None,
        &mut events,
        &h.state.fs,
        &h.state.assets,
        &mut h.state.conn,
        pid,
        &mut h.state.player_components.scene,
        &h.state.player_components.basic,
        &mut h.state.player_components.role,
        &mut h.state.player_components.weapon,
        &mut h.state.player_components.motor,
        &mut h.state.player_components.echo,
        &mut h.state.player_components.inventory,
        &mut h.state.player_components.map,
        &mut h.state.player_components.quest,
        &mut h.state.player_components.progress,
        h.state.scene.as_mut().unwrap(),
        &mut h.state.buff_timers,
    )
    .expect("rejoin while locked");
    let locked_joins: Vec<JoinSceneNotify> = h.drain_decoded(JoinSceneNotify::MSG_ID);
    let locked_pb = locked_joins
        .iter()
        .filter_map(|j| j.SceneInfo.as_ref())
        .filter_map(|si| si.AoiData.as_ref())
        .flat_map(|aoi| aoi.Entities.iter())
        .find(|e| e.ConfigId == 109_008_679)
        .expect("109008679 in locked rejoin AoiData");
    assert!(
        locked_pb.ComponentPbs.iter().any(|c| matches!(
            c.ComponentPb.as_ref(),
            Some(EntityComponentPbComponentPbOneof::TagComponent(tc))
                if tc.EntityCommonTags.contains(&lock_tag_id)
                    || tc.GameplayTags.iter().any(|t| t.Id == lock_tag_id && t.TagCount > 0)
        )),
        "rejoin while locked must preserve 锁定 tag on 109008679"
    );

    // Unlock and verify removal notification + state.
    let _ = h.drain_count();
    {
        let mut qctx = h.state.quest_context(&mut events);
        let mut cbs = ActionCallbacks::default();
        let unlock_act: Value =
            serde_json::from_str(r#"{"Name":"UnlockEntity","Params":{"EntityIds":[109008679]}}"#)
                .unwrap();
        execute_action(&mut qctx, &mut cbs, 109_000_060, 12, &unlock_act).expect("UnlockEntity");
    }
    let unlock_notifies: Vec<sonoro_proto::pb::EntityCommonTagNotify> =
        h.drain_decoded(sonoro_proto::pb::EntityCommonTagNotify::MSG_ID);
    assert!(
        unlock_notifies.iter().any(|n| n.Id == cal_nid
            && n.Tags.iter().any(|t| t.TagId == lock_tag_id && !t.RemoveTagIds)),
        "UnlockEntity must push EntityCommonTagNotify removing 锁定: {unlock_notifies:?}"
    );
    {
        let sc = h.state.scene.as_ref().unwrap();
        let tc = sc.entity(cal_nid).unwrap().tag.as_ref().unwrap();
        assert_eq!(tc.tag_count(lock_tag_id), 0);
    }

    // 6. GravityFlipInteractRequest (GravityUp) teleports to 109008696 and completes LP 109000060 node 12!
    if let Some(sc) = h.state.scene.as_mut() {
        sc.scene_loading_finished = true;
        sc.join_scene_pushed = true;
    }
    h.state
        .player_components
        .progress
        .info
        .set_key_int("lp_state:109000060", 2);
    h.state
        .player_components
        .progress
        .info
        .mark_claim("lp_bt:109000060");
    for done_id in [142, 14, 116, 117, 118, 93, 92] {
        let key = format!("lp_node:109000060:{done_id}");
        h.state.player_components.progress.info.mark_claim(&key);
        h.state.player_components.progress.info.set_key_int(&key, 1);
    }
    for act_id in [1, 42, 43, 151, 163, 12, 165] {
        h.state
            .player_components
            .progress
            .info
            .set_key_int(&format!("lp_act:109000060:{act_id}"), 1);
    }
    if let Some(sc) = h.state.scene.as_mut() {
        sc.sent_lp_bt_trees.insert(109_000_060);
    }
    let _ = h.drain_count();
    let flip_resp = world_puzzle::handle_gravity_flip_interact_request(
        &mut h.state,
        GravityFlipInteractRequest {
            GravityFlipEntityId: cal_nid,
            TargetGravityFlipType: Some(GravityFlipType::GravityUp),
        },
    )
    .expect("gravity flip interact");
    assert_eq!(flip_resp.ErrorCode, Some(ErrorCode::Success));
    let tps: Vec<sonoro_proto::pb::TeleportNotify> =
        h.drain_decoded(sonoro_proto::pb::TeleportNotify::MSG_ID);
    assert_eq!(tps.len(), 1, "flipping 109008679 to Up must teleport to 109008696");
    assert_eq!(
        h.state
            .player_components
            .progress
            .info
            .get_key_int("lp_node:109000060:12"),
        1,
        "GravityFlipInteractRequest must flush quest conditions AFTER teleport so LP 109000060 node 12 completes"
    );

    // 7. Expanded interactive priority world entity coverage.
    for bp in [
        "Event_1_4_ExpressCar",            // TimelineTrackController
        "Gameplay017",                     // BurstCrystalFoundation
        "Gameplay_CXS17",                  // Chair
        "branch3.4_193_Gameplay11",        // DaemonHack
        "branch3.1_42_Event_PhantomExhibit", // ExhibitBase
        "Gameplay038",                     // InteractFoundation
        "branch3.4_193_Gameplay21",        // QuickHack
        "branch2.2_Gameplay003",           // GravityFlip
    ] {
        let synthetic = LevelEntityConfig {
            Id: 999_901,
            EntityId: 999_901,
            BlueprintType: bp.to_string(),
            MapId: 903,
            AreaId: 1,
            ..Default::default()
        };
        assert!(
            scene_logic::is_priority_world_entity(&h.state.assets, &synthetic),
            "interactive blueprint {bp} must be treated as priority world entity"
        );
    }
}

#[test]
fn audit_181_gravity_flip_proto3_wire_and_defaults() {
    use crate::network::message::Message;
    use sonoro_proto::PbMessage;
    use sonoro_proto::enums::{EControlState, GiantEcoNetType, IllustratedType, TeleportReason};
    use sonoro_proto::pb::{
        BeControlledRequest, BeControlledThrowRequest, CombatCommon, FsmStateBehaviorRequest,
        GiantDeliveryItemRequest, IllustratedReadRequest, TeleportNotify,
    };

    let drain_all_msgs = |h: &mut TestHarness| -> Vec<Message> {
        let mut out = Vec::new();
        while let Ok(frame) = h.rx.try_recv() {
            if frame.len() >= 3
                && let Ok(msg) = Message::decode(&frame[3..])
            {
                out.push(msg);
            }
        }
        out
    };

    // 1. Calibrator 109008679 in Map 903 with C# proto3 wire payload (omitting GravityUp = 0).
    let mut h = TestHarness::new("audit181", Some(903));
    let mut events = EventQueue::new();
    let pid = h.state.player_id;
    role_helper::repair_account_roles_and_weapons(
        &h.state.fs,
        &h.state.assets,
        h.state.scene.as_mut(),
        &mut h.state.player_components.basic,
        &mut h.state.player_components.role,
        &mut h.state.player_components.weapon,
        &mut h.state.player_components.echo,
    )
    .expect("repair default role");
    if let Some(sc) = h.state.scene.as_mut() {
        sc.instance.players.push(ScenePlayer {
            id: pid,
            group_type: 0,
            location: [-51_891.39, 55_414.875, 64_645.8125],
            rotation: [0.0; 3],
        });
    }
    scene_logic::notify_join_scene(
        None,
        &mut events,
        &h.state.fs,
        &h.state.assets,
        &mut h.state.conn,
        pid,
        &mut h.state.player_components.scene,
        &h.state.player_components.basic,
        &mut h.state.player_components.role,
        &mut h.state.player_components.weapon,
        &mut h.state.player_components.motor,
        &mut h.state.player_components.echo,
        &mut h.state.player_components.inventory,
        &mut h.state.player_components.map,
        &mut h.state.player_components.quest,
        &mut h.state.player_components.progress,
        h.state.scene.as_mut().unwrap(),
        &mut h.state.buff_timers,
    )
    .expect("notify_join_scene near 109008679");
    crate::network::connection::drain_event_queue_best_effort(&mut events, &mut h.state);

    let joins: Vec<JoinSceneNotify> = h.drain_decoded(JoinSceneNotify::MSG_ID);
    let cal_pb = joins
        .iter()
        .filter_map(|j| j.SceneInfo.as_ref())
        .filter_map(|si| si.AoiData.as_ref())
        .flat_map(|aoi| aoi.Entities.iter())
        .find(|e| e.ConfigId == 109_008_679)
        .expect("109008679 must spawn near player");
    let cal_nid = cal_pb.Id;

    // Setup LP 109000060 pre-state so node 12 finishes on flip to Up.
    if let Some(sc) = h.state.scene.as_mut() {
        sc.scene_loading_finished = true;
        sc.join_scene_pushed = true;
        sc.sent_lp_bt_trees.insert(109_000_060);
    }
    h.state
        .player_components
        .progress
        .info
        .set_key_int("lp_state:109000060", 2);
    h.state
        .player_components
        .progress
        .info
        .mark_claim("lp_bt:109000060");
    for done_id in [142, 14, 116, 117, 118, 93, 92] {
        let key = format!("lp_node:109000060:{done_id}");
        h.state.player_components.progress.info.mark_claim(&key);
        h.state.player_components.progress.info.set_key_int(&key, 1);
    }
    for act_id in [1, 42, 43, 151, 163, 12, 165] {
        h.state
            .player_components
            .progress
            .info
            .set_key_int(&format!("lp_act:109000060:{act_id}"), 1);
    }

    // Encode proto3 wire payload containing ONLY field 15 (GravityFlipEntityId), omitting default TargetGravityFlipType = 0.
    let csharp_wire_req = GravityFlipInteractRequest {
        GravityFlipEntityId: cal_nid,
        TargetGravityFlipType: None,
    };
    let wire_bytes = csharp_wire_req.encode_to_vec();
    let decoded_req = GravityFlipInteractRequest::decode(&wire_bytes)
        .expect("decode wire GravityFlipInteractRequest");
    assert_eq!(decoded_req.TargetGravityFlipType, None);

    let _ = h.drain_count();
    let flip_resp = world_puzzle::handle_gravity_flip_interact_request(&mut h.state, decoded_req)
        .expect("handle_gravity_flip_interact_request with omitted GravityUp");
    assert_eq!(flip_resp.ErrorCode, Some(ErrorCode::Success));
    assert_eq!(flip_resp.CurGravityFlipType, Some(GravityFlipType::GravityUp));

    let flip_msgs = drain_all_msgs(&mut h);
    assert!(
        !flip_msgs
            .iter()
            .any(|m| m.header.message_id() == GravityFlipUpdateTypeNotify::MSG_ID),
        "requesting player must not receive self-echo GravityFlipUpdateTypeNotify"
    );

    let teleports: Vec<TeleportNotify> = flip_msgs
        .iter()
        .filter(|m| m.header.message_id() == TeleportNotify::MSG_ID)
        .map(|m| TeleportNotify::decode(&m.payload).expect("decode TeleportNotify"))
        .collect();
    assert_eq!(teleports.len(), 1);
    let tp = &teleports[0];
    assert_eq!(tp.Reason, Some(TeleportReason::GravityFlip));
    let tpos = tp.Pos.as_ref().expect("TeleportNotify Pos");
    assert!((tpos.X - (-51_798.0)).abs() < 1.0);
    assert!((tpos.Y - 55_526.0).abs() < 1.0);
    assert!((tpos.Z - 65_626.0).abs() < 1.0);
    let tgrav = tp.Gravity.as_ref().expect("TeleportNotify Gravity");
    assert!((tgrav.X - 0.0).abs() < 1e-4 && (tgrav.Y - 0.0).abs() < 1e-4 && (tgrav.Z - 1.0).abs() < 1e-4);

    let cal_rot = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .entity(cal_nid)
        .unwrap()
        .position
        .unwrap()
        .rotation;
    assert!((cal_rot[0] - 180.0).abs() < 1e-4, "calibrator roll must update to 180° for Up: {cal_rot:?}");
    assert_eq!(
        h.state
            .player_components
            .progress
            .info
            .get_key_int("lp_node:109000060:12"),
        1,
        "LP 109000060 node 12 must complete after teleport"
    );

    // 2. PlayerAccessRangeRequest(RangeLeave) on 109008679 must NOT wipe player's [0, 0, 1] gravity.
    map::handle_player_access_range_request(
        &mut h.state,
        &mut events,
        PlayerAccessRangeRequest {
            RangeEntityId: cal_nid,
            AccessRangeType: Some(AccessRangeType::RangeLeave),
        },
    )
    .expect("RangeLeave on calibrator");
    let role_nid = h.state.scene.as_ref().unwrap().current_role_entity_id();
    let role_grav = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .entity(role_nid)
        .unwrap()
        .world_item
        .gravity
        .map(|g| g.location);
    assert_eq!(
        role_grav,
        Some([0.0, 0.0, 1.0]),
        "leaving calibrator halo must preserve player upward gravity"
    );

    // 3. Invalid direction rejection returns actual current CurGravityFlipType (Up) instead of None.
    let bad_resp = world_puzzle::handle_gravity_flip_interact_request(
        &mut h.state,
        GravityFlipInteractRequest {
            GravityFlipEntityId: cal_nid,
            TargetGravityFlipType: Some(GravityFlipType::GravityLeft),
        },
    )
    .expect("invalid direction check");
    assert_eq!(bad_resp.ErrorCode, Some(ErrorCode::GravityFlipTypeNotExist));
    assert_eq!(
        bad_resp.CurGravityFlipType,
        Some(GravityFlipType::GravityUp),
        "error response must carry current GravityUp so client rolls back accurately"
    );

    // 4. Relog/rejoin of 109008679 (saved Up) + DefaultGravity != Down spawns (109008481 Left@yaw0, 109750267 Right@yaw-90).
    let _ = h.drain_count();
    scene_logic::notify_join_scene(
        None,
        &mut events,
        &h.state.fs,
        &h.state.assets,
        &mut h.state.conn,
        pid,
        &mut h.state.player_components.scene,
        &h.state.player_components.basic,
        &mut h.state.player_components.role,
        &mut h.state.player_components.weapon,
        &mut h.state.player_components.motor,
        &mut h.state.player_components.echo,
        &mut h.state.player_components.inventory,
        &mut h.state.player_components.map,
        &mut h.state.player_components.quest,
        &mut h.state.player_components.progress,
        h.state.scene.as_mut().unwrap(),
        &mut h.state.buff_timers,
    )
    .expect("rejoin after flip to Up");
    crate::network::connection::drain_event_queue_best_effort(&mut events, &mut h.state);
    let rejoin_msgs = drain_all_msgs(&mut h);
    assert!(
        !rejoin_msgs
            .iter()
            .any(|m| m.header.message_id() == GravityFlipUpdateTypeNotify::MSG_ID),
        "rejoin must not push redundant GravityFlipUpdateTypeNotify"
    );
    let rejoins: Vec<JoinSceneNotify> = rejoin_msgs
        .iter()
        .filter(|m| m.header.message_id() == JoinSceneNotify::MSG_ID)
        .map(|m| JoinSceneNotify::decode(&m.payload).expect("decode JoinSceneNotify"))
        .collect();
    let cal_rejoin_pb = rejoins
        .iter()
        .filter_map(|j| j.SceneInfo.as_ref())
        .filter_map(|si| si.AoiData.as_ref())
        .flat_map(|aoi| aoi.Entities.iter())
        .find(|e| e.ConfigId == 109_008_679)
        .expect("109008679 in rejoin AoiData");
    assert!(
        (cal_rejoin_pb.Rot.as_ref().expect("Rot").Roll - 180.0).abs() < 1e-4,
        "rejoined 109008679 must carry Roll=180 in AoiData"
    );

    for (cid, expected_roll, expected_dir) in [
        (109_008_481i64, 90.0f32, [0.0f32, -1.0, 0.0]),
        (109_750_267i64, -90.0f32, [1.0f32, 0.0, 0.0]),
    ] {
        let cfg = h.state.assets.find_level_entity(903, cid).expect("calibrator cfg");
        let base_rot = sonoro_gamesv_data::asset_indexes::entity_world_rot(&cfg);
        let default_gv = cfg
            .ComponentsData
            .GravityFlipComponent
            .as_ref()
            .and_then(|g| g.DefaultGravity)
            .and_then(gravity_flip_from_default)
            .expect("DefaultGravity");
        let dir = gravity::gravity_flip_world_dir(base_rot, default_gv);
        assert!(
            (dir[0] - expected_dir[0]).abs() < 1e-4
                && (dir[1] - expected_dir[1]).abs() < 1e-4
                && (dir[2] - expected_dir[2]).abs() < 1e-4,
            "calibrator {cid} world dir mismatch: got {dir:?}, expected {expected_dir:?}"
        );
        let spawn_pos = sonoro_gamesv_data::asset_indexes::entity_world_pos(&cfg);
        let _ = h.drain_count();
        let nid = {
            let mut sc = h.state.scene.take().unwrap();
            let handle = entity_cmd::spawn_with_location_and_progress(
                &mut events,
                &mut sc,
                &h.state.fs,
                &h.state.assets,
                &mut h.state.conn,
                &h.state.player_components.basic,
                cid,
                None,
                None,
                None,
                spawn_pos,
                false,
                &h.state.player_components.progress.info,
                false,
                false,
            )
            .expect("spawn calibrator")
            .expect("calibrator handle");
            h.state.scene = Some(sc);
            handle.net_id
        };
        let spawned_rot = h
            .state
            .scene
            .as_ref()
            .unwrap()
            .entity(nid)
            .unwrap()
            .position
            .unwrap()
            .rotation;
        assert!(
            (spawned_rot[0] - expected_roll).abs() < 1e-4,
            "calibrator {cid} must spawn with Roll={expected_roll}, got {spawned_rot:?}"
        );
        let pb = h
            .state
            .scene
            .as_ref()
            .unwrap()
            .entity(nid)
            .unwrap()
            .to_proto(&h.state.assets, 0);
        assert!((pb.Rot.as_ref().expect("Rot").Roll - expected_roll).abs() < 1e-4);
    }

    // 5. Proto3 default-0 enum handlers when wire omits optional field (decodes as None).
    // 5a. BeControlledThrowRequest with ControlState: None == EControlState::LetGo.
    let mut h_throw = TestHarness::new("audit181_throw", Some(8));
    let mut ev_throw = EventQueue::new();
    {
        let mut sc = h_throw.state.scene.take().unwrap();
        entity_cmd::call(
            &mut ev_throw,
            &mut sc,
            &h_throw.state.fs,
            &h_throw.state.assets,
            &mut h_throw.state.conn,
            &h_throw.state.player_components.basic,
            122_006_287,
            None,
            None,
        )
        .expect("spawn 122006287");
        h_throw.state.scene = Some(sc);
    }
    let throw_nid = h_throw
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(122_006_287)
        .expect("122006287 net id");
    let _ = world_puzzle::handle_be_controlled_request(
        &mut h_throw.state,
        BeControlledRequest {
            EntityId: throw_nid,
            IsControl: true,
        },
    )
    .expect("be controlled hold");
    let throw_bytes = BeControlledThrowRequest {
        EntityId: throw_nid,
        ControlState: None,
        ThrowType: 0,
    }
    .encode_to_vec();
    let throw_req = BeControlledThrowRequest::decode(&throw_bytes).unwrap();
    assert_eq!(throw_req.ControlState, None);
    let throw_resp = world_puzzle::handle_be_controlled_throw_request(&mut h_throw.state, throw_req)
        .expect("throw LetGo omitted");
    assert_eq!(throw_resp.ErrorCode, Some(ErrorCode::Success));
    assert_eq!(
        h_throw
            .state
            .player_components
            .progress
            .info
            .get_key_int("item_bb:122006287:0"),
        11
    );
    let _ = EControlState::LetGo;

    // 5b. FsmStateBehaviorRequest with Type: None == FsmStateBehaviorType::Enter.
    let boss_nid = h_throw
        .state
        .scene
        .as_mut()
        .unwrap()
        .spawn(EntityComponentStorage::new(
            0,
            ConfigComponent {
                camp: 2,
                config_id: 900_001,
                config_type: ConfigType::Level,
                entity_type: EntityType::Monster,
                state: EntityState::Default,
            },
        ))
        .net_id;
    let fsm_graph = h_throw
        .state
        .assets
        .fsm_graphs
        .get("SM_MB1DaniyaMd00101")
        .expect("SM_MB1DaniyaMd00101 graph");
    h_throw
        .state
        .scene
        .as_mut()
        .unwrap()
        .entity_mut(boss_nid)
        .unwrap()
        .fsm = Some(FsmComponent::from_graph(fsm_graph, 0).expect("fsm graph"));
    let fsm_resp = crate::network::handlers::fsm::handle_fsm_state_behavior_request(
        &mut h_throw.state,
        Some(&CombatCommon {
            EntityId: boss_nid,
            ..Default::default()
        }),
        FsmStateBehaviorRequest {
            FsmId: 999_999,
            State: 1,
            Index: 0,
            Type: None,
        },
    );
    assert_ne!(
        fsm_resp.ErrorCode,
        Some(ErrorCode::ErrNotStateMachineBehavior),
        "omitted FsmStateBehaviorType (Enter=0) must proceed past guard to validate_behavior"
    );

    // 5c. GiantDeliveryItemRequest with GiantEcoType: None == GiantEcoNetType::Fire (0).
    let giant_bytes = GiantDeliveryItemRequest {
        GiantEcoType: None,
        ItemInfos: BTreeMap::from([(40_050_001, 1)]),
    }
    .encode_to_vec();
    let giant_req = GiantDeliveryItemRequest::decode(&giant_bytes).unwrap();
    assert_eq!(giant_req.GiantEcoType, None);
    h_throw
        .state
        .player_components
        .inventory
        .info
        .add_normal_item(40_050_001, 1);
    let giant_resp = events_misc::handle_giant_delivery_item_request(&mut h_throw.state, giant_req)
        .expect("giant delivery Fire=0");
    assert_eq!(giant_resp.ErrorCode, Some(ErrorCode::Success));
    assert_eq!(
        giant_resp
            .GiantEcoInfo
            .as_ref()
            .and_then(|g| g.GiantEcoType),
        Some(GiantEcoNetType::Fire)
    );

    // 5d. IllustratedReadRequest with Type: None == IllustratedType::Monster (0).
    h_throw
        .state
        .player_components
        .cosmetic
        .info
        .unlock_illustrated(0, 77_001, 0);
    assert!(
        !h_throw
            .state
            .player_components
            .cosmetic
            .info
            .find_illustrated(0, 77_001)
            .unwrap()
            .is_read
    );
    let ill_bytes = IllustratedReadRequest {
        Type: None,
        Id: 77_001,
    }
    .encode_to_vec();
    let ill_req = IllustratedReadRequest::decode(&ill_bytes).unwrap();
    assert_eq!(ill_req.Type, None);
    let ill_resp = crate::network::handlers::guide::handle_illustrated_read_request(&mut h_throw.state, ill_req)
        .expect("illustrated read Monster=0");
    assert_eq!(ill_resp.ErrorCode, Some(ErrorCode::Success));
    let _ = IllustratedType::Monster;
    assert!(
        h_throw
            .state
            .player_components
            .cosmetic
            .info
            .find_illustrated(0, 77_001)
            .unwrap()
            .is_read,
        "omitted IllustratedType (Monster=0) must mark Monster entry read"
    );
}

#[test]
fn audit_182_td_monster_battle_tags_and_barrier_unlock() {
    use sonoro_proto::pb::{
        ChangeStateConfirmRequest, ChangeStateNotify, ChangeStateRequest, CombatCommon,
        CombatReceivePackNotify, EntityCommonTagNotify, FsmConditionPassPush,
    };

    let spawn_cfg = |h: &mut TestHarness, events: &mut EventQueue, cfg_id: i64| -> i64 {
        {
            let mut sc = h.state.scene.take().unwrap();
            entity_cmd::call(
                events,
                &mut sc,
                &h.state.fs,
                &h.state.assets,
                &mut h.state.conn,
                &h.state.player_components.basic,
                cfg_id,
                None,
                None,
            )
            .unwrap_or_else(|e| panic!("spawn {cfg_id}: {e}"));
            h.state.scene = Some(sc);
        }
        crate::network::connection::drain_event_queue_best_effort(events, &mut h.state);
        h.state
            .scene
            .as_ref()
            .unwrap()
            .find_entity_net_id_by_config_id(i32::try_from(cfg_id).expect("cfg_id fits i32"))
            .unwrap_or_else(|| panic!("find net id for {cfg_id}"))
    };

    let advance_from_conduit_10017 =
        |h: &mut TestHarness,
         events: &mut EventQueue,
         nid: i64,
         to_state: i32,
         cond_indices: &[i32]| {
            let common = CombatCommon {
                EntityId: nid,
                ..Default::default()
            };
            let mut pack = Vec::new();
            for &cond_idx in cond_indices {
                crate::network::handlers::fsm::handle_fsm_condition_pass_push(
                    &mut h.state,
                    events,
                    Some(&common),
                    &mut pack,
                    FsmConditionPassPush {
                        FsmId: 10007,
                        FromState: 10017,
                        ToState: to_state,
                        ConditionIndex: cond_idx,
                        Value: true,
                    },
                );
            }
            let resp = crate::network::handlers::fsm::handle_change_state_request(
                &mut h.state,
                events,
                Some(&common),
                &mut pack,
                ChangeStateRequest {
                    FsmId: 10007,
                    FromState: 10017,
                    ToState: to_state,
                },
            );
            assert_eq!(
                resp.Error.as_ref().and_then(|e| e.ErrorCode),
                Some(ErrorCode::Success),
                "ChangeState 10017 -> {to_state} on nid={nid} failed: {:?}",
                resp.Error
            );
            let expected_leaf = if to_state == 10354 { 10355 } else { to_state };
            assert_eq!(
                resp.CurrentState, expected_leaf,
                "CurrentState after 10017 -> {to_state}"
            );
            crate::network::connection::drain_event_queue_best_effort(events, &mut h.state);
            pack
        };

    let extract_change_state = |item: &CombatReceiveData| -> Option<(i64, ChangeStateNotify)> {
        let Some(CombatReceiveDataMessageOneof::CombatNotifyData(notify)) = &item.Message else {
            return None;
        };
        let eid = notify.CombatCommon.as_ref().map_or(0, |c| c.EntityId);
        match &notify.Message {
            Some(CombatNotifyDataMessageOneof::ChangeStateNotify(ch)) => Some((eid, ch.clone())),
            _ => None,
        }
    };

    let extract_pack_changes = |pack: Vec<CombatReceiveData>| -> Vec<(i64, ChangeStateNotify)> {
        pack.iter().filter_map(extract_change_state).collect()
    };

    let drain_change_states = |h: &mut TestHarness| -> Vec<(i64, ChangeStateNotify)> {
        h.drain_decoded::<CombatReceivePackNotify>(CombatReceivePackNotify::MSG_ID)
            .into_iter()
            .flat_map(|pkt| pkt.Data.into_iter().filter_map(|item| extract_change_state(&item)))
            .collect()
    };

    let wake_fsm = |h: &mut TestHarness, events: &mut EventQueue, now_ms: i64| {
        events.enqueue(Event::FsmWake {
            entity_id: 0,
            now_ms,
        });
        crate::network::connection::drain_event_queue_best_effort(events, &mut h.state);
    };

    let exec_action =
        |h: &mut TestHarness, events: &mut EventQueue, owner: i32, node: i32, json_str: &str| {
            let act: Value = serde_json::from_str(json_str).expect("parse action json");
            let mut qctx = h.state.quest_context(events);
            let mut cbs = ActionCallbacks::default();
            execute_action(&mut qctx, &mut cbs, owner, node, &act)
                .expect("execute_action succeeds");
        };

    // 1. Assets.battle_tags loaded from assets.db and resolves exact AddTag hashes.
    let mut h903 = TestHarness::new("audit182_903", Some(903));
    let mut events = EventQueue::new();
    assert!(
        h903.state.assets.battle_tags.len() >= 100,
        "expected >=100 BattleTag entries loaded, got {}",
        h903.state.assets.battle_tags.len()
    );
    for (cfg_id, expected_tid, expected_name) in [
        (11, 1_057_052_684i32, "怪物.common.关卡.通信专用.屏障解除"),
        (1, 654_257_360i32, "怪物.common.关卡.通信专用.幻象落地开启"),
        (700_021, -1_185_800_379i32, "怪物.common.关卡.91a8c355.e95f0cb4"),
        (50_001, -1_388_064_516i32, "怪物.ML1ShiXiangGuiMd00201.复刷专用.触发进战"),
        (850_001, -1_860_812_214i32, "怪物.bcc9a8e3.d86bb03a.0fe8a616"),
    ] {
        let entry = h903
            .state
            .assets
            .battle_tag(cfg_id)
            .unwrap_or_else(|| panic!("missing BattleTag Id={cfg_id}"));
        assert_eq!(entry.AddTag, expected_name);
        let tid = gameplay_tags::id_from_name(
            &h903.state.assets.tables.gameplay_tag_remap,
            &entry.AddTag,
        )
        .unwrap_or_else(|| panic!("missing remap for {}", entry.AddTag));
        assert_eq!(tid, expected_tid);
    }

    let barrier_lock_tid = gameplay_tags::id_from_name(
        &h903.state.assets.tables.gameplay_tag_remap,
        "怪物.common.关卡.屏障锁定中",
    )
    .expect("屏障锁定中");
    let sleep_tid = gameplay_tags::id_from_name(
        &h903.state.assets.tables.gameplay_tag_remap,
        "怪物.common.关卡.生态.通用.睡觉",
    )
    .expect("睡觉");

    // 2. Real Map 903 LP 109000060 knights: spawn tags, SetBattleTags(11) -> 1057052684 -> 2 -> 1, relog persistence.
    let knight_cfgs = [109_008_676i64, 109_008_677, 161_750_635, 161_750_636];
    let mut knight_nids = Vec::new();
    for &cfg in &knight_cfgs {
        let nid = spawn_cfg(&mut h903, &mut events, cfg);
        {
            let sc = h903.state.scene.as_ref().unwrap();
            let tc = sc.entity(nid).unwrap().tag.as_ref().expect("knight tags");
            assert!(
                tc.tag_count(barrier_lock_tid) > 0,
                "knight {cfg} must spawn with 屏障锁定中 in gameplay_tags"
            );
            assert!(
                tc.tag_count(sleep_tid) > 0,
                "knight {cfg} must spawn with AiComponent.InitState.StandbyTags (睡觉) in gameplay_tags"
            );
            assert!(
                !tc.entity_common_tags.contains(&sleep_tid),
                "knight {cfg} StandbyTag 睡觉 must not be pushed as EntityCommonTags"
            );
        }
        let _ = advance_from_conduit_10017(&mut h903, &mut events, nid, 2, &[0]);
        knight_nids.push((cfg, nid));
    }

    let _ = h903.drain_count();
    exec_action(
        &mut h903,
        &mut events,
        109_000_060,
        13,
        r#"{
            "Name": "ExecBattleAction",
            "Params": {
                "BattleOption": {
                    "Type": "SetBattleTags",
                    "Configs": [
                        {"EntityId": 109008676, "TagConfigId": 11},
                        {"EntityId": 109008677, "TagConfigId": 11},
                        {"EntityId": 161750635, "TagConfigId": 11},
                        {"EntityId": 161750636, "TagConfigId": 11}
                    ]
                }
            }
        }"#,
    );

    let tag_notifies: Vec<EntityCommonTagNotify> =
        h903.drain_decoded(EntityCommonTagNotify::MSG_ID);
    for &(cfg, nid) in &knight_nids {
        assert!(
            tag_notifies.iter().any(|n| {
                n.Id == nid && n.Tags.iter().any(|t| t.TagId == 1_057_052_684 && t.RemoveTagIds)
            }),
            "knight {cfg} (nid={nid}) must receive EntityCommonTagNotify(1057052684, true): {tag_notifies:?}"
        );
        assert!(
            !tag_notifies
                .iter()
                .any(|n| n.Id == nid && n.Tags.iter().any(|t| t.TagId == 11)),
            "knight {cfg} must NEVER receive raw TagConfigId=11: {tag_notifies:?}"
        );
    }

    wake_fsm(&mut h903, &mut events, 2_000_000);
    let unlock_changes = drain_change_states(&mut h903);
    for &(cfg, nid) in &knight_nids {
        assert!(
            unlock_changes
                .iter()
                .any(|(eid, ch)| *eid == nid && ch.FsmId == 10007 && ch.FromState == 2 && ch.ToState == 1),
            "knight {cfg} (nid={nid}) must transition 2 -> 1 (C锁定屏障解除): {unlock_changes:?}"
        );
        let confirm = crate::network::handlers::fsm::handle_change_state_confirm_request(
            &mut h903.state,
            &mut events,
            Some(&CombatCommon {
                EntityId: nid,
                ..Default::default()
            }),
            &mut Vec::new(),
            ChangeStateConfirmRequest {
                FsmId: 10007,
                State: 1,
            },
        );
        assert_eq!(confirm.State, 1, "knight {cfg} confirms state 1");
        assert_eq!(
            h903.state
                .player_components
                .progress
                .info
                .get_key_int(&format!("battle_tag_ent:{cfg}:1057052684")),
            1,
            "knight {cfg} battle tag must persist in ProgressInfo"
        );
    }

    // Relog/respawn test on 109008676 with saved ProgressInfo.
    let saved_progress = h903.state.player_components.progress.info.clone();
    let mut h_relog = TestHarness::new("audit182_relog", Some(903));
    let mut ev_relog = EventQueue::new();
    h_relog.state.player_components.progress.info = saved_progress;
    let relog_cfg = h_relog
        .state
        .assets
        .find_level_entity(903, 109_008_676)
        .expect("109008676 cfg");
    let relog_pos = sonoro_gamesv_data::asset_indexes::entity_world_pos(&relog_cfg);
    let relog_nid = {
        let mut sc = h_relog.state.scene.take().unwrap();
        let handle = entity_cmd::spawn_with_location_and_progress(
            &mut ev_relog,
            &mut sc,
            &h_relog.state.fs,
            &h_relog.state.assets,
            &mut h_relog.state.conn,
            &h_relog.state.player_components.basic,
            109_008_676,
            None,
            None,
            None,
            relog_pos,
            false,
            &h_relog.state.player_components.progress.info,
            false,
            false,
        )
        .expect("respawn knight 109008676")
        .expect("knight handle");
        h_relog.state.scene = Some(sc);
        handle.net_id
    };
    crate::network::connection::drain_event_queue_best_effort(&mut ev_relog, &mut h_relog.state);
    {
        let sc = h_relog.state.scene.as_ref().unwrap();
        let st = sc.entity(relog_nid).unwrap();
        let tc = st.tag.as_ref().unwrap();
        assert!(tc.tag_count(1_057_052_684) > 0);
        assert!(tc.entity_common_tags.contains(&1_057_052_684));
        assert!(
            !st.world_item
                .scene_item_attributes
                .as_ref()
                .is_some_and(|a| a.contains(&1_057_052_684)),
            "battle_tag_ent must NOT pollute scene_item_attributes"
        );
    }
    let _ = h_relog.drain_count();
    let pack_relog = advance_from_conduit_10017(&mut h_relog, &mut ev_relog, relog_nid, 2, &[0]);
    wake_fsm(&mut h_relog, &mut ev_relog, 2_100_000);
    let mut relog_changes = extract_pack_changes(pack_relog);
    relog_changes.extend(drain_change_states(&mut h_relog));
    assert!(
        relog_changes
            .iter()
            .any(|(eid, ch)| *eid == relog_nid && ch.FsmId == 10007 && ch.FromState == 2 && ch.ToState == 1),
        "relogged knight with persisted battle_tag_ent:109008676:1057052684 must unseal 2 -> 1: {relog_changes:?}"
    );

    // 3. SendBattleEvents with TagConfigId=11 also resolves BattleTag and transitions 2 -> 1.
    let mut h_send = TestHarness::new("audit182_send", Some(903));
    let mut ev_send = EventQueue::new();
    let send_nid = spawn_cfg(&mut h_send, &mut ev_send, 109_008_676);
    let _ = advance_from_conduit_10017(&mut h_send, &mut ev_send, send_nid, 2, &[0]);
    let _ = h_send.drain_count();
    exec_action(
        &mut h_send,
        &mut ev_send,
        109_000_060,
        13,
        r#"{
            "Name": "ExecBattleAction",
            "Params": {
                "BattleOption": {
                    "Type": "SendBattleEvents",
                    "Configs": [{"EntityId": 109008676, "TagConfigId": 11}]
                }
            }
        }"#,
    );
    let send_tags: Vec<EntityCommonTagNotify> = h_send.drain_decoded(EntityCommonTagNotify::MSG_ID);
    assert!(
        send_tags.iter().any(|n| {
            n.Id == send_nid && n.Tags.iter().any(|t| t.TagId == 1_057_052_684 && t.RemoveTagIds)
        }),
        "SendBattleEvents(TagConfigId=11) must push 1057052684: {send_tags:?}"
    );
    wake_fsm(&mut h_send, &mut ev_send, 2_200_000);
    let send_changes = drain_change_states(&mut h_send);
    assert!(
        send_changes
            .iter()
            .any(|(eid, ch)| *eid == send_nid && ch.FsmId == 10007 && ch.FromState == 2 && ch.ToState == 1),
        "SendBattleEvents(11) must transition 2 -> 1: {send_changes:?}"
    );

    // 4. WuYinQu (InitState.Type == 2) landing via SetBattleTags(TagConfigId=1): 2000277 in Map 100.
    let mut h100 = TestHarness::new("audit182_100", Some(100));
    let mut ev100 = EventQueue::new();
    let wuyinqu_tag_id = gameplay_tags::id_from_name(
        &h100.state.assets.tables.gameplay_tag_remap,
        "怪物.common.关卡.无音区专用.怪物首次出场",
    )
    .expect("怪物首次出场");
    let wy_nid = spawn_cfg(&mut h100, &mut ev100, 2_000_277);
    {
        let tc = h100
            .state
            .scene
            .as_ref()
            .unwrap()
            .entity(wy_nid)
            .unwrap()
            .tag
            .as_ref()
            .unwrap();
        assert!(
            tc.tag_count(wuyinqu_tag_id) > 0,
            "InitState.Type=2 must add 怪物首次出场 ({wuyinqu_tag_id})"
        );
        assert!(
            !tc.entity_common_tags.contains(&wuyinqu_tag_id),
            "InitState.Type=2 tag must stay out of entity_common_tags"
        );
    }
    let _ = advance_from_conduit_10017(&mut h100, &mut ev100, wy_nid, 10019, &[0]);
    let _ = h100.drain_count();
    exec_action(
        &mut h100,
        &mut ev100,
        2_000_024,
        4,
        r#"{
            "Name": "ExecBattleAction",
            "Params": {
                "BattleOption": {
                    "Type": "SetBattleTags",
                    "Configs": [{"EntityId": 2000277, "TagConfigId": 1}]
                }
            }
        }"#,
    );
    let wy_tags: Vec<EntityCommonTagNotify> = h100.drain_decoded(EntityCommonTagNotify::MSG_ID);
    assert!(
        wy_tags
            .iter()
            .any(|n| n.Id == wy_nid && n.Tags.iter().any(|t| t.TagId == 654_257_360 && t.RemoveTagIds)),
        "SetBattleTags(1) must push 654257360: {wy_tags:?}"
    );
    wake_fsm(&mut h100, &mut ev100, 2_300_000);
    let wy_changes = drain_change_states(&mut h100);
    assert!(
        wy_changes
            .iter()
            .any(|(eid, ch)| *eid == wy_nid && ch.FsmId == 10007 && ch.FromState == 10019 && ch.ToState == 10020),
        "WuYinQu SetBattleTags(1) must transition 10019 -> 10020: {wy_changes:?}"
    );

    // 5. Special-birth (10354) wake via SetBattleTags(TagConfigId=700021) -> -1185800379 -> 10349.
    let sb_nid = spawn_cfg(&mut h100, &mut ev100, 29_000_221);
    let _ = advance_from_conduit_10017(&mut h100, &mut ev100, sb_nid, 10354, &[1, 2]);
    let _ = h100.drain_count();
    exec_action(
        &mut h100,
        &mut ev100,
        915_000_003,
        19,
        r#"{
            "Name": "ExecBattleAction",
            "Params": {
                "BattleOption": {
                    "Type": "SetBattleTags",
                    "Configs": [{"EntityId": 29000221, "TagConfigId": 700021}]
                }
            }
        }"#,
    );
    let sb_tags: Vec<EntityCommonTagNotify> = h100.drain_decoded(EntityCommonTagNotify::MSG_ID);
    assert!(
        sb_tags.iter().any(|n| {
            n.Id == sb_nid && n.Tags.iter().any(|t| t.TagId == -1_185_800_379 && t.RemoveTagIds)
        }),
        "SetBattleTags(700021) must push -1185800379: {sb_tags:?}"
    );
    wake_fsm(&mut h100, &mut ev100, 2_400_000);
    let sb_changes = drain_change_states(&mut h100);
    assert!(
        sb_changes
            .iter()
            .any(|(eid, ch)| *eid == sb_nid && ch.FsmId == 10007 && ch.FromState == 10354 && ch.ToState == 10349),
        "SpecialBirth SetBattleTags(700021) must transition 10354 -> 10349: {sb_changes:?}"
    );

    // 6. SetMonsterMoveTarget and ExitMonsterMoveTarget manage walk/run tags + persistence.
    let walk_tid = gameplay_tags::id_from_name(
        &h100.state.assets.tables.gameplay_tag_remap,
        "怪物.common.关卡.朝目标点移动.走",
    )
    .expect("walk move tag");
    let run_tid = gameplay_tags::id_from_name(
        &h100.state.assets.tables.gameplay_tag_remap,
        "怪物.common.关卡.朝目标点移动.跑",
    )
    .expect("run move tag");
    let _ = h100.drain_count();
    exec_action(
        &mut h100,
        &mut ev100,
        29_000_024,
        9,
        r#"{
            "Name": "ExecBattleAction",
            "Params": {
                "BattleOption": {
                    "Type": "SetMonsterMoveTarget",
                    "MonsterEntityIds": [29000221],
                    "MoveEvent": "怪物.common.关卡.朝目标点移动.走"
                }
            }
        }"#,
    );
    let move_walk_tags: Vec<EntityCommonTagNotify> = h100.drain_decoded(EntityCommonTagNotify::MSG_ID);
    assert!(
        move_walk_tags.iter().any(|n| {
            n.Id == sb_nid && n.Tags.iter().any(|t| t.TagId == walk_tid && t.RemoveTagIds)
        }),
        "SetMonsterMoveTarget(walk) must push walk tag {walk_tid}: {move_walk_tags:?}"
    );
    assert_eq!(
        h100.state
            .player_components
            .progress
            .info
            .get_key_int(&format!("battle_tag_ent:29000221:{walk_tid}")),
        1
    );

    exec_action(
        &mut h100,
        &mut ev100,
        29_000_024,
        9,
        r#"{
            "Name": "ExecBattleAction",
            "Params": {
                "BattleOption": {
                    "Type": "SetMonsterMoveTarget",
                    "MonsterEntityIds": [29000221],
                    "MoveEvent": "怪物.common.关卡.朝目标点移动.跑"
                }
            }
        }"#,
    );
    let _ = h100.drain_decoded::<EntityCommonTagNotify>(EntityCommonTagNotify::MSG_ID);
    {
        let tc = h100
            .state
            .scene
            .as_ref()
            .unwrap()
            .entity(sb_nid)
            .unwrap()
            .tag
            .as_ref()
            .unwrap();
        assert!(tc.tag_count(run_tid) > 0, "run tag must be active");
        assert_eq!(tc.tag_count(walk_tid), 0, "walk tag must be cleared on run");
    }
    assert_eq!(
        h100.state
            .player_components
            .progress
            .info
            .get_key_int(&format!("battle_tag_ent:29000221:{walk_tid}")),
        0
    );
    assert_eq!(
        h100.state
            .player_components
            .progress
            .info
            .get_key_int(&format!("battle_tag_ent:29000221:{run_tid}")),
        1
    );

    let _ = h100.drain_count();
    exec_action(
        &mut h100,
        &mut ev100,
        683_000_002,
        3000453,
        r#"{
            "Name": "ExecBattleAction",
            "Params": {
                "BattleOption": {
                    "Type": "ExitMonsterMoveTarget",
                    "TargetEntities": [29000221]
                }
            }
        }"#,
    );
    let exit_tags: Vec<EntityCommonTagNotify> = h100.drain_decoded(EntityCommonTagNotify::MSG_ID);
    assert!(
        exit_tags.iter().any(|n| {
            n.Id == sb_nid && n.Tags.iter().any(|t| !t.RemoveTagIds && (t.TagId == walk_tid || t.TagId == run_tid))
        }),
        "ExitMonsterMoveTarget must push removal notify: {exit_tags:?}"
    );
    {
        let tc = h100
            .state
            .scene
            .as_ref()
            .unwrap()
            .entity(sb_nid)
            .unwrap()
            .tag
            .as_ref()
            .unwrap();
        assert_eq!(tc.tag_count(walk_tid), 0);
        assert_eq!(tc.tag_count(run_tid), 0);
    }
    assert_eq!(
        h100.state
            .player_components
            .progress
            .info
            .get_key_int(&format!("battle_tag_ent:29000221:{run_tid}")),
        0
    );

    // 7. AiComponent.InitState types 3 (BarrierLock), 4 (Digital), 5 (MagneticStorm) & StateRepPerfList.
    let mut h8 = TestHarness::new("audit182_map8", Some(8));
    let mut ev8 = EventQueue::new();
    let assert_startup_tags = |h: &mut TestHarness, ev: &mut EventQueue, cfg_id: i64, tag_names: &[&str]| {
        let nid = spawn_cfg(h, ev, cfg_id);
        let tc = h
            .state
            .scene
            .as_ref()
            .unwrap()
            .entity(nid)
            .unwrap()
            .tag
            .as_ref()
            .unwrap();
        for name in tag_names {
            let tid = gameplay_tags::id_from_name(&h.state.assets.tables.gameplay_tag_remap, name)
                .unwrap_or_else(|| panic!("missing tag {name}"));
            assert!(
                tc.tag_count(tid) > 0,
                "entity {cfg_id} must have startup tag {name} ({tid})"
            );
        }
    };
    assert_startup_tags(&mut h100, &mut ev100, 42_750_086, &["怪物.common.关卡.屏障锁定中"]);
    assert_startup_tags(&mut h8, &mut ev8, 134_001_233, &["怪物.common.关卡.数码效果出生"]);
    assert_startup_tags(
        &mut h8,
        &mut ev8,
        242_750_033,
        &["怪物.common.关卡.定制出生.拉海洛磁暴"],
    );
    assert_startup_tags(
        &mut h8,
        &mut ev8,
        102_750_125,
        &[
            "怪物.common.关卡.94388b81.add45e7c.c99d3918",
            "怪物.common.关卡.94388b81.e8962848.7a6f53bc",
        ],
    );

    // 8. WaitBattleCondition with TagConfigId=11 resolves via BattleTag.AddTag (1057052684).
    let mut h_wait = TestHarness::new("audit182_wait", Some(903));
    let mut ev_wait = EventQueue::new();
    let _ = spawn_cfg(&mut h_wait, &mut ev_wait, 109_008_676);
    let wait_cond: Value = serde_json::from_str(
        r#"{"Type":"WaitBattleCondition","Count":0,"Option":[{"Type":"BattleTag","EntityId":109008676,"TagConfigId":11}]}"#,
    )
    .unwrap();
    let cond_map = wait_cond.as_object().unwrap();
    {
        let qctx = h_wait.state.quest_context(&mut ev_wait);
        assert!(
            !quest_engine::triggers::is_battle_attr_or_wait_satisfied(
                &qctx,
                cond_map,
                "WaitBattleCondition",
                0,
                1.0,
            ),
            "WaitBattleCondition(11) must be false before SetBattleTags(11)"
        );
    }
    exec_action(
        &mut h_wait,
        &mut ev_wait,
        109_000_060,
        13,
        r#"{
            "Name": "ExecBattleAction",
            "Params": {
                "BattleOption": {
                    "Type": "SetBattleTags",
                    "Configs": [{"EntityId": 109008676, "TagConfigId": 11}]
                }
            }
        }"#,
    );
    {
        let qctx = h_wait.state.quest_context(&mut ev_wait);
        assert!(
            quest_engine::triggers::is_battle_attr_or_wait_satisfied(
                &qctx,
                cond_map,
                "WaitBattleCondition",
                0,
                1.0,
            ),
            "WaitBattleCondition(11) must be true after SetBattleTags(11) applies 1057052684"
        );
    }
}

#[test]
fn audit_183_td_fsm_accuracy_active_replay_and_safe_repair() {
    use sonoro_gamesv_logic::fsm::{
        condition_evaluator, state_hierarchy, transition_engine,
        types::{
            ClientConditionRequirement, ConditionKey, EVAL_FLAG_WAIT_CLIENT, EvalContext,
        },
    };
    use sonoro_gamesv_logic::helpers::quest_actions;
    use sonoro_proto::pb::{
        AiHateEntity, AiHateRequest, ChangeStateConfirmRequest, ChangeStateNotify,
        ChangeStateRequest, CombatCommon, CombatNotifyDataMessageOneof, CombatPushData,
        CombatPushDataMessageOneof, CombatReceiveDataMessageOneof, CombatReceivePackNotify,
        CombatRequestData, CombatRequestDataMessageOneof, CombatResponseDataMessageOneof,
        CombatSendData, CombatSendDataMessageOneof, CombatSendPackRequest, FsmConditionPassPush,
        FuncOpenNotify, SceneChangeDataLayerNotify,
    };

    let spawn_cfg = |h: &mut TestHarness, events: &mut EventQueue, cfg_id: i64| -> i64 {
        {
            let mut sc = h.state.scene.take().unwrap();
            entity_cmd::call(
                events,
                &mut sc,
                &h.state.fs,
                &h.state.assets,
                &mut h.state.conn,
                &h.state.player_components.basic,
                cfg_id,
                None,
                None,
            )
            .unwrap_or_else(|e| panic!("spawn {cfg_id}: {e}"));
            h.state.scene = Some(sc);
        }
        crate::network::connection::drain_event_queue_best_effort(events, &mut h.state);
        h.state
            .scene
            .as_ref()
            .unwrap()
            .find_entity_net_id_by_config_id(i32::try_from(cfg_id).expect("cfg_id fits i32"))
            .unwrap_or_else(|| panic!("find net id for {cfg_id}"))
    };

    let send_combat_pack = |h: &mut TestHarness,
                            events: &mut EventQueue,
                            data: Vec<CombatSendData>|
     -> (Vec<ChangeStateNotify>, Vec<(i32, ErrorCode, i32)>) {
        let resp = crate::network::handlers::combat::handle_combat_send_pack_request(
            &mut h.state,
            events,
            CombatSendPackRequest {
                Data: data,
                HostPlayerId: 0,
            },
        )
        .expect("CombatSendPackRequest must return Ok");
        crate::network::connection::drain_event_queue_best_effort(events, &mut h.state);
        let mut notifies = Vec::new();
        let mut responses = Vec::new();
        if let Some(pack) = resp.ReceivePackNotify {
            for item in pack.Data {
                match item.Message {
                    Some(CombatReceiveDataMessageOneof::CombatNotifyData(n)) => {
                        if let Some(CombatNotifyDataMessageOneof::ChangeStateNotify(ch)) = n.Message
                        {
                            notifies.push(ch);
                        }
                    }
                    Some(CombatReceiveDataMessageOneof::CombatResponseData(r)) => {
                        match r.Message {
                            Some(CombatResponseDataMessageOneof::ChangeStateResponse(ch)) => {
                                let err = ch
                                    .Error
                                    .as_ref()
                                    .and_then(|e| e.ErrorCode)
                                    .unwrap_or(ErrorCode::UnKnownError);
                                responses.push((r.RequestId, err, ch.CurrentState));
                            }
                            Some(CombatResponseDataMessageOneof::ChangeStateConfirmResponse(cf)) => {
                                let err = cf
                                    .Error
                                    .as_ref()
                                    .and_then(|e| e.ErrorCode)
                                    .unwrap_or(ErrorCode::UnKnownError);
                                responses.push((r.RequestId, err, cf.State));
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
        }
        (notifies, responses)
    };

    let push_pass = |nid: i64, fsm_id: i32, from: i32, to: i32, idx: i32| -> CombatSendData {
        CombatSendData {
            Message: Some(CombatSendDataMessageOneof::Push(CombatPushData {
                CombatCommon: Some(CombatCommon {
                    EntityId: nid,
                    ..Default::default()
                }),
                Message: Some(CombatPushDataMessageOneof::FsmConditionPassPush(
                    FsmConditionPassPush {
                        FsmId: fsm_id,
                        FromState: from,
                        ToState: to,
                        ConditionIndex: idx,
                        Value: true,
                    },
                )),
            })),
        }
    };

    let req_change =
        |req_id: i32, nid: i64, fsm_id: i32, from: i32, to: i32| -> CombatSendData {
            CombatSendData {
                Message: Some(CombatSendDataMessageOneof::Request(CombatRequestData {
                    RequestId: req_id,
                    CombatCommon: Some(CombatCommon {
                        EntityId: nid,
                        ..Default::default()
                    }),
                    Message: Some(CombatRequestDataMessageOneof::ChangeStateRequest(
                        ChangeStateRequest {
                            FsmId: fsm_id,
                            FromState: from,
                            ToState: to,
                        },
                    )),
                })),
            }
        };

    let req_confirm = |req_id: i32, nid: i64, fsm_id: i32, state: i32| -> CombatSendData {
        CombatSendData {
            Message: Some(CombatSendDataMessageOneof::Request(CombatRequestData {
                RequestId: req_id,
                CombatCommon: Some(CombatCommon {
                    EntityId: nid,
                    ..Default::default()
                }),
                Message: Some(CombatRequestDataMessageOneof::ChangeStateConfirmRequest(
                    ChangeStateConfirmRequest {
                        FsmId: fsm_id,
                        State: state,
                    },
                )),
            })),
        }
    };

    let drain_conn_change_states = |h: &mut TestHarness| -> Vec<ChangeStateNotify> {
        let mut out = Vec::new();
        for pack in h.drain_decoded::<CombatReceivePackNotify>(CombatReceivePackNotify::MSG_ID) {
            for item in pack.Data {
                if let Some(CombatReceiveDataMessageOneof::CombatNotifyData(n)) = item.Message
                    && let Some(CombatNotifyDataMessageOneof::ChangeStateNotify(ch)) = n.Message
                {
                    out.push(ch);
                }
            }
        }
        out
    };

    // 1. Active LP 109000060 node 13 save (zero battle_tag_ent:* keys initially):
    //    level_play::sync_on_login replays SetBattleTags(11) -> 1057052684 cleanly and is idempotent.
    {
        let mut h = TestHarness::new("audit183_lp_replay", Some(903));
        let mut ev = EventQueue::new();
        let knights = [109_008_676_i32, 109_008_677, 161_750_635, 161_750_636];
        let mut nids = Vec::new();
        for &cfg in &knights {
            nids.push((cfg, spawn_cfg(&mut h, &mut ev, i64::from(cfg))));
        }
        h.state
            .player_components
            .progress
            .info
            .set_key_int("lp_state:109000060", 2);
        h.state
            .player_components
            .progress
            .info
            .set_key_int("lp_act:109000060:13", 1);
        h.state
            .player_components
            .quest
            .info
            .progress
            .entered_level_plays
            .push(109_000_060);
        let _ = h.drain_count();
        {
            let mut qctx = h.state.quest_context(&mut ev);
            let mut lp_ctx =
                sonoro_gamesv_logic::helpers::level_play::LevelPlayContext::from_quest_ctx(
                    &mut qctx,
                )
                .expect("lp ctx");
            level_play::sync_on_login(&mut lp_ctx).expect("lp sync_on_login");
        }
        crate::network::connection::drain_event_queue_best_effort(&mut ev, &mut h.state);
        {
            let now_ms = sonoro_gamesv_logic::scene::now_millis();
            let st = &mut h.state;
            let mut qctx = QuestContext {
                assets: &st.assets,
                fs: &st.fs,
                sink: &mut st.conn,
                scene: st.scene.as_mut(),
                scene_comp: Some(&mut st.player_components.scene),
                events: &mut ev,
                basic_comp: &mut st.player_components.basic,
                inventory_comp: &mut st.player_components.inventory,
                weapon_comp: &mut st.player_components.weapon,
                echo_comp: &mut st.player_components.echo,
                map_comp: &mut st.player_components.map,
                quest_comp: &mut st.player_components.quest,
                role_comp: None,
                guide_comp: Some(&mut st.player_components.guide),
                mail_comp: Some(&mut st.player_components.mail),
                progress_comp: Some(&mut st.player_components.progress),
                activity_notify: None,
            };
            fsm_handler::handle_fsm_wake(
                now_ms,
                &mut qctx,
                &st.assets,
                &mut st.player_components.role,
                &st.fs,
                &mut st.buff_timers,
            );
        }

        let premature_changes = drain_conn_change_states(&mut h);
        assert!(
            premature_changes.is_empty(),
            "active LP replay must not push premature ChangeStateNotify before client ChangeStateRequest: {premature_changes:?}"
        );
        for &(cfg, nid) in &nids {
            assert_eq!(
                h.state
                    .player_components
                    .progress
                    .info
                    .get_key_int(&format!("battle_tag_ent:{cfg}:1057052684")),
                1,
                "battle_tag_ent:{cfg}:1057052684 must be persisted"
            );
            let st = h.state.scene.as_ref().unwrap().entity(nid).unwrap();
            let tc = st.tag.as_ref().unwrap();
            assert!(
                tc.tag_count(1057052684) > 0,
                "knight {cfg} must have replayed battle tag 1057052684 on scene entity"
            );
        }

        let _ = h.drain_count();
        {
            let mut qctx = h.state.quest_context(&mut ev);
            let mut lp_ctx =
                sonoro_gamesv_logic::helpers::level_play::LevelPlayContext::from_quest_ctx(
                    &mut qctx,
                )
                .expect("lp ctx");
            level_play::sync_active_lp_battle_tag_actions(&mut lp_ctx)
                .expect("idempotent lp battle-tag sync");
        }
        let dup_count = h.drain_count();
        assert_eq!(
            dup_count, 0,
            "second sync_active_lp_battle_tag_actions call must be a no-op (idempotent)"
        );
    }

    // 2. Full knight (109008676, SM_MO1JTQiShiMd00001) wake & combat sequence via CombatSendPackRequest.
    {
        let mut h = TestHarness::new("audit183_knight_fsm", Some(903));
        let mut ev = EventQueue::new();
        let nid = spawn_cfg(&mut h, &mut ev, 109_008_676);

        // Step A: 10017 -> 2 (client prediction step in one CombatSendPackRequest: NO racing ChangeStateNotify).
        let (notifies, resps) = send_combat_pack(
            &mut h,
            &mut ev,
            vec![
                push_pass(nid, 10007, 10017, 2, 0),
                req_change(1, nid, 10007, 10017, 2),
            ],
        );
        assert!(
            notifies.is_empty(),
            "batched FsmConditionPassPush + ChangeStateRequest 10017->2 must NOT emit racing ChangeStateNotify: {notifies:?}"
        );
        assert_eq!(resps, vec![(1, ErrorCode::Success, 2)]);

        // Step B: Unseal via tag 1057052684 (server-driven pred=0 2 -> 1). Once unsealed, 1 -> 10031 (sleep trap)
        // must be suppressed while 1 -> 10008 (CondTaskFinish) promotes the knight cleanly into combat.
        let _ = h.drain_count();
        {
            let mut qctx = h.state.quest_context(&mut ev);
            quest_actions::apply_entity_gameplay_tag_change(&mut qctx, nid, &[1057052684], true);
        }
        crate::network::connection::drain_event_queue_best_effort(&mut ev, &mut h.state);
        {
            let now_ms = sonoro_gamesv_logic::scene::now_millis();
            let st = &mut h.state;
            let mut qctx = QuestContext {
                assets: &st.assets,
                fs: &st.fs,
                sink: &mut st.conn,
                scene: st.scene.as_mut(),
                scene_comp: Some(&mut st.player_components.scene),
                events: &mut ev,
                basic_comp: &mut st.player_components.basic,
                inventory_comp: &mut st.player_components.inventory,
                weapon_comp: &mut st.player_components.weapon,
                echo_comp: &mut st.player_components.echo,
                map_comp: &mut st.player_components.map,
                quest_comp: &mut st.player_components.quest,
                role_comp: None,
                guide_comp: Some(&mut st.player_components.guide),
                mail_comp: Some(&mut st.player_components.mail),
                progress_comp: Some(&mut st.player_components.progress),
                activity_notify: None,
            };
            fsm_handler::handle_fsm_wake(
                now_ms,
                &mut qctx,
                &st.assets,
                &mut st.player_components.role,
                &st.fs,
                &mut st.buff_timers,
            );
        }
        let unseal_nots = drain_conn_change_states(&mut h);
        assert!(
            unseal_nots.iter().any(|n| n.FsmId == 10007 && n.FromState == 2 && n.ToState == 1),
            "adding 1057052684 must trigger server-driven ChangeStateNotify 2 -> 1: {unseal_nots:?}"
        );

        let (n1, r1) = send_combat_pack(
            &mut h,
            &mut ev,
            vec![
                req_confirm(10, nid, 10007, 1),
                push_pass(nid, 10007, 1, 10031, 0),
            ],
        );
        assert_eq!(r1, vec![(10, ErrorCode::Success, 1)]);
        assert!(
            n1.is_empty(),
            "unsealed knight in 10158 (1) must suppress 1 -> 10031 ecology/sleep fallback: {n1:?}"
        );

        let (n_standby, r_standby) = send_combat_pack(
            &mut h,
            &mut ev,
            vec![push_pass(nid, 10007, 1, 10008, 0)],
        );
        assert!(r_standby.is_empty());
        assert!(
            n_standby.iter().any(|n| n.FsmId == 10007 && n.FromState == 1 && n.ToState == 10008),
            "unsealed knight 1 -> 10008 (CondTaskFinish) must emit ChangeStateNotify: {n_standby:?}"
        );

        let (n_c8, r_c8) = send_combat_pack(&mut h, &mut ev, vec![req_confirm(23, nid, 10007, 10008)]);
        assert!(n_c8.is_empty());
        assert_eq!(r_c8, vec![(23, ErrorCode::Success, 10286)]);

        // Apply player hate & advance timer past MaxTime (1500ms) for 10008 -> 10022 CondTimer + conduit grace.
        let (hate_nots, _) = send_combat_pack(
            &mut h,
            &mut ev,
            vec![CombatSendData {
                Message: Some(CombatSendDataMessageOneof::Request(CombatRequestData {
                    RequestId: 24,
                    CombatCommon: Some(CombatCommon {
                        EntityId: nid,
                        ..Default::default()
                    }),
                    Message: Some(CombatRequestDataMessageOneof::AiHateRequest(
                        AiHateRequest {
                            HateList: vec![AiHateEntity {
                                EntityId: 1,
                                HatredValue: 100,
                            }],
                        },
                    )),
                })),
            }],
        );
        assert!(hate_nots.is_empty());

        {
            let mut sc = h.state.scene.take().unwrap();
            if let Some(st) = sc.entity_mut(nid)
                && let Some(fsm) = st.fsm.as_mut()
                && let Some(rn) = fsm.runtime_nodes.iter_mut().find(|r| r.fsm_id == 10007)
            {
                for ts in &mut rn.active_since_ms {
                    *ts -= 2000;
                }
            }
            h.state.scene = Some(sc);
        }
        let (n_22, _) = send_combat_pack(
            &mut h,
            &mut ev,
            vec![
                push_pass(nid, 10007, 10008, 10022, 2),
                push_pass(nid, 10007, 10008, 10022, 4),
                push_pass(nid, 10007, 10008, 10022, 5),
            ],
        );
        assert!(
            n_22.iter().any(|n| n.FromState == 10008 && n.ToState == 10022),
            "10008->10022 (pred=0) must emit ChangeStateNotify: {n_22:?}"
        );

        let (n_cf_22, r_30) =
            send_combat_pack(&mut h, &mut ev, vec![req_confirm(30, nid, 10007, 10022)]);
        assert!(n_cf_22.is_empty());
        assert_eq!(r_30, vec![(30, ErrorCode::Success, 10365)]);

        let (n_12, _) =
            send_combat_pack(&mut h, &mut ev, vec![push_pass(nid, 10007, 10022, 10012, 1)]);
        assert!(
            n_12.iter().any(|n| n.FromState == 10022 && n.ToState == 10012),
            "10022->10012 (pred=0) must emit ChangeStateNotify: {n_12:?}"
        );

        let (n_cf_12, r_31) =
            send_combat_pack(&mut h, &mut ev, vec![req_confirm(31, nid, 10007, 10012)]);
        assert!(n_cf_12.is_empty());
        assert_eq!(r_31, vec![(31, ErrorCode::Success, 10013)]);

        let (combat_nots, combat_rs) = send_combat_pack(
            &mut h,
            &mut ev,
            vec![
                push_pass(nid, 10007, 10013, 3, 0),
                req_change(32, nid, 10007, 10013, 3),
            ],
        );
        assert!(combat_nots.is_empty(), "knight 10013->3 ChangeStateNotify: {combat_nots:?}");
        assert_eq!(combat_rs, vec![(32, ErrorCode::Success, 4)]);

        // Step C: Separate non-unsealed sleeping knight exercises batched client-predicted
        // ecology sleep chain 10032->10039->10291->10056->10292->8 -> AiHate -> 10293->10294->10008.
        let eco_nid = spawn_cfg(&mut h, &mut ev, 109_008_677);
        let (n2, r2) = send_combat_pack(
            &mut h,
            &mut ev,
            vec![
                push_pass(eco_nid, 10007, 10017, 10031, 0),
                req_change(39, eco_nid, 10007, 10017, 10031),
                push_pass(eco_nid, 10007, 10032, 10039, 1),
                req_change(41, eco_nid, 10007, 10032, 10039),
                push_pass(eco_nid, 10007, 10291, 10056, 1),
                push_pass(eco_nid, 10007, 10291, 10056, 3),
                req_change(42, eco_nid, 10007, 10291, 10056),
                push_pass(eco_nid, 10007, 10292, 8, 0),
                req_change(43, eco_nid, 10007, 10292, 8),
            ],
        );
        assert!(
            n2.is_empty(),
            "batched client-predicted 10032->10039->10291->10056->10292->8 must NOT emit racing ChangeStateNotify: {n2:?}"
        );
        assert_eq!(
            r2,
            vec![
                (39, ErrorCode::Success, 10032),
                (41, ErrorCode::Success, 10291),
                (42, ErrorCode::Success, 10292),
                (43, ErrorCode::Success, 8),
            ]
        );

        let (wake_nots, wake_rs) = send_combat_pack(
            &mut h,
            &mut ev,
            vec![
                CombatSendData {
                    Message: Some(CombatSendDataMessageOneof::Request(CombatRequestData {
                        RequestId: 44,
                        CombatCommon: Some(CombatCommon {
                            EntityId: eco_nid,
                            ..Default::default()
                        }),
                        Message: Some(CombatRequestDataMessageOneof::AiHateRequest(
                            AiHateRequest {
                                HateList: vec![AiHateEntity {
                                    EntityId: 1,
                                    HatredValue: 100,
                                }],
                            },
                        )),
                    })),
                },
                req_change(45, eco_nid, 10007, 8, 10293),
            ],
        );
        assert!(wake_nots.is_empty(), "knight 8->10293 ChangeStateNotify: {wake_nots:?}");
        assert_eq!(wake_rs, vec![(45, ErrorCode::Success, 10293)]);

        let (n_10294, r_10294) =
            send_combat_pack(&mut h, &mut ev, vec![push_pass(eco_nid, 10007, 10293, 10294, 0)]);
        assert!(r_10294.is_empty());
        assert!(
            n_10294.iter().any(|n| n.FromState == 10293 && n.ToState == 10294),
            "10293->10294 (pred=0) must emit ChangeStateNotify: {n_10294:?}"
        );

        let (n_cf_294, r_10294_cf) =
            send_combat_pack(&mut h, &mut ev, vec![req_confirm(46, eco_nid, 10007, 10294)]);
        assert!(n_cf_294.is_empty());
        assert_eq!(r_10294_cf, vec![(46, ErrorCode::Success, 10294)]);

        let (n_10008, r_10008) = send_combat_pack(
            &mut h,
            &mut ev,
            vec![
                push_pass(eco_nid, 10007, 10031, 10008, 2),
                push_pass(eco_nid, 10007, 10031, 10008, 4),
            ],
        );
        assert!(r_10008.is_empty());
        assert!(
            n_10008.iter().any(|n| n.FromState == 10031 && n.ToState == 10008),
            "10031->10008 (pred=0) must emit ChangeStateNotify: {n_10008:?}"
        );
    }

    // 3. Normal TD monster (161750354) flow 10017 -> 10010 -> 10376 -> 10008 via CombatSendPackRequest.
    {
        let mut h = TestHarness::new("audit183_td_normal", Some(903));
        let mut ev = EventQueue::new();
        let nid = spawn_cfg(&mut h, &mut ev, 161_750_354);
        let pack = vec![
            push_pass(nid, 10007, 10017, 10010, 1),
            push_pass(nid, 10007, 10017, 10010, 2),
            push_pass(nid, 10007, 10017, 10010, 3),
            req_change(40, nid, 10007, 10017, 10010),
            push_pass(nid, 10007, 10375, 10376, 1),
            push_pass(nid, 10007, 10375, 10376, 2),
            req_change(41, nid, 10007, 10375, 10376),
        ];
        let (nots, rs) = send_combat_pack(&mut h, &mut ev, pack);
        assert!(nots.is_empty(), "normal TD monster pred=1 must not have ChangeStateNotify race: {nots:?}");
        assert_eq!(
            rs,
            vec![
                (40, ErrorCode::Success, 10375),
                (41, ErrorCode::Success, 10376),
            ]
        );
        let (n_idle, _) =
            send_combat_pack(&mut h, &mut ev, vec![push_pass(nid, 10007, 10010, 10008, 1)]);
        assert!(
            n_idle.iter().any(|n| n.FromState == 10010 && n.ToState == 10008),
            "10010->10008 (pred=0) must emit ChangeStateNotify: {n_idle:?}"
        );
        let (n_cf, r_cf) =
            send_combat_pack(&mut h, &mut ev, vec![req_confirm(42, nid, 10007, 10008)]);
        assert!(n_cf.is_empty());
        assert_eq!(r_cf, vec![(42, ErrorCode::Success, 10286)]);
    }

    // 4. FSM engine unit/integration checks: CondTrue Type==4, taskless CondTaskFinish,
    //    TaskSkill + CondMontageTimeRemaining, and TransitionRule == 1 max-weight selection.
    {
        let assets = super::shared_assets();
        let ev_ctx = EvalContext::default();

        // 4a. CondTrue Type==4 on non-anim SM_MB1Wuguanzhe00601_Layer3 (13 -> 7, parent 5) passes without EVAL_FLAG_WAIT_CLIENT.
        let g_wu = assets
            .fsm_graphs
            .get("SM_MB1Wuguanzhe00601_Layer3")
            .expect("SM_MB1Wuguanzhe00601_Layer3");
        let c_wu = FsmComponent::from_graph(Arc::clone(&g_wu), 1_000).expect("FsmComponent wu");
        let p5 = g_wu.find_node(5).expect("node 5");
        let t13_7 = p5
            .Transitions
            .iter()
            .find(|t| t.From == 13 && t.To == 7)
            .expect("13 -> 7");
        let top4 = condition_evaluator::find_condition(&t13_7.Conditions, 0).expect("top cond");
        assert_eq!(top4.Type, Some(4));
        assert!(
            condition_evaluator::evaluate(&c_wu, 0, t13_7, &t13_7.Conditions, top4, &ev_ctx, 1, 0),
            "CondTrue Type==4 must pass without EVAL_FLAG_WAIT_CLIENT"
        );
        let ev_wait_only = EvalContext {
            flags: EVAL_FLAG_WAIT_CLIENT,
            ..Default::default()
        };
        assert!(
            condition_evaluator::evaluate(&c_wu, 0, t13_7, &t13_7.Conditions, top4, &ev_wait_only, 1, 0),
            "CondTrue Type==4 must also pass when EVAL_FLAG_WAIT_CLIENT is set"
        );

        // 4b. Taskless CondTaskFinish (SM_Common 10405 -> 10386, parent 10384) passes validation.
        let g_common = assets.fsm_graphs.get("SM_Common").expect("SM_Common");
        let c_common =
            FsmComponent::from_graph(Arc::clone(&g_common), 1_000).expect("FsmComponent common");
        let p10384 = g_common.find_node(10384).expect("10384");
        let t10405 = p10384
            .Transitions
            .iter()
            .find(|t| t.From == 10405 && t.To == 10386)
            .expect("10405 -> 10386");
        assert_eq!(t10405.Conditions[0].Type, Some(101));
        let mut buf_c = [0_i32; sonoro_gamesv_data::fsm_graph_registry::MAX_STATE_DEPTH];
        let len_c = state_hierarchy::build_active_path(&c_common, 10007, 10405, &mut buf_c)
            .expect("active path 10405");
        let path_common = &buf_c[..len_c];
        assert!(
            state_hierarchy::client_task_requirement_satisfied(
                &c_common,
                path_common,
                10405,
                10386,
                ClientConditionRequirement::Task,
            ),
            "taskless CondTaskFinish must be accepted"
        );

        // 4c. TaskSkill + CondMontageTimeRemaining (SM_ML1GuLongMd00101 7 -> 8, parent 5) passes validation.
        let g_gulong = assets
            .fsm_graphs
            .get("SM_ML1GuLongMd00101")
            .expect("SM_ML1GuLongMd00101");
        let c_gulong =
            FsmComponent::from_graph(Arc::clone(&g_gulong), 1_000).expect("FsmComponent gulong");
        let p5g = g_gulong.find_node(5).expect("5");
        let t7_8 = p5g
            .Transitions
            .iter()
            .find(|t| t.From == 7 && t.To == 8)
            .expect("7 -> 8");
        assert_eq!(t7_8.Conditions[0].Type, Some(103));
        let mut buf_g = [0_i32; sonoro_gamesv_data::fsm_graph_registry::MAX_STATE_DEPTH];
        let (_, len_g) = c_gulong
            .runtime_nodes
            .iter()
            .find_map(|rn| {
                state_hierarchy::build_active_path(&c_gulong, rn.fsm_id, 7, &mut buf_g)
                    .map(|len| (rn.fsm_id, len))
            })
            .expect("active path 7");
        let path_gulong = &buf_g[..len_g];
        assert!(
            state_hierarchy::client_task_requirement_satisfied(
                &c_gulong,
                path_gulong,
                7,
                8,
                ClientConditionRequirement::Montage,
            ),
            "TaskSkill + CondMontageTimeRemaining must be accepted"
        );

        // 4d. TransitionRule == 1 (SM_ML1LinrenMd00201 node 5 -> 6/7/8/9 weight 3 vs 10 weight 2):
        //     Never selects weight-2 target 10 when weight-3 targets are ready.
        let g_linren = assets
            .fsm_graphs
            .get("SM_ML1LinrenMd00201")
            .expect("SM_ML1LinrenMd00201");
        let p4 = g_linren.find_node(4).expect("parent 4");
        let c_base =
            FsmComponent::from_graph(Arc::clone(&g_linren), 1_000).expect("FsmComponent linren");
        let mut buf_l = [0_i32; sonoro_gamesv_data::fsm_graph_registry::MAX_STATE_DEPTH];
        let (fsm_root_id, len_l) = c_base
            .runtime_nodes
            .iter()
            .find_map(|rn| {
                state_hierarchy::build_active_path(&c_base, rn.fsm_id, 5, &mut buf_l)
                    .map(|len| (rn.fsm_id, len))
            })
            .expect("active path 5");
        let p5_path = &buf_l[..len_l];
        for now_ms in [100_i64, 500, 1234, 9876] {
            let mut c_rule = c_base.clone();
            let p5_times = vec![now_ms; p5_path.len()];
            assert!(
                transition_engine::enter_path(&mut c_rule, fsm_root_id, p5_path, &p5_times)
                    .is_ok()
            );
            for tr in p4.Transitions.iter().filter(|t| t.From == 5) {
                for cond in &tr.Conditions {
                    if cond.IsClient == Some(true) {
                        let _ = transition_engine::record_client_pass(
                            &mut c_rule,
                            ConditionKey {
                                fsm_id: fsm_root_id,
                                from: tr.From,
                                to: tr.To,
                                index: cond.Index,
                            },
                            true,
                        );
                    }
                }
            }
            let r_ctx = EvalContext {
                now_ms,
                ..Default::default()
            };
            let picked = transition_engine::find_ready_transition(&mut c_rule, fsm_root_id, &r_ctx)
                .expect("transition rule 1 eval")
                .expect("should pick ready weighted transition");
            assert_ne!(
                picked.to, 10,
                "TransitionRule == 1 must choose among max-weight (3) candidates rather than weight-2 node 10 at now_ms={now_ms}"
            );
        }
    }

    // 5. Safe Map-903 reconcile_account_state(ctx, true):
    //    Zero Map-8 SceneChangeDataLayerNotify, preserves trial_roles, skips redundant FuncOpenNotify when unlocked_systems == 0,
    //    and replays active LP 109000060 battle tags.
    {
        let mut h = TestHarness::new("audit183_safe_repair", Some(903));
        let mut ev = EventQueue::new();
        let knight_nid = spawn_cfg(&mut h, &mut ev, 109_008_676);
        h.state
            .player_components
            .progress
            .info
            .set_key_int("lp_state:109000060", 2);
        h.state
            .player_components
            .progress
            .info
            .set_key_int("lp_act:109000060:13", 1);
        h.state
            .player_components
            .quest
            .info
            .progress
            .entered_level_plays
            .push(109_000_060);

        {
            let qi = &mut h.state.player_components.quest.info;
            qi.finished_quests = vec![139_000_025, 139_000_026, 140_800_000, 102_000_000];
            let aq = qi.get_or_add_active_quest(145_000_005);
            aq.mark_node_active(136);
            qi.tracked_quest_id = 145_000_005;
            qi.env.trial_roles = vec![5_001_001];
        }

        // First deep repair unlocks any missing systems from finished Map-8 quests,
        // updates world.loaded_datalayers, preserves Map-903 trial roles, and replays LP 109000060 tags.
        let _ = h.drain_count();
        let rep1 = {
            let mut qctx = h.state.quest_context(&mut ev);
            quest_engine::reconcile_account_state(&mut qctx, true).expect("first deep repair")
        };
        crate::network::connection::drain_event_queue_best_effort(&mut ev, &mut h.state);
        assert_eq!(
            h.state.player_components.quest.info.env.trial_roles,
            vec![5_001_001],
            "active Map-903 quest 145000005 must preserve its trial role 5001001"
        );
        assert!(
            h.state
                .player_components
                .quest
                .info
                .world
                .loaded_datalayers
                .contains(&800003)
                && h.state
                    .player_components
                    .quest
                    .info
                    .world
                    .loaded_datalayers
                    .contains(&800007),
            "Map-8 quest 102000000 DataLayers 800003/800007 must still be recorded in world.loaded_datalayers"
        );
        let dl_notifies1: Vec<SceneChangeDataLayerNotify> =
            h.drain_decoded(SceneChangeDataLayerNotify::MSG_ID);
        for n in &dl_notifies1 {
            for &dl in n.LoadDataLayers.iter().chain(n.UnloadDataLayers.iter()) {
                assert!(
                    quest_actions::data_layer_belongs_to_scene(&h.state.assets, 903, dl),
                    "off-map DataLayer {dl} must NEVER be pushed to Map 903 client"
                );
            }
        }
        assert!(
            !dl_notifies1
                .iter()
                .any(|n| n.LoadDataLayers.contains(&800003) || n.LoadDataLayers.contains(&800007)),
            "off-map DataLayers 800003/800007 must NOT trigger Map-903 SceneChangeDataLayerNotify: {dl_notifies1:?}"
        );
        assert!(
            h.state
                .scene
                .as_ref()
                .unwrap()
                .entity(knight_nid)
                .unwrap()
                .tag
                .as_ref()
                .unwrap()
                .tag_count(1057052684)
                > 0,
            "reconcile_account_state(true) must replay active LP 109000060 knight tag 1057052684"
        );
        let _ = rep1;

        // Second deep repair on already-unlocked Map-903 state: unlocked_systems == 0 -> NO FuncOpenNotify, NO DataLayer notify.
        let _ = h.drain_count();
        let rep2 = {
            let mut qctx = h.state.quest_context(&mut ev);
            quest_engine::reconcile_account_state(&mut qctx, true).expect("second deep repair")
        };
        assert_eq!(rep2.unlocked_systems, 0);
        let pushes2 = h.drain_push_msg_ids();
        assert!(
            !pushes2.contains(&FuncOpenNotify::MSG_ID),
            "second repair with unlocked_systems == 0 must NOT emit FuncOpenNotify: {pushes2:?}"
        );
        assert!(
            !pushes2.contains(&SceneChangeDataLayerNotify::MSG_ID),
            "second repair must NOT emit SceneChangeDataLayerNotify: {pushes2:?}"
        );
    }

    // 6. Safe gm_pick_quest + heal_wiped_active_quest_progress on real player 597938510 Quest 145000005 state.
    {
        let mut h = TestHarness::new("audit183_quest_heal", Some(903));
        let mut ev = EventQueue::new();
        {
            let qi = &mut h.state.player_components.quest.info;
            let aq = qi.get_or_add_active_quest(145_000_005);
            aq.mark_node_active(136);
            append_unique_int(&mut aq.finished_nodes, 12);
            append_unique_int(&mut aq.finished_nodes, 2);
            qi.tracked_quest_id = 145_000_005;
        }
        {
            let mut qctx = h.state.quest_context(&mut ev);
            let ok = quest_engine::gm_pick_quest(&mut qctx, 145_000_005, false)
                .expect("gm_pick_quest non-forced");
            assert!(ok);
        }
        let aq_kept = h
            .state
            .player_components
            .quest
            .info
            .find_active_quest(145_000_005)
            .expect("145000005 still active");
        assert_eq!(aq_kept.active_nodes, vec![136]);
        assert!(aq_kept.finished_nodes.contains(&2));
        assert!(aq_kept.finished_nodes.contains(&12));

        // Simulate wiped 145000005 save from flag=true pick with player 597938510's 130 finished_child_quests IDs:
        const PLAYER_597938510_145000005_FC: &[i32] = &[
            12, 319, 614, 20, 22, 13, 23, 405, 191, 190, 36, 410, 585, 303, 413, 304, 414, 37,
            505, 38, 517, 503, 504, 415, 508, 509, 528, 526, 516, 507, 512, 513, 416, 196, 501,
            622, 420, 654, 656, 418, 655, 619, 417, 349, 422, 309, 306, 41, 210, 310, 42, 361, 24,
            27, 299, 569, 441, 454, 455, 300, 298, 49, 423, 50, 143, 53, 51, 213, 424, 46, 523,
            425, 144, 520, 44, 45, 524, 525, 535, 31, 32, 33, 645, 644, 467, 466, 465, 60, 61, 26,
            2, 14, 450, 449, 294, 534, 533, 236, 446, 531, 326, 62, 611, 447, 247, 365, 388, 386,
            364, 363, 372, 474, 64, 445, 63, 471, 472, 67, 327, 402, 426, 366, 579, 578, 139, 430,
            475, 477, 391, 390,
        ];
        {
            let qi = &mut h.state.player_components.quest.info;
            qi.finished_child_quests.clear();
            for &nid in PLAYER_597938510_145000005_FC {
                qi.record_child_quest_finished(145_000_005, nid);
            }
            let aq = qi.find_active_quest_mut(145_000_005).unwrap();
            aq.active_nodes = vec![12];
            aq.finished_nodes.clear();
        }
        let healed = {
            let mut qctx = h.state.quest_context(&mut ev);
            quest_engine::heal_wiped_active_quest_progress(&mut qctx)
                .expect("heal_wiped_active_quest_progress")
        };
        assert_eq!(healed, 1);
        let aq_healed = h
            .state
            .player_components
            .quest
            .info
            .find_active_quest(145_000_005)
            .expect("healed 145000005 active");
        assert_eq!(
            aq_healed.active_nodes,
            vec![136],
            "wiped Quest 145000005 with player 597938510's 130 finished_child_quests must resume at node 136"
        );

        // Intentional force_replay == true clears finished_child_quests for 145000005 so restart is NOT undone.
        {
            let mut qctx = h.state.quest_context(&mut ev);
            let ok = quest_engine::gm_pick_quest(&mut qctx, 145_000_005, true)
                .expect("gm_pick_quest force_replay=true");
            assert!(ok);
        }
        assert!(
            !h.state
                .player_components
                .quest
                .info
                .finished_child_quests
                .iter()
                .any(|r| r.quest_id == 145_000_005),
            "gm_pick_quest(force_replay=true) must clear finished_child_quests for 145000005"
        );
        let healed_after_force = {
            let mut qctx = h.state.quest_context(&mut ev);
            quest_engine::heal_wiped_active_quest_progress(&mut qctx)
                .expect("heal after intentional force_replay")
        };
        assert_eq!(healed_after_force, 0);
    }
}

#[test]
fn audit_184_respawn_timestop_timer_knight_wake_and_lp_guidance() {
    use sonoro_gamesv_logic::fsm::{
        transition_engine,
        types::{BARRIER_UNLOCK_TAG_ID, ECOLOGY_WAKE_FIGHT_TAG_ID, EvalContext, wake_reason},
    };
    use sonoro_gamesv_logic::helpers::quest_actions;
    use sonoro_gamesv_logic::scene::now_millis;
    use sonoro_proto::enums::TimerSetType;
    use sonoro_proto::pb::{
        AiHateEntity, AiHateRequest, ChangeStateConfirmRequest, ChangeStateRequest, CombatCommon,
        CombatNotifyDataMessageOneof, CombatPushData, CombatPushDataMessageOneof,
        CombatReceiveDataMessageOneof, CombatRequestData, CombatRequestDataMessageOneof,
        CombatSendData, CombatSendDataMessageOneof, CombatSendPackRequest, FsmConditionPassPush,
        LevelEventNotify, MovePackagePush, MoveReplaySample, MovingEntityData, RTimeStopPush,
        UpdateTimerInfoNotify, Vector,
    };

    let spawn_cfg = |h: &mut TestHarness, events: &mut EventQueue, cfg_id: i64| -> i64 {
        {
            let mut sc = h.state.scene.take().unwrap();
            entity_cmd::call(
                events,
                &mut sc,
                &h.state.fs,
                &h.state.assets,
                &mut h.state.conn,
                &h.state.player_components.basic,
                cfg_id,
                None,
                None,
            )
            .unwrap_or_else(|e| panic!("spawn {cfg_id}: {e}"));
            h.state.scene = Some(sc);
        }
        crate::network::connection::drain_event_queue_best_effort(events, &mut h.state);
        h.state
            .scene
            .as_ref()
            .unwrap()
            .find_entity_net_id_by_config_id(i32::try_from(cfg_id).expect("cfg_id fits i32"))
            .unwrap_or_else(|| panic!("find net id for {cfg_id}"))
    };

    // 1. Bug 1: Map 903 LP 109000060 knights must NOT respawn after being killed (both during Node 13
    //    and after Node 13 finishes), and AwakeEntity / ResetLevelPlay clears their respawn cooldown.
    {
        let mut h = TestHarness::new("audit184_bug1_respawn", Some(903));
        let mut ev = EventQueue::new();
        {
            let sc = h.state.scene.as_mut().unwrap();
            sc.scene_loading_finished = true;
            sc.join_scene_pushed = true;
        }
        h.state
            .player_components
            .progress
            .info
            .set_key_int("lp_state:109000060", 2);
        h.state
            .player_components
            .progress
            .info
            .mark_claim("lp_bt:109000060");
        h.state
            .player_components
            .quest
            .info
            .progress
            .entered_level_plays
            .push(109_000_060);
        h.state
            .player_components
            .progress
            .info
            .set_key_int("lp_act:109000060:13", 1);

        let knight_cfg = 161_750_635_i32;
        h.state
            .player_components
            .quest
            .info
            .set_entity_shown_in_map(903, knight_cfg, false);
        let knight_nid = spawn_cfg(&mut h, &mut ev, i64::from(knight_cfg));
        let sib_nid = spawn_cfg(&mut h, &mut ev, 161_750_636);
        assert!(sib_nid > 0);

        {
            let mut qctx = h.state.quest_context(&mut ev);
            quest_engine::events::on_entity_killed(&mut qctx, knight_nid, Some(knight_cfg))
                .expect("quest kill");
            let mut lp_ctx = level_play::LevelPlayContext::from_quest_ctx(&mut qctx).unwrap();
            level_play::on_entity_killed_with_conditions(&mut lp_ctx, knight_nid, Some(knight_cfg))
                .expect("lp kill");
        }
        {
            let sc = h.state.scene.as_mut().unwrap();
            sc.remove(&h.state.fs, knight_nid).expect("remove killed knight");
        }

        assert!(
            !h.state
                .player_components
                .quest
                .info
                .is_entity_shown_in_map(903, knight_cfg, false),
            "killed InSleep knight 161750635 must be unmarked from shown_entities"
        );
        assert!(
            h.state
                .scene
                .as_ref()
                .unwrap()
                .instance
                .is_on_respawn_cooldown(knight_cfg, now_millis()),
            "killed knight 161750635 in Map 903 must record respawn_cooldown"
        );
        assert!(
            h.state
                .scene
                .as_ref()
                .unwrap()
                .is_any_lp_entity_killed(knight_cfg),
            "scene must record lp_kill for 161750635"
        );

        let role_nid = h.state.scene.as_ref().unwrap().current_role_entity_id();
        let move_pkt = MovePackagePush {
            MovingEntities: vec![MovingEntityData {
                EntityId: role_nid,
                MoveInfos: vec![MoveReplaySample {
                    Location: Some(Vector {
                        X: -52_376.67,
                        Y: 60_596.67,
                        Z: 67_003.03,
                    }),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::network::handlers::scene::handle_move_package_push(
            &mut h.state,
            &mut ev,
            move_pkt.clone(),
        )
        .expect("move near killed knight during node 13");
        assert!(
            h.state
                .scene
                .as_ref()
                .unwrap()
                .find_entity_net_id_by_config_id(knight_cfg)
                .is_none(),
            "killed knight 161750635 must NOT respawn while Node 13 is active"
        );

        // Even after Node 13 completes, lp_kill + respawn_cooldown prevent ghost respawn.
        h.state
            .player_components
            .progress
            .info
            .set_key_int("lp_act:109000060:13", 0);
        h.state
            .player_components
            .progress
            .info
            .mark_claim("lp_node:109000060:13");
        h.state
            .player_components
            .progress
            .info
            .set_key_int("lp_node:109000060:13", 1);
        crate::network::handlers::scene::handle_move_package_push(&mut h.state, &mut ev, move_pkt)
            .expect("move near killed knight after node 13 completed");
        assert!(
            h.state
                .scene
                .as_ref()
                .unwrap()
                .find_entity_net_id_by_config_id(knight_cfg)
                .is_none(),
            "killed knight 161750635 must NOT respawn after Node 13 completed"
        );

        // AwakeEntity clears respawn_cooldown explicitly; ResetLevelPlay also clears cooldowns.
        {
            let mut qctx = h.state.quest_context(&mut ev);
            let mut cbs = ActionCallbacks::default();
            let awake_act: Value = serde_json::from_str(
                r#"{"Name":"AwakeEntity","Params":{"EntityIds":[161750635]}}"#,
            )
            .unwrap();
            execute_action(&mut qctx, &mut cbs, 109_000_060, 13, &awake_act).unwrap();
        }
        assert!(
            !h.state
                .scene
                .as_ref()
                .unwrap()
                .instance
                .is_on_respawn_cooldown(knight_cfg, now_millis()),
            "AwakeEntity must clear respawn_cooldown"
        );
        {
            let now = now_millis();
            h.state
                .scene
                .as_mut()
                .unwrap()
                .instance
                .set_respawn_cooldown(161_750_636, now, now + 60_000);
        }
        {
            let mut qctx = h.state.quest_context(&mut ev);
            let mut cbs = ActionCallbacks::default();
            let reset_act: Value = serde_json::from_str(
                r#"{"Name":"ResetLevelPlay","Params":{"ResetLevelPlayList":[109000060]}}"#,
            )
            .unwrap();
            execute_action(&mut qctx, &mut cbs, 109_000_060, 13, &reset_act).unwrap();
        }
        assert!(
            !h.state
                .scene
                .as_ref()
                .unwrap()
                .instance
                .is_on_respawn_cooldown(161_750_636, now_millis()),
            "ResetLevelPlay must clear LP entity respawn_cooldown"
        );
    }

    // 2. Bug 4: RTimeStopPush integer percentage scaling (0->0.0, 100->1.0, never 100.0x) and
    //    UpdateTimerInfoNotify.TimerInfo.EndTime aligned with ServerFlowTimestamp.
    {
        let mut h = TestHarness::new("audit184_bug4_timestop", Some(903));
        let mut ev = EventQueue::new();
        let role_nid = h.state.scene.as_ref().unwrap().current_role_entity_id();

        let _ = crate::network::handlers::combat::handle_combat_send_pack_request(
            &mut h.state,
            &mut ev,
            CombatSendPackRequest {
                Data: vec![CombatSendData {
                    Message: Some(CombatSendDataMessageOneof::Push(CombatPushData {
                        CombatCommon: Some(CombatCommon {
                            EntityId: role_nid,
                            ..Default::default()
                        }),
                        Message: Some(CombatPushDataMessageOneof::RTimeStopPush(RTimeStopPush {
                            IsStopCharacter: false,
                            Duration: 1800,
                            Dilation: 0,
                        })),
                    })),
                }],
                HostPlayerId: 0,
            },
        )
        .expect("RTimeStopPush Dilation=0");
        assert!(
            h.state.scene.as_ref().unwrap().scene_time.dilation.abs() < 1e-6,
            "RTimeStopPush Dilation=0 must freeze scene_time at 0.0"
        );

        let _ = crate::network::handlers::combat::handle_combat_send_pack_request(
            &mut h.state,
            &mut ev,
            CombatSendPackRequest {
                Data: vec![CombatSendData {
                    Message: Some(CombatSendDataMessageOneof::Push(CombatPushData {
                        CombatCommon: Some(CombatCommon {
                            EntityId: role_nid,
                            ..Default::default()
                        }),
                        Message: Some(CombatPushDataMessageOneof::RTimeStopPush(RTimeStopPush {
                            IsStopCharacter: false,
                            Duration: 3000,
                            Dilation: 100,
                        })),
                    })),
                }],
                HostPlayerId: 0,
            },
        )
        .expect("RTimeStopPush Dilation=100");
        {
            let st = &h.state.scene.as_ref().unwrap().scene_time;
            assert!(
                (st.dilation - 1.0).abs() < 1e-6,
                "RTimeStopPush Dilation=100 must set 1.0x rate, NOT 100.0x: got {}",
                st.dilation
            );
            let t0 = st.monotonic_anchor_timestamp.max(now_millis());
            let f0 = st.current_flow_timestamp(t0);
            let f1 = st.current_flow_timestamp(t0 + 1000);
            assert_eq!(f1 - f0, 1000, "flow time must advance 1:1 (not +100s/s)");
        }

        // Verify auto-restore on Dilation=0 expiry and wall_to_flow_timestamp timer EndTime alignment.
        let base_t = 500_000_000_i64;
        let f_stop_start = {
            let sc = h.state.scene.as_mut().unwrap();
            sc.scene_time.set_dilation(base_t, 1.0);
            sc.scene_time.set_time_stop_dilation(base_t + 100, 0.0, 1500);
            sc.scene_time.current_flow_timestamp(base_t + 100)
        };
        {
            let sc = h.state.scene.as_mut().unwrap();
            assert_eq!(sc.scene_time.current_flow_timestamp(base_t + 1000), f_stop_start);
            assert_eq!(sc.scene_time.current_flow_timestamp(base_t + 1600), f_stop_start);
            let f_resumed = sc.scene_time.current_flow_timestamp(base_t + 2600);
            assert_eq!(f_resumed - f_stop_start, 1000, "dilation must auto-restore after 1500ms");
        }
        // Shift live scene_time so flow lags wall by ~1500ms, then create a 30s BT timer.
        let now = now_millis();
        {
            let sc = h.state.scene.as_mut().unwrap();
            sc.scene_time.reset(now - 2000, now - 2000);
            sc.scene_time.set_time_stop_dilation(now - 2000, 0.0, 1500);
        }
        let _ = h.drain_count();
        let expected_cur_flow = h
            .state
            .scene
            .as_ref()
            .unwrap()
            .scene_time
            .current_flow_timestamp(now_millis());
        {
            let mut qctx = h.state.quest_context(&mut ev);
            quest_engine::events::on_bt_set_timer_info(
                &mut qctx,
                109_000_060,
                0,
                45,
                "BehaviorTreeTimer1",
                30,
                TimerSetType::Set,
            )
            .expect("on_bt_set_timer_info");
        }
        let timers: Vec<UpdateTimerInfoNotify> =
            h.drain_decoded(UpdateTimerInfoNotify::MSG_ID);
        let tinfo = timers
            .into_iter()
            .find_map(|n| n.TimerInfo)
            .expect("UpdateTimerInfoNotify must contain TimerInfo");
        let remaining_flow = tinfo.EndTime - expected_cur_flow;
        assert!(
            (29_000..=31_000).contains(&remaining_flow),
            "TimerInfoPb.EndTime must align with flow time (~30_000ms ahead, never <= cur_flow / 0s): end={} cur_flow={}",
            tinfo.EndTime,
            expected_cur_flow
        );
    }

    // 3. Bug 2: Knight statue unsealed 10008 stays awake (no 10008->10031), sleeping sibling wakes
    //    via ECOLOGY_WAKE_FIGHT_TAG_ID on teammate AiHate, and CONDUIT_PARENT_GRACE_MS holds 500ms.
    {
        let mut h = TestHarness::new("audit184_bug2_knight_wake", Some(903));
        let mut ev = EventQueue::new();
        let nid1 = spawn_cfg(&mut h, &mut ev, 109_008_676);
        let nid2 = spawn_cfg(&mut h, &mut ev, 109_008_677);

        let send_combat_pack =
            |h: &mut TestHarness, events: &mut EventQueue, data: Vec<CombatSendData>| {
                let resp = crate::network::handlers::combat::handle_combat_send_pack_request(
                    &mut h.state,
                    events,
                    CombatSendPackRequest {
                        Data: data,
                        HostPlayerId: 0,
                    },
                )
                .unwrap();
                crate::network::connection::drain_event_queue_best_effort(events, &mut h.state);
                let mut notifies = Vec::new();
                if let Some(pack) = resp.ReceivePackNotify {
                    for item in pack.Data {
                        if let Some(CombatReceiveDataMessageOneof::CombatNotifyData(n)) = item.Message
                            && let Some(CombatNotifyDataMessageOneof::ChangeStateNotify(ch)) = n.Message
                        {
                            notifies.push(ch);
                        }
                    }
                }
                notifies
            };
        let push_pass = |nid: i64, from: i32, to: i32, idx: i32| -> CombatSendData {
            CombatSendData {
                Message: Some(CombatSendDataMessageOneof::Push(CombatPushData {
                    CombatCommon: Some(CombatCommon {
                        EntityId: nid,
                        ..Default::default()
                    }),
                    Message: Some(CombatPushDataMessageOneof::FsmConditionPassPush(
                        FsmConditionPassPush {
                            FsmId: 10007,
                            FromState: from,
                            ToState: to,
                            ConditionIndex: idx,
                            Value: true,
                        },
                    )),
                })),
            }
        };
        let req_change = |req_id: i32, nid: i64, from: i32, to: i32| -> CombatSendData {
            CombatSendData {
                Message: Some(CombatSendDataMessageOneof::Request(CombatRequestData {
                    RequestId: req_id,
                    CombatCommon: Some(CombatCommon {
                        EntityId: nid,
                        ..Default::default()
                    }),
                    Message: Some(CombatRequestDataMessageOneof::ChangeStateRequest(
                        ChangeStateRequest {
                            FsmId: 10007,
                            FromState: from,
                            ToState: to,
                        },
                    )),
                })),
            }
        };
        let req_confirm = |req_id: i32, nid: i64, state: i32| -> CombatSendData {
            CombatSendData {
                Message: Some(CombatSendDataMessageOneof::Request(CombatRequestData {
                    RequestId: req_id,
                    CombatCommon: Some(CombatCommon {
                        EntityId: nid,
                        ..Default::default()
                    }),
                    Message: Some(CombatRequestDataMessageOneof::ChangeStateConfirmRequest(
                        ChangeStateConfirmRequest {
                            FsmId: 10007,
                            State: state,
                        },
                    )),
                })),
            }
        };

        // Put nid1 into unsealed 10008 (with BARRIER_UNLOCK_TAG_ID + 1146758956): 10008->10031 must NOT fire.
        {
            let mut qctx = h.state.quest_context(&mut ev);
            quest_actions::apply_entity_gameplay_tag_change(
                &mut qctx,
                nid1,
                &[BARRIER_UNLOCK_TAG_ID, 1_146_758_956],
                true,
            );
        }
        let _ = send_combat_pack(
            &mut h,
            &mut ev,
            vec![
                push_pass(nid1, 10017, 2, 0),
                req_change(1, nid1, 10017, 2),
            ],
        );
        let _ = send_combat_pack(
            &mut h,
            &mut ev,
            vec![
                req_confirm(2, nid1, 1),
                push_pass(nid1, 1, 10008, 0),
            ],
        );
        let _ = send_combat_pack(&mut h, &mut ev, vec![req_confirm(3, nid1, 10008)]);
        let fallback_nots = send_combat_pack(
            &mut h,
            &mut ev,
            vec![push_pass(nid1, 10008, 10031, 3)],
        );
        assert!(
            fallback_nots.is_empty(),
            "unsealed knight in 10008 must NOT fall back to 10031: {fallback_nots:?}"
        );

        // Verify CONDUIT_PARENT_GRACE_MS (500ms) holds parent 10008->10012 right after 10008->10286 entry.
        {
            let sc = h.state.scene.as_mut().unwrap();
            let st = sc.entity_mut(nid1).unwrap();
            let t_now = now_millis();
            let fsm = st.fsm.as_mut().unwrap();
            fsm.set_in_hate_at(true, t_now);
            if let Some(rn) = fsm.runtime_nodes.iter_mut().find(|r| r.fsm_id == 10007) {
                for ts in &mut rn.active_since_ms {
                    *ts = t_now;
                }
            }
            let mut attr_map: Vec<i32> = st
                .attribute
                .as_ref()
                .map(|a| a.attributes.iter().map(|e| e.current).collect())
                .unwrap_or_default();
            if attr_map.len() < 4 {
                attr_map.resize(4, 1000);
            }
            attr_map[2] = attr_map[2].max(1000);
            attr_map[3] = attr_map[2] / 2; // 50% HP -> pure server CondAttributeRate on 10008->10012
            let tag_snap: Vec<i32> = st
                .tag
                .as_ref()
                .map(|t| t.active_tag_ids())
                .unwrap_or_default();
            let early_ctx = EvalContext {
                now_ms: t_now + 100,
                flags: 0,
                position_state: Some(0),
                attributes: &attr_map,
                tags: &tag_snap,
                parent_tags: None,
                buff_stacks: &[],
                parts: &[],
                instance_state: Some(0),
            };
            transition_engine::refresh_wake_requirements(fsm, t_now + 100);
            let rn = fsm.runtime_nodes.iter().find(|r| r.fsm_id == 10007).unwrap();
            assert_ne!(rn.wake_dependencies & wake_reason::TIMER, 0);
            assert!(
                rn.next_timer_due_ms.is_some_and(|due| due <= t_now + 500),
                "TIMER due must include CONDUIT_PARENT_GRACE_MS <= t_now + 500: {:?}",
                rn.next_timer_due_ms
            );
            assert!(
                fsm.check_transitions(nid1, 10007, &early_ctx).unwrap().is_none(),
                "CONDUIT_PARENT_GRACE_MS must defer parent 10008->10012 at +100ms while on conduit 10286"
            );

            let due_ctx = EvalContext {
                now_ms: t_now + 500,
                ..early_ctx
            };
            let ready = fsm
                .check_transitions(nid1, 10007, &due_ctx)
                .unwrap()
                .expect("10008->10012 fires after 500ms conduit grace");
            assert!(
                matches!(
                    ready.Message,
                    Some(CombatReceiveDataMessageOneof::CombatNotifyData(ref n))
                        if matches!(
                            n.Message,
                            Some(CombatNotifyDataMessageOneof::ChangeStateNotify(ref ch)) if ch.ToState == 10012
                        )
                ),
                "expected transition to 10012 after conduit grace: {ready:?}"
            );
            sc.entity_mut(nid1).unwrap().fsm.as_mut().unwrap().set_in_hate_at(false, t_now + 500);
        }

        // Put sibling nid2 into sleep loop 8 (10103) under 10031 -> 10056 without unseal tag.
        let _ = send_combat_pack(
            &mut h,
            &mut ev,
            vec![
                push_pass(nid2, 10017, 10031, 0),
                req_change(10, nid2, 10017, 10031),
                push_pass(nid2, 10032, 10039, 1),
                req_change(12, nid2, 10032, 10039),
                push_pass(nid2, 10291, 10056, 1),
                push_pass(nid2, 10291, 10056, 3),
                req_change(13, nid2, 10291, 10056),
                push_pass(nid2, 10292, 8, 0),
                req_change(14, nid2, 10292, 8),
            ],
        );
        // Trigger AiHate on nid1 -> sibling nid2 receives ECOLOGY_WAKE_FIGHT_TAG_ID and transitions 8 -> 10293.
        let wake_sib_nots = send_combat_pack(
            &mut h,
            &mut ev,
            vec![CombatSendData {
                Message: Some(CombatSendDataMessageOneof::Request(CombatRequestData {
                    RequestId: 20,
                    CombatCommon: Some(CombatCommon {
                        EntityId: nid1,
                        ..Default::default()
                    }),
                    Message: Some(CombatRequestDataMessageOneof::AiHateRequest(
                        AiHateRequest {
                            HateList: vec![AiHateEntity {
                                EntityId: 1,
                                HatredValue: 100,
                            }],
                        },
                    )),
                })),
            }],
        );
        assert!(
            h.state
                .scene
                .as_ref()
                .unwrap()
                .entity(nid2)
                .and_then(|e| e.tag.as_ref())
                .is_some_and(|tc| tc.tag_count(ECOLOGY_WAKE_FIGHT_TAG_ID) > 0),
            "sibling knight 109008677 must receive ECOLOGY_WAKE_FIGHT_TAG_ID on teammate AiHate"
        );
        assert!(
            wake_sib_nots
                .iter()
                .any(|n| n.FsmId == 10007 && n.FromState == 8 && n.ToState == 10293),
            "sleeping sibling knight must transition 8 -> 10293 on teammate AiHate: {wake_sib_nots:?}"
        );
    }

    // 4. Bug 3: LP 109000060 Node 68 Wait slicing, Node 71 FinishActions Wait deferral,
    //    Node 296 non-bg-poll Repeater persistence, and new inline conditions.
    {
        // 4a. Node 68 Wait(4) + Wait(2) slicing
        let mut h = TestHarness::new("audit184_lp_node68", Some(903));
        let mut ev = EventQueue::new();
        h.state.player_components.progress.info.set_key_int("lp_state:109000060", 2);
        h.state.player_components.progress.info.mark_claim("lp_bt:109000060");
        h.state.player_components.quest.info.progress.entered_level_plays.push(109_000_060);
        if let Some(sc) = h.state.scene.as_mut() {
            sc.sent_lp_bt_trees.insert(109_000_060);
        }
        for done_id in [142, 14, 92, 151, 113, 302, 45] {
            let key = format!("lp_node:109000060:{done_id}");
            h.state.player_components.progress.info.mark_claim(&key);
            h.state.player_components.progress.info.set_key_int(&key, 1);
        }
        for act_id in [1, 42, 43, 314, 48] {
            h.state
                .player_components
                .progress
                .info
                .set_key_int(&format!("lp_act:109000060:{act_id}"), 1);
        }
        let _ = h.drain_count();
        let t_enter = now_millis();
        {
            let mut qctx = h.state.quest_context(&mut ev);
            let mut lp_ctx = level_play::LevelPlayContext::from_quest_ctx(&mut qctx).unwrap();
            level_play::step_entered_tree_by_id(&mut lp_ctx, 109_000_060).expect("step node 68");
        }
        assert_eq!(
            h.state
                .scene
                .as_ref()
                .unwrap()
                .get_action_node_next_idx(BtType::BtTypeLevelPlay, 109_000_060, 68),
            Some(1),
            "Node 68 must pause after Wait(4) at cursor=1"
        );
        let s0_evts: Vec<LevelEventNotify> = h.drain_decoded(LevelEventNotify::MSG_ID);
        assert!(
            !s0_evts.iter().any(|e| e.IncId == 109_000_060 && e.StartIndex >= 1),
            "Node 68 must NOT push actions 1..=15 before Wait(4): {s0_evts:?}"
        );
        assert_eq!(
            h.state.player_components.quest.info.get_entity_state(109_008_689),
            Some("关卡.Common.状态.常态"),
            "109008689 must remain 常态 until after Wait(4)"
        );

        {
            let mut qctx = h.state.quest_context(&mut ev);
            quest_engine::tree::on_timers_due(&mut qctx, t_enter + 4100).expect("flush Wait(4)");
        }
        let s2_evts: Vec<LevelEventNotify> = h.drain_decoded(LevelEventNotify::MSG_ID);
        assert!(
            s2_evts
                .iter()
                .any(|e| e.IncId == 109_000_060 && e.TotalCount == 16 && e.StartIndex >= 1 && e.EndIndex <= 10)
                && !s2_evts.iter().any(|e| e.IncId == 109_000_060 && e.EndIndex >= 11),
            "Node 68 after Wait(4) must emit ONLY slice 1..=10 (TotalCount=16): {s2_evts:?}"
        );
        assert_eq!(
            h.state
                .scene
                .as_ref()
                .unwrap()
                .get_action_node_next_idx(BtType::BtTypeLevelPlay, 109_000_060, 68),
            Some(11),
            "Node 68 must pause after Wait(2) at cursor=11"
        );
        assert_eq!(
            h.state.player_components.quest.info.get_entity_state(109_008_689),
            Some("关卡.Common.状态.激活"),
            "109008689 must activate in slice 1..=10"
        );
        assert_eq!(
            h.state.player_components.progress.info.get_key_int("lp_node:109000060:68"),
            0,
            "Node 68 must NOT finish before Wait(2) expires"
        );

        {
            let mut qctx = h.state.quest_context(&mut ev);
            quest_engine::tree::on_timers_due(&mut qctx, t_enter + 6200).expect("flush Wait(2)");
        }
        let s3_evts: Vec<LevelEventNotify> = h.drain_decoded(LevelEventNotify::MSG_ID);
        assert!(
            s3_evts
                .iter()
                .any(|e| e.IncId == 109_000_060 && e.TotalCount == 16 && e.StartIndex >= 11 && e.EndIndex <= 15),
            "Node 68 after Wait(2) must emit final slice 11..=15: {s3_evts:?}"
        );
        assert_eq!(
            h.state.player_components.progress.info.get_key_int("lp_node:109000060:68"),
            1
        );

        // 4b. Node 71 FinishActions: [ModifySceneItemAttributeTag, Wait(3.5), LockEntity(109008679)]
        let mut h71 = TestHarness::new("audit184_lp_node71", Some(903));
        let mut ev71 = EventQueue::new();
        let _range_nid = spawn_cfg(&mut h71, &mut ev71, 161_750_461);
        let _cal_nid = spawn_cfg(&mut h71, &mut ev71, 109_008_679);
        let _orb_nid = spawn_cfg(&mut h71, &mut ev71, 109_008_698);
        h71.state.player_components.progress.info.set_key_int("lp_state:109000060", 2);
        h71.state.player_components.progress.info.mark_claim("lp_bt:109000060");
        h71.state.player_components.quest.info.progress.entered_level_plays.push(109_000_060);
        if let Some(sc) = h71.state.scene.as_mut() {
            sc.sent_lp_bt_trees.insert(109_000_060);
            sc.player_reported_range_state.insert(161_750_461, false);
        }
        for done_id in [142, 14, 92, 151, 113, 314] {
            let key = format!("lp_node:109000060:{done_id}");
            h71.state.player_components.progress.info.mark_claim(&key);
            h71.state.player_components.progress.info.set_key_int(&key, 1);
        }
        {
            let mut qctx = h71.state.quest_context(&mut ev71);
            let mut lp_ctx = level_play::LevelPlayContext::from_quest_ctx(&mut qctx).unwrap();
            level_play::step_entered_tree_by_id(&mut lp_ctx, 109_000_060).expect("enter node 71");
        }
        assert_eq!(
            h71.state.player_components.progress.info.get_key_int("lp_act:109000060:71"),
            1,
            "expected node 71 active"
        );
        if let Some(sc) = h71.state.scene.as_mut() {
            sc.player_reported_range_state.insert(161_750_461, true);
        }
        let t_fin71 = now_millis();
        {
            let mut qctx = h71.state.quest_context(&mut ev71);
            let mut lp_ctx = level_play::LevelPlayContext::from_quest_ctx(&mut qctx).unwrap();
            level_play::step_entered_tree_by_id(&mut lp_ctx, 109_000_060)
                .expect("complete node 71 CheckInRange(161750461)");
        }
        assert_eq!(
            h71.state.player_components.progress.info.get_key_int("lp_node:109000060:71"),
            1
        );
        assert!(
            !h71
                .state
                .player_components
                .quest
                .info
                .is_entity_locked_in_map(903, 109_008_679, false),
            "Node 71 FinishActions Wait(3.5) must defer LockEntity(109008679) immediately on finish"
        );
        {
            let mut qctx = h71.state.quest_context(&mut ev71);
            quest_engine::tree::on_timers_due(&mut qctx, t_fin71 + 3600).expect("flush Node 71 Wait(3.5)");
        }
        assert!(
            h71
                .state
                .player_components
                .quest
                .info
                .is_entity_locked_in_map(903, 109_008_679, false),
            "LockEntity(109008679) must execute after Node 71 Wait(3.5)"
        );

        // 4c. Node 296 inside non-bg-poll Repeater 294 must persist lp_act:109000060:296 = 1 to disk.
        {
            h71.state
                .player_components
                .progress
                .info
                .mark_claim("lp_node:109000060:133");
            h71.state
                .player_components
                .progress
                .info
                .set_key_int("lp_node:109000060:133", 1);
            let mut qctx = h71.state.quest_context(&mut ev71);
            let mut lp_ctx = level_play::LevelPlayContext::from_quest_ctx(&mut qctx).unwrap();
            level_play::step_entered_tree_by_id(&mut lp_ctx, 109_000_060).expect("enter node 294->296");
        }
        assert_eq!(
            h71.state.player_components.progress.info.get_key_int("lp_act:109000060:296"),
            1
        );
        let reloaded_pc = sonoro_gamesv_logic::component::player::PlayerProgressComponent::init(
            &h71.state.fs,
            h71.state.player_components.basic.player_id,
        )
        .expect("reload progress from disk");
        assert_eq!(
            reloaded_pc.info.get_key_int("lp_act:109000060:296"),
            1,
            "non-bg-poll Repeater 294 child lp_act:109000060:296 must persist to disk"
        );

        // 4d. Newly implemented inline conditions: EntityAwake, CheckMusicBeatsEvent, CheckDiceGameChallengeState.
        let awake_cond: Value = serde_json::from_str(r#"{"Type":"EntityAwake","EntityId":109008698}"#).unwrap();
        let asleep_cond: Value = serde_json::from_str(r#"{"Type":"EntityAwake","EntityId":161750635}"#).unwrap();
        assert!(eval_single_inline_condition(&h71.state.eval_context(), &awake_cond));
        assert!(!eval_single_inline_condition(&h71.state.eval_context(), &asleep_cond));

        let beat_cond: Value = serde_json::from_str(
            r#"{"Type":"CheckMusicBeatsEvent","MusicEvent":{"Type":"浮光林音乐","BeatType":"testBeat"}}"#,
        )
        .unwrap();
        assert!(!eval_single_inline_condition(&h71.state.eval_context(), &beat_cond));
        h71.state
            .player_components
            .progress
            .info
            .mark_claim("music_beat:浮光林音乐:testBeat");
        assert!(eval_single_inline_condition(&h71.state.eval_context(), &beat_cond));

        let dice_cond: Value = serde_json::from_str(
            r#"{"Type":"CheckDiceGameChallengeState","ChallengeId":1106,"ChallengeState":2}"#,
        )
        .unwrap();
        assert!(!eval_single_inline_condition(&h71.state.eval_context(), &dice_cond));
        h71.state
            .player_components
            .progress
            .info
            .set_key_int("dice_game:challenge:1106", 2);
        assert!(eval_single_inline_condition(&h71.state.eval_context(), &dice_cond));
    }

    // 5. Rollback gravity resolution must respect BaseInfo.GravityConfig (161750507 -> -Z, 161750628 -> +Z)
    //    without flipping upright Roll=0 floor entities upside down, and propagate into spawned roles on login.
    {
        use sonoro_gamesv_logic::helpers::save_block;
        use sonoro_gamesv_logic::scene::Scene;

        let mut h_rb = TestHarness::new("audit184_pos_rollback_grav", Some(903));
        let mut ev_rb = EventQueue::new();
        h_rb.state.player_components.basic.info.attributes.sex = 1;
        sonoro_gamesv_logic::handlers::phase::notify_push_data_complete(
            &mut h_rb.state.quest_context(&mut ev_rb),
        )
        .expect("notify_push_data_complete");
        let cfg_floor = h_rb.state.assets.find_level_entity(903, 161750507).expect("161750507");
        let rot_floor = sonoro_gamesv_data::asset_indexes::entity_world_rot(&cfg_floor);
        assert_eq!(
            gravity::resolve_rollback_gravity(&cfg_floor, rot_floor, true),
            Some([0.0, 0.0, -1.0]),
            "161750507 has NegativeZ GravityConfig with Roll=0 and must stay -Z"
        );
        let cfg_ceil = h_rb.state.assets.find_level_entity(903, 161750628).expect("161750628");
        let rot_ceil = sonoro_gamesv_data::asset_indexes::entity_world_rot(&cfg_ceil);
        assert_eq!(
            gravity::resolve_rollback_gravity(&cfg_ceil, rot_ceil, true),
            Some([0.0, 0.0, 1.0]),
            "161750628 has PositiveZ GravityConfig with Roll=0 and must become +Z"
        );

        h_rb.state.scene = None;
        h_rb.state.player_components.scene.last_scene_info.instance_id = 903;
        let ceil_range = h_rb.state.assets.find_level_entity(903, 161750509).expect("161750509");
        let range_pos = sonoro_gamesv_data::asset_indexes::entity_world_pos(&ceil_range).unwrap();
        {
            let mut sc903 = Scene::init(&h_rb.state.fs, 1, 903).expect("init 903");
            sc903.instance.players = vec![sonoro_gamesv_fs::scene_instance::ScenePlayer {
                id: 1,
                group_type: 1,
                location: range_pos,
                rotation: [0.0, 0.0, 0.0],
            }];
            sc903.save_persistent(&h_rb.state.fs).expect("save 903");
        }
        h_rb.state.player_components.quest.login_restore.pos_rollback =
            Some(save_block::PosRollback {
                range_entity_id: 161750509,
                position_entity_id: 161750628,
                gravity_flip: true,
            });
        scene_logic::on_initial_scene_join(
            Some(903),
            None,
            None,
            None,
            &mut ev_rb,
            &h_rb.state.fs,
            1,
            &h_rb.state.assets,
            &mut h_rb.state.player_components.scene,
            &h_rb.state.player_components.basic,
            &mut h_rb.state.player_components.role,
            &mut h_rb.state.player_components.weapon,
            &mut h_rb.state.player_components.echo,
            &h_rb.state.player_components.quest,
            &mut h_rb.state.scene,
            &mut h_rb.state.buff_timers,
            &mut h_rb.state.dirty_saves,
        )
        .expect("on_initial_scene_join 903");
        let _ = h_rb.drain_count();
        let mut sc = h_rb.state.scene.take().unwrap();
        scene_logic::notify_join_scene(
            None,
            &mut ev_rb,
            &h_rb.state.fs,
            &h_rb.state.assets,
            &mut h_rb.state.conn,
            1,
            &mut h_rb.state.player_components.scene,
            &h_rb.state.player_components.basic,
            &mut h_rb.state.player_components.role,
            &mut h_rb.state.player_components.weapon,
            &mut h_rb.state.player_components.motor,
            &mut h_rb.state.player_components.echo,
            &mut h_rb.state.player_components.inventory,
            &h_rb.state.player_components.map,
            &h_rb.state.player_components.quest,
            &h_rb.state.player_components.progress,
            &mut sc,
            &mut h_rb.state.buff_timers,
        )
        .expect("notify_join_scene 903");
        let joins: Vec<JoinSceneNotify> = h_rb.drain_decoded(JoinSceneNotify::MSG_ID);
        let join_msg = joins.last().expect("JoinSceneNotify pushed");
        let g = join_msg
            .SceneInfo
            .as_ref()
            .and_then(|si| si.PlayerInfos.first())
            .and_then(|pi| pi.Gravity.as_ref())
            .expect("PlayerInfos[0].Gravity");
        assert!(
            (g.Z - 1.0).abs() < 0.01,
            "PlayerInfos[0].Gravity must reflect 161750628 PositiveZ (+1), got {g:?}"
        );
        let cur_role_eid = sc.current_role_entity_id();
        let role_grav = sc
            .entity(cur_role_eid)
            .and_then(|s| s.world_item.gravity)
            .map(|gr| gr.location);
        assert_eq!(role_grav, Some([0.0, 0.0, 1.0]));
    }
}

#[test]
fn world_puzzle_throw_robot_trample_foundation_deep_fixes() {
    use sonoro_gamesv_logic::commands::entity as entity_cmd;
    use sonoro_proto::enums::{AccessRangeType, RangeType, TrampleGearTransition};
    use sonoro_proto::pb::{
        BeControlledDestroyRequest, BeControlledPosInFoundationNotify, BeControlledRequest,
        CombatCommon, DamageExecuteRequest, EntityAccessRangeRequest,
        ExploreSkillActionRequest, FoundationRequest, HitInformation, HitRequest,
        MoveSceneItemResetPositionRequest, PlayerAccessRangeRequest, ProgressBarFinishRequest,
        ThrowDamageRequest, TrampleGearTransitionNotify,
    };

    // 1. DestructibleItem partial DurabilityStateConfig merge + DamageExecuteRequest fallback + TrampleComponent fixes (Map 8).
    let mut h8 = TestHarness::new("puzzle_deep_m8", Some(8));
    let mut ev8 = EventQueue::new();
    let spawn_m8 = |h: &mut TestHarness, ev: &mut EventQueue, cfg_id: i32| -> i64 {
        let mut sc = h.state.scene.take().unwrap();
        entity_cmd::call(
            ev,
            &mut sc,
            &h.state.fs,
            &h.state.assets,
            &mut h.state.conn,
            &h.state.player_components.basic,
            i64::from(cfg_id),
            None,
            None,
        )
        .expect("spawn entity");
        h.state.scene = Some(sc);
        h.state
            .scene
            .as_ref()
            .unwrap()
            .find_entity_net_id_by_config_id(cfg_id)
            .expect("spawned net id")
    };

    // 1a. 131000156 (Gameplay313) overrides DurabilityStateConfig: {"NonDestructable": true} without DurabilityStates;
    //     merged DurabilityStates must be preserved and DamageExecuteRequest must trigger 物体.物体阶段.完全破坏.
    let rock_nid = spawn_m8(&mut h8, &mut ev8, 131_000_156);
    let _ = h8.drain_count();
    combat_sync::handle_damage_execute_request(
        &mut h8.state,
        &mut ev8,
        DamageExecuteRequest {
            TargetEntityId: rock_nid,
            DamageId: 0,
            ..Default::default()
        },
    )
    .expect("damage execute on puzzle destructible");
    assert_eq!(
        h8.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(
                8,
                131_000_156,
                sonoro_gamesv_logic::helpers::quest_actions::is_multi_map_entity(
                    &h8.state.assets,
                    131_000_156,
                ),
            ),
        Some("物体.物体阶段.完全破坏")
    );

    // 1b. TrampleComponent (102002394, Gameplay541): PlayerAccessRangeRequest enters -> Down, leaves -> Up;
    //     unmatched entity is ignored; valid battery presses Down and BeControlled pickup releases Up.
    let trample_nid = spawn_m8(&mut h8, &mut ev8, 102_002_394);
    let bat_nid = spawn_m8(&mut h8, &mut ev8, 109_005_540);
    let _ = h8.drain_count();

    map::handle_player_access_range_request(
        &mut h8.state,
        &mut ev8,
        PlayerAccessRangeRequest {
            RangeEntityId: trample_nid,
            AccessRangeType: Some(AccessRangeType::RangeEnter),
        },
    )
    .expect("player access trample enter");
    assert!(
        h8.state
            .scene
            .as_ref()
            .unwrap()
            .entity(trample_nid)
            .unwrap()
            .world_item
            .trample_down,
        "PlayerAccessRangeRequest enter must press TrampleComponent"
    );
    map::handle_player_access_range_request(
        &mut h8.state,
        &mut ev8,
        PlayerAccessRangeRequest {
            RangeEntityId: trample_nid,
            AccessRangeType: Some(AccessRangeType::RangeLeave),
        },
    )
    .expect("player access trample leave");
    assert!(
        !h8.state
            .scene
            .as_ref()
            .unwrap()
            .entity(trample_nid)
            .unwrap()
            .world_item
            .trample_down,
        "PlayerAccessRangeRequest leave must release TrampleComponent"
    );

    // Unmatched entity (rock_nid) must NOT press Gameplay541 trample plate.
    map::handle_entity_access_range_request(
        &mut h8.state,
        &mut ev8,
        EntityAccessRangeRequest {
            EntityId: trample_nid,
            RangeType: Some(RangeType::RangeEnter),
            EntitiesToCheck: vec![rock_nid],
        },
    )
    .expect("unmatched entity range enter");
    assert!(
        !h8.state
            .scene
            .as_ref()
            .unwrap()
            .entity(trample_nid)
            .unwrap()
            .world_item
            .trample_down,
        "Non-matching category entity must not press TrampleComponent"
    );

    // Valid controlled battery (109005540) presses plate; picking it up via BeControlledRequest detaches & releases!
    map::handle_entity_access_range_request(
        &mut h8.state,
        &mut ev8,
        EntityAccessRangeRequest {
            EntityId: trample_nid,
            RangeType: Some(RangeType::RangeEnter),
            EntitiesToCheck: vec![bat_nid],
        },
    )
    .expect("battery enter trample");
    assert!(
        h8.state
            .scene
            .as_ref()
            .unwrap()
            .entity(trample_nid)
            .unwrap()
            .world_item
            .trample_down
    );
    let _ = h8.drain_count();
    world_puzzle::handle_be_controlled_request(
        &mut h8.state,
        BeControlledRequest {
            EntityId: bat_nid,
            IsControl: true,
        },
    )
    .expect("pick up battery from trample");
    assert!(
        !h8.state
            .scene
            .as_ref()
            .unwrap()
            .entity(trample_nid)
            .unwrap()
            .world_item
            .trample_down,
        "Picking up item via BeControlledRequest must detach from trample and release Up"
    );
    let ups: Vec<TrampleGearTransitionNotify> =
        h8.drain_decoded(TrampleGearTransitionNotify::MSG_ID);
    assert!(ups.iter().any(|n| {
        n.TrampleGearEntiyId == trample_nid
            && n.TrampleGearTransition == Some(TrampleGearTransition::Up)
    }));

    // 1c. TriggerComponent with Match.Categories only (130800010, Gameplay534):
    //     Player walking in must NOT prematurely fire or set enter_fired.
    let trig_nid = spawn_m8(&mut h8, &mut ev8, 130_800_010);
    map::handle_player_access_range_request(
        &mut h8.state,
        &mut ev8,
        PlayerAccessRangeRequest {
            RangeEntityId: trig_nid,
            AccessRangeType: Some(AccessRangeType::RangeEnter),
        },
    )
    .expect("player access Gameplay534");
    assert!(
        !h8.state
            .scene
            .as_ref()
            .unwrap()
            .player_range_states
            .get(&trig_nid)
            .is_some_and(|st| st.enter_fired),
        "Player must not prematurely fire object-only TriggerComponent"
    );

    // 1d. ItemFoundation2 (134000755) rejects mismatched item (131000156) cleanly.
    let _ = h8.drain_count();
    events_misc::handle_foundation_request(
        &mut h8.state,
        FoundationRequest {
            EntityId: 134_000_755,
            AccusedEntityId: rock_nid,
            ActiveOperate: 1,
            ..Default::default()
        },
    )
    .expect("mismatched foundation request");
    let bad_fnd: Vec<BeControlledPosInFoundationNotify> =
        h8.drain_decoded(BeControlledPosInFoundationNotify::MSG_ID);
    assert!(
        bad_fnd.is_empty(),
        "Mismatched item on CategoryMatching foundation must not attach or emit notify"
    );

    // 2. Map 100: FixedBulletId HitRequest (13750072 <- 200300005), MechascoutDrag Instant (13750059 -> 13750058),
    //    MechascoutDrag LongPress via ProgressBarFinishRequest (13750061 -> 13750060), Reset clears destroy flag (13750055).
    let mut h100 = TestHarness::new("puzzle_deep_m100", Some(100));
    let mut ev100 = EventQueue::new();
    let spawn_m100 = |h: &mut TestHarness, ev: &mut EventQueue, cfg_id: i32| -> i64 {
        let mut sc = h.state.scene.take().unwrap();
        entity_cmd::call(
            ev,
            &mut sc,
            &h.state.fs,
            &h.state.assets,
            &mut h.state.conn,
            &h.state.player_components.basic,
            i64::from(cfg_id),
            None,
            None,
        )
        .expect("spawn m100 entity");
        h.state.scene = Some(sc);
        h.state
            .scene
            .as_ref()
            .unwrap()
            .find_entity_net_id_by_config_id(cfg_id)
            .expect("spawned m100 net id")
    };

    let crate_nid = spawn_m100(&mut h100, &mut ev100, 13_750_072);
    combat_sync::handle_hit_request(
        &mut h100.state,
        &mut ev100,
        HitRequest {
            CombatCommon: Some(CombatCommon {
                EntityId: crate_nid,
                ..Default::default()
            }),
            HitInfo: Some(HitInformation {
                TargetId: crate_nid,
                BulletId: 200_300_005,
                ..Default::default()
            }),
            ..Default::default()
        },
    )
    .expect("FixedBulletId HitRequest on 13750072");
    assert!(
        h100.state
            .scene
            .as_ref()
            .unwrap()
            .entity(crate_nid)
            .is_none(),
        "13750072 crate must break on Mechascout javelin bullet 200300005 HitRequest"
    );

    let drag_base1 = spawn_m100(&mut h100, &mut ev100, 13_750_058);
    let drag_pt1 = spawn_m100(&mut h100, &mut ev100, 13_750_059);
    let _ = drag_base1;
    combat_sync::handle_explore_skill_action_request(
        &mut h100.state,
        ExploreSkillActionRequest {
            EntityId: drag_pt1,
            ..Default::default()
        },
    )
    .expect("MechascoutDrag instant");
    assert_eq!(
        h100.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(100, 13_750_058, false),
        Some("关卡.Common.状态.激活")
    );
    assert!(
        h100.state
            .scene
            .as_ref()
            .unwrap()
            .entity(drag_pt1)
            .is_none(),
        "MechascoutDrag FinishedActions DestroySelf must remove drag point"
    );

    let drag_base2 = spawn_m100(&mut h100, &mut ev100, 13_750_060);
    let drag_pt2 = spawn_m100(&mut h100, &mut ev100, 13_750_061);
    let _ = drag_base2;
    world_puzzle::handle_progress_bar_finish_request(
        &mut h100.state,
        ProgressBarFinishRequest {
            EntityId: drag_pt2,
            ..Default::default()
        },
    )
    .expect("MechascoutDrag long press progress finish");
    assert_eq!(
        h100.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(100, 13_750_060, false),
        Some("关卡.Common.状态.激活")
    );
    assert!(
        h100.state
            .scene
            .as_ref()
            .unwrap()
            .entity(drag_pt2)
            .is_none()
    );

    let barrel_nid = spawn_m100(&mut h100, &mut ev100, 13_750_055);
    world_puzzle::handle_be_controlled_destroy_request(
        &mut h100.state,
        BeControlledDestroyRequest {
            EntityId: barrel_nid,
        },
    )
    .expect("destroy barrel");
    world_puzzle::handle_move_scene_item_reset_position_request(
        &mut h100.state,
        MoveSceneItemResetPositionRequest {
            EntityId: 13_750_055,
            ..Default::default()
        },
    )
    .expect("reset barrel clears hidden visibility");
    assert!(
        !h100
            .state
            .player_components
            .quest
            .info
            .is_entity_hidden_in_map(100, 13_750_055, false),
        "MoveSceneItemResetPositionRequest must clear hidden state"
    );
    assert!(
        !h100
            .state
            .player_components
            .progress
            .info
            .has_claim("be_ctrl:destroy:13750055")
    );

    // 3. Map 903 thorn barrier (109008698) ThrowDamageRequest transitions state and executes DestroySelf.
    let mut h903 = TestHarness::new("puzzle_deep_m903", Some(903));
    let mut ev903 = EventQueue::new();
    let barrier_nid = {
        let mut sc = h903.state.scene.take().unwrap();
        entity_cmd::call(
            &mut ev903,
            &mut sc,
            &h903.state.fs,
            &h903.state.assets,
            &mut h903.state.conn,
            &h903.state.player_components.basic,
            109_008_698,
            None,
            None,
        )
        .expect("spawn 109008698");
        h903.state.scene = Some(sc);
        h903.state
            .scene
            .as_ref()
            .unwrap()
            .find_entity_net_id_by_config_id(109_008_698)
            .expect("109008698 nid")
    };
    combat_sync::handle_throw_damage_request(
        &mut h903.state,
        &mut ev903,
        ThrowDamageRequest {
            EntityId: barrier_nid,
            CalculateId: 200_000_023,
            ..Default::default()
        },
    )
    .expect("throw damage on 109008698");
    assert_eq!(
        h903.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(903, 109_008_698, false),
        Some("物体.物体阶段.轻微破损")
    );
    assert!(
        h903.state
            .scene
            .as_ref()
            .unwrap()
            .entity(barrier_nid)
            .is_none(),
        "109008698 StateChangeBehaviors DestroySelf must remove barrier entity"
    );
}

#[test]
fn audit_remaining_world_puzzle_mechanics_complete() {
    use sonoro_proto::enums::AccessRangeType;
    use sonoro_proto::pb::{
        CombatCommon, EntityAdsorbRequest, EntityInteractRequest, EntitySendEventRequest,
        MoveSampleSceneItem, MoveSceneItemPush, MoveSceneItemResetPositionRequest,
        PlayerAccessRangeRequest, Rotator, Vector,
    };

    // 1. DragActorPlayComponent & LevelQteComponent self-event execution via EntitySendEventRequest.
    let mut h8 = TestHarness::new("puzzle_complete_m8", Some(8));
    let mut ev8 = EventQueue::new();
    let drag_nid = {
        let mut sc = h8.state.scene.take().unwrap();
        entity_cmd::call(
            &mut ev8,
            &mut sc,
            &h8.state.fs,
            &h8.state.assets,
            &mut h8.state.conn,
            &h8.state.player_components.basic,
            147_750_153,
            None,
            None,
        )
        .expect("spawn 147750153");
        h8.state.scene = Some(sc);
        h8.state
            .scene
            .as_ref()
            .unwrap()
            .find_entity_net_id_by_config_id(147_750_153)
            .expect("147750153 nid")
    };
    let drag_resp = world_puzzle::handle_entity_send_event_request(
        &mut h8.state,
        EntitySendEventRequest {
            EntityId: drag_nid,
            EventKey: b"EventKeyA".to_vec(),
        },
    )
    .expect("drag self event");
    assert_eq!(drag_resp.ErrorCode, Some(ErrorCode::Success));
    assert_eq!(
        h8.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(8, 147_750_153, false),
        Some("关卡.Common.状态.激活"),
        "DragActorPlayComponent ReleaseClientActions must transition state"
    );

    let qte_resp = world_puzzle::handle_entity_send_event_request(
        &mut h8.state,
        EntitySendEventRequest {
            EntityId: 108_750_044,
            EventKey: b"LevelQteSuccess".to_vec(),
        },
    )
    .expect("qte success event");
    assert_eq!(qte_resp.ErrorCode, Some(ErrorCode::Success));
    assert_eq!(
        h8.state
            .player_components
            .progress
            .info
            .get_key_int("qte:result:899001"),
        1,
        "LevelQteComponent SuccessCallback must record qte:result:899001"
    );

    // 2. WuWaGoComponent: PullRod InteractConfig, MovableFloor MoveData GridPos sync, PressureTrigger.
    for cfg in [150_750_111i64, 150_750_114, 150_750_829, 150_750_835] {
        let mut sc = h8.state.scene.take().unwrap();
        let _ = entity_cmd::call(
            &mut ev8,
            &mut sc,
            &h8.state.fs,
            &h8.state.assets,
            &mut h8.state.conn,
            &h8.state.player_components.basic,
            cfg,
            None,
            None,
        );
        h8.state.scene = Some(sc);
    }
    let pull_nid = h8
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(150_750_114)
        .expect("150750114 pull rod nid");
    let floor_nid = h8
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(150_750_111)
        .expect("150750111 movable floor nid");
    let rod_resp = scene::handle_entity_interact_request(
        &mut h8.state,
        &mut ev8,
        EntityInteractRequest {
            EntityId: pull_nid,
            OptionIndex: 0,
            ..Default::default()
        },
    )
    .expect("interact WuWaGo PullRod");
    assert_eq!(rod_resp.ErrorCode, Some(ErrorCode::Success));
    assert_eq!(
        h8.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(8, 150_750_111, false),
        Some("关卡.Common.状态.激活"),
        "WuWaGo PullRod must activate linked MovableFloor"
    );
    let floor_loc = h8
        .state
        .scene
        .as_ref()
        .unwrap()
        .entity(floor_nid)
        .and_then(|e| e.position.as_ref())
        .map(|p| p.location)
        .expect("movable floor pos");
    assert!(
        (floor_loc[0] - (-599_161.94)).abs() < 1.0 && (floor_loc[1] - (-99_755.58)).abs() < 1.0,
        "WuWaGo MovableFloor must sync to GridPos for 激活 state, got {floor_loc:?}"
    );

    let pressure_nid = h8
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(150_750_835)
        .expect("150750835 pressure nid");
    let pr_enter = map::handle_player_access_range_request(
        &mut h8.state,
        &mut ev8,
        PlayerAccessRangeRequest {
            RangeEntityId: pressure_nid,
            AccessRangeType: Some(AccessRangeType::RangeEnter),
            ..Default::default()
        },
    )
    .expect("WuWaGo PressureTrigger enter");
    assert_eq!(pr_enter.ErrorCode, Some(ErrorCode::Success));
    assert_eq!(
        h8.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(8, 150_750_829, false),
        Some("关卡.Common.状态.激活"),
        "WuWaGo PressureTrigger EnterActionList must activate linked entity 150750829"
    );

    // 3. ResetEntitiesPosComponent & MoveSceneItemResetPositionRequest.ResetEntityId respawns child entities.
    let reset_child_nid = {
        let mut sc = h8.state.scene.take().unwrap();
        entity_cmd::call(
            &mut ev8,
            &mut sc,
            &h8.state.fs,
            &h8.state.assets,
            &mut h8.state.conn,
            &h8.state.player_components.basic,
            106_003_312,
            None,
            None,
        )
        .expect("spawn 106003312");
        let nid = sc
            .find_entity_net_id_by_config_id(106_003_312)
            .expect("106003312 nid");
        sc.remove(&h8.state.fs, nid).expect("remove 106003312");
        h8.state.scene = Some(sc);
        nid
    };
    assert!(h8.state.scene.as_ref().unwrap().entity(reset_child_nid).is_none());
    let reset_resp = world_puzzle::handle_move_scene_item_reset_position_request(
        &mut h8.state,
        MoveSceneItemResetPositionRequest {
            ResetEntityId: 106_003_311,
            SceneOwnerId: 1,
            EntityId: 0,
        },
    )
    .expect("ResetEntitiesPosComponent reset");
    assert_eq!(reset_resp.ErrorCode, Some(ErrorCode::Success));
    assert!(
        h8.state
            .scene
            .as_ref()
            .unwrap()
            .find_entity_net_id_by_config_id(106_003_312)
            .is_some(),
        "ResetEntitiesPosComponent must respawn removed child 106003312"
    );

    // 4. RefreshComponent cooldown expiration respawns removed entity cleanly.
    {
        let past_due = sonoro_gamesv_logic::scene::now_millis() - 1000;
        let sc = h8.state.scene.as_mut().unwrap();
        if let Some(nid) = sc.find_entity_net_id_by_config_id(102_001_084) {
            sc.remove(&h8.state.fs, nid).unwrap();
        }
        sc.instance
            .set_respawn_cooldown(102_001_084, past_due - 5000, past_due);
    }
    let mut tick_ev = EventQueue::new();
    {
        let mut qctx = h8.state.quest_context(&mut tick_ev);
        sonoro_gamesv_logic::helpers::world_controllers::tick_world_controllers(&mut qctx)
            .expect("tick respawn cooldowns");
    }
    assert!(
        h8.state
            .scene
            .as_ref()
            .unwrap()
            .find_entity_net_id_by_config_id(102_001_084)
            .is_some(),
        "Expired RefreshComponent/respawn_cooldown must respawn entity in scene"
    );
    assert!(
        !h8.state
            .scene
            .as_ref()
            .unwrap()
            .instance
            .is_on_respawn_cooldown(102_001_084, sonoro_gamesv_logic::scene::now_millis()),
        "Expired cooldown entry must be cleared after respawn"
    );

    // 5. InhaledItemComponent in EntityAdsorbRequest & ProjectorComponent rotation match in map 100.
    let mut h100 = TestHarness::new("puzzle_complete_m100", Some(100));
    let mut ev100 = EventQueue::new();
    let inhale_nid = {
        let mut sc = h100.state.scene.take().unwrap();
        entity_cmd::call(
            &mut ev100,
            &mut sc,
            &h100.state.fs,
            &h100.state.assets,
            &mut h100.state.conn,
            &h100.state.player_components.basic,
            2_900_097,
            None,
            None,
        )
        .expect("spawn 2900097");
        let nid = sc
            .find_entity_net_id_by_config_id(2_900_097)
            .expect("2900097 nid");
        h100.state.scene = Some(sc);
        nid
    };
    let adsorb_resp = world_puzzle::handle_entity_adsorb_request(
        &mut h100.state,
        EntityAdsorbRequest {
            EntityId: i32::try_from(inhale_nid).unwrap_or(2_900_097),
        },
    )
    .expect("entity adsorb");
    assert_eq!(adsorb_resp.ErrorCode, Some(ErrorCode::Success));
    assert_eq!(
        h100.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(100, 2_900_097, false),
        Some("关卡.Common.状态.激活"),
        "EntityAdsorbRequest must apply InhaledItemComponent.InhaledPerResult"
    );

    let proj_nid = {
        let mut sc = h100.state.scene.take().unwrap();
        entity_cmd::call(
            &mut ev100,
            &mut sc,
            &h100.state.fs,
            &h100.state.assets,
            &mut h100.state.conn,
            &h100.state.player_components.basic,
            17_850_082,
            None,
            None,
        )
        .expect("spawn projector 17850082");
        let nid = sc
            .find_entity_net_id_by_config_id(17_850_082)
            .expect("17850082 nid");
        h100.state.scene = Some(sc);
        nid
    };
    world_puzzle::handle_move_scene_item_push(
        &mut h100.state,
        MoveSceneItemPush {
            CombatCommon: Some(CombatCommon {
                EntityId: proj_nid,
                ..Default::default()
            }),
            MoveInfos: vec![MoveSampleSceneItem {
                Location: Some(Vector::default()),
                Rotation: Some(Rotator {
                    Roll: 90.0,
                    Pitch: 0.0,
                    Yaw: 0.0,
                }),
                ..Default::default()
            }],
        },
    )
    .expect("rotate projector to target angle");
    assert_eq!(
        h100.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(100, 17_850_082, false),
        Some("关卡.Common.状态.完成"),
        "ProjectorComponent rotation within MatchTolerance must complete projector state"
    );

    // 6. Flight / boost / movement LeisureInteract options, ClientTriggerCondition/MaxTriggerTimes, & client actions.
    for opt_type in ["MechEscortFly", "Manipulate", "Soar", "Soar2", "MotorSoar", "WindProtagonistParkour1"] {
        assert!(
            quest_engine::triggers::is_safe_bt_leisure_interact(&serde_json::json!({
                "Name": "LeisureInteract",
                "Params": { "Option": { "Type": opt_type } }
            })),
            "LeisureInteract Option.Type `{opt_type}` must be allowed"
        );
    }
    for act in [
        "ActiveAntiGravitySafePoint",
        "ClientSetPlayerOperationRestriction",
        "ClientVehicleTeleport",
        "DriveMotorInSpecConfig",
        "EnableSplineMoveModel",
        "FireBullet",
        "FollowShooterLeisureInteract",
        "MotorSoarInWindField",
        "SetSportsState",
        "VehicleSprint",
    ] {
        assert!(
            quest_engine::triggers::is_client_action_name_registered(act),
            "CLIENT_EXECUTABLE_BT_ACTIONS must include `{act}` in sorted order"
        );
    }

    // AirPassage ClientTrigger (111900866) opens & closes SplineMoveModel via PlayerAccessRangeRequest.
    let mut air_ev = EventQueue::new();
    let air_nid = {
        let mut sc = h8.state.scene.take().unwrap();
        entity_cmd::call(
            &mut air_ev,
            &mut sc,
            &h8.state.fs,
            &h8.state.assets,
            &mut h8.state.conn,
            &h8.state.player_components.basic,
            111_900_866,
            None,
            None,
        )
        .expect("spawn AirPassage 111900866");
        let nid = sc
            .find_entity_net_id_by_config_id(111_900_866)
            .expect("111900866 nid");
        h8.state.scene = Some(sc);
        nid
    };
    map::handle_player_access_range_request(
        &mut h8.state,
        &mut air_ev,
        PlayerAccessRangeRequest {
            RangeEntityId: air_nid,
            AccessRangeType: Some(AccessRangeType::RangeEnter),
            ..Default::default()
        },
    )
    .expect("enter AirPassage");
    assert_eq!(
        h8.state
            .player_components
            .progress
            .info
            .get_key_int("spline_move:111900866"),
        1,
        "AirPassage ClientTrigger OnTriggerEnter must activate spline_move"
    );
    map::handle_player_access_range_request(
        &mut h8.state,
        &mut air_ev,
        PlayerAccessRangeRequest {
            RangeEntityId: air_nid,
            AccessRangeType: Some(AccessRangeType::RangeLeave),
            ..Default::default()
        },
    )
    .expect("exit AirPassage");
    assert_eq!(
        h8.state
            .player_components
            .progress
            .info
            .get_key_int("spline_move:111900866"),
        0,
        "AirPassage ClientTrigger OnTriggerExit must close spline_move"
    );
}

#[test]
fn audit_121_missing_client_rpcs_and_upgraded_handlers_dispatch() {
    use sonoro_proto::PbMessage;
    use sonoro_proto::enums::{ButtonType, PhantomSettingType};
    use sonoro_proto::pb;

    let mut h = TestHarness::new("audit_121_missing_client_rpcs", Some(8));
    let send_req = |h: &mut TestHarness, msg_id: u16, payload: Vec<u8>, rpc_id: u16| -> Vec<(u16, Vec<u8>)> {
        let req_msg = crate::network::message::Message {
            header: crate::network::message::Header::Request(
                crate::network::message::RequestHeader {
                    seq_no: u32::from(rpc_id),
                    rpc_id,
                    msg_id,
                },
            ),
            payload,
        };
        crate::network::handlers::dispatch_message(&mut h.state, &req_msg)
            .expect("dispatch request");
        let mut frames = Vec::new();
        while let Ok(frame) = h.rx.try_recv() {
            if frame.len() < 3 {
                continue;
            }
            if let Ok(msg) = crate::network::message::Message::decode(&frame[3..]) {
                frames.push((msg.header.message_id(), msg.payload));
            }
        }
        frames
    };

    // 1) AccessPathConfigRequest (wire alias for AccessPathTimeServerConfigRequest)
    let f = send_req(&mut h, pb::AccessPathConfigRequest::MSG_ID, Vec::new(), 1);
    assert!(f.iter().any(|(id, p)| {
        *id == pb::AccessPathConfigResponse::MSG_ID
            && pb::AccessPathConfigResponse::decode(p).is_ok()
    }));

    // 2) AchievementUpdateRequest (wire alias for UpdateAchievementInfoRequest)
    let f = send_req(&mut h, pb::AchievementUpdateRequest::MSG_ID, Vec::new(), 2);
    assert!(f.iter().any(|(id, p)| {
        *id == pb::AchievementUpdateResponse::MSG_ID
            && pb::AchievementUpdateResponse::decode(p)
                .is_ok_and(|r| r.ErrorCode == Some(ErrorCode::Success))
    }));

    // 3) ButtonIsEnableRequest (wire alias for BtnStateRequest)
    let f = send_req(
        &mut h,
        pb::ButtonIsEnableRequest::MSG_ID,
        pb::ButtonIsEnableRequest {
            Types_: vec![ButtonType::Home],
            Type: Some(ButtonType::Home),
        }
        .encode_to_vec(),
        3,
    );
    assert!(f.iter().any(|(id, p)| {
        *id == pb::ButtonIsEnableResponse::MSG_ID
            && pb::ButtonIsEnableResponse::decode(p).is_ok_and(|r| {
                r.ErrorCode == Some(ErrorCode::Success) && r.Enable && r.Result.len() == 1
            })
    }));

    // 4) DirectTrainInfoRequest (wire alias for DirectTrainGetPlayerIdRequest)
    let f = send_req(&mut h, pb::DirectTrainInfoRequest::MSG_ID, Vec::new(), 4);
    assert!(f.iter().any(|(id, p)| {
        *id == pb::DirectTrainInfoResponse::MSG_ID
            && pb::DirectTrainInfoResponse::decode(p)
                .is_ok_and(|r| !r.Activitys.is_empty() && r.MainActivity.is_some())
    }));

    // 5) EnableDamageRecordRequest (new unique MSG_ID 27554)
    let f = send_req(
        &mut h,
        pb::EnableDamageRecordRequest::MSG_ID,
        pb::EnableDamageRecordRequest {
            Enable: true,
            DamageRandomSeed: 4242,
        }
        .encode_to_vec(),
        5,
    );
    assert!(f.iter().any(|(id, p)| {
        *id == pb::EnableDamageRecordResponse::MSG_ID
            && pb::EnableDamageRecordResponse::decode(p)
                .is_ok_and(|r| r.ErrorCode == Some(ErrorCode::Success))
    }));
    assert_eq!(h.state.player_components.progress.info.get_key_int("combat:damage_record"), 1);
    assert_eq!(
        h.state.player_components.progress.info.get_key_int("combat:damage_record_seed"),
        4242
    );

    // 6) FollowTrackRequest (wire alias for EntityFollowTrackRequest)
    let f = send_req(
        &mut h,
        pb::FollowTrackRequest::MSG_ID,
        pb::FollowTrackRequest { EntityId: 123_456 }.encode_to_vec(),
        6,
    );
    assert!(f.iter().any(|(id, p)| {
        *id == pb::FollowTrackResponse::MSG_ID
            && pb::FollowTrackResponse::decode(p)
                .is_ok_and(|r| r.ErrorCode == Some(ErrorCode::Success))
    }));
    assert!(h.state.player_components.progress.info.has_claim("wp:follow_track:123456"));

    // 7) LevelPlayVarRequest (wire alias for LevelPlayVarAsyncRequest)
    let f = send_req(
        &mut h,
        pb::LevelPlayVarRequest::MSG_ID,
        pb::LevelPlayVarRequest {
            InstId: 8,
            LevelPlayId: 0,
        }
        .encode_to_vec(),
        7,
    );
    assert!(f.iter().any(|(id, p)| {
        *id == pb::LevelPlayVarResponse::MSG_ID
            && pb::LevelPlayVarResponse::decode(p)
                .is_ok_and(|r| r.ErrorCode == Some(ErrorCode::Success))
    }));

    // 8) MotorOutlookInfoRequest (wire alias for MotorDiyInfoRequest)
    let f = send_req(&mut h, pb::MotorOutlookInfoRequest::MSG_ID, Vec::new(), 8);
    assert!(f.iter().any(|(id, p)| {
        *id == pb::MotorOutlookInfoResponse::MSG_ID
            && pb::MotorOutlookInfoResponse::decode(p)
                .is_ok_and(|r| r.ErrorCode == Some(ErrorCode::Success) && r.MotorOutlook.is_some())
    }));

    // 9 & 10) PhantomMusicCollectUpdateRequest + PhantomMusicInfoRequest
    let valid_music_id = h
        .state
        .assets
        .tables
        .phonograph_music
        .items
        .first()
        .map_or(0, |m| m.Id);
    let f = send_req(
        &mut h,
        pb::PhantomMusicCollectUpdateRequest::MSG_ID,
        pb::PhantomMusicCollectUpdateRequest {
            CollectMusicIds: if valid_music_id > 0 { vec![valid_music_id] } else { Vec::new() },
        }
        .encode_to_vec(),
        9,
    );
    assert!(f.iter().any(|(id, p)| {
        *id == pb::PhantomMusicCollectUpdateResponse::MSG_ID
            && pb::PhantomMusicCollectUpdateResponse::decode(p)
                .is_ok_and(|r| r.ErrorCode == Some(ErrorCode::Success))
    }));
    let f = send_req(&mut h, pb::PhantomMusicInfoRequest::MSG_ID, Vec::new(), 10);
    assert!(f.iter().any(|(id, p)| {
        *id == pb::PhantomMusicInfoResponse::MSG_ID
            && pb::PhantomMusicInfoResponse::decode(p).is_ok_and(|r| {
                r.ErrorCode == Some(ErrorCode::Success)
                    && (valid_music_id <= 0 || r.CollectMusicIds.contains(&valid_music_id))
            })
    }));

    // 11 & 12) PhantomSettingUpdateRequest + PhantomSettingRequest (wire alias for PhantomManageConfig*)
    let f = send_req(
        &mut h,
        pb::PhantomSettingUpdateRequest::MSG_ID,
        pb::PhantomSettingUpdateRequest {
            SettingType: Some(PhantomSettingType::AutoLock),
            Setting: Some(pb::OnePhantomSetting {
                Index: 1,
                On: true,
                Name: b"LockTest".to_vec(),
                RuleList: Vec::new(),
            }),
        }
        .encode_to_vec(),
        11,
    );
    assert!(f.iter().any(|(id, p)| {
        *id == pb::PhantomSettingUpdateResponse::MSG_ID
            && pb::PhantomSettingUpdateResponse::decode(p).is_ok()
    }));
    let f = send_req(&mut h, pb::PhantomSettingRequest::MSG_ID, Vec::new(), 12);
    assert!(f.iter().any(|(id, p)| {
        *id == pb::PhantomSettingResponse::MSG_ID
            && pb::PhantomSettingResponse::decode(p).is_ok_and(|r| {
                r.AutoLockSettings
                    .iter()
                    .any(|s| s.Index == 1 && s.On && s.Name == b"LockTest")
            })
    }));

    // 13) PlayerHeadRequest (wire alias for PlayerHeadDataRequest)
    let f = send_req(&mut h, pb::PlayerHeadRequest::MSG_ID, Vec::new(), 13);
    assert!(f.iter().any(|(id, p)| {
        *id == pb::PlayerHeadResponse::MSG_ID
            && pb::PlayerHeadResponse::decode(p).is_ok_and(|r| !r.PlayerHeadIds.is_empty())
    }));

    // 14) TraceEntityPosRequest (wire alias for EntityPositionRequest)
    let f = send_req(
        &mut h,
        pb::TraceEntityPosRequest::MSG_ID,
        pb::TraceEntityPosRequest {
            DungeonId: 8,
            ConfigId: 106_002_504,
        }
        .encode_to_vec(),
        14,
    );
    assert!(f.iter().any(|(id, p)| {
        *id == pb::TraceEntityPosResponse::MSG_ID
            && pb::TraceEntityPosResponse::decode(p)
                .is_ok_and(|r| r.ErrorCode == Some(ErrorCode::Success) && r.Pos.is_some())
    }));
    let f_miss = send_req(
        &mut h,
        pb::TraceEntityPosRequest::MSG_ID,
        pb::TraceEntityPosRequest {
            DungeonId: 8,
            ConfigId: -1,
        }
        .encode_to_vec(),
        15,
    );
    assert!(f_miss.iter().any(|(id, p)| {
        *id == pb::TraceEntityPosResponse::MSG_ID
            && pb::TraceEntityPosResponse::decode(p)
                .is_ok_and(|r| r.ErrorCode == Some(ErrorCode::ErrSceneEntityNotExist))
    }));

    // 15) Upgraded ThirdPartyShareRequest
    let share_res = compat_3811::handle_third_party_share_request(
        &mut h.state,
        pb::ThirdPartyShareRequest::default(),
    )
    .expect("third_party_share");
    assert_eq!(share_res.ErrorCode, Some(ErrorCode::Success));
    assert!(h.state.player_components.progress.info.has_claim("misc:third_party_share"));
    assert_eq!(
        h.state.player_components.progress.info.get_key_int("misc:third_party_share_cnt"),
        1
    );

    // 16) VehicleFinishRequest acknowledges enter-perform without dismounting active vehicle
    h.state
        .player_components
        .progress
        .info
        .set_key_int("vehicle:cur", 1001);
    let vf_res =
        scene::handle_vehicle_finish_request(&mut h.state, pb::VehicleFinishRequest::default())
            .expect("vehicle_finish");
    assert_eq!(vf_res.ErrorCode, Some(ErrorCode::Success));
    assert_eq!(h.state.player_components.progress.info.get_key_int("vehicle:cur"), 1001);
}

#[test]
fn audit_123_pre_4_0_fsm_versions_and_compat_filters() {
    use sonoro_gamesv_logic::helpers::client_compat;
    use sonoro_proto::pb;

    let mut h = TestHarness::new("audit_123_pre_4_0_compat", Some(8));
    let pid = h.state.player_id;
    client_compat::set_player_pre_4_0(pid, true);

    // 1) EntityFsmComponentPb & FsmResetNotify apply pre-4.0 CommonHashCode (463786409) & entity FSM versions
    let mut fsm_comp = FsmComponent::from_graph(
        Arc::new(Graph {
            hash_code: 328_202_689, // v4.0 SM_ML1AiShengGuYuanMd00501
            common_hash_code: 352_270_720,
            ..Default::default()
        }),
        0,
    )
    .expect("fsm from graph");
    let mut storage = EntityComponentStorage::new(
        777_001,
        ConfigComponent {
            camp: 1,
            config_id: 666_900_010,
            config_type: ConfigType::Character,
            entity_type: EntityType::Monster,
            state: EntityState::Default,
        },
    );
    storage.fsm = Some(fsm_comp.clone());
    let ent_pb = storage.to_proto_for_player(&h.state.assets, 0, pid);
    let fsm_pb = ent_pb
        .ComponentPbs
        .iter()
        .find_map(|c| match &c.ComponentPb {
            Some(EntityComponentPbComponentPbOneof::EntityFsmComponentPb(f)) => Some(f),
            _ => None,
        })
        .expect("EntityFsmComponentPb must be present");
    assert_eq!(fsm_pb.CommonHashCode, client_compat::PRE_4_0_COMMON_FSM_VERSION);
    assert_eq!(fsm_pb.HashCode, 1_798_539_456);

    let mut reset_out = Vec::new();
    fsm_comp.append_reset_notify_for_player(777_001, 0, Some(pid), &mut reset_out);
    let reset_pb = reset_out
        .iter()
        .find_map(|d| match &d.Message {
            Some(CombatReceiveDataMessageOneof::CombatNotifyData(n)) => match &n.Message {
                Some(CombatNotifyDataMessageOneof::FsmResetNotify(r)) => r.EntityFsmComponentPb.as_ref(),
                _ => None,
            },
            _ => None,
        })
        .expect("FsmResetNotify must include EntityFsmComponentPb");
    assert_eq!(reset_pb.CommonHashCode, client_compat::PRE_4_0_COMMON_FSM_VERSION);
    assert_eq!(reset_pb.HashCode, 1_798_539_456);

    // Clear pre_4_0 flag and verify 4.0 clients still get original v4 hashes
    client_compat::set_player_pre_4_0(pid, false);
    let ent_pb_v4 = storage.to_proto_for_player(&h.state.assets, 0, pid);
    let fsm_pb_v4 = ent_pb_v4
        .ComponentPbs
        .iter()
        .find_map(|c| match &c.ComponentPb {
            Some(EntityComponentPbComponentPbOneof::EntityFsmComponentPb(f)) => Some(f),
            _ => None,
        })
        .expect("v4 EntityFsmComponentPb");
    assert_eq!(fsm_pb_v4.CommonHashCode, 352_270_720);
    assert_eq!(fsm_pb_v4.HashCode, 328_202_689);
    client_compat::set_player_pre_4_0(pid, true);

    // 2) GuideInfoRequest excludes v4-only GuideGroups for pre_4_0 when autocomplete_guides is on
    let guide_resp = crate::network::handlers::guide::handle_guide_info_request(
        &mut h.state,
        pb::GuideInfoRequest::default(),
    )
    .expect("guide_info");
    assert!(
        !guide_resp
            .GuideGroupFinishList
            .iter()
            .any(|&gid| client_compat::is_v4_only_guide_group(gid)),
        "pre_4_0 client must not receive v4-only GuideGroups"
    );

    // 3) RoleIllustratedInfoRequest excludes v4-only roles
    h.state.player_components.role.role_map.entry(1213).or_default();
    let role_illu = crate::network::handlers::guide::handle_role_illustrated_info_request(
        &mut h.state,
        pb::RoleIllustratedInfoRequest::default(),
    )
    .expect("role_illustrated_info");
    assert!(!role_illu.Roles.iter().any(|r| client_compat::is_v4_only_role(r.RoleId)));

    // 4) GetDetectionLabelInfoRequest & GetDetectionTargetRequest filter v4-only detection IDs
    let det_labels = minimal::handle_get_detection_label_info_request(
        &mut h.state,
        pb::GetDetectionLabelInfoRequest::default(),
    )
    .expect("detection_label_info");
    assert!(det_labels.UnlockLabelInfo.is_some());

    let det_target = compat_3811::handle_get_detection_target_request(
        &mut h.state,
        pb::GetDetectionTargetRequest {
            Type: Some(sonoro_proto::enums::DetectionType::NormalMonster),
            DetectionId: 0,
        },
    )
    .expect("detection_target");
    assert!(!det_target.DetectionTargetDatas.is_empty());

    client_compat::clear_player_compat(pid);
}

#[test]
fn audit_124_water_rise_gondola_vehicle_and_awake_summon() {
    use sonoro_gamesv_logic::helpers::{condition, quest_actions, quest_engine};
    use sonoro_proto::enums::VehicleSource;
    use sonoro_proto::pb::{
        AwakeItemVehicleRequest, EntityRemoveNotify, EntitySendEventRequest, LevelEventNotify,
        VehicleRequest,
    };

    let mut h = TestHarness::new("audit_124_water_rise_gondola", Some(903));
    let mut events = EventQueue::new();
    {
        let sc = h.state.scene.as_mut().unwrap();
        sc.instance
            .players
            .push(sonoro_gamesv_fs::scene_instance::ScenePlayer {
                id: h.state.player_id,
                group_type: 0,
                location: [-44_719.45, 29_486.77, 51_310.32],
                rotation: [0.0, 0.0, 0.0],
            });
        let mut role_storage = EntityComponentStorage::new(
            110_201,
            ConfigComponent {
                camp: 1,
                config_id: 1102,
                config_type: ConfigType::Character,
                entity_type: EntityType::Player,
                state: EntityState::Default,
            },
        );
        role_storage.position = Some(PositionComponent {
            location: [-44_719.45, 29_486.77, 51_310.32],
            rotation: [0.0, 0.0, 0.0],
        });
        role_storage.direct_control = true;
        role_storage.player_id = Some(h.state.player_id);
        let role_ent = sc.spawn_with_net_id(110_201, role_storage).unwrap();
        sc.formation_info.cur_formation = 0;
        sc.formation_info.formations[0].cur_role = 1102;
        sc.formation_info.formations[0].roles[0] = Some(FormationRole {
            role_id: 1102,
            entity_id: role_ent.net_id,
            ..Default::default()
        });
    }

    {
        let mut qctx = h.state.quest_context(&mut events);
        quest_actions::ensure_quest_entity_spawned(&mut qctx, 145_750_028);
        quest_actions::ensure_quest_entity_spawned(&mut qctx, 14_750_002);
        quest_actions::ensure_quest_entity_spawned(&mut qctx, 109_750_605);
    }

    let gondola_cond: serde_json::Value = serde_json::json!({
        "Type": 0,
        "Conditions": [{
            "Type": "CheckVehicleCondition",
            "Condition": {
                "Type": "PlayerInVehicle",
                "CheckType": true,
                "VehicleType": "Gongduola"
            }
        }]
    });

    // Not in gondola yet -> false
    assert!(!condition::eval_inline_condition_block(
        &h.state.eval_context(),
        &gondola_cond
    ));

    // Board map 903 gondola 145750028 (BlueprintType = branch2.2_36_Gameplay627 / DA_Gongduola_FishingBoat)
    let veh_nid = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(145_750_028)
        .expect("gondola 145750028 spawned");
    let ride_resp = scene::handle_vehicle_request(
        &mut h.state,
        &mut events,
        VehicleRequest {
            EntityId: veh_nid,
            IsGetOn: true,
            SeatId: 0,
            ExitType: None,
            ClientPredicted: true,
            ..Default::default()
        },
    )
    .expect("board gondola");
    assert_eq!(ride_resp.ErrorCode, Some(ErrorCode::Success));
    assert!(
        condition::eval_inline_condition_block(&h.state.eval_context(), &gondola_cond),
        "CheckVehicleCondition PlayerInVehicle(Gongduola) must match 145750028"
    );

    // Trigger WaterRise QTE success on 14750002 -> ConditionListener must fire VehicleWaterfallClimbing + gravity
    let _ = h.drain_push_msg_ids();
    let qte_resp = world_puzzle::handle_entity_send_event_request(
        &mut h.state,
        EntitySendEventRequest {
            EntityId: 14_750_002,
            EventKey: b"LevelQteSuccess".to_vec(),
        },
    )
    .expect("14750002 LevelQteSuccess");
    assert_eq!(qte_resp.ErrorCode, Some(ErrorCode::Success));

    let lvl_events: Vec<LevelEventNotify> = h.drain_decoded(LevelEventNotify::MSG_ID);
    assert!(
        lvl_events.iter().any(|ev| {
            ev.StartIndex == 1
                && ev.EndIndex == 1
                && ev.TotalCount == 2
                && ev.GameCtx.as_ref().is_some_and(|ctx| {
                    matches!(
                        ctx.CtxInfo,
                        Some(sonoro_proto::pb::GameCtxPbCtxInfoOneof::EntityConditionListeningAction(
                            ref cl
                        )) if cl.EntityConditionListeningIndex == 0
                            && cl.EntityCtx.as_ref().is_some_and(|ec| ec.ConfigId == 14_750_002)
                    )
                })
        }),
        "ConditionListener on 14750002 must push LevelEventNotify span (StartIndex=1..=1) for VehicleWaterfallClimbing, got: {lvl_events:?}"
    );
    let wf_nid = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(14_750_002)
        .expect("14750002 spawned");
    assert_eq!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .entity(wf_nid)
            .map(|e| e.config.state),
        Some(EntityState::Other),
        "14750002 live scene state must transition to 完成 (EntityState::Other)"
    );
    assert_eq!(
        h.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(903, 14_750_002, false),
        None,
        "14750002 companion-reset state must not persist into quest.info across reloads"
    );
    assert!(
        !h.state
            .player_components
            .progress
            .info
            .has_claim("ent_self_ev:14750002:LevelQteSuccess")
            && h.state
                .player_components
                .progress
                .info
                .get_key_int("ent_self_ev:14750002:LevelQteSuccess")
                == 0,
        "ListenEntitySelfEvent ResetAfterConditionMet must clear ent_self_ev claim"
    );
    let role_nid = h.state.scene.as_ref().unwrap().current_role_entity_id();
    assert_eq!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .entity(role_nid)
            .and_then(|e| e.world_item.gravity.map(|g| g.location)),
        Some([0.0, 0.0, 1.0]),
        "VehicleWaterfallClimbing ChangeGravity PositiveZ must update server role gravity"
    );

    // Paired ceiling waterfall 109750605: reset states via 14750004 exit path, then flip back PositiveZ -> NegativeZ
    {
        let mut qctx = h.state.quest_context(&mut events);
        let cbs = quest_engine::action_callbacks();
        quest_actions::apply_entity_state_change(&mut qctx, &cbs, 14_750_002, "关卡.Common.状态.常态")
            .expect("reset 14750002");
        quest_actions::apply_entity_state_change(&mut qctx, &cbs, 109_750_605, "关卡.Common.状态.常态")
            .expect("reset 109750605");
    }
    let _ = h.drain_push_msg_ids();
    let rev_qte = world_puzzle::handle_entity_send_event_request(
        &mut h.state,
        EntitySendEventRequest {
            EntityId: 109_750_605,
            EventKey: b"LevelQteSuccess".to_vec(),
        },
    )
    .expect("109750605 LevelQteSuccess");
    assert_eq!(rev_qte.ErrorCode, Some(ErrorCode::Success));
    let rev_lvl: Vec<LevelEventNotify> = h.drain_decoded(LevelEventNotify::MSG_ID);
    assert!(
        rev_lvl.iter().any(|ev| {
            ev.StartIndex == 1
                && ev.EndIndex == 1
                && ev.GameCtx.as_ref().is_some_and(|ctx| {
                    matches!(
                        ctx.CtxInfo,
                        Some(sonoro_proto::pb::GameCtxPbCtxInfoOneof::EntityConditionListeningAction(
                            ref cl
                        )) if cl.EntityCtx.as_ref().is_some_and(|ec| ec.ConfigId == 109_750_605)
                    )
                })
        }),
        "109750605 ConditionListener must push VehicleWaterfallClimbing(109750608)"
    );
    assert_eq!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .entity(role_nid)
            .and_then(|e| e.world_item.gravity.map(|g| g.location)),
        Some([0.0, 0.0, -1.0]),
        "109750605 ChangeGravity NegativeZ must restore server role gravity"
    );

    // Re-summoning the SAME unoccupied Gondola 70140050 preserves full 3D rotation and replaces stale actor cleanly
    let _ = scene::handle_vehicle_request(
        &mut h.state,
        &mut events,
        VehicleRequest {
            EntityId: veh_nid,
            IsGetOn: false,
            SeatId: 0,
            ExitType: None,
            ClientPredicted: true,
            ..Default::default()
        },
    );
    h.state.scene.as_mut().unwrap().instance.players[0].rotation = [180.0, 0.0, 45.0];
    scene::handle_awake_item_vehicle_request(
        &mut h.state,
        &mut events,
        AwakeItemVehicleRequest {
            ItemID: 70_140_050,
            PosEntityId: 0,
            ..Default::default()
        },
    )
    .expect("summon 70140050 upside down");
    let first_summon_nid = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(70_140_050)
        .expect("70140050 spawned");
    assert_eq!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .entity(first_summon_nid)
            .and_then(|s| s.position.map(|p| p.rotation)),
        Some([180.0, 0.0, 45.0]),
        "Summoned gondola must preserve full Roll/Pitch/Yaw rotation"
    );

    // Dismounted 70140050 must still satisfy Gongduola condition when boarded
    let _ = scene::handle_vehicle_request(
        &mut h.state,
        &mut events,
        VehicleRequest {
            EntityId: first_summon_nid,
            IsGetOn: true,
            SeatId: 0,
            ExitType: None,
            ClientPredicted: true,
            ..Default::default()
        },
    );
    assert!(condition::eval_inline_condition_block(
        &h.state.eval_context(),
        &gondola_cond
    ));
    let _ = scene::handle_vehicle_request(
        &mut h.state,
        &mut events,
        VehicleRequest {
            EntityId: first_summon_nid,
            IsGetOn: false,
            SeatId: 0,
            ExitType: None,
            ClientPredicted: true,
            ..Default::default()
        },
    );

    let _ = h.drain_push_msg_ids();
    h.state.scene.as_mut().unwrap().instance.players[0].rotation = [0.0, 0.0, 90.0];
    scene::handle_awake_item_vehicle_request(
        &mut h.state,
        &mut events,
        AwakeItemVehicleRequest {
            ItemID: 70_140_050,
            PosEntityId: 0,
            ..Default::default()
        },
    )
    .expect("re-summon same 70140050");
    let removals: Vec<EntityRemoveNotify> = h.drain_decoded(EntityRemoveNotify::MSG_ID);
    assert!(
        removals
            .iter()
            .any(|n| n.RemoveInfos.iter().any(|r| r.EntityId == first_summon_nid)),
        "Re-summoning same unoccupied 70140050 must despawn stale entity cleanly"
    );
    let second_summon_nid = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(70_140_050)
        .expect("fresh 70140050 spawned");
    assert_ne!(second_summon_nid, first_summon_nid);
    assert_eq!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .entity(second_summon_nid)
            .and_then(|s| s.position.map(|p| p.rotation)),
        Some([0.0, 0.0, 90.0])
    );
    assert_eq!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .entity(second_summon_nid)
            .and_then(|s| s.vehicle.as_ref().and_then(|v| v.source)),
        Some(VehicleSource::VehicleSourceGongduolaSummon)
    );
}

#[test]
fn audit_125_save_block_login_dismounts_gondola_at_respawn() {
    use sonoro_gamesv_logic::handlers::scene as scene_logic;
    use sonoro_gamesv_logic::helpers::quest_actions;
    use sonoro_proto::pb::{JoinSceneNotify, VehicleUpdateNotify};

    let mut h = TestHarness::new("audit_125_save_block_gondola", Some(903));
    let pid = h.state.player_id;
    let mut events = EventQueue::new();

    // Simulate player logging back into Map 903 while still flagged in Gondola 145750028,
    // and SaveBlock [478] rolling player position back onto dock 145750199 (-49222.92, 53127.88, 63079.51).
    h.state
        .player_components
        .progress
        .info
        .set_key_int("vehicle:cur", 145_750_028);
    h.state
        .player_components
        .progress
        .info
        .set_key_int("vehicle:seat", 0);

    {
        let mut qctx = h.state.quest_context(&mut events);
        quest_actions::ensure_quest_entity_spawned(&mut qctx, 145_750_028);
    }
    let veh_nid = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(145_750_028)
        .expect("145750028 spawned");
    {
        let sc = h.state.scene.as_mut().unwrap();
        if let Some(s) = sc.entity_mut(veh_nid)
            && let Some(veh) = s.vehicle.as_mut()
        {
            veh.occupied = true;
        }
        sc.login_pos_rolled_back = true;
        sc.instance.players.push(ScenePlayer {
            id: pid,
            group_type: 0,
            location: [-49_222.92, 53_127.88, 63_079.51],
            rotation: [0.0, 0.0, -40.2],
        });
    }

    let _ = h.drain_push_msg_ids();
    scene_logic::notify_join_scene(
        None,
        &mut events,
        &h.state.fs,
        &h.state.assets,
        &mut h.state.conn,
        pid,
        &mut h.state.player_components.scene,
        &h.state.player_components.basic,
        &mut h.state.player_components.role,
        &mut h.state.player_components.weapon,
        &mut h.state.player_components.motor,
        &mut h.state.player_components.echo,
        &mut h.state.player_components.inventory,
        &mut h.state.player_components.map,
        &mut h.state.player_components.quest,
        &mut h.state.player_components.progress,
        h.state.scene.as_mut().unwrap(),
        &mut h.state.buff_timers,
    )
    .expect("notify_join_scene");

    let joins: Vec<JoinSceneNotify> = h.drain_decoded(JoinSceneNotify::MSG_ID);
    let join = joins.last().expect("JoinSceneNotify emitted");
    let vpd = join
        .SceneInfo
        .as_ref()
        .and_then(|si| si.PlayerInfos.first())
        .and_then(|pi| pi.VehiclePlayerData.as_ref())
        .expect("VehiclePlayerData present");
    assert_eq!(
        vpd.EntityId, 0,
        "SaveBlock login rollback must clear VehiclePlayerData so Gondola does not snap/clip to dock respawn"
    );
    assert_eq!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .entity(veh_nid)
            .and_then(|s| s.vehicle.map(|v| v.occupied)),
        Some(false)
    );

    let _ = h.drain_push_msg_ids();
    quest_actions::sync_world_state_on_join(&mut h.state.quest_context(&mut events))
        .expect("sync_world_state_on_join");
    assert_eq!(
        h.state
            .player_components
            .progress
            .info
            .get_key_int("vehicle:cur"),
        0,
        "sync_world_state_on_join must persist dismounted vehicle:cur=0"
    );
    let updates: Vec<VehicleUpdateNotify> = h.drain_decoded(VehicleUpdateNotify::MSG_ID);
    assert!(
        updates.is_empty(),
        "sync_world_state_on_join must not auto-board rolled back Gondola: {updates:?}"
    );
}

#[test]
fn audit_126_water_rise_transient_reset_and_gravity_protection() {
    use sonoro_gamesv_logic::helpers::quest_actions;
    use sonoro_proto::pb::{EntitySendEventRequest, VehicleRequest};

    let mut h = TestHarness::new("audit_126_water_rise_transient_reset", Some(903));
    let mut events = EventQueue::new();
    let pid = h.state.player_id;

    {
        let sc = h.state.scene.as_mut().unwrap();
        let mut role_storage = EntityComponentStorage::new(
            0,
            ConfigComponent {
                camp: 1,
                config_id: 1102,
                entity_type: EntityType::Player,
                config_type: ConfigType::Character,
                state: EntityState::Default,
            },
        );
        role_storage.attribute = Some(AttributeComponent::default());
        role_storage.player_id = Some(pid);
        let role_ent = sc.spawn_with_net_id(110_201, role_storage).unwrap();
        sc.formation_info.cur_formation = 0;
        sc.formation_info.formations[0].cur_role = 1102;
        sc.formation_info.formations[0].roles[0] = Some(FormationRole {
            role_id: 1102,
            entity_id: role_ent.net_id,
            ..Default::default()
        });
    }

    // All 4 WaterRise checkpoints (both template-inherited and CL-override) are indexed as companion ExitConfig targets,
    // while Ne-completed gated puzzles like 150751027 on Map 8 are preserved.
    for eid in [109_750_118i64, 109_750_116, 14_750_002, 109_750_605] {
        assert!(
            h.state.assets.is_exit_reset_to_default_target(903, eid),
            "Map 903 waterfall QTE {eid} must be indexed as companion ExitConfig reset target"
        );
        assert!(
            quest_actions::is_reversible_proximity_trigger_entity(&h.state.assets, 903, eid),
            "Map 903 waterfall QTE {eid} must be treated as reversible"
        );
    }
    assert!(
        !h.state.assets.is_exit_reset_to_default_target(8, 150_751_027),
        "Completion-guarded ExitConfig entity 150751027 must keep persisted 完成 state"
    );

    // Even if a pre-existing save stored 109750118 / 109750116 as 完成, login/initial spawn must resolve them to default 常态.
    h.state
        .player_components
        .quest
        .info
        .set_entity_state_in_map(903, 109_750_118, "关卡.Common.状态.完成", true);
    h.state
        .player_components
        .quest
        .info
        .set_entity_state_in_map(903, 109_750_116, "关卡.Common.状态.完成", true);
    assert_eq!(
        scene_logic::saved_spawn_state(
            &h.state.assets,
            &h.state.player_components.quest,
            &h.state.player_components.map,
            903,
            109_750_118,
        ),
        None,
        "Stale 完成 save on 109750118 must reset to default 常态 on spawn"
    );
    assert_eq!(
        scene_logic::saved_spawn_state(
            &h.state.assets,
            &h.state.player_components.quest,
            &h.state.player_components.map,
            903,
            109_750_116,
        ),
        None,
        "Stale 完成 save on 109750116 must reset to default 常态 on spawn"
    );

    // Spawn Gondola 145750028, board it, and trigger 109750118 -> transitions both 109750118 and 109750116 live without persisting 完成.
    h.state
        .player_components
        .quest
        .info
        .world
        .entity_states
        .retain(|es| !matches!(es.entity_id, 109_750_118 | 109_750_116));
    {
        let mut qctx = h.state.quest_context(&mut events);
        quest_actions::ensure_quest_entity_spawned(&mut qctx, 145_750_028);
        quest_actions::ensure_quest_entity_spawned(&mut qctx, 109_750_118);
        quest_actions::ensure_quest_entity_spawned(&mut qctx, 109_750_116);
        quest_actions::ensure_quest_entity_spawned(&mut qctx, 14_750_002);
        quest_actions::ensure_quest_entity_spawned(&mut qctx, 14_750_004);
    }
    let veh_nid = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(145_750_028)
        .unwrap();
    let wf_top_nid = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(109_750_118)
        .unwrap();
    let wf_bot_nid = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(109_750_116)
        .unwrap();
    scene::handle_vehicle_request(
        &mut h.state,
        &mut events,
        VehicleRequest {
            EntityId: veh_nid,
            IsGetOn: true,
            SeatId: 0,
            ExitType: None,
            ClientPredicted: true,
            ..Default::default()
        },
    )
    .unwrap();
    world_puzzle::handle_entity_send_event_request(
        &mut h.state,
        EntitySendEventRequest {
            EntityId: wf_top_nid,
            EventKey: b"LevelQteSuccess".to_vec(),
        },
    )
    .unwrap();
    assert_eq!(
        h.state.scene.as_ref().unwrap().entity(wf_top_nid).unwrap().config.state,
        EntityState::Other,
        "109750118 must enter live 完成 state"
    );
    assert_eq!(
        h.state.scene.as_ref().unwrap().entity(wf_bot_nid).unwrap().config.state,
        EntityState::Other,
        "109750118 EntityStateComponent must switch paired 109750116 to live 完成 state"
    );
    assert_eq!(
        h.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(903, 109_750_118, true),
        None
    );
    assert_eq!(
        h.state
            .player_components
            .quest
            .info
            .get_entity_state_in_map(903, 109_750_116, true),
        None
    );

    // Exiting triggers 14750002 / 14750004 during VehicleWaterfallClimbing must NOT wipe PositiveZ role gravity!
    world_puzzle::handle_entity_send_event_request(
        &mut h.state,
        EntitySendEventRequest {
            EntityId: 14_750_002,
            EventKey: b"LevelQteSuccess".to_vec(),
        },
    )
    .unwrap();
    let role_nid = h.state.scene.as_ref().unwrap().current_role_entity_id();
    let wf2_nid = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(14_750_002)
        .unwrap();
    let trig_nid = h
        .state
        .scene
        .as_ref()
        .unwrap()
        .find_entity_net_id_by_config_id(14_750_004)
        .unwrap();
    for leave_id in [wf2_nid, trig_nid] {
        map::handle_player_access_range_request(
            &mut h.state,
            &mut events,
            PlayerAccessRangeRequest {
                RangeEntityId: leave_id,
                AccessRangeType: Some(AccessRangeType::RangeLeave),
            },
        )
        .unwrap();
    }
    assert_eq!(
        h.state
            .scene
            .as_ref()
            .unwrap()
            .entity(role_nid)
            .and_then(|e| e.world_item.gravity.map(|g| g.location)),
        Some([0.0, 0.0, 1.0]),
        "Leaving non-gravity-volume QTE/trigger entities 14750002/14750004 must preserve PositiveZ gravity"
    );
}




