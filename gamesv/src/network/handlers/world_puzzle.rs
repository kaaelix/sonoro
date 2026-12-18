use std::collections::BTreeMap;

use serde_json::Value;
use sonoro_gamesv_data::Assets;
use sonoro_gamesv_data::asset_indexes::{entity_world_pos, entity_world_rot};
use sonoro_gamesv_data::tables::entity_components::extra::{ExtraEntry, ExtraKind, HookInteractConfig};
use crate::network::state::PlayerComponentStorage;
use sonoro_gamesv_logic::component::entity::part::{Part, PartComponent};
use sonoro_gamesv_logic::component::entity::small::{
    EntityType, LiftComponent as EntityLiftComponent, MoveSplineComponent, MoveToPointComponent,
    SceneItemComponent,
};
use sonoro_gamesv_logic::component::entity::tag::TagComponent;
use sonoro_gamesv_logic::component::player::PlayerQuestComponent;
use sonoro_gamesv_logic::event_queue::EventQueue;
use sonoro_gamesv_logic::events::Event;
use sonoro_gamesv_logic::fsm::types::wake_reason;
use sonoro_gamesv_logic::handlers::tags as tags_handler;
use sonoro_gamesv_logic::helpers::consume::CostItem;
use sonoro_gamesv_logic::helpers::level_play::{self, LevelPlayContext, LevelPlayEventKind};
use sonoro_gamesv_logic::helpers::quest_actions;
use sonoro_gamesv_logic::helpers::quest_engine;
use sonoro_gamesv_logic::helpers::quest_types::decode_tree_inc_id;
use sonoro_gamesv_logic::helpers::reward::RewardItem;
use sonoro_gamesv_logic::helpers::{
    condition, consume, energy, entity_proto, gameplay_tags, gravity, map as map_helper,
    pb_kv, reward, role as role_helper, spline_state, world_controllers,
};
use sonoro_gamesv_logic::scene::{Scene, now_millis};
use sonoro_proto::enums::{
    ArchiveType, BtType, EAttributeType, EControlState, EPlayerTeleportState,
    ERechallengeResultResult, ErrorCode, GameCtxType, GravityFlipType, GravityGearOperate,
    HookInteractActionType, MoveStatus, PilotThrowOperationType,
    PlayEnterOrExitPollutionRangeType, SneakFinishType, TeleportReason,
};
use sonoro_proto::pb::{
    AddReviveRegionRequest, AddReviveRegionResponse, AttributeInitRequest, AttributeInitResponse,
    BtObjYuXueModeInfo, CheckGearRequest, CheckGearResponse, GetTraceQuestYuXueModeRequest,
    GetTraceQuestYuXueModeResponse, GetYuXueModeInfoRequest, GetYuXueModeInfoResponse,
    GravityGearRequest, GravityGearResponse, MontagePlayRequest, MontagePlayResponse,
    PartComponentInitRequest, PartComponentInitResponse, PolluteGridCellRequest,
    PolluteGridCellResponse, RemoveInstanceTimerRequest, RemoveInstanceTimerResponse,
    RemoveReviveRegionRequest, RemoveReviveRegionResponse, RoleQuestPointStateRequest,
    RoleQuestPointStateResponse, ScheduleNpcUpdatePosRequest, ScheduleNpcUpdatePosResponse,
    SetAlertUiVisibleRequest, SetAlertUiVisibleResponse, SetBtObjYuXueModeRequest,
    SetBtObjYuXueModeResponse, SetPlayerYuXueModeRequest, SetPlayerYuXueModeResponse,
    SpecialItemEquipRequest, SpecialItemEquipResponse, SpecialItemNotify,
    SpecialItemUnEquipRequest, SpecialItemUnEquipResponse, UnlockInstEntranceRequest,
    UnlockInstEntranceResponse, YuXueModeInfoNotify,
    AcceptEntrustRequest, AcceptEntrustResponse, AccessPasserbyNpcSpawnerRequest,
    AccessPasserbyNpcSpawnerResponse, ActionNotify, ActionOperationScreenSuccessRequest,
    ActionOperationScreenSuccessResponse, ActionResetPosPrePerformanceEndRequest,
    ActionResetPosPrePerformanceEndResponse, AddDecalRequest, AddDecalResponse,
    AddTreasureBoxSlotRequest, AddTreasureBoxSlotResponse, AttachEntityRequest,
    AttachEntityResponse, AwakeDynamicPortalRequest, AwakeDynamicPortalResponse,
    BatchMaterialReplaceRequest, BatchMaterialReplaceResponse, BeControlledDestroyRequest,
    BeControlledDestroyResponse, BeControlledEntityHoverRequest,
    BeControlledEntityHoverResponse, BeControlledRequest, BeControlledResponse,
    BeControlledShowRequest, BeControlledShowResponse, BeControlledThrowRequest,
    BeControlledThrowResponse, BeamReceiveNotify, BlackboardParamValueOneof,
    BtForcedOccupationRequest, BtForcedOccupationResponse, CaptureBatchEntityRequest,
    CaptureBatchEntityResponse, CaptureEntityRequest, CaptureEntityResponse,
    ChangeEntityRoleRequest, ChangeEntityRoleResponse, ChangeEntityStateRequest,
    ChangeEntityStateResponse, CharacterMoveToPointEndPush, ChatMutePlayerRequest,
    ChatMutePlayerResponse, CombatReceivePackNotify, CombineEntitiesRequest,
    CombineEntitiesResponse, CommonOrganResetTimeRequest, CommonOrganResetTimeResponse,
    CommonTagData, CommonTouchUiSettingUpdateRequest, CommonTouchUiSettingUpdateResponse,
    ConnectorCanConnectRequest, ConnectorCanConnectResponse, ConnectorConnectEntityNotify,
    ConnectorConnectEntityRequest, ConnectorConnectEntityResponse, ControlPointData,
    DecalAddNotify, DecalInfo, DiscardWeaponPush, DiscardWeaponRequest, DiscardWeaponResponse,
    DissolveCombineRelationRequest, DissolveCombineRelationResponse, ElevatorMoveNotify,
    ElevatorStateChangeRequest, ElevatorStateChangeResponse, EnrichmentAreaRequest,
    EnrichmentAreaResponse, EntityAdsorbRequest, EntityAdsorbResponse, EntityBattleInfoRequest,
    EntityBattleInfoResponse, EntityBeamReceiveRequest, EntityBeamReceiveResponse,
    EntityBlackboardRequest, EntityBlackboardResponse, EntityCameraAlertRequest,
    EntityCameraAlertResponse, EntityCommonTagNotify, EntityCtxPb, EntityPatrolAddTagRequest,
    EntityPatrolAddTagResponse, EntityPatrolChangeDirRequest, EntityPatrolChangeDirResponse,
    EntityRandomInteractRequest, EntityRandomInteractResponse, EntityRemoveInfo,
    EntityRemoveNotify, EntitySendEventRequest, EntitySendEventResponse,
    EntitySimplyMoveInfoPackagePush, EntityTimeFlowPush, EntityWalkingPatternFinishRequest,
    EntityWalkingPatternFinishResponse, EntrustInfo, ExitGamePush,
    ExploreActivityTaskRewardRequest, ExploreActivityTaskRewardResponse, ExploreSkillActionCtxPb,
    ExploreSkillCustomCtxPb, ExploreSkillCustomRequest, ExploreSkillCustomResponse,
    ExploreSkillPullGiantCtxPb, ExploreSkillPullGiantRequest, ExploreSkillPullGiantResponse,
    FastReturnDungeonRequest,
    FastReturnDungeonResponse, FlowTeleportToPlotPosRequest, FlowTeleportToPlotPosResponse,
    FollowerChairPresentationPush, FoodProcessRequest, FoodProcessResponse,
    FurnitureDiySaveRequest, FurnitureDiySaveResponse, GameCtxPb, GameCtxPbCtxInfoOneof,
    SpringFestivalAtmosphereUpdateNotify,
    GameplayAttributeData, GravityFlipInteractRequest, GravityFlipInteractResponse,
    GravityFlipUpdateTypeNotify, GravityHookLockPointChangeGravityRequest,
    GravityHookLockPointChangeGravityResponse, HardnessModeChangedRequest,
    HardnessModeChangedResponse, HoldHandRequest, HoldHandResponse, HoldWeaponPush,
    HookLockBatchCollectRequest, HookLockBatchCollectResponse, HookLockPointActionCtxPb,
    HookLockPointExitRequest, HookLockPointExitResponse, HookLockPointFinishRequest,
    HookLockPointFinishResponse, HookLockPointRequest, HookLockPointResponse, InstDetailEntry,
    InstEntityTeleportRequest, InstEntityTeleportResponse, InstEntranceDetailRequest,
    InstEntranceDetailResponse, InteractiveUpdateRequest, InteractiveUpdateResponse,
    InviteRechallengeNotify, InviteRechallengeRequest, InviteRechallengeResponse,
    LastBigSceneMiniMapInfoRequest, LastBigSceneMiniMapInfoResponse,
    LevelSequenceFrameEventActionRequest, LevelSequenceFrameEventActionResponse,
    LoadingAreaConfig, LoadingLevelAreaRequest, LoadingLevelAreaResponse,
    LoopTeleportVolumeActionRequest, LoopTeleportVolumeActionResponse,
    LowMemoryChangeSceneFinishRequest, LowMemoryChangeSceneFinishResponse, LstBattleRecordRequest,
    LstBattleRecordResponse, MaterialReplaceRequest, MaterialReplaceResponse,
    MobileButtonSettingUpdateRequest, MobileButtonSettingUpdateResponse,
    MonsterPatrolPointReachedRequest, MonsterPatrolPointReachedResponse, MovePackageNotify,
    MovePlacementNotify, MovePlacementRequest, MovePlacementResponse,
    MoveSceneItemPush, MoveSceneItemResetPositionRequest, MoveSceneItemResetPositionResponse,
    MoveSplineStatusNotify, MulFishingIllustratedRewardRequest,
    MulFishingIllustratedRewardResponse, NavigationFindPathRequest, NavigationFindPathResponse,
    NpcTraceFailedRequest, NpcTraceFailedResponse, OnlineMotorActivityLevelRequest,
    OnlineMotorActivityLevelResponse, PassPortalRequest, PassPortalResponse, PhotographPush,
    PickUpDropItemRequest, PickUpDropItemResponse, PilotThrowOperationRequest,
    PilotThrowOperationResponse, PlayEntityMontagePush, PlayerCreatePsnSessionRequest,
    PlayerCreatePsnSessionResponse, PlayerEnterPollutionRequest, PlayerEnterPollutionResponse,
    PlayerNetStateBackServerPush, PlayerPsnInfoGetRequest, PlayerPsnInfoGetResponse,
    PlayerSceneGroupData, PlayerSceneGroupDataList, PlayerXboxInfoGetRequest,
    PlayerXboxInfoGetResponse, PortalReplaceNotify, ProgressBarFinishRequest,
    ProgressBarFinishResponse,
    PsnSettingUpdateRequest, PsnSettingUpdateResponse, QuestFastReturnPosRequest,
    QuestFastReturnPosResponse, QuestNpcMoveOverRequest, QuestNpcMoveOverResponse,
    QuestReadyForGiveUpRequest, QuestReadyForGiveUpResponse, ReadDisplayInfoRequest,
    ReadDisplayInfoResponse, ReceiveRechallengeNotify, ReceiveRechallengeRequest,
    ReceiveRechallengeResponse, RemoteBatchCollectRequest, RemoteBatchCollectResponse,
    RemoveTreasureBoxSlotRequest, RemoveTreasureBoxSlotResponse, ReorderFormationRequest,
    ReorderFormationResponse, ResonantChainOptionalLimitRequest,
    ResonantChainOptionalLimitResponse, ReviveRequest, ReviveResponse,
    RoadNetworkEntityUpdateCurRoadPush, RoleGood, RoleProperSettle, Rotator,
    SceneGroupDataAndCurFormationEntityRequest, SceneGroupDataAndCurFormationEntityResponse,
    SceneItemBlackboardParamValueOneof, SceneItemMoveSplineRequest, SceneItemMoveSplineResponse,
    SceneItemMoveTargetRequest, SceneItemMoveTargetResponse, SceneItemSequenceFrameEndRequest,
    SceneItemSequenceFrameEndResponse, SceneItemSequenceFrameStartRequest,
    SceneItemSequenceFrameStartResponse, SceneItemSetPosSenderNotify,
    SceneItemSetPosSenderRequest, SceneItemSetPosSenderResponse,
    SceneItemSplineRuntimeDataDistanceOneof, SceneItemSplineRuntimeDataRotOneof,
    SceneItemStateRequest, SceneItemStateResponse, SceneItemStopRequest, SceneItemStopResponse,
    SceneModeChangeFinishRequest, SceneModeChangeFinishResponse, SceneRoleInformation,
    SeamlessTeleportRequest, SeamlessTeleportResponse, SeamlessTeleportVehicleRequest,
    SeamlessTeleportVehicleResponse, SetBaoziStateRequest, SetBaoziStateResponse,
    SetFanNumberOfTurnsRequest, SetFanNumberOfTurnsResponse, SetFanStateRequest,
    SetFanStateResponse, SetInitTagRequest, SetInitTagResponse, SingleItemInfo, SitChairRequest,
    SitChairResponse, SneakFinishRequest, SneakFinishResponse, SneakRequest, SneakResponse,
    SneakTimeRequest, SneakTimeResponse, SplineMoveRequest, SplineMoveResponse,
    SplinePositionUpdateRequest, SplinePositionUpdateResponse, StopHoldHandNotify,
    StopMoveSplineRequest, StopMoveSplineResponse, SubmitWalkingPatternPointRequest,
    SubmitWalkingPatternPointResponse, Summon2Request, Summon2Response, SummonRandomNotify,
    SummonRandomRequest, SummonRandomResponse, SummonRequestInfo, SwitchBattleModeRequest,
    SwitchBattleModeResponse,
    TeleportNotify, TeleportUpdateNotify,
    TestSpawnTemplateEntityPush, TimelineTraceControlRequest, TimelineTraceControlResponse,
    TimelineTraceExitRequest, TimelineTraceExitResponse, TimelineTraceStartRequest,
    TimelineTraceStartResponse, TreasureBoxSlotAllInfoNotify, TreasureBoxSlotInfo,
    UDPMovePackagePush, UiGamePlayRequest, UiGamePlayResponse, UnOpenedAreaPullbackRequest,
    UnOpenedAreaPullbackResponse, UpdateFightRoleRequest, UpdateFightRoleResponse,
    UpdateSceneGroupDataRequest, UpdateSceneGroupDataResponse, UpdateSceneItemBlackboardRequest,
    UpdateSceneItemBlackboardResponse, VarDefinePb, VarDefinePbValueOneof, Vector,
    VehiclePlatformGetOnRequest, VehiclePlatformGetOnResponse, VfxNpcPatrolFinishRequest,
    VfxNpcPatrolFinishResponse, WeatherControlInfoRequest, WeatherControlInfoResponse,
    WeatherControlRequest, WeatherControlResponse, WeatherSwitchInfoRequest,
    WeatherSwitchInfoResponse, WellStreamingFinisRequest, WellStreamingFinisResponse,
    XboxSettingUpdateRequest, XboxSettingUpdateResponse,
};
use sonoro_proto::wire::PbEnum;

use super::super::connection::drain_event_queue_best_effort;
use super::State;

pub(super) fn flush_quest_condition_changed(state: &mut State) {
    flush_quest_condition_and_group_triggers(state, None);
}

fn flush_quest_condition_and_group_triggers(state: &mut State, member_config_id: Option<i32>) {
    let mut events = EventQueue::new();
    {
        let mut qctx = state.quest_context(&mut events);
        if let Some(cfg_id) = member_config_id
            && cfg_id > 0
        {
            let _ =
                quest_engine::events::evaluate_entity_group_triggers_for_member(&mut qctx, cfg_id);
        }
        let _ = quest_engine::on_condition_state_changed(&mut qctx);
    }
    drain_event_queue_best_effort(&mut events, state);
}

pub fn build_level_play_vars(quest_comp: &PlayerQuestComponent) -> BTreeMap<Vec<u8>, VarDefinePb> {
    let mut vars = BTreeMap::new();
    for qv in &quest_comp.info.vars {
        // Aki.TDConfigMgr.AutoGenerated.IVar.EVar: Boolean=0, Int=1, String=2
        let vdef = if !qv.str_val.is_empty() {
            VarDefinePb {
                VarType: 2,
                Value: Some(VarDefinePbValueOneof::String(qv.str_val.as_bytes().to_vec())),
            }
        } else if qv.bool_val {
            VarDefinePb {
                VarType: 0,
                Value: Some(VarDefinePbValueOneof::Boolean(true)),
            }
        } else {
            VarDefinePb {
                VarType: 1,
                Value: Some(VarDefinePbValueOneof::Int(i64::from(qv.int_val))),
            }
        };
        vars.insert(qv.key.as_bytes().to_vec(), vdef);
    }
    vars
}

pub fn build_level_play_vars_for(
    assets: &Assets,
    pcs: &PlayerComponentStorage,
    _inst_id: i32,
    level_play_id: i32,
) -> BTreeMap<Vec<u8>, VarDefinePb> {
    let mut vars = build_level_play_vars(&pcs.quest);
    let pinfo = &pcs.progress.info;
    let completed = &pcs.quest.info.completed_level_plays;

    for m in assets.level_play_mappings() {
        let lp_id = m.Data.LevelPlayId;
        if lp_id <= 0 {
            continue;
        }
        if level_play_id > 0 && lp_id != level_play_id {
            continue;
        }
        let is_done = completed.contains(&lp_id);
        for (idx, var_name) in m.Data.Vars.iter().enumerate() {
            let key_bytes = var_name.as_bytes().to_vec();
            let stored = pinfo.dynamic.ints.iter().find(|kv| {
                kv.key == format!("lp_var:{lp_id}:{var_name}")
            });
            let is_bool_var = m.Data.Type == 0 && !var_name.contains("数量");
            if is_bool_var {
                let done_flag = stored.map_or(is_done, |kv| kv.val != 0);
                vars.entry(key_bytes).or_insert(VarDefinePb {
                    VarType: 0,
                    Value: Some(VarDefinePbValueOneof::Boolean(done_flag)),
                });
            } else {
                let default_v = m
                    .Data
                    .DefaultValues
                    .get(idx)
                    .copied()
                    .unwrap_or_else(|| if is_done { 1 } else { 0 });
                let val = stored.map_or(default_v, |kv| kv.val);
                vars.entry(key_bytes).or_insert(VarDefinePb {
                    VarType: 1,
                    Value: Some(VarDefinePbValueOneof::Int(val)),
                });
            }
        }
    }
    vars
}

// =========================================================================
// Entity / Puzzle / Spline / HookLock / Gravity / BeControlled / Combine
// =========================================================================

fn safe_float_to_i64(f: f32) -> i64 {
    if !f.is_finite() {
        return 0;
    }
    f.clamp(-9_000_000_000_000_000_000.0, 9_000_000_000_000_000_000.0) as i64
}

fn collect_tag_strings_from_json(
    val: &Value,
    remaps: &sonoro_gamesv_data::data_tables::Table<
        sonoro_gamesv_data::tables::gameplay_tag_remap::GameplayTagRemap,
        i32,
    >,
    out: &mut std::collections::HashMap<i32, String>,
) {
    match val {
        Value::String(s) => {
            if s.contains('.')
                && let Some(id) = gameplay_tags::id_from_name(remaps, s)
            {
                out.entry(id).or_insert_with(|| s.clone());
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_tag_strings_from_json(item, remaps, out);
            }
        }
        Value::Object(map) => {
            for v in map.values() {
                collect_tag_strings_from_json(v, remaps, out);
            }
        }
        _ => {}
    }
}

fn tag_reverse_lookup(assets: &Assets) -> &'static std::collections::HashMap<i32, String> {
    static INDEX: std::sync::OnceLock<std::collections::HashMap<i32, String>> =
        std::sync::OnceLock::new();
    INDEX.get_or_init(|| {
        let remaps = &assets.tables.gameplay_tag_remap;
        let mut out = std::collections::HashMap::with_capacity(1024);
        const SEED_TAGS: &[&str] = &[
            "关卡.Common.状态.常态",
            "关卡.Common.状态.激活",
            "关卡.Common.状态.完成",
            "关卡.Common.状态.销毁",
            "关卡.Common.状态.解锁",
            "关卡.Common.状态.锁定",
            "关卡.Common.状态.封锁",
            "关卡.Common.状态.失败",
            "关卡.Common.状态.休眠",
            "关卡.Common.状态.交互中",
            "关卡.Common.状态.准备中",
            "关卡.Common.状态.低压",
            "关卡.Common.状态.高压",
            "关卡.Common.状态.死眼命中",
            "关卡.Common.状态.场景物件交互中",
            "关卡.Common.状态.出生",
            "关卡.Common.a79721bf.常态",
            "关卡.Common.a79721bf.激活",
            "关卡.Common.a79721bf.锁定",
            "关卡.Common.表现.7a21323a.常态",
            "关卡.Common.表现.娃娃机.常态",
            "关卡.Common.表现.娃娃机.进行中",
            "关卡.电梯.上升",
            "关卡.电梯.下降",
        ];
        for &name in SEED_TAGS {
            if let Some(id) = gameplay_tags::id_from_name(remaps, name) {
                out.entry(id).or_insert_with(|| name.to_string());
            }
        }
        const TAG_TABLES: &[&str] = &[
            "AiStateMachineConfig",
            "CommonParam",
            "Condition",
            "ElementalBoxDefine",
            "EntityFsm",
            "EntityState",
            "FormationProperty",
            "InteractData",
            "LevelPlayData",
            "PlayerStateRestriction",
            "TemplateConfig",
        ];
        for table in TAG_TABLES {
            for row in &assets.read_raw_json_array(table) {
                collect_tag_strings_from_json(row, remaps, &mut out);
            }
        }
        out
    })
}

fn find_tag_name_in_json(
    val: &Value,
    remaps: &sonoro_gamesv_data::data_tables::Table<
        sonoro_gamesv_data::tables::gameplay_tag_remap::GameplayTagRemap,
        i32,
    >,
    tag_id: i32,
) -> Option<String> {
    match val {
        Value::String(s) => (s.contains('.')
            && gameplay_tags::id_from_name(remaps, s) == Some(tag_id))
        .then(|| s.clone()),
        Value::Array(arr) => arr
            .iter()
            .find_map(|item| find_tag_name_in_json(item, remaps, tag_id)),
        Value::Object(map) => map
            .values()
            .find_map(|v| find_tag_name_in_json(v, remaps, tag_id)),
        _ => None,
    }
}

fn state_name_from_tag_id(
    state: &State,
    map_id: i32,
    entity_cfg_id: i64,
    tag_id: i32,
) -> Option<String> {
    if tag_id == 0 {
        return None;
    }
    let remaps = &state.assets.tables.gameplay_tag_remap;
    if let Some(found) = tag_reverse_lookup(&state.assets).get(&tag_id) {
        return Some(found.clone());
    }
    if let Some(lcfg) = state.assets.find_level_entity(map_id, entity_cfg_id) {
        if let Some(esc) = &lcfg.ComponentsData.EntityStateComponent {
            if let Some(st) = &esc.State
                && gameplay_tags::id_from_name(remaps, st) == Some(tag_id)
            {
                return Some(st.clone());
            }
            for beh in &esc.StateChangeBehaviors {
                if let Some(found) = find_tag_name_in_json(beh, remaps, tag_id) {
                    return Some(found);
                }
            }
        }
        if let Some(tpl) = state.assets.find_template_config(&lcfg.BlueprintType)
            && let Some(esc) = &tpl.ComponentsData.EntityStateComponent
        {
            if let Some(st) = &esc.State
                && gameplay_tags::id_from_name(remaps, st) == Some(tag_id)
            {
                return Some(st.clone());
            }
            for beh in &esc.StateChangeBehaviors {
                if let Some(found) = find_tag_name_in_json(beh, remaps, tag_id) {
                    return Some(found);
                }
            }
        }
    }
    None
}

pub fn handle_change_entity_state_request(
    state: &mut State,
    req: ChangeEntityStateRequest,
) -> Result<ChangeEntityStateResponse, String> {
    let map_id = state
        .scene
        .as_ref()
        .map(|s| state.assets.resolve_map_config_id(s.instance_id))
        .unwrap_or(8);
    let entity_id = i64::from(req.EntityId);
    let mut resolved_cfg_id = entity_id;
    let mut net_id_opt = None;
    if let Some(scene) = state.scene.as_ref() {
        if let Some(&idx) = scene.net_id_map.get(&entity_id) {
            resolved_cfg_id = i64::from(scene.entities[idx].config.config_id);
            net_id_opt = Some(entity_id);
        } else {
            net_id_opt = scene.find_entity_net_id_by_config_id(req.EntityId);
        }
    }
    let state_name_opt = state_name_from_tag_id(state, map_id, resolved_cfg_id, req.StateTagId);
    if entity_id != 0 {
        if let (Some(scene), Some(net_id)) = (state.scene.as_mut(), net_id_opt)
            && let Some(upd) = scene.update_entity_state_tag_id(net_id, req.StateTagId)
        {
            quest_actions::emit_entity_state_tag_update_checked(
                scene,
                Some(&state.assets),
                &mut state.conn,
                net_id,
                upd,
            );
        }
        if state.scene.is_some()
            && state_name_opt.as_deref() == Some("关卡.Common.状态.激活")
        {
            let mut tp_dirty = false;
            let mut newly_unlocked_tps = Vec::new();
            let tp_indices: Vec<u32> = state
                .assets
                .indexes
                .teleporter_indices_for_map(map_id)
                .to_vec();
            for tp_idx in tp_indices {
                let tp = &state.assets.tables.teleporter.items[tp_idx as usize];
                let cfg_match = tp.TeleportEntityConfigId == resolved_cfg_id
                    || tp.TeleportEntityConfigId == entity_id;
                if !cfg_match {
                    continue;
                }
                if state.player_components.map.info.unlock_teleporter(tp.Id) {
                    tp_dirty = true;
                    newly_unlocked_tps.push(tp.Id);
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
                    tp_dirty = true;
                }
            }
            if tp_dirty {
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
        }
    }
    let map_id = state.scene.as_ref().map_or(0, |s| s.instance_id);
    let persist_state = state_name_opt.as_deref().is_some_and(|sname| {
        quest_actions::should_persist_entity_state(&state.assets, map_id, resolved_cfg_id, sname)
    });
    if resolved_cfg_id != 0
        && let Some(sname) = &state_name_opt
    {
        if persist_state {
            state.player_components.quest.info.set_entity_state_in_map(
                map_id,
                resolved_cfg_id,
                sname,
                quest_actions::is_multi_map_entity(&state.assets, resolved_cfg_id),
            );
            state.dirty_saves.mark_quest_dirty();
        }
        if let Ok(cid32) = i32::try_from(resolved_cfg_id)
            && cid32 > 0
        {
            let mut events = EventQueue::new();
            {
                let mut qctx = state.quest_context(&mut events);
                let cbs = quest_engine::action_callbacks();
                if !persist_state {
                    let _ = quest_actions::apply_entity_state_change_transient(
                        &mut qctx,
                        &cbs,
                        cid32,
                        sname,
                    );
                } else {
                    let _ = quest_actions::apply_entity_state_change(&mut qctx, &cbs, cid32, sname);
                }
                let _ = quest_engine::on_condition_state_changed(&mut qctx);
            }
            drain_event_queue_best_effort(&mut events, state);
        }
    }
    if persist_state || state_name_opt.is_none() {
        sonoro_gamesv_logic::helpers::entity_motion::set_scoped_progress_int(
            &mut state.player_components.progress.info,
            Some(&state.assets),
            map_id,
            "ent_state",
            resolved_cfg_id,
            "",
            i64::from(req.StateTagId),
        );
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(ChangeEntityStateResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_change_entity_role_request(
    state: &mut State,
    req: ChangeEntityRoleRequest,
) -> Result<ChangeEntityRoleResponse, String> {
    if req.Id != 0 {
        let mut resolved_cfg_id = req.Id;
        if let Some(scene) = state.scene.as_mut() {
            let net_id_opt = if scene.net_id_map.contains_key(&req.Id) {
                resolved_cfg_id = scene
                    .find_config_id_by_net_id(req.Id)
                    .map(i64::from)
                    .unwrap_or(req.Id);
                Some(req.Id)
            } else if let Ok(cid32) = i32::try_from(req.Id) {
                scene.find_entity_net_id_by_config_id(cid32)
            } else {
                None
            };
            if let Some(net_id) = net_id_opt
                && let Some(storage) = scene.entity_mut(net_id)
            {
                storage.visible = true;
            }
        }
        let target_player = if req.PlayerId != 0 {
            req.PlayerId
        } else {
            state.player_id
        };
        pb_kv::persist_int(&mut state.dirty_saves,
            &mut state.player_components.progress,
            &format!("ent_role:{resolved_cfg_id}"),
            i64::from(target_player),
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(ChangeEntityRoleResponse {
        Success: true,
        PlayerId: if req.PlayerId != 0 {
            req.PlayerId
        } else {
            state.player_id
        },
        Id: req.Id,
    })
}

pub fn handle_entity_blackboard_request(
    state: &mut State,
    req: EntityBlackboardRequest,
) -> Result<EntityBlackboardResponse, String> {
    let mut entity_key_id = req.EntityId;
    if let Some(scene) = state.scene.as_ref()
        && let Some(cid) = scene.find_config_id_by_net_id(req.EntityId)
    {
        entity_key_id = i64::from(cid);
    }
    let info = &mut state.player_components.progress.info;
    for p in &req.Params {
        if p.Key.is_empty() {
            continue;
        }
        let param_key = String::from_utf8_lossy(&p.Key);
        let key = format!("ent_bb:{entity_key_id}:{param_key}");
        match &p.Value {
            Some(BlackboardParamValueOneof::IntValue(v)) => {
                info.set_key_int(&key, i64::from(*v))
            }
            Some(BlackboardParamValueOneof::LongValue(v)) => info.set_key_int(&key, *v),
            Some(BlackboardParamValueOneof::BooleanValue(v)) => {
                info.set_key_int(&key, i64::from(*v))
            }
            Some(BlackboardParamValueOneof::StringValue(s)) => {
                info.set_key_str(&key, &String::from_utf8_lossy(s))
            }
            Some(BlackboardParamValueOneof::FloatValue(f)) => {
                info.set_key_int(&key, safe_float_to_i64(*f * 1000.0))
            }
            _ => {
                info.mark_claim(&key);
            }
        }
    }
    if let Some(scene) = state.scene.as_mut()
        && let Some(&idx) = scene.net_id_map.get(&req.EntityId)
    {
        if scene.entities[idx].fsm.is_some() {
            scene.fsm_wakes.mark_dirty(req.EntityId);
        }
        if scene.entities[idx].config.entity_type == EntityType::SceneItem
        {
            let config_id = scene.entities[idx].config.config_id;
            let mut scene_item = scene.entities[idx]
                .world_item
                .scene_item
                .unwrap_or(SceneItemComponent {
                    pos_sender: scene.player_id,
                    manipulatable_state: None,
                });
            for p in &req.Params {
                if p.Key.as_slice() != b"ManipulatableState" {
                    continue;
                }
                let item_state = match &p.Value {
                    Some(BlackboardParamValueOneof::IntValue(v)) => Some(*v),
                    Some(BlackboardParamValueOneof::LongValue(v)) => i32::try_from(*v).ok(),
                    Some(BlackboardParamValueOneof::BooleanValue(v)) => Some(i32::from(*v)),
                    None => Some(1),
                    _ => None,
                };
                if let Some(st) = item_state {
                    scene_item.manipulatable_state = Some(st);
                    if config_id > 0 {
                        info.set_key_int(&format!("item_bb:{config_id}:0"), i64::from(st));
                    }
                }
            }
            scene.entities[idx].world_item.scene_item = Some(scene_item);
        }
    }
    state.dirty_saves.mark_progress_dirty();
    Ok(EntityBlackboardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_update_scene_item_blackboard_request(
    state: &mut State,
    req: UpdateSceneItemBlackboardRequest,
) -> Result<UpdateSceneItemBlackboardResponse, String> {
    let Some(scene) = state.scene.as_mut() else {
        return Ok(UpdateSceneItemBlackboardResponse {
            ErrorCode: Some(ErrorCode::ErrSceneEntityNotExist),
        });
    };
    let Some(&entity_index) = scene.net_id_map.get(&req.EntityId) else {
        return Ok(UpdateSceneItemBlackboardResponse {
            ErrorCode: Some(ErrorCode::ErrSceneEntityNotExist),
        });
    };
    let entity_config = scene.entities[entity_index].config;
    if entity_config.entity_type != EntityType::SceneItem
        || entity_config.config_id <= 0
    {
        return Ok(UpdateSceneItemBlackboardResponse {
            ErrorCode: Some(ErrorCode::ErrSceneEntityNotExist),
        });
    }
    let info = &mut state.player_components.progress.info;
    for p in &req.Params {
        let key_enum = p.Key.unwrap_or_default();
        let bb_k = key_enum.to_i32();
        let key = format!("item_bb:{}:{bb_k}", entity_config.config_id);
        let val = match &p.Value {
            Some(SceneItemBlackboardParamValueOneof::IntValue(v)) => i64::from(*v),
            Some(SceneItemBlackboardParamValueOneof::LongValue(v)) => *v,
            Some(SceneItemBlackboardParamValueOneof::BooleanValue(v)) => i64::from(*v),
            Some(SceneItemBlackboardParamValueOneof::StringValue(s)) => {
                info.set_key_str(&key, &String::from_utf8_lossy(s));
                continue;
            }
            Some(SceneItemBlackboardParamValueOneof::FloatValue(f)) => safe_float_to_i64(*f),
            _ => {
                if bb_k == 0 {
                    1
                } else {
                    i64::from(bb_k)
                }
            }
        };
        info.set_key_int(&key, val);
    }
    let mut scene_item = scene.entities[entity_index]
        .world_item
        .scene_item
        .unwrap_or(SceneItemComponent {
            pos_sender: scene.player_id,
            manipulatable_state: None,
        });
    for p in &req.Params {
        if p.Key.unwrap_or_default().to_i32() != 0 {
            continue;
        }
        scene_item.manipulatable_state = match &p.Value {
            Some(SceneItemBlackboardParamValueOneof::IntValue(v)) => Some(*v),
            Some(SceneItemBlackboardParamValueOneof::LongValue(v)) => i32::try_from(*v).ok(),
            Some(SceneItemBlackboardParamValueOneof::BooleanValue(v)) => Some(i32::from(*v)),
            None => Some(1),
            _ => scene_item.manipulatable_state,
        };
    }
    scene.entities[entity_index].world_item.scene_item = Some(scene_item);
    state.dirty_saves.mark_progress_dirty();
    flush_quest_condition_changed(state);
    Ok(UpdateSceneItemBlackboardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub(crate) fn apply_inhaled_item_results(state: &mut State, raw_eids: &[i64]) {
    let map_id = state
        .scene
        .as_ref()
        .map(|s| state.assets.resolve_map_config_id(s.instance_id))
        .unwrap_or(8);
    let mut state_changes = Vec::new();
    for raw_eid in raw_eids {
        let cfg_id = state
            .scene
            .as_ref()
            .and_then(|s| s.find_config_id_by_net_id(*raw_eid))
            .or_else(|| i32::try_from(*raw_eid).ok())
            .unwrap_or(0);
        if cfg_id <= 0 {
            continue;
        }
        if let Some(resolved) =
            level_play::resolve_entity_config(&state.assets, map_id, i64::from(cfg_id))
        {
            for entry in resolved
                .components
                .extra
                .iter()
                .chain(resolved.components.template_extra.iter())
            {
                if let ExtraEntry::InhaledItemComponent(ih) = entry
                    && let Some(per) = &ih.InhaledPerResult
                    && let Some(st) = per
                        .get("ChangeSelfState")
                        .or_else(|| per.get("ChangeState"))
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                {
                    state_changes.push((cfg_id, st.to_string()));
                    break;
                }
            }
        }
    }
    if !state_changes.is_empty() {
        let mut events = EventQueue::new();
        {
            let mut qctx = state.quest_context(&mut events);
            let mut cbs = quest_engine::action_callbacks();
            for (cfg_id, st) in &state_changes {
                cbs.self_entity_config_id = *cfg_id;
                let _ = quest_actions::apply_entity_state_change(&mut qctx, &cbs, *cfg_id, st);
            }
            let _ = quest_engine::on_condition_state_changed(&mut qctx);
        }
        drain_event_queue_best_effort(&mut events, state);
    }
}

pub fn handle_entity_adsorb_request(
    state: &mut State,
    req: EntityAdsorbRequest,
) -> Result<EntityAdsorbResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("wp:adsorb:{}", req.EntityId),
    )
    .map_err(|e| e.to_string())?;
    let ppos_opt = state
        .scene
        .as_ref()
        .and_then(|s| s.instance.players.first().map(|p| p.location));
    let entity_id = i64::from(req.EntityId);
    if let Some(ppos) = ppos_opt
        && persist_world_entity_transform(state, entity_id, ppos, None)?
    {
        state.dirty_saves.mark_progress_dirty();
        if sonoro_gamesv_logic::helpers::entity_motion::entity_supports_move_package(
            state.scene.as_ref(),
            entity_id,
        ) {
            let notify = sonoro_gamesv_logic::helpers::entity_motion::build_move_package_notify(
                entity_id,
                ppos,
                None,
                sonoro_gamesv_logic::scene::now_millis(),
                true,
            );
            let _ = state.conn.push_msg(MovePackageNotify::MSG_ID, &notify);
        }
    }
    apply_inhaled_item_results(state, &[entity_id]);
    flush_quest_condition_changed(state);
    Ok(EntityAdsorbResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_entity_battle_info_request(
    state: &mut State,
    req: EntityBattleInfoRequest,
) -> Result<EntityBattleInfoResponse, String> {
    let mut attrs = Vec::new();
    let mut buffs_pb = None;
    if let Some(scene) = state.scene.as_ref()
        && let Some(&idx) = scene.net_id_map.get(&req.EntityId)
    {
        if let Some(attr) = &scene.entities[idx].attribute {
            for (ai, a) in attr.attributes.iter().enumerate() {
                if a.current == 0 && a.base == 0 {
                    continue;
                }
                let atype = EAttributeType::from_i32_or_default(ai as i32);
                attrs.push(GameplayAttributeData {
                    AttributeType: Some(atype),
                    BaseValue: a.base,
                    CurrentValue: a.current,
                });
            }
        }
        if let Some(buff_comp) = &scene.entities[idx].buffs {
            buffs_pb = Some(buff_comp.to_proto());
        }
    }
    Ok(EntityBattleInfoResponse {
        ErrorCode: Some(ErrorCode::Success),
        EntityId: req.EntityId,
        Attributes: attrs,
        FightBuffComponentPb: buffs_pb,
        ..Default::default()
    })
}

pub fn handle_entity_beam_receive_request(
    state: &mut State,
    req: EntityBeamReceiveRequest,
) -> Result<EntityBeamReceiveResponse, String> {
    let rt = req
        .ReceiveType
        .unwrap_or(sonoro_proto::enums::EntityBeamReceiveType::CompleteAction);
    let is_satisfied = matches!(
        rt,
        sonoro_proto::enums::EntityBeamReceiveType::CompleteAction
    );
    let _ = state.conn.push_msg(
        BeamReceiveNotify::MSG_ID,
        &BeamReceiveNotify {
            EntityId: req.EntityId,
            IsSatisfied: is_satisfied,
        },
    );
    if let Some(scene) = state.scene.as_ref() {
        let scene_inst_id = scene.instance_id;
    let map_id = state.assets.resolve_map_config_id(scene_inst_id);
        let player_id = scene.player_id;
        let net_id = if scene.net_id_map.contains_key(&req.EntityId) {
            req.EntityId
        } else {
            i32::try_from(req.EntityId)
                .ok()
                .and_then(|c| scene.find_entity_net_id_by_config_id(c))
                .unwrap_or(req.EntityId)
        };
        let cfg_id = scene
            .find_config_id_by_net_id(req.EntityId)
            .or_else(|| i32::try_from(req.EntityId).ok())
            .unwrap_or(0);
        if cfg_id > 0
            && let Some(resolved) =
                level_play::resolve_entity_config(&state.assets, map_id, i64::from(cfg_id))
            && let (ent_opt, tpl_opt) = resolved
                .components
                .find_extra_entry_pair(ExtraKind::BeamReceiveComponent)
            && let Some(primary) = ent_opt.or(tpl_opt).and_then(|e| match e {
                ExtraEntry::BeamReceiveComponent(b) => Some(b),
                _ => None,
            })
        {
            let ent_br = ent_opt.and_then(|e| match e {
                ExtraEntry::BeamReceiveComponent(b) => Some(b),
                _ => None,
            });
            let tpl_br = tpl_opt.and_then(|e| match e {
                ExtraEntry::BeamReceiveComponent(b) => Some(b),
                _ => None,
            });
            let disabled = ent_br
                .and_then(|b| b.Disabled)
                .or_else(|| tpl_br.and_then(|b| b.Disabled));
            if disabled != Some(true) {
                let (actions, act_ty) = match rt {
                    sonoro_proto::enums::EntityBeamReceiveType::BeginAction => (
                        ent_br
                            .map(|b| &b.BeginActions)
                            .filter(|a| !a.is_empty())
                            .or_else(|| tpl_br.map(|b| &b.BeginActions))
                            .unwrap_or(&primary.BeginActions),
                        sonoro_proto::enums::BeamReceiveActionType::BeginAction,
                    ),
                    sonoro_proto::enums::EntityBeamReceiveType::CompleteAction => (
                        ent_br
                            .map(|b| &b.CompleteActions)
                            .filter(|a| !a.is_empty())
                            .or_else(|| tpl_br.map(|b| &b.CompleteActions))
                            .unwrap_or(&primary.CompleteActions),
                        sonoro_proto::enums::BeamReceiveActionType::CompleteAction,
                    ),
                    sonoro_proto::enums::EntityBeamReceiveType::StopAction => (
                        ent_br
                            .map(|b| &b.StopActions)
                            .filter(|a| !a.is_empty())
                            .or_else(|| tpl_br.map(|b| &b.StopActions))
                            .unwrap_or(&primary.StopActions),
                        sonoro_proto::enums::BeamReceiveActionType::StopAction,
                    ),
                };
                if !actions.is_empty() {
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
                    }
                    drain_event_queue_best_effort(&mut events, state);
                    for (start_idx, end_idx) in quest_actions::collect_client_action_ranges(actions)
                    {
                        let inc_id = state
                            .scene
                            .as_mut()
                            .map(|s| s.alloc_action_inc_id())
                            .unwrap_or(0);
                        let _ = state.conn.push_msg(
                            ActionNotify::MSG_ID,
                            &ActionNotify {
                                GameCtx: Some(GameCtxPb {
                                    CtxType: Some(GameCtxType::EntityBeamReceiveAction),
                                    CtxInfo: Some(GameCtxPbCtxInfoOneof::EntityBeamReceiveAction(
                                        sonoro_proto::pb::BeamReceiveAction {
                                            ReceiveType: Some(act_ty),
                                            EntityCtx: Some(EntityCtxPb {
                                                ConfigId: cfg_id,
                                                IncId: net_id,
                                            }),
                                        },
                                    )),
                                }),
                                TotalCount: actions.len() as i32,
                                PlayerId: player_id,
                                StartIndex: start_idx as i32,
                                EndIndex: end_idx as i32,
                                NeedFinishReq: false,
                                IncId: inc_id,
                            },
                        );
                    }
                }
            }
        }
    }
    flush_quest_condition_changed(state);
    Ok(EntityBeamReceiveResponse {
        ReceiveType: req.ReceiveType,
        ErrorCode: Some(ErrorCode::Success),
        EntityId: req.EntityId,
    })
}

pub fn handle_entity_camera_alert_request(
    state: &mut State,
    req: EntityCameraAlertRequest,
) -> Result<EntityCameraAlertResponse, String> {
    let mut err_code = ErrorCode::Success;
    let Some(scene) = state.scene.as_ref() else {
        return Ok(EntityCameraAlertResponse {
            EntityId: req.EntityId,
            ErrorCode: Some(ErrorCode::Success),
            IsAlert: req.IsAlert,
        });
    };
    let scene_inst_id = scene.instance_id;
    let map_id = state.assets.resolve_map_config_id(scene_inst_id);
    let config_id = scene
        .find_config_id_by_net_id(req.EntityId)
        .or_else(|| i32::try_from(req.EntityId).ok())
        .unwrap_or(0);
    if config_id > 0
        && let Some(resolved) =
            level_play::resolve_entity_config(&state.assets, map_id, i64::from(config_id))
    {
        let (ent_m, tpl_m) = resolved
            .components
            .find_extra_entry_pair(ExtraKind::MonitorComponent);
        let ent_mc = ent_m.and_then(|e| match e {
            ExtraEntry::MonitorComponent(m) => Some(m),
            _ => None,
        });
        let tpl_mc = tpl_m.and_then(|e| match e {
            ExtraEntry::MonitorComponent(m) => Some(m),
            _ => None,
        });
        if ent_mc.is_some() || tpl_mc.is_some() {
            let disabled = ent_mc
                .and_then(|m| m.Disabled)
                .or_else(|| tpl_mc.and_then(|m| m.Disabled));
            if disabled == Some(true) {
                return Ok(EntityCameraAlertResponse {
                    EntityId: req.EntityId,
                    ErrorCode: Some(ErrorCode::Success),
                    IsAlert: req.IsAlert,
                });
            }
            let cid64 = i64::from(config_id);
            let cur_state = state
                .player_components
                .quest
                .info
                .get_entity_state_in_map(
                    scene_inst_id,
                    cid64,
                    quest_actions::is_multi_map_entity(&state.assets, cid64),
                )
                .map(|s| s.to_string())
                .or_else(|| {
                    resolved
                        .components
                        .EntityStateComponent
                        .as_ref()
                        .and_then(|e| e.State.clone())
                })
                .unwrap_or_else(|| "关卡.Common.状态.常态".to_string());
            let target_state = if req.IsAlert {
                ent_mc
                    .and_then(|m| m.StateAfterTriggered.as_deref())
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        tpl_mc
                            .and_then(|m| m.StateAfterTriggered.as_deref())
                            .filter(|s| !s.is_empty())
                    })
                    .unwrap_or("关卡.Common.状态.激活")
            } else {
                ent_mc
                    .and_then(|m| m.StateAfterLeaved.as_deref())
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        tpl_mc
                            .and_then(|m| m.StateAfterLeaved.as_deref())
                            .filter(|s| !s.is_empty())
                    })
                    .unwrap_or("关卡.Common.状态.常态")
            };
            if cur_state == target_state {
                err_code = if req.IsAlert {
                    ErrorCode::CameraAlertHasAlert
                } else {
                    ErrorCode::CameraAlertHasNotAlert
                };
            } else if cur_state != "关卡.Common.状态.封锁"
                && cur_state != "关卡.Common.状态.完成"
                && cur_state != "关卡.Common.状态.销毁"
            {
                let allowed = ent_mc
                    .and_then(|m| m.AvailableStates.as_ref())
                    .filter(|a| !a.is_empty())
                    .or_else(|| {
                        tpl_mc
                            .and_then(|m| m.AvailableStates.as_ref())
                            .filter(|a| !a.is_empty())
                    })
                    .is_none_or(|avail| avail.iter().any(|s| s == target_state));
                if allowed {
                    let mut events = EventQueue::new();
                    {
                        let mut qctx = state.quest_context(&mut events);
                        let mut cbs = quest_engine::action_callbacks();
                        cbs.self_entity_config_id = config_id;
                        let _ = quest_actions::apply_entity_state_change(
                            &mut qctx,
                            &cbs,
                            config_id,
                            target_state,
                        );
                        let _ = quest_engine::on_condition_state_changed(&mut qctx);
                        let _ = quest_engine::tree::on_alert_state_changed(&mut qctx);
                    }
                    drain_event_queue_best_effort(&mut events, state);
                }
            }
        }
    }
    Ok(EntityCameraAlertResponse {
        EntityId: req.EntityId,
        ErrorCode: Some(err_code),
        IsAlert: req.IsAlert,
    })
}

pub fn handle_entity_patrol_add_tag_request(
    state: &mut State,
    req: EntityPatrolAddTagRequest,
) -> Result<EntityPatrolAddTagResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("patrol:tag:{}", req.EntityId),
        i64::from(req.TagId),
    )
    .map_err(|e| e.to_string())?;
    if let Some(scene) = state.scene.as_mut()
        && let Some(&idx) = scene.net_id_map.get(&req.EntityId)
        && req.TagId != 0
    {
        let tags = scene.entities[idx]
            .tag
            .get_or_insert_with(TagComponent::default);
        if !tags.entity_common_tags.contains(&req.TagId) {
            tags.entity_common_tags.push(req.TagId);
        }
        tags.set_tag_count(req.TagId, 1);
        if tags_handler::has_client_level_tag_component(scene, Some(&state.assets), req.EntityId) {
            let _ = state.conn.push_msg(
                EntityCommonTagNotify::MSG_ID,
                &EntityCommonTagNotify {
                    Id: req.EntityId,
                    Tags: vec![CommonTagData {
                        TagId: req.TagId,
                        RemoveTagIds: true,
                    }],
                },
            );
        }
        scene.mark_fsm_dirty(req.EntityId, wake_reason::TAG);
    }
    Ok(EntityPatrolAddTagResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_entity_patrol_change_dir_request(
    state: &mut State,
    req: EntityPatrolChangeDirRequest,
) -> Result<EntityPatrolChangeDirResponse, String> {
    let dir_val = i64::from(req.Dir);
    state
        .player_components
        .progress
        .info
        .set_key_int(&format!("patrol:dir:{}", req.EntityId), dir_val);
    if let Some(scene) = state.scene.as_mut() {
        if let Some(cfg_id) = scene.find_config_id_by_net_id(req.EntityId) {
            state
                .player_components
                .progress
                .info
                .set_key_int(&format!("patrol:dir:{cfg_id}"), dir_val);
        }
        if let Some(&idx) = scene.net_id_map.get(&req.EntityId) {
            scene.entities[idx].world_item.patrol_dir = Some(req.Dir);
        }
    }
    state.dirty_saves.mark_progress_dirty();
    Ok(EntityPatrolChangeDirResponse {
        Code: Some(ErrorCode::Success),
    })
}

pub fn handle_entity_random_interact_request(
    state: &mut State,
    req: EntityRandomInteractRequest,
) -> Result<EntityRandomInteractResponse, String> {
    let Some(scene) = state.scene.as_ref() else {
        return Ok(EntityRandomInteractResponse {
            ErrorCode: Some(ErrorCode::ErrSceneEntityNotExist),
            Interacting: false,
        });
    };
    if scene.active_flow_inc_id != 0 {
        return Ok(EntityRandomInteractResponse {
            ErrorCode: Some(ErrorCode::ErrInteracTreeSuspend),
            Interacting: false,
        });
    }
    let mut events = EventQueue::new();
    let handled = {
        let mut qctx = state.quest_context(&mut events);
        quest_engine::on_random_interact(&mut qctx, req.EntityId, req.OptionIndex)
            .map_err(|e| e.to_string())?
    };
    drain_event_queue_best_effort(&mut events, state);
    if !handled {
        return Ok(EntityRandomInteractResponse {
            ErrorCode: Some(ErrorCode::ErrInteractOptionGuidInvalid),
            Interacting: false,
        });
    }
    Ok(EntityRandomInteractResponse {
        ErrorCode: Some(ErrorCode::Success),
        Interacting: false,
    })
}

fn collect_self_event_component_actions(
    state: &State,
    cfg_id: i64,
    event_key: &str,
) -> (Vec<Value>, bool, Option<(i64, i64)>) {
    let mut actions = Vec::new();
    let mut clear_drag = false;
    let mut qte_outcome = None;
    if cfg_id <= 0 || event_key.is_empty() {
        return (actions, clear_drag, qte_outcome);
    }
    let inst_id = state.scene.as_ref().map_or(8, |s| s.instance_id);
    let Some(resolved) = level_play::resolve_entity_config(&state.assets, inst_id, cfg_id) else {
        return (actions, clear_drag, qte_outcome);
    };
    let mut eval_ctx = state.eval_context();
    eval_ctx.self_entity_config_id = i32::try_from(cfg_id).unwrap_or(0);

    let mut matched_qte_comp = false;
    for entry in resolved
        .components
        .extra
        .iter()
        .chain(resolved.components.template_extra.iter())
    {
        match entry {
            ExtraEntry::DragActorPlayComponent(drag) if !drag.Disabled.unwrap_or(false) => {
                if drag.ExitSendSelfEvent.as_deref() == Some(event_key) {
                    clear_drag = true;
                }
                for cfg in &drag.Configs {
                    if cfg.get("ExitSendSelfEvent").and_then(Value::as_str) == Some(event_key) {
                        clear_drag = true;
                    }
                    let Some(kps) = cfg.get("KeyPoints").and_then(Value::as_array) else {
                        continue;
                    };
                    for kp in kps {
                        let matched_key = ["ReleaseSendSelfEvent", "ExitSendSelfEvent", "EnterSendSelfEvent"]
                            .into_iter()
                            .any(|field| kp.get(field).and_then(Value::as_str) == Some(event_key));
                        if !matched_key {
                            continue;
                        }
                        if let Some(cond) = kp.get("Condition")
                            && !condition::eval_inline_condition_block(&eval_ctx, cond)
                        {
                            continue;
                        }
                        for act_field in ["ReleaseClientActions", "ReleaseActions", "ExitActions", "EnterActions", "Actions"] {
                            if let Some(arr) = kp.get(act_field).and_then(Value::as_array) {
                                actions.extend(arr.iter().cloned());
                            }
                        }
                    }
                }
            }
            ExtraEntry::LevelQteComponent(qte)
                if !matched_qte_comp && !qte.Disabled.unwrap_or(false) =>
            {
                matched_qte_comp = true;
                let Some(qcfg) = qte.QteConfig.as_ref() else {
                    continue;
                };
                let qid = qcfg.get("QteId").and_then(Value::as_i64).unwrap_or(1);
                for (cb_key, default_ev, outcome_val) in [
                    ("SuccessCallback", "LevelQteSuccess", 1i64),
                    ("FailureCallback", "LevelQteFailure", 0i64),
                ] {
                    let Some(cb) = qcfg.get(cb_key) else {
                        continue;
                    };
                    if cb
                        .get("SendSelfEvent")
                        .and_then(Value::as_str)
                        .unwrap_or(default_ev)
                        == event_key
                    {
                        qte_outcome = Some((qid, outcome_val));
                        if let Some(arr) = cb.get("Actions").and_then(Value::as_array) {
                            actions.extend(arr.iter().cloned());
                        }
                        break;
                    }
                }
            }
            ExtraEntry::SceneItemEventListenerComponent(listener)
                if !listener.Disabled.unwrap_or(false) =>
            {
                for ev in &listener.Events {
                    let Some(seq_evs) = ev.get("SequenceEvents").and_then(Value::as_array) else {
                        continue;
                    };
                    for se in seq_evs {
                        let Some(cbs) = se.get("EventCallbacks").and_then(Value::as_array) else {
                            continue;
                        };
                        for cb in cbs {
                            if cb.get("EventName").and_then(Value::as_str) == Some(event_key)
                                && let Some(act) = cb.get("Action")
                            {
                                actions.push(act.clone());
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    (actions, clear_drag, qte_outcome)
}

pub fn handle_entity_send_event_request(
    state: &mut State,
    req: EntitySendEventRequest,
) -> Result<EntitySendEventResponse, String> {
    let event_key = String::from_utf8_lossy(&req.EventKey).into_owned();
    let mut cfg_id = req.EntityId;
    if let Some(scene) = state.scene.as_mut() {
        if let Some(cid) = scene.find_config_id_by_net_id(req.EntityId) {
            cfg_id = i64::from(cid);
        }
        if let Some(&idx) = scene.net_id_map.get(&req.EntityId)
            && scene.entities[idx].fsm.is_some()
        {
            scene.fsm_wakes.mark_dirty(req.EntityId);
        }
    }
    let (self_actions, clear_drag, qte_outcome) =
        collect_self_event_component_actions(state, cfg_id, &event_key);
    {
        let info = &mut state.player_components.progress.info;
        info.mark_claim(&format!("ent_evt:{}:{event_key}", req.EntityId));
        info.mark_claim(&format!("ent_self_ev:{cfg_id}:{event_key}"));
        if cfg_id != req.EntityId {
            info.mark_claim(&format!("ent_self_ev:{}:{event_key}", req.EntityId));
        }
        if clear_drag {
            info.set_key_int("drag_actor:in_play", 0);
        }
        if let Some((qid, val)) = qte_outcome {
            info.set_key_int("qte:open", 0);
            info.set_key_int(&format!("qte:result:{qid}"), val);
        }
    }
    state.dirty_saves.mark_progress_dirty();
    let mut events = EventQueue::new();
    {
        let mut qctx = state.quest_context(&mut events);
        if !self_actions.is_empty()
            && let Ok(cid32) = i32::try_from(cfg_id)
            && cid32 > 0
        {
            let _ = quest_engine::triggers::execute_entity_actions(&mut qctx, req.EntityId, cid32, &self_actions);
        }
        if let Ok(cid32) = i32::try_from(cfg_id)
            && cid32 > 0
        {
            let _ = quest_engine::on_entity_state_changed(&mut qctx, cid32, &event_key);
        }
        let _ = quest_engine::on_condition_state_changed(&mut qctx);
    }
    drain_event_queue_best_effort(&mut events, state);
    Ok(EntitySendEventResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_entity_walking_pattern_finish_request(
    state: &mut State,
    req: EntityWalkingPatternFinishRequest,
) -> Result<EntityWalkingPatternFinishResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("walk_pat:fin:{}", req.EntityId),
        i64::from(req.Point),
    )
    .map_err(|e| e.to_string())?;
    let mut events = EventQueue::new();
    {
        let mut qctx = state.quest_context(&mut events);
        if let Some(mut lp_ctx) = level_play::LevelPlayContext::from_quest_ctx(&mut qctx) {
            let cfg_id = lp_ctx
                .scene
                .find_config_id_by_net_id(req.EntityId)
                .unwrap_or(req.EntityId as i32);
            let _ = level_play::on_condition_event(
                &mut lp_ctx,
                LevelPlayEventKind::WalkingPattern,
                cfg_id,
                req.Point,
            );
        }
    }
    drain_event_queue_best_effort(&mut events, state);
    Ok(EntityWalkingPatternFinishResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_submit_walking_pattern_point_request(
    state: &mut State,
    req: SubmitWalkingPatternPointRequest,
) -> Result<SubmitWalkingPatternPointResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("walk_pat:pt:{}", req.TreeIncId),
        i64::from(req.Point),
    )
    .map_err(|e| e.to_string())?;
    if req.NodeId > 0 {
        let mut events = EventQueue::new();
        {
            let mut qctx = state.quest_context(&mut events);
            if let Some(mut lp_ctx) = level_play::LevelPlayContext::from_quest_ctx(&mut qctx) {
                let _ = level_play::on_submit_level_play_node(
                    &mut lp_ctx,
                    req.TreeOwnerId,
                    req.TreeIncId,
                    req.NodeId,
                );
            }
        }
        drain_event_queue_best_effort(&mut events, state);
    }
    Ok(SubmitWalkingPatternPointResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_monster_patrol_point_reached_request(
    state: &mut State,
    req: MonsterPatrolPointReachedRequest,
) -> Result<MonsterPatrolPointReachedResponse, String> {
    {
        let info = &mut state.player_components.progress.info;
        info.set_key_int(&format!("patrol:pt:{}", req.EntityId), i64::from(req.Index));
        if req.SplineEntityConfigId > 0 {
            info.set_key_int(
                &format!("patrol:spline:{}", req.EntityId),
                i64::from(req.SplineEntityConfigId),
            );
        }
    }
    state.dirty_saves.mark_progress_dirty();

    if req.SplineEntityConfigId > 0
        && let Some(inst_id) = state.scene.as_ref().map(|s| s.instance_id)
        && let Some(pos) = resolve_spline_point_pos(
            state,
            inst_id,
            i64::from(req.SplineEntityConfigId),
            Some(req.Index),
        )
    {
        if persist_world_entity_transform(state, req.EntityId, pos, None)? {
            state.dirty_saves.mark_progress_dirty();
        }
    }

    Ok(MonsterPatrolPointReachedResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_vfx_npc_patrol_finish_request(
    state: &mut State,
    _events: &mut EventQueue,
    req: VfxNpcPatrolFinishRequest,
) -> Result<VfxNpcPatrolFinishResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("vfx_patrol:fin:{}", req.EntityId),
    )
    .map_err(|e| e.to_string())?;
    let mut remove_infos = Vec::new();
    if let Some(scene) = state.scene.as_mut()
        && let Some(ent) = scene.entity(req.EntityId)
        && ent.world_item.npc_spawn_id != 0
        && scene.remove(&state.fs, req.EntityId).is_ok()
    {
        remove_infos = scene.filter_client_entity_removes(vec![EntityRemoveInfo {
            EntityId: req.EntityId,
            Type: Some(sonoro_proto::enums::ERemoveEntityType::RemoveTypeNormal),
        }]);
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
    Ok(VfxNpcPatrolFinishResponse {
        Code: Some(ErrorCode::Success),
    })
}

pub fn handle_npc_trace_failed_request(
    state: &mut State,
    req: NpcTraceFailedRequest,
) -> Result<NpcTraceFailedResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("npc_trace:fail:{}", req.TreeIncId),
        i64::from(req.NodeId),
    )
    .map_err(|e| e.to_string())?;
    Ok(NpcTraceFailedResponse {
        ErrorId: Some(ErrorCode::Success),
    })
}

fn read_json_f32(val: &Value) -> Option<f32> {
    val.as_f64()
        .map(|f| f as f32)
        .or_else(|| val.as_i64().map(|i| i as f32))
        .or_else(|| val.as_str().and_then(|s| s.parse::<f32>().ok()))
}

fn read_json_pos3_offsets(obj: &serde_json::Map<String, Value>) -> [f32; 3] {
    [
        obj.get("X").and_then(read_json_f32).unwrap_or(0.0),
        obj.get("Y").and_then(read_json_f32).unwrap_or(0.0),
        obj.get("Z").and_then(read_json_f32).unwrap_or(0.0),
    ]
}

fn resolve_spline_point_pos(
    state: &State,
    instance_id: i32,
    spline_cfg_id: i64,
    point_index: Option<i32>,
) -> Option<[f32; 3]> {
    let lcfg = state.assets.find_level_entity(instance_id, spline_cfg_id)?;
    let base = entity_world_pos(lcfg.as_ref()).unwrap_or([0.0; 3]);
    let rot = entity_world_rot(lcfg.as_ref());
    let mut components = lcfg.ComponentsData.clone();
    if let Some(tpl) = state.assets.find_template_config(&lcfg.BlueprintType) {
        tpl.ComponentsData.merge_into(&mut components);
    }
    let spline = components.SplineComponent?;
    let pts = spline.Option.as_ref()?.as_object()?.get("Points")?.as_array()?;
    let pt_val = match point_index {
        Some(idx) => usize::try_from(idx).ok().and_then(|i| pts.get(i))?,
        None => pts.last()?,
    };
    let pos_obj = pt_val.as_object()?.get("Position")?.as_object()?;
    let off = gravity::rotate_local_offset_ue(read_json_pos3_offsets(pos_obj), rot);
    Some([base[0] + off[0], base[1] + off[1], base[2] + off[2]])
}

fn resolve_spline_endpoint_pos(
    state: &State,
    instance_id: i32,
    spline_cfg_id: i64,
) -> Option<[f32; 3]> {
    resolve_spline_point_pos(state, instance_id, spline_cfg_id, None)
}

pub fn handle_quest_npc_move_over_request(
    state: &mut State,
    req: QuestNpcMoveOverRequest,
) -> Result<QuestNpcMoveOverResponse, String> {
    let move_target = if let Some(scene) = state.scene.as_mut()
        && let Some(&index) = scene.net_id_map.get(&req.EntityId)
    {
        let config_id = scene.entities[index].config.config_id;
        scene.movement.cancel(req.EntityId);
        let inst_id = scene.instance_id;
        if let Some(mtp) = scene.entities[index].world_item.move_to_point.take() {
            Some(mtp.target_pos)
        } else if let Some(ms) = scene.entities[index].world_item.move_spline.take() {
            resolve_spline_endpoint_pos(state, inst_id, i64::from(ms.spline_entity_id))
        } else if config_id > 0 {
            let spline_cfg_id = sonoro_gamesv_logic::helpers::entity_motion::get_scoped_progress_int(
                &state.player_components.progress.info,
                Some(&state.assets),
                inst_id,
                "quest_spline",
                i64::from(config_id),
                "",
            )
            .unwrap_or(0);
            if spline_cfg_id > 0 {
                resolve_spline_endpoint_pos(state, inst_id, spline_cfg_id)
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };
    if let Some(pos) = move_target {
        let _ = persist_world_entity_transform(state, req.EntityId, pos, None)?;
    }
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("quest_npc:over:{}", req.EntityId),
    )
    .map_err(|e| e.to_string())?;
    flush_quest_condition_changed(state);
    Ok(QuestNpcMoveOverResponse {
        ErrorId: Some(ErrorCode::Success),
    })
}

pub fn handle_progress_bar_finish_request(
    state: &mut State,
    req: ProgressBarFinishRequest,
) -> Result<ProgressBarFinishResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("prog_bar:{}", req.EntityId),
    )
    .map_err(|e| e.to_string())?;
    let (cfg_id, map_id, in_scene) = match state.scene.as_ref() {
        Some(sc) => {
            let cid = sc
                .find_config_id_by_net_id(req.EntityId)
                .or_else(|| i32::try_from(req.EntityId).ok())
                .unwrap_or(0);
            let live = sc.net_id_map.contains_key(&req.EntityId)
                || (cid > 0 && sc.find_entity_net_id_by_config_id(cid).is_some());
            (cid, state.assets.resolve_map_config_id(sc.instance_id), live)
        }
        None => (i32::try_from(req.EntityId).unwrap_or(0), 8, false),
    };
    if cfg_id > 0
        && (in_scene || level_play::resolve_entity_config(&state.assets, map_id, i64::from(cfg_id)).is_some())
    {
        let explore_actions = resolve_explore_skill_actions(state, map_id, cfg_id);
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
            if !explore_actions.is_empty() {
                let _ = quest_engine::triggers::execute_entity_actions(
                    &mut qctx,
                    req.EntityId,
                    cfg_id,
                    &explore_actions,
                );
            }
            let _ = quest_engine::on_condition_state_changed(&mut qctx);
        }
        drain_event_queue_best_effort(&mut events, state);
    }
    Ok(ProgressBarFinishResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_set_init_tag_request(
    state: &mut State,
    req: SetInitTagRequest,
) -> Result<SetInitTagResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("init_tag:{}", req.EntityId),
    )
    .map_err(|e| e.to_string())?;
    if let Some(scene) = state.scene.as_mut() {
        let nid_opt = if scene.net_id_map.contains_key(&req.EntityId) {
            Some(req.EntityId)
        } else {
            i32::try_from(req.EntityId)
                .ok()
                .and_then(|cid| scene.find_entity_net_id_by_config_id(cid))
        };
        if let Some(nid) = nid_opt
            && let Some(upd) = scene.update_entity_state_tag(
                &state.assets.tables.gameplay_tag_remap,
                nid,
                "关卡.Common.状态.常态",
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
    Ok(SetInitTagResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_set_baozi_state_request(
    state: &mut State,
    req: SetBaoziStateRequest,
) -> Result<SetBaoziStateResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("baozi:{}", req.BaoziEntityId),
        i64::from(req.IsActive),
    )
    .map_err(|e| e.to_string())?;
    let baozi_cfg = state
        .scene
        .as_ref()
        .and_then(|s| s.find_config_id_by_net_id(req.BaoziEntityId))
        .or_else(|| i32::try_from(req.BaoziEntityId).ok())
        .unwrap_or(0);
    if baozi_cfg > 0 {
        let state_name = if req.IsActive != 0 {
            "关卡.Common.状态.激活"
        } else {
            "关卡.Common.状态.常态"
        };
        let mut events = EventQueue::new();
        {
            let mut qctx = state.quest_context(&mut events);
            let cbs = quest_engine::action_callbacks();
            let _ = quest_actions::apply_entity_state_change(&mut qctx, &cbs, baozi_cfg, state_name);
            let _ = quest_engine::on_condition_state_changed(&mut qctx);
        }
        drain_event_queue_best_effort(&mut events, state);
    } else {
        flush_quest_condition_changed(state);
    }
    Ok(SetBaoziStateResponse {
        ErrCode: Some(ErrorCode::Success),
    })
}

pub fn handle_set_fan_number_of_turns_request(
    state: &mut State,
    req: SetFanNumberOfTurnsRequest,
) -> Result<SetFanNumberOfTurnsResponse, String> {
    state
        .player_components
        .progress
        .info
        .set_key_int(&format!("fan_turns:{}", req.EntityId), i64::from(req.NumberOfTurns));
    if let Some(scene) = state.scene.as_mut() {
        let idx_opt = scene.net_id_map.get(&req.EntityId).copied().or_else(|| {
            let cid = i32::try_from(req.EntityId).ok()?;
            let nid = scene.find_entity_net_id_by_config_id(cid)?;
            scene.net_id_map.get(&nid).copied()
        });
        if let Some(idx) = idx_opt {
            scene.entities[idx].world_item.fan_turns = Some(req.NumberOfTurns);
            let cfg_id = scene.entities[idx].config.config_id;
            if cfg_id > 0 && i64::from(cfg_id) != req.EntityId {
                state
                    .player_components
                    .progress
                    .info
                    .set_key_int(&format!("fan_turns:{cfg_id}"), i64::from(req.NumberOfTurns));
            }
        }
    }
    state.dirty_saves.mark_progress_dirty();
    flush_quest_condition_changed(state);
    Ok(SetFanNumberOfTurnsResponse {
        ErrCode: Some(ErrorCode::Success),
    })
}

pub fn handle_set_fan_state_request(
    state: &mut State,
    req: SetFanStateRequest,
) -> Result<SetFanStateResponse, String> {
    state
        .player_components
        .progress
        .info
        .set_key_int(&format!("fan_state:{}", req.FanEntityId), i64::from(req.IsActive));
    if let Some(scene) = state.scene.as_mut() {
        let nid_opt = if scene.net_id_map.contains_key(&req.FanEntityId) {
            Some(req.FanEntityId)
        } else {
            i32::try_from(req.FanEntityId)
                .ok()
                .and_then(|cid| scene.find_entity_net_id_by_config_id(cid))
        };
        if let Some(nid) = nid_opt {
            if let Some(cfg_id) = scene.find_config_id_by_net_id(nid) {
                state
                    .player_components
                    .progress
                    .info
                    .set_key_int(&format!("fan_state:{cfg_id}"), i64::from(req.IsActive));
            }
            let state_name = if req.IsActive != 0 {
                "关卡.Common.状态.激活"
            } else {
                "关卡.Common.状态.常态"
            };
            if let Some(upd) = scene.update_entity_state_tag(
                &state.assets.tables.gameplay_tag_remap,
                nid,
                state_name,
            ) {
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
    state.dirty_saves.mark_progress_dirty();
    let fan_cfg = state
        .scene
        .as_ref()
        .and_then(|s| s.find_config_id_by_net_id(req.FanEntityId))
        .or_else(|| i32::try_from(req.FanEntityId).ok())
        .unwrap_or(0);
    if fan_cfg > 0 {
        let state_name = if req.IsActive != 0 {
            "关卡.Common.状态.激活"
        } else {
            "关卡.Common.状态.常态"
        };
        let mut events = EventQueue::new();
        {
            let mut qctx = state.quest_context(&mut events);
            let cbs = quest_engine::action_callbacks();
            let _ = quest_actions::apply_entity_state_change(&mut qctx, &cbs, fan_cfg, state_name);
            let _ = quest_engine::on_condition_state_changed(&mut qctx);
        }
        drain_event_queue_best_effort(&mut events, state);
    } else {
        flush_quest_condition_changed(state);
    }
    Ok(SetFanStateResponse {
        ErrCode: Some(ErrorCode::Success),
    })
}

pub fn handle_elevator_state_change_request(
    state: &mut State,
    req: ElevatorStateChangeRequest,
) -> Result<ElevatorStateChangeResponse, String> {
    let Some((instance_id, config_id)) = state
        .scene
        .as_ref()
        .and_then(|s| Some((s.instance_id, s.find_config_id_by_net_id(req.EntityId)?)))
    else {
        return Ok(ElevatorStateChangeResponse {
            ErrorCode: Some(ErrorCode::ErrElevatorEntityNotExit),
        });
    };
    if config_id <= 0 {
        return Ok(ElevatorStateChangeResponse {
            ErrorCode: Some(ErrorCode::ErrElevatorConfigNotExit),
        });
    }
    let _ = instance_id;
    let prev_location = state
        .scene
        .as_ref()
        .and_then(|s| s.net_id_map.get(&req.EntityId).copied())
        .and_then(|idx| state.scene.as_ref()?.entities[idx].world_item.lift)
        .map(|l| l.location)
        .unwrap_or(0);
    let target_state = match req.State {
        Some(sonoro_proto::enums::ElevatorState::Forward) => "关卡.电梯.上升",
        Some(sonoro_proto::enums::ElevatorState::Reverse) => "关卡.电梯.下降",
        _ => "关卡.电梯.停靠",
    };
    let mut events = EventQueue::new();
    {
        let mut qctx = state.quest_context(&mut events);
        if req.TagState > 0 {
            if let Some(scene) = qctx.scene.as_deref_mut()
                && let Some(&idx) = scene.net_id_map.get(&req.EntityId)
            {
                scene.entities[idx].world_item.lift = Some(EntityLiftComponent {
                    location: req.TagState,
                });
            }
            if let Some(pc) = qctx.progress_comp.as_deref_mut() {
                let map_id = qctx.scene.as_deref().map_or(0, |s| s.instance_id);
                sonoro_gamesv_logic::helpers::entity_motion::set_scoped_progress_int(
                    &mut pc.info,
                    Some(qctx.assets),
                    map_id,
                    "elevator",
                    i64::from(config_id),
                    "",
                    i64::from(req.TagState),
                );
                sonoro_gamesv_logic::helpers::entity_motion::set_scoped_progress_int(
                    &mut pc.info,
                    Some(qctx.assets),
                    map_id,
                    "lift_target",
                    i64::from(config_id),
                    "",
                    i64::from(req.TagState),
                );
            }
        }
        let cbs = quest_engine::action_callbacks();
        quest_actions::apply_entity_state_change(&mut qctx, &cbs, config_id, target_state)
            .map_err(|e| e.to_string())?;
        quest_engine::on_condition_state_changed(&mut qctx).map_err(|e| e.to_string())?;
    }
    drain_event_queue_best_effort(&mut events, state);
    state.dirty_saves.mark_quest_dirty();
    state.dirty_saves.mark_progress_dirty();
    if !matches!(req.State, None | Some(sonoro_proto::enums::ElevatorState::End))
        && req.TagState > 0
        && prev_location != req.TagState
    {
        let _ = state.conn.push_msg(
            ElevatorMoveNotify::MSG_ID,
            &ElevatorMoveNotify {
                EntityId: req.EntityId,
                Location: req.TagState,
                ..Default::default()
            },
        );
    }
    Ok(ElevatorStateChangeResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_hardness_mode_changed_request(
    state: &mut State,
    req: HardnessModeChangedRequest,
) -> Result<HardnessModeChangedResponse, String> {
    if let Some(scene) = state.scene.as_mut()
        && let Some(handle) = scene.entity_handle(req.EntityId)
        && let Some(attr) = scene.entities[handle.index].attribute.as_mut()
    {
        attr.hardness_mode_id = req.HardnessModeId;
    }
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("hardness:{}", req.EntityId),
        i64::from(req.HardnessModeId),
    )
    .map_err(|e| e.to_string())?;
    Ok(HardnessModeChangedResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_scene_item_state_request(
    state: &mut State,
    req: SceneItemStateRequest,
) -> Result<SceneItemStateResponse, String> {
    let (map_id, cfg_id) = state
        .scene
        .as_ref()
        .map(|s| {
            (
                s.instance_id,
                s.find_config_id_by_net_id(req.EntityId)
                    .map(i64::from)
                    .unwrap_or(req.EntityId),
            )
        })
        .unwrap_or((0, req.EntityId));
    sonoro_gamesv_logic::helpers::entity_motion::set_scoped_progress_int(
        &mut state.player_components.progress.info,
        Some(&state.assets),
        map_id,
        "scene_item_state",
        cfg_id,
        "",
        i64::from(req.OperateType),
    );
    if let Some(scene) = state.scene.as_mut() {
        let nid_opt = if scene.net_id_map.contains_key(&req.EntityId) {
            Some(req.EntityId)
        } else {
            i32::try_from(cfg_id)
                .ok()
                .and_then(|cid| scene.find_entity_net_id_by_config_id(cid))
        };
        if let Some(nid) = nid_opt {
            scene.mark_fsm_dirty(nid, wake_reason::BLACKBOARD);
        }
    }
    state.dirty_saves.mark_progress_dirty();
    flush_quest_condition_changed(state);
    Ok(SceneItemStateResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_scene_item_move_spline_request(
    state: &mut State,
    req: SceneItemMoveSplineRequest,
) -> Result<SceneItemMoveSplineResponse, String> {
    let status = req.MoveStatus.unwrap_or(MoveStatus::Moving);
    let spline_active = status == MoveStatus::Moving || status == MoveStatus::Switch;
    let (instance_id, index, config_id) = {
        let Some(scene) = state.scene.as_ref() else {
            return Ok(SceneItemMoveSplineResponse {
                ErrorCode: Some(if spline_active {
                    ErrorCode::ErrSceneEntityNotExist
                } else {
                    ErrorCode::Success
                }),
            });
        };
        if scene.is_scene_loading_or_transitioning() {
            return Ok(SceneItemMoveSplineResponse {
                ErrorCode: Some(ErrorCode::Success),
            });
        }
        let Some(&index) = scene.net_id_map.get(&req.EntityId) else {
            return Ok(SceneItemMoveSplineResponse {
                ErrorCode: Some(if spline_active {
                    ErrorCode::ErrSceneEntityNotExist
                } else {
                    ErrorCode::Success
                }),
            });
        };
        let config_id = scene.entities[index].config.config_id;
        if config_id <= 0 {
            return Ok(SceneItemMoveSplineResponse {
                ErrorCode: Some(if spline_active {
                    ErrorCode::ErrSceneEntityNotExist
                } else {
                    ErrorCode::Success
                }),
            });
        }
        (scene.instance_id, index, config_id)
    };
    if scene_item_movement_disabled(state, instance_id, config_id) {
        return Ok(SceneItemMoveSplineResponse {
            ErrorCode: Some(ErrorCode::ErrSceneItemOperate),
        });
    }

    if spline_active
        && (req.SplineEntityId <= 0
            || state
                .assets
                .is_cross_map_level_entity(instance_id, i64::from(req.SplineEntityId)))
    {
        return Ok(SceneItemMoveSplineResponse {
            ErrorCode: Some(ErrorCode::ErrSplineEntityIdNotExist),
        });
    }
    if let Some(runtime) = &req.RuntimeData {
        if let Some(pos) = &runtime.CurPos
            && !finite_vec3([pos.X, pos.Y, pos.Z])
        {
            return Ok(SceneItemMoveSplineResponse {
                ErrorCode: Some(ErrorCode::ErrSceneItemState),
            });
        }
        if let Some(SceneItemSplineRuntimeDataDistanceOneof::DistanceAlongPath(val)) =
            &runtime.Distance
            && !val.is_finite()
        {
            return Ok(SceneItemMoveSplineResponse {
                ErrorCode: Some(ErrorCode::ErrSceneItemState),
            });
        }
        if let Some(SceneItemSplineRuntimeDataRotOneof::CurRot(rot)) = &runtime.Rot
            && !finite_vec3([rot.Roll, rot.Pitch, rot.Yaw])
        {
            return Ok(SceneItemMoveSplineResponse {
                ErrorCode: Some(ErrorCode::ErrSceneItemState),
            });
        }
    }

        if let Some(scene) = state.scene.as_mut() {
        scene.movement.mark_client_driven(req.EntityId);
        scene.entities[index].world_item.move_spline = if spline_active {
            Some(MoveSplineComponent {
                move_status: Some(status),
                spline_entity_id: req.SplineEntityId,
                runtime_data: req.RuntimeData.clone(),
                move_spline_config: req.MoveSplineConfig.clone(),
            })
        } else {
            None
        };
    }

    if let Some(runtime) = &req.RuntimeData
        && let Some(pos) = &runtime.CurPos
    {
        let rotation = runtime.Rot.as_ref().map(|r| match r {
            SceneItemSplineRuntimeDataRotOneof::CurRot(v) => v.clone(),
        });
        let _ =
            persist_world_entity_transform(state, req.EntityId, [pos.X, pos.Y, pos.Z], rotation)?;
    }

    let info = &mut state.player_components.progress.info;
    let cid = i64::from(config_id);
    sonoro_gamesv_logic::helpers::entity_motion::set_scoped_progress_int(
        info,
        Some(&state.assets),
        instance_id,
        "scene_item_spline_cfg",
        cid,
        "",
        i64::from(req.SplineEntityId),
    );
    sonoro_gamesv_logic::helpers::entity_motion::set_scoped_progress_int(
        info,
        Some(&state.assets),
        instance_id,
        "scene_item_spline_status",
        cid,
        "",
        i64::from(status.to_i32()),
    );
    sonoro_gamesv_logic::helpers::entity_motion::set_scoped_progress_int(
        info,
        Some(&state.assets),
        instance_id,
        "scene_item_spline_active",
        cid,
        "",
        i64::from(spline_active),
    );
    if let Some(cfg) = &req.MoveSplineConfig {
        spline_state::persist_move_spline_config_scoped(
            info,
            Some(&state.assets),
            instance_id,
            config_id,
            Some(cfg),
        );
    }
    if spline_active && req.RuntimeData.as_ref().and_then(|r| r.CurPos.as_ref()).is_none() {
        sonoro_gamesv_logic::helpers::entity_motion::clear_scoped_world_pos(
            info,
            Some(&state.assets),
            instance_id,
            cid,
        );
    }
    sonoro_gamesv_logic::helpers::entity_motion::set_scoped_progress_int(
        info,
        Some(&state.assets),
        instance_id,
        "quest_spline_active",
        cid,
        "",
        0,
    );
    sonoro_gamesv_logic::helpers::entity_motion::set_scoped_progress_int(
        info,
        Some(&state.assets),
        instance_id,
        "vehicle:spline_active",
        cid,
        "",
        0,
    );
    sonoro_gamesv_logic::helpers::entity_motion::set_scoped_progress_int(
        info,
        Some(&state.assets),
        instance_id,
        "scene_item_move_target_active",
        cid,
        "",
        0,
    );
    state.dirty_saves.mark_progress_dirty();
    flush_quest_condition_changed(state);
    Ok(SceneItemMoveSplineResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_scene_item_move_target_request(
    state: &mut State,
    req: SceneItemMoveTargetRequest,
) -> Result<SceneItemMoveTargetResponse, String> {
    let Some(scene_ref) = state.scene.as_ref() else {
        return Ok(SceneItemMoveTargetResponse {
            ErrorCode: Some(ErrorCode::ErrSceneEntityNotExist),
        });
    };
    let Some(mi) = &req.MoveInfo else {
        return Ok(SceneItemMoveTargetResponse {
            ErrorCode: Some(ErrorCode::ErrSceneItemState),
        });
    };
    let Some(loc) = &mi.Location else {
        return Ok(SceneItemMoveTargetResponse {
            ErrorCode: Some(ErrorCode::ErrSceneItemState),
        });
    };
    let target_pos = [loc.X, loc.Y, loc.Z];
    if !finite_vec3(target_pos)
        || !mi.MoveTime.is_finite()
        || !mi.StayTime.is_finite()
        || !mi.MaxSpeed.is_finite()
        || !mi.Acceleration.is_finite()
    {
        return Ok(SceneItemMoveTargetResponse {
            ErrorCode: Some(ErrorCode::ErrSceneItemState),
        });
    }
    let (instance_id, index, config_id) = {
        let Some(&index) = scene_ref.net_id_map.get(&mi.EntityId) else {
            return Ok(SceneItemMoveTargetResponse {
                ErrorCode: Some(ErrorCode::ErrSceneEntityNotExist),
            });
        };
        let config_id = scene_ref.entities[index].config.config_id;
        if config_id <= 0 {
            return Ok(SceneItemMoveTargetResponse {
                ErrorCode: Some(ErrorCode::ErrSceneEntityNotExist),
            });
        }
        (scene_ref.instance_id, index, config_id)
    };
    if scene_item_movement_disabled(state, instance_id, config_id) {
        return Ok(SceneItemMoveTargetResponse {
            ErrorCode: Some(ErrorCode::ErrSceneItemOperate),
        });
    }
    let is_exact = mi.MoveTime > 0.0;
    if let Some(scene) = state.scene.as_mut() {
        scene.entities[index].world_item.move_to_point = Some(MoveToPointComponent {
            target_pos,
            move_type: 0,
            is_exact,
            move_time: mi.MoveTime,
            stay_time: mi.StayTime,
            max_speed: mi.MaxSpeed,
            acceleration: mi.Acceleration,
        });
    }
    let map_id = state.scene.as_ref().map_or(0, |s| s.instance_id);
    let info = &mut state.player_components.progress.info;
    let fields = [
        ("x", target_pos[0]),
        ("y", target_pos[1]),
        ("z", target_pos[2]),
        ("move_time", mi.MoveTime),
        ("stay_time", mi.StayTime),
        ("max_speed", mi.MaxSpeed),
        ("acceleration", mi.Acceleration),
        ("is_exact", if is_exact { 1.0 } else { 0.0 }),
    ];
    for (field, value) in fields {
        sonoro_gamesv_logic::helpers::entity_motion::set_scoped_progress_int(
            info,
            Some(&state.assets),
            map_id,
            "scene_item_move_target",
            i64::from(config_id),
            &format!(":{field}"),
            i64::from(value.to_bits()),
        );
    }
    sonoro_gamesv_logic::helpers::entity_motion::set_scoped_progress_int(
        info,
        Some(&state.assets),
        map_id,
        "scene_item_move_target_active",
        i64::from(config_id),
        "",
        1,
    );
    state.dirty_saves.mark_progress_dirty();
    Ok(SceneItemMoveTargetResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

fn apply_scene_item_sequence_frame_event(
    state: &mut State,
    entity_id: i64,
    seq_guid_bytes: &[u8],
    event_name_bytes: &[u8],
    is_start: bool,
) -> Result<(), String> {
    let key = if is_start {
        format!("seq_frame:start:{entity_id}")
    } else {
        format!("seq_frame:end:{entity_id}")
    };
    pb_kv::persist_claim(&mut state.dirty_saves, &mut state.player_components.progress, &key)
        .map_err(|e| e.to_string())?;

    let seq_guid = String::from_utf8_lossy(seq_guid_bytes).into_owned();
    let event_name = String::from_utf8_lossy(event_name_bytes).into_owned();

    let (inst_id, cfg_id, current_state_id) = {
        let Some(scene) = state.scene.as_ref() else {
            return Ok(());
        };
        let Some(&idx) = scene.net_id_map.get(&entity_id) else {
            return Ok(());
        };
        let ent = &scene.entities[idx];
        let st_id = ent.state_tag.map(|s| s.state_tag_id).unwrap_or(0);
        (scene.instance_id, ent.config.config_id, st_id)
    };
    if cfg_id <= 0 {
        return Ok(());
    }
    let Some(lcfg) = state.assets.find_level_entity(inst_id, i64::from(cfg_id)) else {
        return Ok(());
    };
    let mut components = lcfg.ComponentsData.clone();
    if let Some(tpl) = state.assets.find_template_config(&lcfg.BlueprintType) {
        tpl.ComponentsData.merge_into(&mut components);
    }
    let listener = components
        .extra
        .iter()
        .chain(components.template_extra.iter())
        .find_map(|e| match e {
            ExtraEntry::SceneItemEventListenerComponent(c) => Some(c.clone()),
            _ => None,
        });
    let Some(listener) = listener else {
        return Ok(());
    };

    let mut matched_actions: Vec<Value> = Vec::new();
    let collect_from_events = |prefer_state_id: Option<i32>, out: &mut Vec<Value>| {
        for ev_val in &listener.Events {
            let Some(ev_obj) = ev_val.as_object() else {
                continue;
            };
            if let Some(target_st_id) = prefer_state_id {
                let matches = ev_obj
                    .get("EntityStateTagName")
                    .and_then(Value::as_str)
                    .and_then(|s| {
                        gameplay_tags::id_from_name(
                            &state.assets.tables.gameplay_tag_remap,
                            s,
                        )
                    })
                    == Some(target_st_id);
                if !matches {
                    continue;
                }
            }
            let Some(seq_events) = ev_obj.get("SequenceEvents").and_then(Value::as_array) else {
                continue;
            };
            for se_val in seq_events {
                let Some(se_obj) = se_val.as_object() else {
                    continue;
                };
                if !seq_guid.is_empty()
                    && se_obj.get("SeqGuid").and_then(Value::as_str) != Some(seq_guid.as_str())
                {
                    continue;
                }
                let Some(cbs) = se_obj.get("EventCallbacks").and_then(Value::as_array) else {
                    continue;
                };
                for cb_val in cbs {
                    let Some(cb_obj) = cb_val.as_object() else {
                        continue;
                    };
                    if !event_name.is_empty()
                        && cb_obj.get("EventName").and_then(Value::as_str)
                            != Some(event_name.as_str())
                    {
                        continue;
                    }
                    if let Some(action) = cb_obj.get("Action") {
                        out.push(action.clone());
                    }
                }
            }
        }
    };
    if current_state_id != 0 {
        collect_from_events(Some(current_state_id), &mut matched_actions);
    }
    if matched_actions.is_empty() {
        collect_from_events(None, &mut matched_actions);
    }
    if matched_actions.is_empty() {
        return Ok(());
    }

    let mut generic_actions = Vec::new();
    let mut events = EventQueue::new();
    {
        let mut qctx = state.quest_context(&mut events);
        for action in &matched_actions {
            let Some(aobj) = action.as_object() else {
                continue;
            };
            let aname = aobj.get("Name").and_then(Value::as_str).unwrap_or("");
            let aparams = aobj.get("Params").and_then(Value::as_object);
            match aname {
                "SeqEventAddTagToSelf" => {
                    let tags: Vec<i32> = aparams
                        .and_then(|p| p.get("Tags"))
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|v| v.as_i64().and_then(|n| i32::try_from(n).ok()))
                                .collect()
                        })
                        .unwrap_or_default();
                    quest_actions::apply_entity_gameplay_tag_change(
                        &mut qctx,
                        entity_id,
                        &tags,
                        is_start,
                    );
                }
                "SeqEventFireBullet" => {
                    let bullet_id = aparams
                        .and_then(|p| p.get("BulletId"))
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    if let Some(prog) = qctx.progress_comp.as_deref_mut() {
                        if bullet_id > 0 {
                            prog.info.set_key_int(
                                &format!("seq_bullet:{cfg_id}:{bullet_id}"),
                                i64::from(is_start),
                            );
                        }
                        prog.info.set_key_int(
                            &format!("seq_bullet_active:{cfg_id}"),
                            if is_start { bullet_id } else { 0 },
                        );
                    }
                }
                _ if is_start => {
                    generic_actions.push(action.clone());
                }
                _ => {}
            }
        }
        if !generic_actions.is_empty() {
            let _ = quest_engine::triggers::execute_entity_actions(
                &mut qctx,
                entity_id,
                cfg_id,
                &generic_actions,
            );
        }
    }
    state.dirty_saves.mark_progress_dirty();
    drain_event_queue_best_effort(&mut events, state);
    Ok(())
}

pub fn handle_scene_item_sequence_frame_start_request(
    state: &mut State,
    req: SceneItemSequenceFrameStartRequest,
) -> Result<SceneItemSequenceFrameStartResponse, String> {
    apply_scene_item_sequence_frame_event(
        state,
        req.EntityId,
        &req.SeqGuid,
        &req.EventName,
        true,
    )?;
    Ok(SceneItemSequenceFrameStartResponse {
        Code: Some(ErrorCode::Success),
    })
}

pub fn handle_scene_item_sequence_frame_end_request(
    state: &mut State,
    req: SceneItemSequenceFrameEndRequest,
) -> Result<SceneItemSequenceFrameEndResponse, String> {
    apply_scene_item_sequence_frame_event(
        state,
        req.EntityId,
        &req.SeqGuid,
        &req.EventName,
        false,
    )?;
    Ok(SceneItemSequenceFrameEndResponse {
        Code: Some(ErrorCode::Success),
    })
}

pub fn handle_scene_item_stop_request(
    state: &mut State,
    req: SceneItemStopRequest,
) -> Result<SceneItemStopResponse, String> {
    let mut changed = false;
    for si in &req.StopInfos {
        if let Some(scene) = state.scene.as_mut()
            && let Some(&index) = scene.net_id_map.get(&si.EntityId)
        {
            let inst_id = scene.instance_id;
            let config_id = scene.entities[index].config.config_id;
            scene.entities[index].world_item.move_spline = None;
            scene.entities[index].world_item.move_to_point = None;
            if config_id > 0 {
                let info = &mut state.player_components.progress.info;
                let cid = i64::from(config_id);
                for prefix in [
                    "scene_item_spline_active",
                    "scene_item_move_target_active",
                    "quest_spline_active",
                    "vehicle:spline_active",
                ] {
                    sonoro_gamesv_logic::helpers::entity_motion::set_scoped_progress_int(
                        info,
                        Some(&state.assets),
                        inst_id,
                        prefix,
                        cid,
                        "",
                        0,
                    );
                }
                sonoro_gamesv_logic::helpers::entity_motion::set_scoped_progress_int(
                    info,
                    Some(&state.assets),
                    inst_id,
                    "scene_item_spline_status",
                    cid,
                    "",
                    i64::from(MoveStatus::Stop.to_i32()),
                );
                changed = true;
            }
        }
        if let Some(loc) = &si.Location
            && persist_world_entity_transform(state, si.EntityId, [loc.X, loc.Y, loc.Z], None)?
        {
            changed = true;
        }
    }
    if changed {
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(SceneItemStopResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

fn reset_single_scene_item(
    state: &mut State,
    target_id: i64,
    reset_cfg_ids: &mut Vec<i32>,
) -> Result<(), String> {
    if target_id == 0 {
        return Ok(());
    }
    let inst_id = state.scene.as_ref().map_or(8, |s| s.instance_id);
    let mut resolved_net_id = state
        .scene
        .as_ref()
        .and_then(|s| s.net_id_map.contains_key(&target_id).then_some(target_id));
    let mut cfg_id = state
        .scene
        .as_ref()
        .and_then(|s| s.find_config_id_by_net_id(target_id))
        .unwrap_or_else(|| i32::try_from(target_id).unwrap_or(0));
    if resolved_net_id.is_none() && cfg_id > 0 {
        resolved_net_id = state
            .scene
            .as_ref()
            .and_then(|s| s.find_entity_net_id_by_config_id(cfg_id));
    }
    if cfg_id > 0 && !reset_cfg_ids.contains(&cfg_id) {
        reset_cfg_ids.push(cfg_id);
    }

    if let Some(nid) = resolved_net_id {
        super::map::detach_entity_from_scene_ranges(state, nid)?;
    }

    if cfg_id > 0 {
        let multi_map = quest_actions::is_multi_map_entity(&state.assets, i64::from(cfg_id));
        state
            .player_components
            .quest
            .info
            .clear_entity_visibility_in_map(inst_id, cfg_id, multi_map);
        let map_cfg_id = state.assets.resolve_map_config_id(inst_id);
        let info = &mut state.player_components.progress.info;
        for prefix in [
            "scene_item_spline_active",
            "scene_item_move_target_active",
            "quest_spline_active",
            "vehicle:spline_active",
        ] {
            sonoro_gamesv_logic::helpers::entity_motion::set_scoped_progress_int(
                info,
                Some(&state.assets),
                inst_id,
                prefix,
                i64::from(cfg_id),
                "",
                0,
            );
        }
        sonoro_gamesv_logic::helpers::entity_motion::set_scoped_progress_int(
            info,
            Some(&state.assets),
            inst_id,
            "scene_item_spline_status",
            i64::from(cfg_id),
            "",
            i64::from(MoveStatus::Stop.to_i32()),
        );
        info.set_key_int(&format!("be_ctrl:active:{cfg_id}"), 0);
        info.set_key_int(&format!("item_bb:{cfg_id}:0"), 0);
        info.set_key_int(&format!("entity_dead:{cfg_id}"), 0);
        if map_cfg_id > 0 {
            info.remove_claim(&format!("durability_empty:m{map_cfg_id}:{cfg_id}"));
            info.set_key_int(&format!("durability:m{map_cfg_id}:{cfg_id}"), 0);
        }
        if map_cfg_id <= 0 || !multi_map {
            info.remove_claim(&format!("durability_empty:{cfg_id}"));
            info.set_key_int(&format!("durability:{cfg_id}"), 0);
        }
    }

    let mut net_id_for_notify = resolved_net_id.unwrap_or(target_id);
    let ecfg = (cfg_id > 0)
        .then(|| state.assets.find_level_entity(inst_id, i64::from(cfg_id)))
        .flatten();
    let reset_pos = ecfg.as_deref().and_then(entity_world_pos);
    let reset_rot = ecfg.as_deref().map(entity_world_rot);

    if let Some(nid) = resolved_net_id
        && let Some(scene) = state.scene.as_mut()
        && let Some(&idx) = scene.net_id_map.get(&nid)
    {
        cfg_id = scene.entities[idx].config.config_id;
        scene.entities[idx].world_item.move_spline = None;
        scene.entities[idx].world_item.move_to_point = None;
        scene.entities[idx].world_item.be_controlled_player_id = None;
        if let Some(sc_item) = scene.entities[idx].world_item.scene_item.as_mut() {
            sc_item.manipulatable_state = None;
        }
        if let (Some(p), Some(ent_pos)) = (reset_pos, scene.entities[idx].position.as_mut()) {
            ent_pos.location = p;
            if let Some(r) = reset_rot {
                ent_pos.rotation = r;
            }
        }
        let mut cpack = Vec::new();
        if scene.set_entity_visibility(nid, true, &mut cpack) && !cpack.is_empty() {
            let _ = state.conn.push_msg(
                CombatReceivePackNotify::MSG_ID,
                &CombatReceivePackNotify { Data: cpack },
            );
        }
    } else if cfg_id > 0 && ecfg.is_some() {
        let mut events = EventQueue::new();
        let progress_info = state.player_components.progress.info.clone();
        if let Some(scene) = state.scene.as_mut() {
            scene.instance.clear_respawn_cooldown(cfg_id);
            if let Ok(Some(handle)) = sonoro_gamesv_logic::commands::entity::spawn_with_location_and_progress(
                &mut events,
                scene,
                &state.fs,
                &state.assets,
                &mut state.conn,
                &state.player_components.basic,
                i64::from(cfg_id),
                None,
                None,
                None,
                reset_pos,
                false,
                &progress_info,
                false,
                false,
            ) {
                net_id_for_notify = handle.net_id;
            }
        }
        drain_event_queue_best_effort(&mut events, state);
    }

    {
        let info = &mut state.player_components.progress.info;
        info.set_key_int(&format!("be_ctrl:active:{net_id_for_notify}"), 0);
        let net_destroy = format!("be_ctrl:destroy:{net_id_for_notify}");
        let cfg_destroy = format!("be_ctrl:destroy:{cfg_id}");
        info.dynamic
            .claims
            .retain(|c| c != &net_destroy && (cfg_id <= 0 || c != &cfg_destroy));
    }
    if let Some(pos) = reset_pos {
        let rot_pb = reset_rot.map(|r| Rotator {
            Roll: r[0],
            Pitch: r[1],
            Yaw: r[2],
        });
        let _ = persist_world_entity_transform(state, net_id_for_notify, pos, rot_pb)?;
        if sonoro_gamesv_logic::helpers::entity_motion::entity_supports_move_package(
            state.scene.as_ref(),
            net_id_for_notify,
        ) {
            let notify = sonoro_gamesv_logic::helpers::entity_motion::build_move_package_notify(
                net_id_for_notify,
                pos,
                reset_rot,
                sonoro_gamesv_logic::scene::now_millis(),
                true,
            );
            let _ = state.conn.push_msg(MovePackageNotify::MSG_ID, &notify);
        }
    }
    let _ = state.conn.push_msg(
        MoveSplineStatusNotify::MSG_ID,
        &MoveSplineStatusNotify {
            EntityId: net_id_for_notify,
            MoveStatus: Some(MoveStatus::Stop),
            ..Default::default()
        },
    );
    state
        .player_components
        .progress
        .info
        .mark_claim(&format!("item_reset:{net_id_for_notify}"));
    Ok(())
}

pub fn handle_move_scene_item_reset_position_request(
    state: &mut State,
    req: MoveSceneItemResetPositionRequest,
) -> Result<MoveSceneItemResetPositionResponse, String> {
    let mut targets = Vec::new();
    for raw in [req.EntityId, req.ResetEntityId] {
        if raw != 0 && !targets.contains(&raw) {
            targets.push(raw);
        }
    }
    let inst_id = state.scene.as_ref().map_or(8, |s| s.instance_id);
    let mut extra_targets = Vec::new();
    for &raw in &targets {
        let cfg_id = state
            .scene
            .as_ref()
            .and_then(|s| s.find_config_id_by_net_id(raw))
            .map_or(raw, i64::from);
        if cfg_id <= 0 {
            continue;
        }
        if let Some(resolved) = level_play::resolve_entity_config(&state.assets, inst_id, cfg_id) {
            for entry in resolved
                .components
                .extra
                .iter()
                .chain(resolved.components.template_extra.iter())
            {
                if let ExtraEntry::ResetEntitiesPosComponent(rc) = entry
                    && !rc.Disabled.unwrap_or(false)
                    && let Some(eids) = &rc.EntityIds
                {
                    for &eid in eids {
                        if eid > 0 && !targets.contains(&eid) && !extra_targets.contains(&eid) {
                            extra_targets.push(eid);
                        }
                    }
                }
            }
        }
    }
    targets.extend(extra_targets);

    let mut reset_cfg_ids = Vec::new();
    for tid in targets {
        reset_single_scene_item(state, tid, &mut reset_cfg_ids)?;
    }
    state.dirty_saves.mark_quest_dirty();
    state.dirty_saves.mark_progress_dirty();
    if !reset_cfg_ids.is_empty() {
        let mut events = EventQueue::new();
        {
            let mut qctx = state.quest_context(&mut events);
            let _ = quest_engine::events::on_non_player_entity_moves(&mut qctx, &reset_cfg_ids);
            let _ = quest_engine::on_condition_state_changed(&mut qctx);
        }
        drain_event_queue_best_effort(&mut events, state);
    }
    Ok(MoveSceneItemResetPositionResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_move_placement_request(
    state: &mut State,
    req: MovePlacementRequest,
) -> Result<MovePlacementResponse, String> {
    if let Some(pr) = &req.PosRot
        && let Some(loc) = &pr.Pos
        && persist_world_entity_transform(
            state,
            req.PlacementEntityId,
            [loc.X, loc.Y, loc.Z],
            pr.Rot.clone(),
        )?
    {
        state.dirty_saves.mark_progress_dirty();
    }
    let (board_net, board_cfg, item_net, item_cfg, map_id) = match state.scene.as_ref() {
        Some(sc) => {
            let b_cfg = sc
                .find_config_id_by_net_id(req.TargetBoardEntityId)
                .or_else(|| i32::try_from(req.TargetBoardEntityId).ok())
                .unwrap_or(0);
            let b_net = if sc.net_id_map.contains_key(&req.TargetBoardEntityId) {
                req.TargetBoardEntityId
            } else {
                sc.find_entity_net_id_by_config_id(b_cfg)
                    .unwrap_or(req.TargetBoardEntityId)
            };
            let i_cfg = sc
                .find_config_id_by_net_id(req.PlacementEntityId)
                .or_else(|| i32::try_from(req.PlacementEntityId).ok())
                .unwrap_or(0);
            let i_net = if sc.net_id_map.contains_key(&req.PlacementEntityId) {
                req.PlacementEntityId
            } else {
                sc.find_entity_net_id_by_config_id(i_cfg)
                    .unwrap_or(req.PlacementEntityId)
            };
            (
                b_net,
                b_cfg,
                i_net,
                i_cfg,
                state.assets.resolve_map_config_id(sc.instance_id),
            )
        }
        None => (
            req.TargetBoardEntityId,
            i32::try_from(req.TargetBoardEntityId).unwrap_or(0),
            req.PlacementEntityId,
            i32::try_from(req.PlacementEntityId).unwrap_or(0),
            8,
        ),
    };
    let pos_on_board = req.PosOnBoard.clone().unwrap_or_default();
    {
        let info = &mut state.player_components.progress.info;
        info.set_key_int(
            &format!("placement:{}", req.PlacementEntityId),
            req.TargetBoardEntityId,
        );
        if board_cfg > 0 && item_cfg > 0 {
            info.set_key_str(
                &format!("jigsaw:place:{board_cfg}:{item_cfg}"),
                &format!("{}:{}", pos_on_board.Row, pos_on_board.Column),
            );
        }
        state.dirty_saves.mark_progress_dirty();
    }
    let mut prev_pos: Option<(i32, i32)> = None;
    if let Some(sc) = state.scene.as_mut()
        && let Some(st) = sc.entity_mut(board_net)
    {
        if let Some(entry) = st
            .world_item
            .board_occupied
            .iter_mut()
            .find(|e| e.OccupyingEntityConfigId == item_cfg)
        {
            if let Some(p) = &entry.Pos {
                prev_pos = Some((p.Row, p.Column));
            }
            entry.Pos = Some(pos_on_board.clone());
        } else if item_cfg > 0 {
            st.world_item.board_occupied.push(
                sonoro_proto::pb::OccupiedBoardGridInfo {
                    Pos: Some(pos_on_board.clone()),
                    OccupyingEntityConfigId: item_cfg,
                    EntityConfigType: 0,
                },
            );
        }
    }
    let _ = state.conn.push_msg(
        MovePlacementNotify::MSG_ID,
        &MovePlacementNotify {
            TargetBoardEntityId: board_net,
            PlacementEntityId: item_net,
            PosRot: req.PosRot,
            PosOnBoard: Some(pos_on_board.clone()),
        },
    );
    if board_cfg > 0
        && item_cfg > 0
        && let Some(resolved) =
            level_play::resolve_entity_config(&state.assets, map_id, i64::from(board_cfg))
        && let (ent_jf, tpl_jf) = resolved
            .components
            .find_extra_entry_pair(ExtraKind::JigsawFoundation)
        && let Some(matched_cfg) = ent_jf
            .and_then(|e| match e {
                ExtraEntry::JigsawFoundation(j) if !j.MatchedConfig.is_empty() => {
                    Some(&j.MatchedConfig)
                }
                _ => None,
            })
            .or_else(|| {
                tpl_jf.and_then(|e| match e {
                    ExtraEntry::JigsawFoundation(j) if !j.MatchedConfig.is_empty() => {
                        Some(&j.MatchedConfig)
                    }
                    _ => None,
                })
            })
    {
        for (idx, mc) in matched_cfg.iter().enumerate() {
            let Some(mobj) = mc.as_object() else {
                continue;
            };
            let t_row = mobj
                .get("TargetIndex")
                .and_then(|v| v.get("RowIndex"))
                .and_then(|v| v.as_i64())
                .unwrap_or(-1) as i32;
            let t_col = mobj
                .get("TargetIndex")
                .and_then(|v| v.get("ColumnIndex"))
                .and_then(|v| v.as_i64())
                .unwrap_or(-1) as i32;
            let item_match = mobj
                .get("JigsawItemIds")
                .and_then(|v| v.as_array())
                .is_some_and(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_i64())
                        .any(|id| id == i64::from(item_cfg))
                });
            if !item_match {
                continue;
            }
            if t_row == pos_on_board.Row && t_col == pos_on_board.Column {
                if let Some(acts) = mobj.get("Actions").and_then(|v| v.as_array())
                    && !acts.is_empty()
                {
                    let mut events = EventQueue::new();
                    {
                        let mut qctx = state.quest_context(&mut events);
                        let _ = quest_engine::triggers::execute_entity_actions(
                            &mut qctx,
                            board_net,
                            board_cfg,
                            acts,
                        );
                    }
                    drain_event_queue_best_effort(&mut events, state);
                }
                let _ = idx;
            } else if let Some((old_r, old_c)) = prev_pos
                && (old_r, old_c) != (pos_on_board.Row, pos_on_board.Column)
                && t_row == old_r
                && t_col == old_c
                && let Some(acts) = mobj.get("UnmatchedActions").and_then(|v| v.as_array())
                && !acts.is_empty()
            {
                let mut events = EventQueue::new();
                {
                    let mut qctx = state.quest_context(&mut events);
                    let _ = quest_engine::triggers::execute_entity_actions(
                        &mut qctx,
                        board_net,
                        board_cfg,
                        acts,
                    );
                }
                drain_event_queue_best_effort(&mut events, state);
            }
        }
    }
    flush_quest_condition_changed(state);
    Ok(MovePlacementResponse {
        ErrCode: Some(ErrorCode::Success),
    })
}

pub fn handle_spline_move_request(
    state: &mut State,
    req: SplineMoveRequest,
) -> Result<SplineMoveResponse, String> {
    if let Some(loc) = &req.Pos
        && persist_world_entity_transform(state, req.EntityId, [loc.X, loc.Y, loc.Z], None)?
    {
        state.dirty_saves.mark_progress_dirty();
    }
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("spline:path:{}", req.EntityId),
        i64::from(req.PathId),
    )
    .map_err(|e| e.to_string())?;
    Ok(SplineMoveResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_spline_position_update_request(
    state: &mut State,
    req: SplinePositionUpdateRequest,
) -> Result<SplinePositionUpdateResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("spline:idx:{}", req.EntityId),
        i64::from(req.SplineIdx),
    )
    .map_err(|e| e.to_string())?;
    Ok(SplinePositionUpdateResponse {
        ErrCode: Some(ErrorCode::Success),
    })
}

pub fn handle_stop_move_spline_request(
    state: &mut State,
    req: StopMoveSplineRequest,
) -> Result<StopMoveSplineResponse, String> {
    state.player_components.progress.info.set_key_int(
        &format!("spline:stop:{}", req.EntityId),
        i64::from(req.SplineEntityId),
    );
    let mut should_persist_end = false;
    let end_pos_opt = if let Some(scene) = state.scene.as_mut()
        && let Some(&index) = scene.net_id_map.get(&req.EntityId)
    {
        scene.movement.cancel(req.EntityId);
        let inst_id = scene.instance_id;
        let config_id = scene.entities[index].config.config_id;
        let in_memory_match = scene.entities[index]
            .world_item
            .move_spline
            .as_ref()
            .is_some_and(|ms| ms.spline_entity_id == req.SplineEntityId);
        let active_matches = if config_id > 0 {
            let info = &mut state.player_components.progress.info;
            let cid = i64::from(config_id);
            let assets_opt = Some(&*state.assets);
            let v_act = sonoro_gamesv_logic::helpers::entity_motion::get_scoped_progress_int(
                info,
                assets_opt,
                inst_id,
                "vehicle:spline_active",
                cid,
                "",
            )
            .unwrap_or(0)
                == 1
                && sonoro_gamesv_logic::helpers::entity_motion::get_scoped_progress_int(
                    info,
                    assets_opt,
                    inst_id,
                    "vehicle:spline",
                    cid,
                    "",
                )
                .unwrap_or(0)
                    == i64::from(req.SplineEntityId);
            let q_act = sonoro_gamesv_logic::helpers::entity_motion::get_scoped_progress_int(
                info,
                assets_opt,
                inst_id,
                "quest_spline_active",
                cid,
                "",
            )
            .unwrap_or(0)
                == 1
                && sonoro_gamesv_logic::helpers::entity_motion::get_scoped_progress_int(
                    info,
                    assets_opt,
                    inst_id,
                    "quest_spline",
                    cid,
                    "",
                )
                .unwrap_or(0)
                    == i64::from(req.SplineEntityId);
            let s_act = sonoro_gamesv_logic::helpers::entity_motion::get_scoped_progress_int(
                info,
                assets_opt,
                inst_id,
                "scene_item_spline_active",
                cid,
                "",
            )
            .unwrap_or(0)
                == 1
                && sonoro_gamesv_logic::helpers::entity_motion::get_scoped_progress_int(
                    info,
                    assets_opt,
                    inst_id,
                    "scene_item_spline_cfg",
                    cid,
                    "",
                )
                .unwrap_or(0)
                    == i64::from(req.SplineEntityId);
            let matched = in_memory_match || v_act || q_act || s_act;
            if matched {
                for prefix in [
                    "vehicle:spline_active",
                    "quest_spline_active",
                    "scene_item_spline_active",
                    "scene_item_move_target_active",
                ] {
                    sonoro_gamesv_logic::helpers::entity_motion::set_scoped_progress_int(
                        info,
                        assets_opt,
                        inst_id,
                        prefix,
                        cid,
                        "",
                        0,
                    );
                }
                sonoro_gamesv_logic::helpers::entity_motion::set_scoped_progress_int(
                    info,
                    assets_opt,
                    inst_id,
                    "scene_item_spline_status",
                    cid,
                    "",
                    i64::from(MoveStatus::Stop.to_i32()),
                );
                scene.entities[index].world_item.move_spline = None;
                scene.entities[index].world_item.move_to_point = None;
            }
            matched
        } else {
            in_memory_match
        };
        should_persist_end = !req.IsInterrupt && active_matches;
        if should_persist_end {
            let spline_cfg_id = scene
                .find_config_id_by_net_id(i64::from(req.SplineEntityId))
                .unwrap_or(req.SplineEntityId);
            let cur_pos = scene.entities[index].position.map(|p| p.location);
            resolve_spline_endpoint_pos(state, inst_id, i64::from(spline_cfg_id)).filter(
                |end_pos| cur_pos.is_none_or(|cur| dist_sq3(cur, *end_pos) <= 500_000.0),
            )
        } else {
            None
        }
    } else {
        None
    };
    if should_persist_end && let Some(end_pos) = end_pos_opt {
        let _ = persist_world_entity_transform(state, req.EntityId, end_pos, None)?;
    }
    state.dirty_saves.mark_progress_dirty();
    flush_quest_condition_changed(state);
    Ok(StopMoveSplineResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_gravity_flip_interact_request(
    state: &mut State,
    req: GravityFlipInteractRequest,
) -> Result<GravityFlipInteractResponse, String> {
    let target = req
        .TargetGravityFlipType
        .unwrap_or(GravityFlipType::GravityUp);
    let raw_eid = req.GravityFlipEntityId;
    if raw_eid <= 0 {
        return Ok(GravityFlipInteractResponse {
            ErrorCode: Some(ErrorCode::ErrSceneEntityNotExist),
            ..Default::default()
        });
    }
    let (instance_id, net_id, config_id, current_flip_type) = {
        let Some(scene) = state.scene.as_ref() else {
            return Ok(GravityFlipInteractResponse {
                ErrorCode: Some(ErrorCode::ErrSceneEntityNotExist),
                ..Default::default()
            });
        };
        let (nid, idx) = if let Some(&idx) = scene.net_id_map.get(&raw_eid) {
            (raw_eid, idx)
        } else if let Some(cid32) = i32::try_from(raw_eid).ok()
            && let Some(nid) = scene.find_entity_net_id_by_config_id(cid32)
            && let Some(&idx) = scene.net_id_map.get(&nid)
        {
            (nid, idx)
        } else {
            return Ok(GravityFlipInteractResponse {
                ErrorCode: Some(ErrorCode::ErrSceneEntityNotExist),
                ..Default::default()
            });
        };
        let cur = scene.entities[idx]
            .world_item
            .gravity_flip
            .map(GravityFlipType::from_i32_or_default)
            .unwrap_or(GravityFlipType::GravityDown);
        (scene.instance_id, nid, scene.entities[idx].config.config_id, cur)
    };

    let lcfg = state
        .assets
        .find_level_entity(instance_id, i64::from(config_id));
    let base_rot = lcfg
        .as_deref()
        .map(entity_world_rot)
        .unwrap_or([0.0, 0.0, 0.0]);
    let gfc = lcfg.as_deref().and_then(|cfg| {
        let mut components = cfg.ComponentsData.clone();
        if let Some(tpl) = state.assets.find_template_config(&cfg.BlueprintType) {
            tpl.ComponentsData.merge_into(&mut components);
        }
        components.GravityFlipComponent
    });
    let target_1based = target.to_i32() + 1;
    if let Some(ref gfc) = gfc
        && !gfc.Config.is_empty()
        && !gfc.Config.iter().any(|e| e.Type == target_1based)
    {
        return Ok(GravityFlipInteractResponse {
            CurGravityFlipType: Some(current_flip_type),
            ErrorCode: Some(ErrorCode::GravityFlipTypeNotExist),
        });
    }

    let cur_val = i64::from(target.to_i32());
    let grav_vec = gravity::gravity_flip_world_dir(base_rot, target.to_i32());
    let flipped_rot = gravity::gravity_flip_world_rot(base_rot, target.to_i32());
    if let Some(scene) = state.scene.as_mut() {
        if let Some(&idx) = scene.net_id_map.get(&net_id) {
            scene.entities[idx].world_item.gravity_flip = Some(cur_val as i32);
            if let Some(pos) = scene.entities[idx].position.as_mut() {
                pos.rotation = flipped_rot;
            }
        }
        scene.set_current_role_gravity(grav_vec);
    }
    sonoro_gamesv_logic::helpers::entity_motion::set_scoped_progress_int(
        &mut state.player_components.progress.info,
        Some(&state.assets),
        instance_id,
        "gravity",
        i64::from(config_id),
        "",
        cur_val,
    );
    state.dirty_saves.mark_progress_dirty();
    flush_quest_condition_changed(state);
    if let Some(coop) = state.coop_service.as_ref() {
        let room_host = coop
            .with_online_player(state.player_id, |p| p.room_host_id)
            .unwrap_or(0);
        if room_host > 0 {
            coop.broadcast_room(
                room_host,
                state.player_id,
                GravityFlipUpdateTypeNotify::MSG_ID,
                &GravityFlipUpdateTypeNotify {
                    NewGravityFlipType: Some(target),
                    EntityId: net_id,
                },
            );
        }
    }

    if let Some(gfc) = gfc {
        for entry in gfc.Config {
            if entry.Type == target_1based && entry.LocationEntityId > 0 {
                let loc_id = entry.LocationEntityId;
                if let Some(loc_cfg) = state.assets.find_level_entity(instance_id, loc_id)
                    && let Some(pos) = entity_world_pos(loc_cfg.as_ref())
                {
                    let rot = entity_world_rot(loc_cfg.as_ref());
                    let map_id = state.assets.resolve_map_config_id(instance_id);
                    let mut events = EventQueue::new();
                    {
                        let mut qctx = state.quest_context(&mut events);
                        let _ = quest_actions::clear_active_air_passages(&mut qctx, None);
                        let _ = quest_actions::update_player_scene_state(&mut qctx, pos, Some(rot));
                    }
                    drain_event_queue_best_effort(&mut events, state);
                    let _ = state.conn.push_msg(
                        TeleportNotify::MSG_ID,
                        &TeleportNotify {
                            MapId: map_id,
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
                            Gravity: Some(Vector {
                                X: grav_vec[0],
                                Y: grav_vec[1],
                                Z: grav_vec[2],
                            }),
                            Reason: Some(TeleportReason::GravityFlip),
                            ..Default::default()
                        },
                    );
                }
                break;
            }
        }
    }
    flush_quest_condition_changed(state);
    Ok(GravityFlipInteractResponse {
        CurGravityFlipType: Some(target),
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_gravity_hook_lock_point_change_gravity_request(
    state: &mut State,
    req: GravityHookLockPointChangeGravityRequest,
) -> Result<GravityHookLockPointChangeGravityResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("gravity_hook:chg:{}", req.EntityId),
    )
    .map_err(|e| e.to_string())?;
    let resolved_grav = if let Some(scene) = state.scene.as_ref() {
        let idx_opt = scene.net_id_map.get(&req.EntityId).copied().or_else(|| {
            let cid = i32::try_from(req.EntityId).ok()?;
            let nid = scene.find_entity_net_id_by_config_id(cid)?;
            scene.net_id_map.get(&nid).copied()
        });
        if let Some(idx) = idx_opt {
            let cfg_id = i64::from(scene.entities[idx].config.config_id);
            let rot = scene.entities[idx]
                .position
                .map(|p| p.rotation)
                .unwrap_or([0.0; 3]);
            Some(gravity::resolve_hook_gravity(
                &state.assets,
                scene.instance_id,
                cfg_id,
                rot,
            ))
        } else if req.EntityId > 0 {
            Some(gravity::resolve_hook_gravity(
                &state.assets,
                scene.instance_id,
                req.EntityId,
                [0.0; 3],
            ))
        } else {
            None
        }
    } else {
        None
    };
    if let Some(grav) = resolved_grav
        && grav.configured
    {
        let prev_grav = state
            .scene
            .as_ref()
            .and_then(|s| s.entity(s.current_role_entity_id()))
            .and_then(|e| e.world_item.gravity.map(|g| g.location))
            .unwrap_or([0.0, 0.0, -1.0]);
        if let Some(scene) = state.scene.as_mut() {
            scene.set_current_role_gravity(grav.dir);
        }
        let _ = state.conn.push_msg(
            sonoro_proto::pb::PlayerGravityUpdateNotify::MSG_ID,
            &sonoro_proto::pb::PlayerGravityUpdateNotify {
                PreGravityDirection: Some(Vector {
                    X: prev_grav[0],
                    Y: prev_grav[1],
                    Z: prev_grav[2],
                }),
                CurGravityDirection: Some(Vector {
                    X: grav.dir[0],
                    Y: grav.dir[1],
                    Z: grav.dir[2],
                }),
            },
        );
        flush_quest_condition_changed(state);
    }
    Ok(GravityHookLockPointChangeGravityResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

fn resolve_hook_interact_config(
    state: &State,
    map_id: i32,
    cfg_id: i64,
) -> Option<HookInteractConfig> {
    let level_cfg = state.assets.find_level_entity(map_id, cfg_id)?;
    let mut components = level_cfg.ComponentsData.clone();
    if let Some(tpl_cfg) = state.assets.find_template_config(&level_cfg.BlueprintType) {
        tpl_cfg.ComponentsData.merge_into(&mut components);
    }
    let mut merged: Option<HookInteractConfig> = None;
    for entry in components.extra.into_iter().chain(components.template_extra) {
        if let ExtraEntry::HookLockPoint(hlp) = entry
            && let Some(cfg) = hlp.HookInteractConfig
        {
            match &mut merged {
                None => merged = Some(cfg),
                Some(acc) => {
                    if acc.Type.is_none() {
                        acc.Type = cfg.Type;
                    }
                    if acc.TitanEntityId.is_none() {
                        acc.TitanEntityId = cfg.TitanEntityId;
                    }
                    if acc.GravityDirection.is_none() {
                        acc.GravityDirection = cfg.GravityDirection;
                    }
                    if acc.HookActions.is_none() {
                        acc.HookActions = cfg.HookActions;
                    }
                    if acc.FinishActions.is_none() {
                        acc.FinishActions = cfg.FinishActions;
                    }
                    if acc.ExitHookActions.is_none() {
                        acc.ExitHookActions = cfg.ExitHookActions;
                    }
                }
            }
        }
    }
    merged
}

fn handle_hook_lock_point_action(
    state: &mut State,
    entity_id: i64,
    action_type: HookInteractActionType,
) -> Result<(), String> {
    let Some((instance_id, cfg_id, player_id)) = state.scene.as_ref().and_then(|scene| {
        let &idx = scene.net_id_map.get(&entity_id)?;
        let cfg_id = scene.entities[idx].config.config_id;
        if cfg_id <= 0 {
            return None;
        }
        Some((scene.instance_id, cfg_id, scene.player_id))
    }) else {
        return Ok(());
    };
    let Some(hook_cfg) = resolve_hook_interact_config(state, instance_id, i64::from(cfg_id)) else {
        return Ok(());
    };
    let actions_opt = match action_type {
        HookInteractActionType::Hooked => hook_cfg.HookActions,
        HookInteractActionType::ExitEndpoint => hook_cfg.FinishActions,
        HookInteractActionType::ExitMidway => hook_cfg.ExitHookActions,
    };
    let Some(actions) = actions_opt else {
        return Ok(());
    };
    if actions.is_empty() {
        return Ok(());
    }
    let mut events = EventQueue::new();
    {
        let mut qctx = state.quest_context(&mut events);
        quest_engine::triggers::execute_entity_actions(&mut qctx, entity_id, cfg_id, &actions)
            .map_err(|e| e.to_string())?;
    }
    drain_event_queue_best_effort(&mut events, state);

    // Only forward client-side HookInteract actions (e.g. LeisureInteract/Soar, camera,
    // operation restriction). Sending server-executed actions (AddBuffToPlayer, MoveWithSpline,
    // ChangeSelfEntityState, DestroySelf) via ActionNotify crashes EntityContext or cancels
    // the active spline task started by MoveSplineStatusNotify.
    for (start_idx, end_idx) in quest_actions::collect_client_action_ranges(&actions) {
        let inc_id = state
            .scene
            .as_mut()
            .map(|s| s.alloc_action_inc_id())
            .unwrap_or(0);
        let _ = state.conn.push_msg(
            ActionNotify::MSG_ID,
            &ActionNotify {
                GameCtx: Some(GameCtxPb {
                    CtxType: Some(GameCtxType::HookLockPointActionCtx),
                    CtxInfo: Some(GameCtxPbCtxInfoOneof::HookLockPointAction(
                        HookLockPointActionCtxPb {
                            EntityCtx: Some(EntityCtxPb {
                                ConfigId: cfg_id,
                                IncId: entity_id,
                            }),
                            InteractionType: Some(action_type),
                        },
                    )),
                }),
                TotalCount: actions.len() as i32,
                PlayerId: player_id,
                StartIndex: start_idx as i32,
                EndIndex: end_idx as i32,
                NeedFinishReq: false,
                IncId: inc_id,
            },
        );
    }
    Ok(())
}

pub fn handle_hook_lock_point_request(
    state: &mut State,
    req: HookLockPointRequest,
) -> Result<HookLockPointResponse, String> {
    let target_id = state
        .scene
        .as_ref()
        .and_then(|s| s.find_config_id_by_net_id(req.EntityId).map(i64::from))
        .unwrap_or(req.EntityId);
    state
        .player_components
        .progress
        .info
        .set_key_int(&format!("hook_point:active:{target_id}"), 1);
    if target_id != req.EntityId {
        state
            .player_components
            .progress
            .info
            .set_key_int(&format!("hook_point:active:{}", req.EntityId), 1);
    }
    let inst_id = state.scene.as_ref().map_or(8, |s| s.instance_id);
    if let Some(hook_cfg) = resolve_hook_interact_config(state, inst_id, target_id)
        && hook_cfg.Type.as_deref() == Some("PilotThrow")
    {
        let info = &mut state.player_components.progress.info;
        info.set_key_int("pilot_throw:hook_net", req.EntityId);
        info.set_key_int("pilot_throw:hook_cfg", target_id);
        if let Some(titan_id) = hook_cfg.TitanEntityId.filter(|&id| id > 0) {
            info.set_key_int("pilot_throw:titan_cfg", titan_id);
        } else {
            info.set_key_int("pilot_throw:titan_cfg", 0);
        }
    }
    state
        .dirty_saves
        .mark_progress(sonoro_gamesv_logic::scene::now_millis());
    handle_hook_lock_point_action(state, req.EntityId, HookInteractActionType::Hooked)?;
    flush_quest_condition_changed(state);
    Ok(HookLockPointResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_hook_lock_point_finish_request(
    state: &mut State,
    req: HookLockPointFinishRequest,
) -> Result<HookLockPointFinishResponse, String> {
    let target_id = state
        .scene
        .as_ref()
        .and_then(|s| s.find_config_id_by_net_id(req.EntityId).map(i64::from))
        .unwrap_or(req.EntityId);
    state
        .player_components
        .progress
        .info
        .set_key_int(&format!("hook_point:active:{target_id}"), 0);
    if target_id != req.EntityId {
        state
            .player_components
            .progress
            .info
            .set_key_int(&format!("hook_point:active:{}", req.EntityId), 0);
    }
    state
        .player_components
        .progress
        .info
        .mark_claim(&format!("hook_point:fin:{target_id}"));
    if target_id != req.EntityId {
        state
            .player_components
            .progress
            .info
            .mark_claim(&format!("hook_point:fin:{}", req.EntityId));
    }
    state
        .dirty_saves
        .mark_progress(sonoro_gamesv_logic::scene::now_millis());
    handle_hook_lock_point_action(state, req.EntityId, HookInteractActionType::ExitEndpoint)?;
    if let Some((inst_id, cfg_id)) = state
        .scene
        .as_ref()
        .and_then(|s| s.find_config_id_by_net_id(req.EntityId).map(|c| (s.instance_id, i64::from(c))))
        && let Some(hook_cfg) = resolve_hook_interact_config(state, inst_id, cfg_id)
        && hook_cfg.Type.as_deref() == Some("RagDollJumpingPoint")
    {
        state
            .player_components
            .progress
            .info
            .set_key_int(&format!("hook_point:disabled:{cfg_id}"), 1);
        if cfg_id != req.EntityId {
            state
                .player_components
                .progress
                .info
                .set_key_int(&format!("hook_point:disabled:{}", req.EntityId), 1);
        }
        state
            .dirty_saves
            .mark_progress(sonoro_gamesv_logic::scene::now_millis());
        if let Some(sc) = state.scene.as_mut()
            && let Some(st) = sc.entity_mut(req.EntityId)
        {
            st.world_item.hook_disabled = Some(true);
        }
        let _ = state.conn.push_msg(
            sonoro_proto::pb::HookLockPointInfoNotify::MSG_ID,
            &sonoro_proto::pb::HookLockPointInfoNotify {
                IsDisabled: true,
                HookLockPointEntityId: req.EntityId,
            },
        );
    }
    flush_quest_condition_changed(state);
    Ok(HookLockPointFinishResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_hook_lock_point_exit_request(
    state: &mut State,
    req: HookLockPointExitRequest,
) -> Result<HookLockPointExitResponse, String> {
    let target_id = state
        .scene
        .as_ref()
        .and_then(|s| s.find_config_id_by_net_id(req.EntityId).map(i64::from))
        .unwrap_or(req.EntityId);
    state
        .player_components
        .progress
        .info
        .set_key_int(&format!("hook_point:active:{target_id}"), 0);
    if target_id != req.EntityId {
        state
            .player_components
            .progress
            .info
            .set_key_int(&format!("hook_point:active:{}", req.EntityId), 0);
    }
    state
        .dirty_saves
        .mark_progress(sonoro_gamesv_logic::scene::now_millis());
    let action_ty = match req.HookLockPointExitWay {
        Some(sonoro_proto::enums::HookLockPointExitWay::Endpoint) => {
            HookInteractActionType::ExitEndpoint
        }
        _ => HookInteractActionType::ExitMidway,
    };
    handle_hook_lock_point_action(state, req.EntityId, action_ty)?;
    flush_quest_condition_changed(state);
    Ok(HookLockPointExitResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

fn resolve_and_grant_entity_collect_or_capture(
    state: &mut State,
    is_capture: bool,
    net_id: i64,
    out_removes: &mut Vec<EntityRemoveInfo>,
) -> Result<i32, String> {
    let mut cfg_id = 0i64;
    let mut map_id = 8i32;
    let mut vision_id = 0i32;
    if let Some(scene) = state.scene.as_ref() {
        map_id = scene.instance_id;
        if let Some(&idx) = scene.net_id_map.get(&net_id) {
            if let Some(mc) = &scene.entities[idx].world_item.monster_capture {
                if mc.entity_id > 0 {
                    cfg_id = i64::from(mc.entity_id);
                }
                if mc.monster_id > 0 {
                    vision_id = mc.monster_id;
                }
            } else {
                cfg_id = i64::from(scene.entities[idx].config.config_id);
            }
        } else if let Some(cid) = scene.find_config_id_by_net_id(net_id) {
            cfg_id = i64::from(cid);
        }
    }
    if cfg_id <= 0 && net_id > 0 && state.assets.find_level_entity(map_id, net_id).is_some() {
        cfg_id = net_id;
    }

    let mut reward_id = 0i32;
    let mut tb_type = 0i32;
    if cfg_id > 0
        && let Some(resolved) = level_play::resolve_entity_config(&state.assets, map_id, cfg_id)
    {
        if let Some(rc) = &resolved.components.RewardComponent {
            reward_id = rc.RewardId.unwrap_or(0);
        }
        if vision_id <= 0
            && let Some(vc) = &resolved.components.VisionCaptureComponent
        {
            vision_id = vc.VisionCaptureId.unwrap_or(0);
        }
        if let Some(tb) = &resolved.components.TreasureBoxComponent {
            tb_type = tb.TypeId.unwrap_or(0);
        }
    }

    let calabash_lvl = if is_capture {
        condition::current_calabash_level(
            &state.assets,
            &state.player_components.basic,
            &state.player_components.echo,
        )
    } else {
        0
    };
    {
        let mut rctx = state.reward_context();
        if is_capture {
            let _ = reward::grant_echo_capture_only(&mut rctx, vision_id, calabash_lvl)
                .map_err(|e| e.to_string())?;
        } else if tb_type > 0 {
            let _ = reward::grant_treasure_box_reward(
                &mut rctx,
                tb_type,
                reward_id,
                reward::CHEST_REWARD_REASON,
            )
            .map_err(|e| e.to_string())?;
        } else if reward_id > 0 {
            let res = reward::grant_drop_package(&mut rctx, reward_id, 1)
                .map_err(|e| e.to_string())?;
            if res.granted_count == 0 {
                reward::grant_items(
                    &mut rctx,
                    0,
                    true,
                    &[RewardItem {
                        item_id: 2,
                        count: 150,
                    }],
                    1,
                )
                .map_err(|e| e.to_string())?;
            }
        } else {
            reward::grant_items(
                &mut rctx,
                0,
                true,
                &[RewardItem {
                    item_id: 2,
                    count: 150,
                }],
                1,
            )
            .map_err(|e| e.to_string())?;
        }
    }

    if let Some(scene) = state.scene.as_mut()
        && scene.net_id_map.contains_key(&net_id)
    {
        if is_capture {
            // Keep capture phantom entity valid until CaptureBatchEntityResponse / CaptureEntityResponse
            // arrives so client ExecuteCapture() plays the gourd absorb animation cleanly (~3s).
            scene.queue_entity_removal_at(
                net_id,
                sonoro_gamesv_logic::scene::now_millis() + 3500,
                sonoro_proto::enums::ERemoveEntityType::RemoveTypeCapture,
            );
        } else {
            let eff_type = quest_actions::effective_remove_entity_type(
                &state.assets,
                scene,
                net_id,
                sonoro_proto::enums::ERemoveEntityType::RemoveTypeNormal,
            );
            scene.remove(&state.fs, net_id).map_err(|e| e.to_string())?;
            out_removes.push(EntityRemoveInfo {
                EntityId: net_id,
                Type: Some(eff_type),
            });
        }
    }
    Ok(cfg_id.clamp(0, i64::from(i32::MAX)) as i32)
}

pub fn handle_hook_lock_batch_collect_request(
    state: &mut State,
    req: HookLockBatchCollectRequest,
) -> Result<HookLockBatchCollectResponse, String> {
    let mut success_cfgs = Vec::new();
    let mut remove_infos = Vec::new();
    let mut dirty = false;

    if !req.BatchIds.is_empty() {
        for bid in req.BatchIds {
            let key = format!("hook_collect:{bid}");
            if state.player_components.progress.info.has_claim(&key) {
                continue;
            }
            let cfg32 =
                resolve_and_grant_entity_collect_or_capture(state, false, bid, &mut remove_infos)?;
            state.player_components.progress.info.mark_claim(&key);
            dirty = true;
            success_cfgs.push(cfg32);
        }
    } else if req.EntityId > 0 {
        let key = format!("hook_collect:{}", req.EntityId);
        if !state.player_components.progress.info.has_claim(&key) {
            let cfg32 = resolve_and_grant_entity_collect_or_capture(
                state,
                false,
                req.EntityId,
                &mut remove_infos,
            )?;
            state.player_components.progress.info.mark_claim(&key);
            dirty = true;
            success_cfgs.push(cfg32);
        }
    }
    if dirty {
        state.dirty_saves.mark_progress_dirty();
    }
    let remove_infos = if let Some(scene) = state.scene.as_mut() {
        scene.filter_client_entity_removes(remove_infos)
    } else {
        remove_infos
    };
    if !remove_infos.is_empty() {
        let _ = state.conn.push_msg(
            EntityRemoveNotify::MSG_ID,
            &EntityRemoveNotify {
                IsRemove: true,
                RemoveInfos: remove_infos,
            },
        );
    }
    if dirty {
        flush_quest_condition_changed(state);
    }
    let main_cfg = state
        .scene
        .as_ref()
        .and_then(|s| {
            s.find_config_id_by_net_id(req.EntityId).or_else(|| {
                state
                    .assets
                    .find_level_entity(s.instance_id, req.EntityId)
                    .map(|_| req.EntityId.clamp(0, i64::from(i32::MAX)) as i32)
            })
        })
        .unwrap_or(0);
    Ok(HookLockBatchCollectResponse {
        ErrorCode: Some(ErrorCode::Success),
        EntityConfigId: main_cfg,
        SuccessConfigIds: success_cfgs,
    })
}

pub fn handle_connector_can_connect_request(
    state: &mut State,
    req: ConnectorCanConnectRequest,
) -> Result<ConnectorCanConnectResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("connector:can:{}", req.EntityId),
        i64::from(req.IsEnter),
    )
    .map_err(|e| e.to_string())?;
    if let Some(scene) = state.scene.as_mut()
        && let Some(&idx) = scene.net_id_map.get(&req.EntityId)
    {
        scene.entities[idx].world_item.connector_initiated = Some(req.IsEnter);
    }
    flush_quest_condition_changed(state);
    Ok(ConnectorCanConnectResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

fn extract_connector_target_state(
    cc: &sonoro_gamesv_data::tables::entity_components::extra::ConnectorComponent,
    key: &str,
) -> Option<String> {
    let lt = cc.LogicType.as_ref()?;
    lt.get(key)
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            lt.get("Receiver")
                .and_then(|r| r.get(key))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
        })
        .map(ToString::to_string)
}

pub fn handle_connector_connect_entity_request(
    state: &mut State,
    req: ConnectorConnectEntityRequest,
) -> Result<ConnectorConnectEntityResponse, String> {
    if let Some(ci) = req.ConnectEntityInfo {
        let (src_cfg, map_id) = match state.scene.as_ref() {
            Some(sc) => (
                sc.find_config_id_by_net_id(ci.SrcEntityId)
                    .or_else(|| i32::try_from(ci.SrcEntityId).ok())
                    .unwrap_or(0),
                state.assets.resolve_map_config_id(sc.instance_id),
            ),
            None => (i32::try_from(ci.SrcEntityId).unwrap_or(0), 8),
        };
        if let Some(sc) = state.scene.as_mut() {
            let src_net = if sc.net_id_map.contains_key(&ci.SrcEntityId) {
                Some(ci.SrcEntityId)
            } else {
                (src_cfg > 0)
                    .then(|| sc.find_entity_net_id_by_config_id(src_cfg))
                    .flatten()
            };
            if let Some(nid) = src_net
                && let Some(st) = sc.entity_mut(nid)
            {
                st.world_item.connector_initiated = Some(ci.IsConnect);
            }
        }
        let state_key = if ci.IsConnect {
            "ConnectedState"
        } else {
            "DisconnectedState"
        };
        let mut target_changes: Vec<(i32, String)> = Vec::new();
        for tgt in &ci.TargetEntityInfos {
            let target_cfg = state
                .scene
                .as_ref()
                .and_then(|sc| sc.find_config_id_by_net_id(tgt.TargetId))
                .or_else(|| i32::try_from(tgt.TargetId).ok())
                .unwrap_or(0);
            if target_cfg <= 0 {
                continue;
            }
            if src_cfg > 0 {
                state.player_components.progress.info.set_key_int(
                    &format!("connector:conn:{src_cfg}:{target_cfg}"),
                    i64::from(ci.IsConnect),
                );
            }
            if let Some(resolved) =
                level_play::resolve_entity_config(&state.assets, map_id, i64::from(target_cfg))
            {
                let (ent_c, tpl_c) = resolved
                    .components
                    .find_extra_entry_pair(ExtraKind::ConnectorComponent);
                let ent_cc = ent_c.and_then(|e| match e {
                    ExtraEntry::ConnectorComponent(c) => Some(c),
                    _ => None,
                });
                let tpl_cc = tpl_c.and_then(|e| match e {
                    ExtraEntry::ConnectorComponent(c) => Some(c),
                    _ => None,
                });
                let disabled = ent_cc
                    .and_then(|c| c.Disabled)
                    .or_else(|| tpl_cc.and_then(|c| c.Disabled));
                if disabled != Some(true)
                    && let Some(st) = ent_cc
                        .and_then(|c| extract_connector_target_state(c, state_key))
                        .or_else(|| tpl_cc.and_then(|c| extract_connector_target_state(c, state_key)))
                {
                    target_changes.push((target_cfg, st));
                }
            }
        }
        pb_kv::persist_claim(&mut state.dirty_saves,
            &mut state.player_components.progress,
            &format!("connector:link:{}", ci.SrcEntityId),
        )
        .map_err(|e| e.to_string())?;
        let _ = state.conn.push_msg(
            ConnectorConnectEntityNotify::MSG_ID,
            &ConnectorConnectEntityNotify {
                ConnectEntityInfos: vec![ci],
            },
        );
        let mut events = EventQueue::new();
        {
            let mut qctx = state.quest_context(&mut events);
            let mut cbs = quest_engine::action_callbacks();
            for (tcid, st) in &target_changes {
                cbs.self_entity_config_id = *tcid;
                let _ = quest_actions::apply_entity_state_change(&mut qctx, &cbs, *tcid, st);
            }
            let _ = quest_engine::on_condition_state_changed(&mut qctx);
        }
        drain_event_queue_best_effort(&mut events, state);
    }
    Ok(ConnectorConnectEntityResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

fn clear_controlled_foundation_link(state: &mut State, item_cfg_id: i32) -> i32 {
    if item_cfg_id <= 0 {
        return 0;
    }
    let k = format!("controlled_foundation:{item_cfg_id}");
    let info = &mut state.player_components.progress.info;
    let fid = info.get_key_int(&k) as i32;
    if fid > 0 {
        info.set_key_int(&k, 0);
        info.set_key_int(&format!("foundation_match:{fid}"), 0);
    }
    fid
}

fn discharge_controlled_foundation(state: &mut State, foundation_cfg_id: i32, item_cfg_id: i32) {
    if foundation_cfg_id <= 0 || item_cfg_id <= 0 {
        return;
    }
    let inst_id = state.scene.as_ref().map_or(8, |s| s.instance_id);
    let map_id = state.assets.resolve_map_config_id(inst_id);
    let _ = state.conn.push_msg(
        sonoro_proto::pb::BeControlledPosInFoundationNotify::MSG_ID,
        &sonoro_proto::pb::BeControlledPosInFoundationNotify {
            FoundationEntityId: 0,
            BeControlledEntityId: i64::from(item_cfg_id),
            InstId: inst_id,
            MatchIndex: -1,
        },
    );
    let matched = super::events_misc::resolve_foundation_match(
        state,
        map_id,
        foundation_cfg_id,
        item_cfg_id,
        ExtraKind::ItemFoundation2,
        false,
    );
    state
        .player_components
        .progress
        .info
        .set_key_int(&format!("controlled_foundation_match_idx:{item_cfg_id}"), 0);
    super::events_misc::apply_foundation_match_callbacks(
        state,
        foundation_cfg_id,
        item_cfg_id,
        &matched,
    );
}

pub fn handle_be_controlled_request(
    state: &mut State,
    req: BeControlledRequest,
) -> Result<BeControlledResponse, String> {
    let ctrl_val = i64::from(req.IsControl);
    state
        .player_components
        .progress
        .info
        .set_key_int(&format!("be_ctrl:active:{}", req.EntityId), ctrl_val);
    let mut item_cfg_id = i32::try_from(req.EntityId).unwrap_or(0);
    if let Some(scene) = state.scene.as_mut() {
        if let Some(cfg_id) = scene.find_config_id_by_net_id(req.EntityId) {
            item_cfg_id = cfg_id;
            state
                .player_components
                .progress
                .info
                .set_key_int(&format!("be_ctrl:active:{cfg_id}"), ctrl_val);
        }
        let cur_role_nid = scene.current_role_entity_id();
        if let Some(&idx) = scene.net_id_map.get(&req.EntityId) {
            scene.entities[idx].world_item.be_controlled_player_id =
                req.IsControl.then_some(cur_role_nid);
            if req.IsControl {
                scene.entities[idx].world_item.be_controlled_relation_id = 0;
                scene.entities[idx].world_item.be_controlled_match_index = 0;
            }
        }
    }
    let linked_foundation = if req.IsControl {
        clear_controlled_foundation_link(state, item_cfg_id)
    } else {
        0
    };
    state.dirty_saves.mark_progress_dirty();
    if req.IsControl {
        super::map::detach_entity_from_scene_ranges(state, req.EntityId)?;
    }
    if linked_foundation > 0 {
        discharge_controlled_foundation(state, linked_foundation, item_cfg_id);
        state.dirty_saves.mark_progress_dirty();
    }
    flush_quest_condition_changed(state);
    Ok(BeControlledResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_be_controlled_show_request(
    state: &mut State,
    req: BeControlledShowRequest,
) -> Result<BeControlledShowResponse, String> {
    let show_val = i64::from(req.IsShow);
    state
        .player_components
        .progress
        .info
        .set_key_int(&format!("be_ctrl:show:{}", req.EntityId), show_val);
    if let Some(scene) = state.scene.as_mut() {
        if let Some(cfg_id) = scene.find_config_id_by_net_id(req.EntityId) {
            state
                .player_components
                .progress
                .info
                .set_key_int(&format!("be_ctrl:show:{cfg_id}"), show_val);
        }
        if let Some(&idx) = scene.net_id_map.get(&req.EntityId) {
            scene.entities[idx].world_item.be_controlled_show = req.IsShow;
        }
    }
    state.dirty_saves.mark_progress_dirty();
    flush_quest_condition_changed(state);
    Ok(BeControlledShowResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_be_controlled_entity_hover_request(
    state: &mut State,
    req: BeControlledEntityHoverRequest,
) -> Result<BeControlledEntityHoverResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("be_ctrl:hover:{}", req.EntityId),
    )
    .map_err(|e| e.to_string())?;
    Ok(BeControlledEntityHoverResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_entity_time_flow_push(
    state: &mut State,
    push: EntityTimeFlowPush,
) -> Result<(), String> {
    if push.TimeDilation.is_finite() {
        let milli = (push.TimeDilation.clamp(-1000.0, 1000.0) * 1000.0) as i64;
        pb_kv::persist_int(&mut state.dirty_saves,
            &mut state.player_components.progress,
            &format!("ent:time_flow:{}", push.EntityId),
            milli,
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn handle_scene_mode_change_finish_request(
    state: &mut State,
    _req: SceneModeChangeFinishRequest,
) -> Result<SceneModeChangeFinishResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        "scene:mode_fin:1",
    )
    .map_err(|e| e.to_string())?;
    Ok(SceneModeChangeFinishResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

fn tele_control2_destroy_triggers(state: &State, inst_id: i32, cfg_id: i32, is_let_go: bool) -> bool {
    let Some(lcfg) = state.assets.find_level_entity(inst_id, i64::from(cfg_id)) else {
        return false;
    };
    let mut merged = lcfg.ComponentsData.clone();
    if let Some(tpl) = state.assets.find_template_config(&lcfg.BlueprintType) {
        tpl.ComponentsData.merge_into(&mut merged);
    }
    let Some(tc2) = merged.TeleControl2.as_ref() else {
        return false;
    };
    if tc2.Disabled.unwrap_or(false) {
        return false;
    }
    let Some(conds) = tc2
        .DestroyCfg
        .as_ref()
        .and_then(|d| d.get("Conditions"))
        .and_then(Value::as_array)
    else {
        return false;
    };
    let wanted = if is_let_go { "LetGo" } else { "Throw" };
    conds.iter().any(|c| {
        let ty_ok = c
            .get("Type")
            .and_then(Value::as_str)
            .is_some_and(|t| t == wanted);
        let delay = c.get("DelayTime").and_then(Value::as_f64).unwrap_or(0.0);
        ty_ok && delay <= 0.0
    })
}

pub fn handle_be_controlled_throw_request(
    state: &mut State,
    req: BeControlledThrowRequest,
) -> Result<BeControlledThrowResponse, String> {
    let control_state = req.ControlState.unwrap_or(EControlState::LetGo);
    let is_let_go = control_state == EControlState::LetGo;
    let bb_state = match control_state {
        EControlState::LetGo => 11,
        EControlState::LockBaseThrowing => 7,
        EControlState::LockEntityThrowing => 8,
        EControlState::FreeThrowing => 6,
    };
    let mut item_cfg_id = i32::try_from(req.EntityId).unwrap_or(0);
    let mut inst_id = 8i32;

    if let Some(scene) = state.scene.as_mut() {
        inst_id = scene.instance_id;
        if let Some(cfg_id) = scene.find_config_id_by_net_id(req.EntityId) {
            item_cfg_id = cfg_id;
        }
        if let Some(&idx) = scene.net_id_map.get(&req.EntityId) {
            scene.entities[idx].world_item.be_controlled_player_id = None;
            scene.entities[idx].world_item.be_controlled_relation_id = 0;
            scene.entities[idx].world_item.be_controlled_match_index = 0;
            let mut sc_item = scene.entities[idx]
                .world_item
                .scene_item
                .unwrap_or(SceneItemComponent {
                    pos_sender: scene.player_id,
                    manipulatable_state: None,
                });
            sc_item.manipulatable_state = Some(bb_state);
            scene.entities[idx].world_item.scene_item = Some(sc_item);
        }
    }

    let discharged_foundation;
    {
        let info = &mut state.player_components.progress.info;
        info.set_key_int(&format!("be_ctrl:throw:{}", req.EntityId), i64::from(req.ThrowType));
        info.set_key_int(&format!("be_ctrl:active:{}", req.EntityId), 0);
        if item_cfg_id > 0 {
            info.set_key_int(&format!("be_ctrl:active:{item_cfg_id}"), 0);
            info.set_key_int(&format!("item_bb:{item_cfg_id}:0"), i64::from(bb_state));
        }
        discharged_foundation = clear_controlled_foundation_link(state, item_cfg_id);
    }

    let should_destroy =
        item_cfg_id > 0 && tele_control2_destroy_triggers(state, inst_id, item_cfg_id, is_let_go);
    if should_destroy {
        super::map::detach_entity_from_scene_ranges(state, req.EntityId)?;
        if let Some(scene) = state.scene.as_mut() {
            let mut cpack = Vec::new();
            if scene.set_entity_visibility(req.EntityId, false, &mut cpack) && !cpack.is_empty() {
                let _ = state.conn.push_msg(
                    sonoro_proto::pb::CombatReceivePackNotify::MSG_ID,
                    &sonoro_proto::pb::CombatReceivePackNotify { Data: cpack },
                );
            }
        }
        state
            .player_components
            .progress
            .info
            .mark_claim(&format!("be_ctrl:destroy:{}", req.EntityId));
        if item_cfg_id > 0 {
            state
                .player_components
                .progress
                .info
                .mark_claim(&format!("be_ctrl:destroy:{item_cfg_id}"));
        }
    }

    state.dirty_saves.mark_progress_dirty();
    if discharged_foundation > 0 && item_cfg_id > 0 {
        discharge_controlled_foundation(state, discharged_foundation, item_cfg_id);
        state.dirty_saves.mark_progress_dirty();
    }
    if should_destroy {
        let mut events = EventQueue::new();
        {
            let mut qctx = state.quest_context(&mut events);
            let _ = world_controllers::tick_world_controllers(&mut qctx);
            let _ = quest_engine::on_condition_state_changed(&mut qctx);
        }
        drain_event_queue_best_effort(&mut events, state);
    } else {
        flush_quest_condition_changed(state);
    }
    Ok(BeControlledThrowResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_be_controlled_destroy_request(
    state: &mut State,
    req: BeControlledDestroyRequest,
) -> Result<BeControlledDestroyResponse, String> {
    super::map::detach_entity_from_scene_ranges(state, req.EntityId)?;
    let Some((scene_instance_id, cfg_id)) = state.scene.as_mut().and_then(|scene| {
        if !scene.net_id_map.contains_key(&req.EntityId) {
            return None;
        }
        let instance_id = scene.instance_id;
        let cfg_id = scene.find_config_id_by_net_id(req.EntityId).unwrap_or(0);
        let _ = scene.remove(&state.fs, req.EntityId);
        Some((instance_id, cfg_id))
    }) else {
        return Ok(BeControlledDestroyResponse {
            ErrorCode: Some(ErrorCode::Success),
        });
    };

    let remove_infos = if let Some(scene) = state.scene.as_mut() {
        scene.filter_client_entity_removes(vec![EntityRemoveInfo {
            EntityId: req.EntityId,
            ..Default::default()
        }])
    } else {
        vec![EntityRemoveInfo {
            EntityId: req.EntityId,
            ..Default::default()
        }]
    };
    if !remove_infos.is_empty() {
        let _ = state.conn.push_msg(
            EntityRemoveNotify::MSG_ID,
            &EntityRemoveNotify {
                IsRemove: true,
                RemoveInfos: remove_infos,
            },
        );
    }
    let _ = state
        .player_components
        .progress
        .info
        .mark_claim(&format!("be_ctrl:destroy:{}", req.EntityId));
    let discharged_foundation = if cfg_id > 0 {
        let multi_map = quest_actions::is_multi_map_entity(&state.assets, i64::from(cfg_id));
        state
            .player_components
            .quest
            .info
            .set_entity_hidden_in_map(scene_instance_id, cfg_id, multi_map);
        let _ = state
            .player_components
            .progress
            .info
            .mark_claim(&format!("be_ctrl:destroy:{cfg_id}"));
        clear_controlled_foundation_link(state, cfg_id)
    } else {
        0
    };
    if discharged_foundation > 0 && cfg_id > 0 {
        discharge_controlled_foundation(state, discharged_foundation, cfg_id);
    }
    state.dirty_saves.mark_quest_dirty();
    state.dirty_saves.mark_progress_dirty();
    let mut events = EventQueue::new();
    {
        let mut qctx = state.quest_context(&mut events);
        let _ = world_controllers::tick_world_controllers(&mut qctx);
        let _ = quest_engine::on_condition_state_changed(&mut qctx);
    }
    drain_event_queue_best_effort(&mut events, state);
    Ok(BeControlledDestroyResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_combine_entities_request(
    state: &mut State,
    req: CombineEntitiesRequest,
) -> Result<CombineEntitiesResponse, String> {
    if let Some(scene) = state.scene.as_mut()
        && let Some(info) = req.CombinePartInfo
        && let (Some(pos), Some(rot)) = (info.OffsetPos, info.OffsetRotate)
    {
        scene
            .register_combine_relation(
                info.CombinerEntityId,
                sonoro_gamesv_logic::scene::CombineRelation {
                    target_entity_id: req.TargetEntity,
                    part_index: info.PartId,
                    position: pos,
                    rotation: rot,
                },
            )
            .map_err(str::to_string)?;
    }
    Ok(CombineEntitiesResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_dissolve_combine_relation_request(
    state: &mut State,
    req: DissolveCombineRelationRequest,
) -> Result<DissolveCombineRelationResponse, String> {
    let detached = if let Some(scene) = state.scene.as_mut() {
        if scene
            .detach_combine_relation(req.EntityA, req.EntityB)
            .is_some()
        {
            scene.signal_fsm_dissolve_combine(req.EntityA);
            Some(sonoro_gamesv_logic::scene::CombineDetach {
                combine_entity_id: req.EntityA,
                target_entity_id: req.EntityB,
            })
        } else if scene
            .detach_combine_relation(req.EntityB, req.EntityA)
            .is_some()
        {
            scene.signal_fsm_dissolve_combine(req.EntityB);
            Some(sonoro_gamesv_logic::scene::CombineDetach {
                combine_entity_id: req.EntityB,
                target_entity_id: req.EntityA,
            })
        } else {
            None
        }
    } else {
        None
    };
    if let Some(detach) = detached {
        let notify = CombatReceivePackNotify {
            Data: vec![Scene::remove_combine_notify(detach)],
        };
        let _ = state
            .conn
            .push_msg(CombatReceivePackNotify::MSG_ID, &notify);
        if let Some(coop) = state.coop_service.as_ref() {
            coop.broadcast_room_except(
                state.player_id,
                CombatReceivePackNotify::MSG_ID,
                &notify,
            );
        }
    }
    Ok(DissolveCombineRelationResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_attach_entity_request(
    state: &mut State,
    req: AttachEntityRequest,
) -> Result<AttachEntityResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("attach_ent:{}", req.EntityId),
    )
    .map_err(|e| e.to_string())?;
    if let Some(pos) = &req.RelatePos
        && finite_vec3([pos.X, pos.Y, pos.Z])
    {
        let rot = req.RelateRot.clone().unwrap_or_default();
        if finite_vec3([rot.Roll, rot.Pitch, rot.Yaw]) {
            let rel_pos = [pos.X, pos.Y, pos.Z];
            let rel_rot = [rot.Roll, rot.Pitch, rot.Yaw];
            let attach_cfg_id = req
                .AttachEntity
                .as_ref()
                .map_or(0, |a| a.TargetConfigId);
            let attach_actor = req
                .AttachEntity
                .as_ref()
                .map(|a| a.Actor.clone())
                .unwrap_or_default();
            let parent_pose = if attach_cfg_id > 0
                && let Some(scene) = state.scene.as_ref()
            {
                let parent_net = scene
                    .find_entity_net_id_by_config_id(attach_cfg_id)
                    .or_else(|| {
                        let cid = i64::from(attach_cfg_id);
                        scene.entity(cid).map(|_| cid)
                    });
                if let Some(pnid) = parent_net
                    && let Some(ppos) = scene.entity(pnid).and_then(|e| e.position)
                {
                    Some((ppos.location, ppos.rotation))
                } else {
                    state
                        .assets
                        .find_level_entity(scene.instance_id, i64::from(attach_cfg_id))
                        .and_then(|cfg| {
                            Some((entity_world_pos(&cfg)?, entity_world_rot(&cfg)))
                        })
                }
            } else {
                None
            };
            if let Some(scene) = state.scene.as_mut()
                && let Some(st) = scene.entity_mut(req.EntityId)
            {
                st.world_item.dyn_attach = Some(sonoro_proto::pb::DynAttachComponentPb {
                    PbDynAttachEntityConfigId: attach_cfg_id,
                    PbDynAttachEntityActorKey: attach_actor,
                    Pos: Some(pos.clone()),
                    Rot: Some(rot.clone()),
                    PbDynAttachRefActorKey: req.AttachPath.clone(),
                });
            }
            let (world_pos, world_rot) = if let Some((ppos, prot)) = parent_pose {
                let off = gravity::rotate_local_offset_ue(rel_pos, prot);
                let qp = gravity::euler_to_quat_ue(prot);
                let qr = gravity::euler_to_quat_ue(rel_rot);
                let weuler = gravity::quat_to_euler_ue(gravity::quat_mul(qp, qr));
                (
                    [ppos[0] + off[0], ppos[1] + off[1], ppos[2] + off[2]],
                    Rotator {
                        Roll: weuler[0],
                        Pitch: weuler[1],
                        Yaw: weuler[2],
                    },
                )
            } else {
                (rel_pos, rot)
            };
            let _ =
                persist_world_entity_transform(state, req.EntityId, world_pos, Some(world_rot))?;
        }
    }
    let _ = state.conn.push_msg(
        sonoro_proto::pb::EntityAttachChangeNotify::MSG_ID,
        &sonoro_proto::pb::EntityAttachChangeNotify {
            AttachPath: req.AttachPath,
            AttachEntity: req.AttachEntity,
            RelateRot: req.RelateRot,
            TargetType: req.TargetType,
            RelatePos: req.RelatePos,
            EntityId: req.EntityId,
        },
    );
    flush_quest_condition_changed(state);
    Ok(AttachEntityResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_hold_hand_request(
    state: &mut State,
    req: HoldHandRequest,
) -> Result<HoldHandResponse, String> {
    let hold_val = i64::from(req.IsHold);
    state
        .player_components
        .progress
        .info
        .set_key_int(&format!("hold_hand:{}", req.EntityId), hold_val);
    if let Some(scene) = state.scene.as_mut() {
        let role_id = scene.current_role_entity_id();
        if role_id > 0 {
            state
                .player_components
                .progress
                .info
                .set_key_int(&format!("hold_hand:{role_id}"), hold_val);
            if let Some(&ridx) = scene.net_id_map.get(&role_id) {
                scene.entities[ridx].world_item.hold_hand_target_id =
                    req.IsHold.then_some(req.TargetEntityId);
                scene.entities[ridx].world_item.hold_hand_type = req.HandType;
            }
        }
    }
    state.dirty_saves.mark_progress_dirty();
    if !req.IsHold {
        let _ = state.conn.push_msg(
            StopHoldHandNotify::MSG_ID,
            &StopHoldHandNotify {
                EntityId: req.EntityId,
                ActionType: req.ActionType,
                TargetEntityId: req.TargetEntityId,
            },
        );
    }
    flush_quest_condition_changed(state);
    Ok(HoldHandResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_sit_chair_request(
    state: &mut State,
    req: SitChairRequest,
) -> Result<SitChairResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("sit_chair:{}", req.EntityId),
        i64::from(req.IsSitDown),
    )
    .map_err(|e| e.to_string())?;
    let (chair_pos, cfg_id) = {
        let sc_opt = state.scene.as_ref();
        let cfg = sc_opt
            .and_then(|s| s.find_config_id_by_net_id(req.EntityId))
            .or_else(|| i32::try_from(req.EntityId).ok().filter(|&id| id > 0));
        let pos = if req.IsSitDown
            && let Some(scene) = sc_opt
            && let Some(&idx) = scene.net_id_map.get(&req.EntityId)
        {
            scene.entities[idx].position
        } else {
            None
        };
        (pos, cfg)
    };
    {
        let mut events = EventQueue::new();
        {
            let mut qctx = state.quest_context(&mut events);
            if let Some(pos) = chair_pos {
                let _ = quest_actions::update_player_scene_state(&mut qctx, pos.location, Some(pos.rotation));
            }
            if let Some(cid) = cfg_id {
                let cbs = quest_engine::action_callbacks();
                let st = if req.IsSitDown {
                    "关卡.Common.状态.场景物件交互中"
                } else {
                    "关卡.Common.状态.常态"
                };
                let _ = quest_actions::apply_entity_state_change(&mut qctx, &cbs, cid, st);
            }
        }
        drain_event_queue_best_effort(&mut events, state);
    }
    flush_quest_condition_changed(state);
    Ok(SitChairResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

fn find_sneak_duration_secs(
    assets: &sonoro_gamesv_data::Assets,
    owner_id: i32,
    node_id: i32,
    prefer_lp: bool,
) -> (f64, bool) {
    if !prefer_lp
        && owner_id > 0
        && let Ok(nodes) = assets.quest_nodes.get_owner_nodes(owner_id)
        && let Some(secs) = nodes
            .iter()
            .filter(|n| n.id == node_id || node_id <= 0)
            .find_map(|n| {
                n.data
                    .get("FailedCondition")
                    .and_then(|fc| fc.get("SneakPlayCondition"))
                    .and_then(|sp| sp.get("Time"))
                    .and_then(|t| t.as_f64())
            })
    {
        return (secs.max(1.0), false);
    }
    if owner_id > 0
        && let Ok(nodes) = assets.level_play_nodes.get_owner_nodes(owner_id)
        && let Some(secs) = nodes
            .iter()
            .filter(|n| n.id == node_id || node_id <= 0)
            .find_map(|n| {
                n.data
                    .get("FailedCondition")
                    .and_then(|fc| fc.get("SneakPlayCondition"))
                    .and_then(|sp| sp.get("Time"))
                    .and_then(|t| t.as_f64())
            })
    {
        return (secs.max(1.0), true);
    }
    (10.0, false)
}

pub fn handle_sneak_request(state: &mut State, req: SneakRequest) -> Result<SneakResponse, String> {
    let now_ms = sonoro_gamesv_logic::scene::now_millis();
    let (is_lp_inc, _) =
        sonoro_gamesv_logic::helpers::quest_types::decode_tree_inc_id(req.TreeIncId);
    let (secs, detected_lp) =
        find_sneak_duration_secs(&state.assets, req.TreeOwnerId, req.NodeId, is_lp_inc);
    let is_lp = is_lp_inc || detected_lp;
    let end_time_ms = if req.IsStart {
        now_ms.saturating_add((secs * 1000.0).round() as i64)
    } else {
        0
    };
    if let Some(scene) = state.scene.as_mut() {
        if req.IsStart {
            scene.active_sneak_id = req.NodeId.max(1);
            scene.active_sneak_owner_id = req.TreeOwnerId;
            scene.active_sneak_inc_id = req.TreeIncId;
            scene.active_sneak_due_ms = end_time_ms;
            if req.TreeOwnerId > 0 && req.NodeId > 0 {
                let entry =
                    sonoro_gamesv_logic::schedulers::quest_timer_queue::QuestTimerEntry {
                        quest_id: req.TreeOwnerId,
                        node_id: req.NodeId,
                        due_ms: end_time_ms,
                    };
                if is_lp {
                    scene.lp_fail_timers.upsert(entry);
                } else {
                    scene.fail_timers.upsert(entry);
                }
            }
        } else {
            scene.active_sneak_id = 0;
            scene.active_sneak_due_ms = 0;
            if req.TreeOwnerId > 0 {
                scene.fail_timers.cancel(req.TreeOwnerId, req.NodeId);
                scene.lp_fail_timers.cancel(req.TreeOwnerId, req.NodeId);
            }
        }
    }
    let _ = state.conn.push_msg(
        sonoro_proto::pb::SneakNotify::MSG_ID,
        &sonoro_proto::pb::SneakNotify {
            TreeOwnerId: req.TreeOwnerId,
            NodeId: req.NodeId,
            EndTime: end_time_ms,
            TreeIncId: req.TreeIncId,
        },
    );
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("sneak:node:{}", req.NodeId),
        i64::from(req.IsStart),
    )
    .map_err(|e| e.to_string())?;
    flush_quest_condition_changed(state);
    Ok(SneakResponse {
        ErrorId: Some(ErrorCode::Success),
    })
}

pub fn handle_sneak_finish_request(
    state: &mut State,
    req: SneakFinishRequest,
) -> Result<SneakFinishResponse, String> {
        let ft = req.FinishType.unwrap_or(SneakFinishType::SneakSuccess);
    let mut owner_id = 0;
    let node_id;
    let mut sneak_inc_id = 0i64;
    if let Some(scene) = state.scene.as_mut() {
        owner_id = scene.active_sneak_owner_id;
        node_id = scene.active_sneak_id;
        sneak_inc_id = scene.active_sneak_inc_id;
        if req.SneakId > 0
            && ft == SneakFinishType::SneakSuccess
            && scene.finished_sneak_nodes.contains(&(owner_id, req.SneakId))
        {
            return Ok(SneakFinishResponse {
                ErrorCode: Some(ErrorCode::ErrSneakFinishRepeat),
            });
        }
        if req.SneakId > 0 && ft == SneakFinishType::SneakSuccess {
            scene.finished_sneak_nodes.insert((owner_id, req.SneakId));
        }
        scene.active_sneak_id = 0;
        scene.active_sneak_due_ms = 0;
        if owner_id > 0 && node_id > 0 {
            scene.fail_timers.cancel(owner_id, node_id);
            scene.lp_fail_timers.cancel(owner_id, node_id);
        }
    }
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("sneak:finish:{}", req.SneakId),
        i64::from(ft.to_i32()),
    )
    .map_err(|e| e.to_string())?;
    let mut events = EventQueue::new();
    {
        let mut qctx = state.quest_context(&mut events);
        if ft == SneakFinishType::SneakFail {
            let _ = quest_engine::on_sneak_failed(&mut qctx, owner_id, sneak_inc_id);
        } else {
            let _ = quest_engine::on_condition_state_changed(&mut qctx);
        }
    }
    drain_event_queue_best_effort(&mut events, state);
    Ok(SneakFinishResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_sneak_time_request(
    state: &mut State,
    req: SneakTimeRequest,
) -> Result<SneakTimeResponse, String> {
    if let Some(scene) = state.scene.as_mut() {
        scene.active_sneak_owner_id = req.TreeOwnerId;
        scene.active_sneak_inc_id = req.TreeIncId;
        scene.finished_sneak_nodes.retain(|&(o, _)| o != req.TreeOwnerId);
    }
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("sneak:time:{}", req.TreeIncId),
    )
    .map_err(|e| e.to_string())?;
    Ok(SneakTimeResponse {
        ErrorId: Some(ErrorCode::Success),
    })
}

pub fn handle_timeline_trace_start_request(
    state: &mut State,
    req: TimelineTraceStartRequest,
) -> Result<TimelineTraceStartResponse, String> {
    let mut entity_ids = Vec::new();
    let mut cp_count = 0usize;
    let map_id = state.scene.as_ref().map(|s| s.instance_id).unwrap_or(8);
    let cfg_id = state
        .scene
        .as_ref()
        .and_then(|s| s.find_config_id_by_net_id(req.EntityId).map(i64::from))
        .unwrap_or(req.EntityId);
    if let Some(resolved) = level_play::resolve_entity_config(&state.assets, map_id, cfg_id) {
        for entry in resolved
            .components
            .extra
            .iter()
            .chain(resolved.components.template_extra.iter())
        {
            if let ExtraEntry::TimelineTrackControlComponent(ttc) = entry
                && !ttc.ControlGroups.is_empty()
            {
                let idx = req.Index.max(0) as usize;
                if let Some(group) = ttc.ControlGroups.get(idx) {
                    for cfg in &group.ControlConfigs {
                        cp_count = cp_count.max(cfg.ControlPoints.len());
                        if let Some(target_cfg_id) = cfg.EntityId
                            && target_cfg_id > 0
                        {
                            let target_net_id = state
                                .scene
                                .as_ref()
                                .and_then(|s| {
                                    i32::try_from(target_cfg_id)
                                        .ok()
                                        .and_then(|cid32| s.find_entity_net_id_by_config_id(cid32))
                                })
                                .unwrap_or(target_cfg_id);
                            entity_ids.push(target_net_id);
                        }
                    }
                }
                break;
            }
        }
    }
    if entity_ids.is_empty() && req.EntityId > 0 {
        entity_ids.push(req.EntityId);
    }
    if cp_count == 0 {
        cp_count = 2;
    }
    let point_datas = (0..cp_count)
        .map(|i| ControlPointData {
            ControlPointIndex: i as i32,
            LeftEnable: i > 0,
            RightEnable: i + 1 < cp_count,
        })
        .collect();
    let info = &mut state.player_components.progress.info;
    let max_cp = (cp_count - 1) as i64;
    let cp_key = format!("timeline_cp:{}", req.EntityId);
    info.set_key_int(&format!("timeline_cp_max:{}", req.EntityId), max_cp);
    info.set_key_int(&format!("timeline_idx:{}", req.EntityId), i64::from(req.Index));
    info.set_key_int(&format!("timeline_cfg:{}", req.EntityId), cfg_id);
    let cur_cp = info.get_key_int(&cp_key).clamp(0, max_cp);
    info.set_key_int(&cp_key, cur_cp);
    if cfg_id > 0 && cfg_id != req.EntityId {
        info.set_key_int(&format!("timeline_cp_max:{cfg_id}"), max_cp);
        info.set_key_int(&format!("timeline_idx:{cfg_id}"), i64::from(req.Index));
        info.set_key_int(&format!("timeline_cp:{cfg_id}"), cur_cp);
    }
    state.dirty_saves.mark_progress_dirty();
    Ok(TimelineTraceStartResponse {
        Index: req.Index,
        ControlPoint: cur_cp as i32,
        EntityIds: entity_ids,
        PointDatas: point_datas,
        Code: Some(ErrorCode::Success),
    })
}

pub fn handle_timeline_trace_control_request(
    state: &mut State,
    req: TimelineTraceControlRequest,
) -> Result<TimelineTraceControlResponse, String> {
    let key = format!("timeline_cp:{}", req.EntityId);
    let max_key = format!("timeline_cp_max:{}", req.EntityId);
    let saved_max = state.player_components.progress.info.get_key_int(&max_key);
    let max_cp = if saved_max > 0 { saved_max } else { 5 };
    let cur = state
        .player_components
        .progress
        .info
        .get_key_int(&key)
        .clamp(0, max_cp);
    if (req.Forward && cur >= max_cp) || (!req.Forward && cur <= 0) {
        return Ok(TimelineTraceControlResponse {
            ControlPoint: cur as i32,
            Code: Some(ErrorCode::ErrTimelineMove),
        });
    }
    let next_cp = if req.Forward { cur + 1 } else { cur - 1 };
    let group_idx = state
        .player_components
        .progress
        .info
        .get_key_int(&format!("timeline_idx:{}", req.EntityId)) as i32;
    let stored_cfg = state
        .player_components
        .progress
        .info
        .get_key_int(&format!("timeline_cfg:{}", req.EntityId));
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &key,
        next_cp,
    )
    .map_err(|e| e.to_string())?;

    let (map_id, player_id, cfg_id) = match state.scene.as_ref() {
        Some(sc) => {
            let cid = sc
                .find_config_id_by_net_id(req.EntityId)
                .map(i64::from)
                .unwrap_or_else(|| if stored_cfg > 0 { stored_cfg } else { req.EntityId });
            (
                state.assets.resolve_map_config_id(sc.instance_id),
                sc.player_id,
                cid,
            )
        }
        None => (8, 0, req.EntityId),
    };
    if cfg_id > 0 && cfg_id != req.EntityId {
        state
            .player_components
            .progress
            .info
            .set_key_int(&format!("timeline_cp:{cfg_id}"), next_cp);
    }
    if let Some(resolved) = (cfg_id > 0)
        .then(|| level_play::resolve_entity_config(&state.assets, map_id, cfg_id))
        .flatten()
        && let Some(ttc) = resolved
            .components
            .extra
            .iter()
            .chain(resolved.components.template_extra.iter())
            .find_map(|e| match e {
                ExtraEntry::TimelineTrackControlComponent(ttc) => Some(ttc),
                _ => None,
            })
        && let Some(scene) = state.scene.as_mut()
        && let Some(storage) = scene.entity_mut(req.EntityId)
    {
        storage.world_item.timeline_track =
            sonoro_gamesv_logic::component::entity::resolve_timeline_track_pb_state(
                ttc,
                Some(&state.player_components.progress.info),
                req.EntityId,
                cfg_id,
            );
    }
    let mut target_state_changes: Vec<(i32, String)> = Vec::new();
    let mut point_events: Vec<(
        i32,
        sonoro_proto::enums::EntityTimelineEventType,
        Vec<serde_json::Value>,
    )> = Vec::new();
    if cfg_id > 0
        && let Some(resolved) = level_play::resolve_entity_config(&state.assets, map_id, cfg_id)
    {
        for entry in resolved
            .components
            .extra
            .iter()
            .chain(resolved.components.template_extra.iter())
        {
            if let ExtraEntry::TimelineTrackControlComponent(ttc) = entry
                && !ttc.ControlGroups.is_empty()
                && let Some(group) = ttc.ControlGroups.get(group_idx.max(0) as usize)
            {
                for cfg in &group.ControlConfigs {
                    if let Some(target_cfg_id) = cfg.EntityId
                        && let Ok(tcid32) = i32::try_from(target_cfg_id)
                        && tcid32 > 0
                        && let Some(cp) = cfg.ControlPoints.get(next_cp as usize)
                        && let Some(st) = &cp.State
                        && !st.is_empty()
                    {
                        target_state_changes.push((tcid32, st.clone()));
                    }
                }
                let collect_actions = |cp_idx: i32, field: &str| -> Vec<serde_json::Value> {
                    group
                        .ControlPointEvents
                        .iter()
                        .filter_map(|v| v.as_object())
                        .find(|o| {
                            o.get("Index").and_then(|x| x.as_i64()) == Some(i64::from(cp_idx))
                        })
                        .and_then(|o| o.get(field).and_then(|x| x.as_array()))
                        .cloned()
                        .unwrap_or_default()
                };
                if req.Forward {
                    let out_acts = collect_actions(cur as i32, "RightOutEventActions");
                    if !out_acts.is_empty() {
                        point_events.push((
                            cur as i32,
                            sonoro_proto::enums::EntityTimelineEventType::RightOut,
                            out_acts,
                        ));
                    }
                    let in_acts = collect_actions(next_cp as i32, "LeftInEventActions");
                    if !in_acts.is_empty() {
                        point_events.push((
                            next_cp as i32,
                            sonoro_proto::enums::EntityTimelineEventType::LeftIn,
                            in_acts,
                        ));
                    }
                } else {
                    let out_acts = collect_actions(cur as i32, "LeftOutEventActions");
                    if !out_acts.is_empty() {
                        point_events.push((
                            cur as i32,
                            sonoro_proto::enums::EntityTimelineEventType::LeftOut,
                            out_acts,
                        ));
                    }
                    let in_acts = collect_actions(next_cp as i32, "RightInEventActions");
                    if !in_acts.is_empty() {
                        point_events.push((
                            next_cp as i32,
                            sonoro_proto::enums::EntityTimelineEventType::RightIn,
                            in_acts,
                        ));
                    }
                }
                break;
            }
        }
    }
    if !target_state_changes.is_empty() || !point_events.is_empty() {
        let mut events = EventQueue::new();
        {
            let mut qctx = state.quest_context(&mut events);
            let mut cbs = quest_engine::action_callbacks();
            let cfg_i32 = i32::try_from(cfg_id).unwrap_or(0);
            cbs.self_entity_config_id = cfg_i32;
            for (tcid32, st) in &target_state_changes {
                let _ = quest_actions::apply_entity_state_change(&mut qctx, &cbs, *tcid32, st);
            }
            for (_, _, actions) in &point_events {
                let _ = quest_actions::execute_state_actions_with_wait(
                    &mut qctx,
                    &mut cbs,
                    0,
                    0,
                    cfg_i32,
                    actions,
                );
            }
            let _ = quest_engine::on_condition_state_changed(&mut qctx);
        }
        drain_event_queue_best_effort(&mut events, state);
    } else {
        flush_quest_condition_changed(state);
    }
    if point_events.is_empty() {
        let inc_id = state
            .scene
            .as_mut()
            .map(|s| s.alloc_action_inc_id())
            .unwrap_or(0);
        let ev_type = if req.Forward {
            sonoro_proto::enums::EntityTimelineEventType::RightOut
        } else {
            sonoro_proto::enums::EntityTimelineEventType::LeftOut
        };
        let _ = state.conn.push_msg(
            ActionNotify::MSG_ID,
            &ActionNotify {
                GameCtx: Some(GameCtxPb {
                    CtxType: Some(GameCtxType::EntityTimelineTrack),
                    CtxInfo: Some(GameCtxPbCtxInfoOneof::EntityTimelineTrack(
                        sonoro_proto::pb::EntityTimelineTrackCtxPb {
                            EntityCtx: Some(EntityCtxPb {
                                ConfigId: i32::try_from(cfg_id).unwrap_or(0),
                                IncId: req.EntityId,
                            }),
                            GroupIndex: group_idx,
                            ControlPoint: cur as i32,
                            EventType: Some(ev_type),
                        },
                    )),
                }),
                TotalCount: 1,
                PlayerId: player_id,
                StartIndex: 0,
                EndIndex: 0,
                NeedFinishReq: false,
                IncId: inc_id,
            },
        );
    } else {
        for (cp_idx, ev_type, actions) in &point_events {
            for (start_idx, end_idx) in quest_actions::collect_client_action_ranges(actions) {
                let inc_id = state
                    .scene
                    .as_mut()
                    .map(|s| s.alloc_action_inc_id())
                    .unwrap_or(0);
                let _ = state.conn.push_msg(
                    ActionNotify::MSG_ID,
                    &ActionNotify {
                        GameCtx: Some(GameCtxPb {
                            CtxType: Some(GameCtxType::EntityTimelineTrack),
                            CtxInfo: Some(GameCtxPbCtxInfoOneof::EntityTimelineTrack(
                                sonoro_proto::pb::EntityTimelineTrackCtxPb {
                                    EntityCtx: Some(EntityCtxPb {
                                        ConfigId: i32::try_from(cfg_id).unwrap_or(0),
                                        IncId: req.EntityId,
                                    }),
                                    GroupIndex: group_idx,
                                    ControlPoint: *cp_idx,
                                    EventType: Some(*ev_type),
                                },
                            )),
                        }),
                        TotalCount: actions.len() as i32,
                        PlayerId: player_id,
                        StartIndex: start_idx as i32,
                        EndIndex: end_idx as i32,
                        NeedFinishReq: false,
                        IncId: inc_id,
                    },
                );
            }
        }
    }
    Ok(TimelineTraceControlResponse {
        ControlPoint: next_cp as i32,
        Code: Some(ErrorCode::Success),
    })
}

pub fn handle_timeline_trace_exit_request(
    state: &mut State,
    req: TimelineTraceExitRequest,
) -> Result<TimelineTraceExitResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("timeline_exit:{}", req.EntityId),
    )
    .map_err(|e| e.to_string())?;
    Ok(TimelineTraceExitResponse {
        Code: Some(ErrorCode::Success),
    })
}

pub fn handle_remote_batch_collect_request(
    state: &mut State,
    req: RemoteBatchCollectRequest,
) -> Result<RemoteBatchCollectResponse, String> {
    let mut collected = Vec::new();
    let mut remove_infos = Vec::new();
    let mut dirty = false;
    for eid in req.EntityIds {
        let key = format!("remote_collect:{eid}");
        if !state.player_components.progress.info.has_claim(&key) {
            let _ =
                resolve_and_grant_entity_collect_or_capture(state, false, eid, &mut remove_infos)?;
            state.player_components.progress.info.mark_claim(&key);
            dirty = true;
        }
        collected.push(eid);
    }
    if dirty {
        state.dirty_saves.mark_progress_dirty();
    }
    let remove_infos = if let Some(scene) = state.scene.as_mut() {
        scene.filter_client_entity_removes(remove_infos)
    } else {
        remove_infos
    };
    if !remove_infos.is_empty() {
        let _ = state.conn.push_msg(
            EntityRemoveNotify::MSG_ID,
            &EntityRemoveNotify {
                IsRemove: true,
                RemoveInfos: remove_infos,
            },
        );
    }
    if dirty {
        flush_quest_condition_changed(state);
    }
    Ok(RemoteBatchCollectResponse {
        EntityIds: collected,
        ErrCode: Some(ErrorCode::Success),
    })
}

pub fn handle_capture_entity_request(
    state: &mut State,
    req: CaptureEntityRequest,
) -> Result<CaptureEntityResponse, String> {
    let inst_id = state.scene.as_ref().map(|s| s.instance_id).unwrap_or(8);
    let key = format!("capture:{inst_id}:{}", req.Id);
    let still_present = state
        .scene
        .as_ref()
        .map(|s| s.net_id_map.contains_key(&req.Id))
        .unwrap_or(false);
    let mut remove_infos = Vec::new();
    let mut captured_any = false;
    if still_present && !state.player_components.progress.info.has_claim(&key) {
        let _ = resolve_and_grant_entity_collect_or_capture(
            state,
            true,
            req.Id,
            &mut remove_infos,
        )?;
        state.player_components.progress.info.mark_claim(&key);
        state.dirty_saves.mark_progress_dirty();
        captured_any = true;
    }
    let remove_infos = if let Some(scene) = state.scene.as_mut() {
        scene.filter_client_entity_removes(remove_infos)
    } else {
        remove_infos
    };
    if !remove_infos.is_empty() {
        let _ = state.conn.push_msg(
            EntityRemoveNotify::MSG_ID,
            &EntityRemoveNotify {
                IsRemove: true,
                RemoveInfos: remove_infos,
            },
        );
    }
    if captured_any {
        flush_quest_condition_changed(state);
    }
    Ok(CaptureEntityResponse {
        ErrCode: Some(ErrorCode::Success),
        Id: req.Id,
    })
}

pub fn handle_capture_batch_entity_request(
    state: &mut State,
    req: CaptureBatchEntityRequest,
) -> Result<CaptureBatchEntityResponse, String> {
    let inst_id = state.scene.as_ref().map(|s| s.instance_id).unwrap_or(8);
    let mut ids = Vec::new();
    let mut remove_infos = Vec::new();
    let mut dirty = false;
    for eid in req.Ids {
        let still_present = state
            .scene
            .as_ref()
            .map(|s| s.net_id_map.contains_key(&eid))
            .unwrap_or(false);
        let key = format!("capture:{inst_id}:{eid}");
        if still_present && !state.player_components.progress.info.has_claim(&key) {
            let _ =
                resolve_and_grant_entity_collect_or_capture(state, true, eid, &mut remove_infos)?;
            state.player_components.progress.info.mark_claim(&key);
            dirty = true;
        }
        ids.push(eid);
    }
    if dirty {
        state.dirty_saves.mark_progress_dirty();
    }
    let remove_infos = if let Some(scene) = state.scene.as_mut() {
        scene.filter_client_entity_removes(remove_infos)
    } else {
        remove_infos
    };
    if !remove_infos.is_empty() {
        let _ = state.conn.push_msg(
            EntityRemoveNotify::MSG_ID,
            &EntityRemoveNotify {
                IsRemove: true,
                RemoveInfos: remove_infos,
            },
        );
    }
    if dirty {
        flush_quest_condition_changed(state);
    }
    Ok(CaptureBatchEntityResponse {
        ErrCode: Some(ErrorCode::Success),
        Ids: ids,
    })
}

pub fn handle_pick_up_drop_item_request(
    state: &mut State,
    req: PickUpDropItemRequest,
) -> Result<PickUpDropItemResponse, String> {
    let key = format!("drop_pickup:{}", req.DropEntityId);
    if !state.player_components.progress.info.has_claim(&key) {
        let Some(cfg_id) = state
            .scene
            .as_ref()
            .and_then(|sc| sc.find_config_id_by_net_id(req.DropEntityId))
            .map(i64::from)
        else {
            return Ok(PickUpDropItemResponse {
                ErrorCode: Some(ErrorCode::Success),
            });
        };
        let scene_instance_id = state.scene.as_ref().map(|sc| sc.instance_id).unwrap_or(0);
        if let Some(resolved) =
            level_play::resolve_entity_config(&state.assets, scene_instance_id, cfg_id)
        {
            let reward_id = resolved
                .components
                .RewardComponent
                .as_ref()
                .and_then(|rc| rc.RewardId)
                .unwrap_or(0);
            let tb_type = resolved
                .components
                .TreasureBoxComponent
                .as_ref()
                .and_then(|tb| tb.TypeId)
                .unwrap_or(0);
            let mut rctx = state.reward_context();
            if tb_type > 0 {
                reward::grant_treasure_box_reward(
                    &mut rctx,
                    tb_type,
                    reward_id,
                    reward::CHEST_REWARD_REASON,
                )
                .map_err(|e| e.to_string())?;
            } else if reward_id > 0 {
                reward::grant_drop_package(&mut rctx, reward_id, 1)
                    .map_err(|e| e.to_string())?;
            }
        }
        if let Some(scene) = state.scene.as_mut()
            && scene.net_id_map.contains_key(&req.DropEntityId)
        {
            scene
                .remove(&state.fs, req.DropEntityId)
                .map_err(|e| e.to_string())?;
            let remove_infos = scene.filter_client_entity_removes(vec![EntityRemoveInfo {
                EntityId: req.DropEntityId,
                ..Default::default()
            }]);
            if !remove_infos.is_empty() {
                let _ = state.conn.push_msg(
                    EntityRemoveNotify::MSG_ID,
                    &EntityRemoveNotify {
                        IsRemove: true,
                        RemoveInfos: remove_infos,
                    },
                );
            }
        }
        pb_kv::persist_claim(&mut state.dirty_saves, &mut state.player_components.progress, &key)
            .map_err(|e| e.to_string())?;
    }
    Ok(PickUpDropItemResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_pilot_throw_operation_request(
    state: &mut State,
    req: PilotThrowOperationRequest,
) -> Result<PilotThrowOperationResponse, String> {
    let op = req.OpType.unwrap_or_default();
    let op_val = i64::from(op.to_i32());
    let (hook_net, hook_cfg, titan_cfg) = {
        let info = &mut state.player_components.progress.info;
        info.set_key_int("pilot_throw:op:1", op_val);
        let h_net = info.get_key_int("pilot_throw:hook_net");
        let h_cfg = i32::try_from(info.get_key_int("pilot_throw:hook_cfg")).unwrap_or(0);
        let t_cfg = i32::try_from(info.get_key_int("pilot_throw:titan_cfg")).unwrap_or(0);
        if h_net > 0 {
            info.set_key_int(&format!("hook_point:active:{h_net}"), 0);
        }
        if h_cfg > 0 {
            info.set_key_int(&format!("hook_point:active:{h_cfg}"), 0);
        }
        info.set_key_int("pilot_throw:hook_net", 0);
        info.set_key_int("pilot_throw:hook_cfg", 0);
        info.set_key_int("pilot_throw:titan_cfg", 0);
        (h_net, h_cfg, t_cfg)
    };
    state.dirty_saves.mark_progress_dirty();

    if op == PilotThrowOperationType::Ptothrow {
        if hook_net > 0 {
            handle_hook_lock_point_action(state, hook_net, HookInteractActionType::ExitEndpoint)?;
        }
        if hook_cfg > 0 || titan_cfg > 0 {
            let mut events = EventQueue::new();
            {
                let mut qctx = state.quest_context(&mut events);
                let cbs = quest_engine::action_callbacks();
                if hook_cfg > 0 {
                    let _ = quest_actions::apply_entity_state_change(
                        &mut qctx,
                        &cbs,
                        hook_cfg,
                        "关卡.Common.状态.完成",
                    );
                }
                if titan_cfg > 0 {
                    let _ = quest_actions::apply_entity_state_change(
                        &mut qctx,
                        &cbs,
                        titan_cfg,
                        "关卡.Common.状态.完成",
                    );
                }
                let _ = quest_engine::on_condition_state_changed(&mut qctx);
            }
            drain_event_queue_best_effort(&mut events, state);
        } else {
            flush_quest_condition_changed(state);
        }
    } else {
        if hook_net > 0 {
            handle_hook_lock_point_action(state, hook_net, HookInteractActionType::ExitMidway)?;
        }
        flush_quest_condition_changed(state);
    }
    Ok(PilotThrowOperationResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_common_organ_reset_time_request(
    state: &mut State,
    req: CommonOrganResetTimeRequest,
) -> Result<CommonOrganResetTimeResponse, String> {
    let reset_time = state
        .player_components
        .progress
        .info
        .get_key_int(&format!("organ_reset:{}", req.EntityId))
        .max(0) as i32;
    Ok(CommonOrganResetTimeResponse {
        EntityId: req.EntityId,
        ErrorCode: Some(ErrorCode::Success),
        ResetTime: reset_time,
    })
}

fn lookup_random_summon_cfg_ids(assets: &Assets, summon_index: i32, seed: u64) -> Vec<i32> {
    static TABLE: std::sync::OnceLock<std::collections::HashMap<i32, (usize, Vec<(i32, i32)>)>> =
        std::sync::OnceLock::new();
    let map = TABLE.get_or_init(|| {
        let mut out = std::collections::HashMap::new();
        for row in &assets.read_raw_json_array("RandomSummon") {
            let id = row.get("Id").and_then(Value::as_i64).unwrap_or(0) as i32;
            let count = row
                .get("Count")
                .and_then(Value::as_i64)
                .unwrap_or(1)
                .max(1) as usize;
            let mut entries = Vec::new();
            if let Some(arr) = row.get("Random").and_then(Value::as_array) {
                for entry in arr {
                    if let Some(pair) = entry.get("ArrayInt").and_then(Value::as_array)
                        && !pair.is_empty()
                    {
                        let cfg_id = pair[0].as_i64().unwrap_or(0) as i32;
                        let weight = pair
                            .get(1)
                            .and_then(Value::as_i64)
                            .unwrap_or(1)
                            .max(1) as i32;
                        if cfg_id > 0 {
                            entries.push((cfg_id, weight));
                        }
                    }
                }
            }
            if id > 0 && !entries.is_empty() {
                out.insert(id, (count, entries));
            }
        }
        out
    });
    let Some((count, entries)) = map.get(&summon_index) else {
        return Vec::new();
    };
    let total_weight: i64 = entries.iter().map(|(_, w)| i64::from(*w)).sum();
    if total_weight <= 0 {
        return Vec::new();
    }
    let mut picked = Vec::with_capacity(*count);
    let mut rng = seed ^ 0x9E37_79B9_7F4A_7C15;
    for _ in 0..*count {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let mut roll = ((rng >> 16) % (total_weight as u64)) as i64;
        for &(cfg_id, w) in entries {
            roll -= i64::from(w);
            if roll < 0 {
                picked.push(cfg_id);
                break;
            }
        }
    }
    picked
}

fn lookup_enrichment_area_ids(assets: &Assets, item_id: i32, level_id: i32) -> Vec<i32> {
    static TABLE: std::sync::OnceLock<Vec<(i32, i32, i32)>> = std::sync::OnceLock::new();
    let rows = TABLE.get_or_init(|| {
        let mut out = Vec::new();
        for row in &assets.read_raw_json_array("EnrichmentAreaConfig") {
            let enrich_id = row
                .get("EnrichmentId")
                .and_then(Value::as_i64)
                .unwrap_or(0) as i32;
            let row_item = row.get("ItemId").and_then(Value::as_i64).unwrap_or(0) as i32;
            let row_level = row.get("LevelId").and_then(Value::as_i64).unwrap_or(0) as i32;
            if enrich_id > 0 && row_item > 0 {
                out.push((row_item, row_level, enrich_id));
            }
        }
        out
    });
    rows.iter()
        .filter(|&&(row_item, row_level, _)| {
            row_item == item_id && (level_id <= 0 || row_level == 0 || row_level == level_id)
        })
        .map(|&(_, _, eid)| eid)
        .collect()
}

pub fn handle_summon2_request(
    state: &mut State,
    req: Summon2Request,
) -> Result<Summon2Response, String> {
    if let Some(info) = req.SummonInfo {
        let code = super::explore::spawn_custom_summon_entity(state, req.SummonerEntityId, info)?;
        if code != ErrorCode::Success {
            return Ok(Summon2Response {
                Version: req.Version,
                ErrorCode: Some(code),
            });
        }
    }
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("wp:summon2:{}", req.SummonerEntityId),
        i64::from(req.Version),
    )
    .map_err(|e| e.to_string())?;
    flush_quest_condition_changed(state);
    Ok(Summon2Response {
        Version: req.Version,
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_summon_random_request(
    state: &mut State,
    req: SummonRandomRequest,
) -> Result<SummonRandomResponse, String> {
    let mut summon_ids = Vec::new();
    if let Some(info) = req.SummonInfo {
        let seed = (now_millis() as u64)
            ^ (req.SummonerId as u64)
            ^ (u64::from(info.SummonIndex as u32) << 16);
        let cfg_ids = lookup_random_summon_cfg_ids(&state.assets, info.SummonIndex, seed);
        for cfg_id in cfg_ids {
            let Some(new_entity_id) = state.scene.as_mut().map(|s| s.alloc_next_entity_id())
            else {
                break;
            };
            let spawn_info = SummonRequestInfo {
                SummonEntityId: new_entity_id,
                SkillId: info.SkillId,
                SummonConfigId: cfg_id,
                Pos: info.Pos.clone(),
                Rot: info.Rot.clone(),
                IsVisible: info.IsVisible,
            };
            if super::explore::spawn_custom_summon_entity(state, req.SummonerId, spawn_info)?
                == ErrorCode::Success
            {
                summon_ids.push(new_entity_id);
            }
        }
    }
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("summon_rand:{}", req.SummonerId),
    )
    .map_err(|e| e.to_string())?;
    let notify = SummonRandomNotify {
        SummonerId: req.SummonerId,
        SummonIds: summon_ids,
    };
    let _ = state.conn.push_msg(SummonRandomNotify::MSG_ID, &notify);
    if let Some(coop) = state.coop_service.as_ref() {
        coop.broadcast_room_except(state.player_id, SummonRandomNotify::MSG_ID, &notify);
    }
    flush_quest_condition_changed(state);
    Ok(SummonRandomResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_player_enter_pollution_request(
    state: &mut State,
    req: PlayerEnterPollutionRequest,
) -> Result<PlayerEnterPollutionResponse, String> {
    let range_type = req
        .RangeType
        .unwrap_or(PlayEnterOrExitPollutionRangeType::EnterAction);
    let active = i64::from(range_type == PlayEnterOrExitPollutionRangeType::EnterAction);
    {
        let info = &mut state.player_components.progress.info;
        info.set_key_int("pollution:active", active);
        info.set_key_int(
            &format!("pollution:mgr:{}", req.ManagerEntityId),
            i64::from(range_type.to_i32()),
        );
    }
    if let Some(scene) = state.scene.as_mut() {
        if let Some(storage) = scene.entity_mut(req.ManagerEntityId)
            && let Some(fsm) = storage.fsm.as_mut()
        {
            fsm.set_custom_blackboard_int("pollution:in_range", active as i32);
            scene.mark_fsm_dirty(req.ManagerEntityId, wake_reason::BLACKBOARD);
        }
        let cur_role_eid = scene.current_role_entity_id();
        if cur_role_eid != 0
            && let Some(storage) = scene.entity_mut(cur_role_eid)
            && let Some(fsm) = storage.fsm.as_mut()
        {
            fsm.set_custom_blackboard_int("pollution:in_range", active as i32);
            scene.mark_fsm_dirty(cur_role_eid, wake_reason::BLACKBOARD);
        }
    }
    state.dirty_saves.mark_progress_dirty();
    flush_quest_condition_changed(state);
    Ok(PlayerEnterPollutionResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_enrichment_area_request(
    state: &mut State,
    req: EnrichmentAreaRequest,
) -> Result<EnrichmentAreaResponse, String> {
    let level_id = state.scene.as_ref().map_or(0, |s| s.instance_id);
    let enrichment_ids = lookup_enrichment_area_ids(&state.assets, req.ItemId, level_id);
    {
        let info = &mut state.player_components.progress.info;
        info.mark_claim(&format!("enrich:{}", req.ItemId));
        for eid in enrichment_ids {
            info.set_key_int(&format!("enrichment:scan:{eid}"), 1);
        }
    }
    state.dirty_saves.mark_progress_dirty();
    flush_quest_condition_changed(state);
    Ok(EnrichmentAreaResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_add_decal_request(
    state: &mut State,
    req: AddDecalRequest,
) -> Result<AddDecalResponse, String> {
    let decal_id = state
        .player_components
        .progress
        .info
        .add_key_int("decal:next_id", 1)
        .max(1);
    state
        .player_components
        .progress
        .info
        .set_key_int(&format!("decal:scene:{}", req.SceneId), i64::from(req.EffectId));
    state.dirty_saves.mark_progress_dirty();
    let notify = DecalAddNotify {
        Info: vec![DecalInfo {
            DecalId: decal_id,
            SceneId: req.SceneId,
            Position: req.Position,
            Rotation: req.Rotation,
            EffectId: req.EffectId,
        }],
    };
    let _ = state.conn.push_msg(DecalAddNotify::MSG_ID, &notify);
    if let Some(coop) = state.coop_service.as_ref() {
        coop.broadcast_room_except(state.player_id, DecalAddNotify::MSG_ID, &notify);
    }
    Ok(AddDecalResponse {
        ErrCode: Some(ErrorCode::Success),
    })
}

fn material_replace_entry(assets: &sonoro_gamesv_data::Assets, item_id: i32) -> Option<(i32, i32)> {
    static ENTRIES: std::sync::OnceLock<std::collections::HashMap<i32, (i32, i32)>> =
        std::sync::OnceLock::new();
    let map = ENTRIES.get_or_init(|| {
        let mut param_ratios = std::collections::HashMap::new();
        for ep in assets.read_raw_json_array("ExchangeParam") {
            let Some(obj) = ep.as_object() else {
                continue;
            };
            let Some(ep_id) = obj
                .get("Id")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok())
            else {
                continue;
            };
            let ratio = obj
                .get("Target")
                .and_then(|t| t.get("Item2"))
                .and_then(Value::as_i64)
                .unwrap_or(2)
                .clamp(1, i64::from(i32::MAX)) as i32;
            param_ratios.insert(ep_id, ratio);
        }

        let mut out = std::collections::HashMap::new();
        for entry in assets.read_raw_json_array("MaterialReplace") {
            let Some(obj) = entry.as_object() else {
                continue;
            };
            let Some(id) = obj
                .get("ItemId")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok())
            else {
                continue;
            };
            let group_id = obj
                .get("GroupId")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok())
                .unwrap_or(0);
            let param_id = obj
                .get("ExchangeParam")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok())
                .unwrap_or(1);
            let ratio = param_ratios.get(&param_id).copied().unwrap_or(2);
            out.insert(id, (group_id, ratio));
        }
        out
    });
    map.get(&item_id).copied()
}

fn execute_material_replace(
    state: &mut State,
    costs: &[CostItem],
    target_replace_item_id: i32,
    total_consume: i64,
    requested_target_num: Option<i32>,
) -> Result<ErrorCode, String> {
    if target_replace_item_id <= 0 || costs.is_empty() || total_consume <= 0 {
        return Ok(ErrorCode::RequestParamError);
    }
    let Some((target_group, target_ratio)) =
        material_replace_entry(&state.assets, target_replace_item_id)
    else {
        return Ok(ErrorCode::RequestParamError);
    };
    if target_group <= 0 {
        return Ok(ErrorCode::RequestParamError);
    }
    for cost in costs {
        if cost.id == target_replace_item_id {
            return Ok(ErrorCode::RequestParamError);
        }
        let Some((cost_group, _)) = material_replace_entry(&state.assets, cost.id) else {
            return Ok(ErrorCode::RequestParamError);
        };
        if cost_group != target_group {
            return Ok(ErrorCode::RequestParamError);
        }
    }
    let ratio = i64::from(target_ratio);
    let max_grant = (total_consume / ratio).clamp(0, i64::from(i32::MAX)) as i32;
    let grant_num = requested_target_num.map_or(max_grant, |n| n.min(max_grant));
    if grant_num <= 0 {
        return Ok(ErrorCode::RequestParamError);
    }
    let ok = consume::consume_costs(
        &mut state.conn,
        Some(&mut state.dirty_saves),
        &state.fs,
        &mut state.player_components.basic,
        &mut state.player_components.inventory,
        costs,
    )
    .map_err(|e| e.to_string())?;
    if !ok {
        return Ok(ErrorCode::ErrItemNotEnough);
    }
    let mut rctx = state.reward_context();
    reward::grant_items(
        &mut rctx,
        0,
        true,
        &[RewardItem {
            item_id: target_replace_item_id,
            count: grant_num,
        }],
        1,
    )
    .map_err(|e| e.to_string())?;
    Ok(ErrorCode::Success)
}

pub fn handle_batch_material_replace_request(
    state: &mut State,
    req: BatchMaterialReplaceRequest,
) -> Result<BatchMaterialReplaceResponse, String> {
    for ri in &req.ReplaceItems {
        if ri.TargetReplaceItemId <= 0 || ri.TargetNum <= 0 {
            return Ok(BatchMaterialReplaceResponse {
                Code: Some(ErrorCode::RequestParamError),
            });
        }
        let mut costs = Vec::new();
        let mut total_consume = 0i64;
        for (&id, &count) in &ri.ConsumeItems {
            if id > 0 && count > 0 {
                costs.push(CostItem { id, count });
                total_consume += i64::from(count);
            }
        }
        let code = execute_material_replace(
            state,
            &costs,
            ri.TargetReplaceItemId,
            total_consume,
            Some(ri.TargetNum),
        )?;
        if code != ErrorCode::Success {
            return Ok(BatchMaterialReplaceResponse { Code: Some(code) });
        }
    }
    Ok(BatchMaterialReplaceResponse {
        Code: Some(ErrorCode::Success),
    })
}

pub fn handle_material_replace_request(
    state: &mut State,
    req: MaterialReplaceRequest,
) -> Result<MaterialReplaceResponse, String> {
    if req.ConsumeItemId <= 0 || req.ConsumeItemNum <= 0 || req.TargetReplaceItemId <= 0 {
        return Ok(MaterialReplaceResponse {
            Code: Some(ErrorCode::RequestParamError),
        });
    }
    let costs = [CostItem {
        id: req.ConsumeItemId,
        count: req.ConsumeItemNum,
    }];
    let code = execute_material_replace(
        state,
        &costs,
        req.TargetReplaceItemId,
        i64::from(req.ConsumeItemNum),
        None,
    )?;
    Ok(MaterialReplaceResponse { Code: Some(code) })
}

pub fn handle_furniture_diy_save_request(
    state: &mut State,
    req: FurnitureDiySaveRequest,
) -> Result<FurnitureDiySaveResponse, String> {
    let mut area_atm: i32 = 0;
    for slot in &req.FurnitureDiySlotInfos {
        if let Some(cfg) = state.assets.furniture_configs.get(&slot.RootFurnitureId) {
            area_atm = area_atm.saturating_add(cfg.Atmosphere);
        }
        for sub_id in &slot.SubFurnitureIds {
            if let Some(cfg) = state.assets.furniture_configs.get(sub_id) {
                area_atm = area_atm.saturating_add(cfg.Atmosphere);
            }
        }
        state.player_components.progress.info.set_key_int(
            &format!("furn_slot:{}", slot.SlotEntityCfgId),
            i64::from(slot.RootFurnitureId),
        );
        if let Some(scene) = state.scene.as_mut()
            && let Some(nid) = scene.find_entity_net_id_by_config_id(slot.SlotEntityCfgId)
            && let Some(ent) = scene.entity_mut(nid)
        {
            ent.world_item.furniture = Some((slot.SlotEntityCfgId, slot.RootFurnitureId));
        }
    }
    if area_atm == 0 && !req.FurnitureDiySlotInfos.is_empty() {
        area_atm = (req.FurnitureDiySlotInfos.len() * 100) as i32;
    }
    if let Some(max_atm) = state
        .assets
        .spring_festival_areas
        .iter()
        .find(|a| a.ActivityId == req.ActivityId && a.Id == req.AreaId)
        .map(|a| a.MaxAtmosphere)
        .filter(|&m| m > 0)
    {
        area_atm = area_atm.min(max_atm);
    }

    let area_info = sonoro_proto::pb::AreaInfo {
        AreaId: req.AreaId,
        Atmosphere: area_atm,
        FurnitureDiySlotInfos: req.FurnitureDiySlotInfos.clone(),
    };
    pb_kv::save_msg(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("diy_slots:{}:{}", req.ActivityId, req.AreaId),
        &area_info,
    )
    .map_err(|e| e.to_string())?;

    let atm_key = format!("diy_atm:{}:{}", req.ActivityId, req.AreaId);
    state
        .player_components
        .progress
        .info
        .set_key_int(&atm_key, i64::from(area_atm));
    state.player_components.progress.info.mark_claim(&atm_key);

    let mut total_atm = 0i32;
    let mut counted_area = false;
    for area in &state.assets.spring_festival_areas {
        if area.ActivityId != req.ActivityId {
            continue;
        }
        counted_area = true;
        let saved = state
            .player_components
            .progress
            .info
            .get_key_int(&format!("diy_atm:{}:{}", req.ActivityId, area.Id));
        if saved > 0 {
            total_atm = total_atm.saturating_add(saved as i32);
        }
    }
    if !counted_area {
        total_atm = area_atm;
    }
    let atm_level = if total_atm > 0 {
        (total_atm / 1000).max(1)
    } else {
        0
    };
    state
        .player_components
        .progress
        .info
        .set_key_int("spring:atmosphere_score", i64::from(total_atm));
    state
        .player_components
        .progress
        .info
        .set_key_int("spring:atmosphere", i64::from(atm_level));
    state.dirty_saves.mark_progress_dirty();

    let _ = state.conn.push_msg(
        SpringFestivalAtmosphereUpdateNotify::MSG_ID,
        &SpringFestivalAtmosphereUpdateNotify {
            AtmosphereLevel: atm_level,
            ActivityId: req.ActivityId,
            Atmosphere: total_atm,
        },
    );
    flush_quest_condition_changed(state);
    Ok(FurnitureDiySaveResponse {
        Atmosphere: area_atm,
        ErrCode: Some(ErrorCode::Success),
    })
}

pub fn handle_accept_entrust_request(
    state: &mut State,
    req: AcceptEntrustRequest,
) -> Result<AcceptEntrustResponse, String> {
    let star = state
        .assets
        .tables
        .track_moon_entrust
        .get_data_by_id(&req.EntrustId)
        .map(|c| c.Star.max(1))
        .unwrap_or(1);
    let gold = star * 1000;
    let wish = star * 100;
    let heat = star * 10;
    let bonus = star * 20;

    let info = &mut state.player_components.progress.info;
    info.mark_claim(&format!("entrust:{}", req.EntrustId));
    info.set_key_int(&format!("trackmoon:entrust:{}", req.EntrustId), 1);
    info.add_key_int("trackmoon:entrust_done", 1);
    info.add_key_int("trackmoon:gold", i64::from(gold));
    info.add_key_int("trackmoon:wish", i64::from(wish));
    info.add_key_int("trackmoon:popular", i64::from(heat));

    let mut role_settle = Vec::new();
    let mut role_goods = Vec::new();
    let mut first_role = 0i32;
    for rid in req.RoleIds {
        if first_role == 0 {
            first_role = rid;
        }
        let lvl = info.get_key_int(&format!("trackmoon:role_lvl:{rid}")).max(1) as i32;
        let get_prop = |pfx: &str| {
            let base = info
                .get_key_int(&format!("{pfx}:{rid}"))
                .max(100)
                .min(i64::from(i32::MAX - bonus)) as i32;
            base + bonus
        };
        role_settle.push(RoleProperSettle {
            RoleId: rid,
            PropertyA: get_prop("trackmoon:role_a"),
            PropertyB: get_prop("trackmoon:role_b"),
            PropertyC: get_prop("trackmoon:role_c"),
            Level: lvl,
        });
        role_goods.push(RoleGood {
            RoleId: rid,
            Result: Some(sonoro_proto::enums::RoleSettleResult::Good),
        });
    }
    if first_role > 0 {
        info.set_key_int("trackmoon:fav_role", i64::from(first_role));
    }
    state.dirty_saves.mark_progress_dirty();
    Ok(AcceptEntrustResponse {
        AddEntrust: Some(EntrustInfo {
            EntrustId: req.EntrustId,
            IsVisiable: true,
            HistoryLevel: 1,
        }),
        ErrorCode: Some(ErrorCode::Success),
        RoleProperSettle: role_settle,
        TriggerIdeaRole: first_role,
        Wish: wish,
        Gold: gold,
        Heat: heat,
        TriggerIdea: first_role > 0,
        RoleGoods: role_goods,
        EvaluationLevel: 3,
    })
}

pub fn handle_ui_game_play_request(
    state: &mut State,
    req: UiGamePlayRequest,
) -> Result<UiGamePlayResponse, String> {
    let gp_key = String::from_utf8_lossy(&req.GamePlayKey).into_owned();
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("ui_gp:{gp_key}"),
    )
    .map_err(|e| e.to_string())?;
    let mut events = EventQueue::new();
    {
        let mut qctx = state.quest_context(&mut events);
        let _ = quest_engine::on_ui_gameplay_completed(&mut qctx, &gp_key);
    }
    drain_event_queue_best_effort(&mut events, state);
    Ok(UiGamePlayResponse {
        ErrorId: Some(ErrorCode::Success),
    })
}

pub fn handle_well_streaming_finis_request(
    state: &mut State,
    req: WellStreamingFinisRequest,
) -> Result<WellStreamingFinisResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("well_stream:fin:{}", req.EntityIncId),
    )
    .map_err(|e| e.to_string())?;

    let target_info = state.scene.as_ref().and_then(|scene| {
        let &idx = scene.net_id_map.get(&req.EntityIncId)?;
        let cfg_id = scene.entities[idx].config.config_id;
        if cfg_id <= 0 {
            return None;
        }
        let lcfg = state
            .assets
            .find_level_entity(scene.instance_id, i64::from(cfg_id))?;
        let mut components = lcfg.ComponentsData.clone();
        if let Some(tpl) = state.assets.find_template_config(&lcfg.BlueprintType) {
            tpl.ComponentsData.merge_into(&mut components);
        }
        let finish_state = components
            .extra
            .iter()
            .chain(components.template_extra.iter())
            .find_map(|e| match e {
                ExtraEntry::ElementalWellComponent(c) => {
                    c.StreamingFinishedToState.as_ref().filter(|s| !s.is_empty()).cloned()
                }
                _ => None,
            })?;
        Some((cfg_id, finish_state))
    });

    if let Some((cfg_id, finish_state)) = target_info {
        let mut events = EventQueue::new();
        {
            let mut qctx = state.quest_context(&mut events);
            let cbs = quest_engine::action_callbacks();
            let _ = quest_actions::apply_entity_state_change(
                &mut qctx,
                &cbs,
                cfg_id,
                &finish_state,
            );
            let _ = quest_engine::on_condition_state_changed(&mut qctx);
        }
        drain_event_queue_best_effort(&mut events, state);
    }

    Ok(WellStreamingFinisResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_read_display_info_request(
    state: &mut State,
    events: &mut EventQueue,
    req: ReadDisplayInfoRequest,
) -> Result<ReadDisplayInfoResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("display_read:{}", req.DisplayId),
    )
    .map_err(|e| e.to_string())?;
    let mut qctx = state.quest_context(events);
    let _ = quest_engine::events::on_information_view_read(&mut qctx, req.DisplayId);
    Ok(ReadDisplayInfoResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_loop_teleport_volume_action_request(
    state: &mut State,
    req: LoopTeleportVolumeActionRequest,
) -> Result<LoopTeleportVolumeActionResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("loop_tp:vol:{}", req.VolumeId),
    )
    .map_err(|e| e.to_string())?;
    let mut met_ids = Vec::new();
    let rows: Vec<_> = state
        .assets
        .tables
        .loop_teleport_volume_function
        .items
        .iter()
        .filter(|r| r.VolumeId == req.VolumeId)
        .cloned()
        .collect();
    let mut events = EventQueue::new();
    {
        let mut qctx = state.quest_context(&mut events);
        let mut callbacks = quest_engine::action_callbacks();
        for row in rows {
            let ok = if let Some(cond) = &row.Conditions {
                let eval_ctx = qctx.make_eval_context();
                condition::eval_inline_condition_block(&eval_ctx, cond)
            } else {
                true
            };
            if !ok {
                continue;
            }
            met_ids.push(row.Id);
            if let Some(Value::Array(acts)) = &row.Actions {
                let _ = quest_actions::execute_action_list(&mut qctx, &mut callbacks, 0, 0, acts);
            }
        }
    }
    drain_event_queue_best_effort(&mut events, state);
    Ok(LoopTeleportVolumeActionResponse {
        ErrorCode: Some(ErrorCode::Success),
        ConditionMetIds: met_ids,
    })
}

pub fn handle_bt_forced_occupation_request(
    state: &mut State,
    req: BtForcedOccupationRequest,
) -> Result<BtForcedOccupationResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("bt:forced_occ:{}", req.TreeIncId),
    )
    .map_err(|e| e.to_string())?;
    let mut events = EventQueue::new();
    {
        let mut qctx = state.quest_context(&mut events);
        let _ = quest_engine::on_forced_occupation(&mut qctx, req.TreeIncId);
    }
    drain_event_queue_best_effort(&mut events, state);
    Ok(BtForcedOccupationResponse {
        ErrorId: Some(ErrorCode::Success),
    })
}

pub fn handle_action_operation_screen_success_request(
    state: &mut State,
    req: ActionOperationScreenSuccessRequest,
) -> Result<ActionOperationScreenSuccessResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("act:op_screen:{}", req.IncId),
    )
    .map_err(|e| e.to_string())?;
    Ok(ActionOperationScreenSuccessResponse {
        Code: Some(ErrorCode::Success),
    })
}

pub fn handle_action_reset_pos_pre_performance_end_request(
    state: &mut State,
    req: ActionResetPosPrePerformanceEndRequest,
) -> Result<ActionResetPosPrePerformanceEndResponse, String> {
    let target_key = format!("act:reset_pos_target:{}:{}", req.IncId, req.Index);
    let map_key = format!("act:reset_pos_map:{}:{}", req.IncId, req.Index);
    let (target_cfg_id, target_map_id) = {
        let info = &mut state.player_components.progress.info;
        info.set_key_int(&format!("act:reset_pos_pre:{}", req.IncId), i64::from(req.Index));
        let eid = info.get_key_int(&target_key);
        let map_id = i32::try_from(info.get_key_int(&map_key)).unwrap_or(0);
        info.set_key_int(&target_key, 0);
        info.set_key_int(&map_key, 0);
        (eid, map_id)
    };
    state.dirty_saves.mark_progress_dirty();

    if req.ContinueExecute && target_cfg_id > 0 {
        let cur_inst = state.scene.as_ref().map(|s| s.instance_id).unwrap_or(0);
        let inst_id = if target_map_id > 0 {
            target_map_id
        } else {
            cur_inst
        };
        if let Some(cfg) = state.assets.find_level_entity(inst_id, target_cfg_id)
            && let Some(pos) = entity_world_pos(&cfg)
        {
            let rot = entity_world_rot(&cfg);
            let mut events = EventQueue::new();
            if inst_id == cur_inst && state.scene.is_some() {
                {
                    let mut qctx = state.quest_context(&mut events);
                    quest_actions::update_player_scene_state(&mut qctx, pos, Some(rot))
                        .map_err(|e| e.to_string())?;
                }
                drain_event_queue_best_effort(&mut events, state);
                let _ = state.conn.push_msg(
                    TeleportNotify::MSG_ID,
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
            } else {
                super::teleport::enqueue_scene_transfer(
                    state,
                    &mut events,
                    inst_id,
                    pos,
                    rot[2],
                    None,
                )?;
                drain_event_queue_best_effort(&mut events, state);
            }
        }
    }

    Ok(ActionResetPosPrePerformanceEndResponse {
        Code: Some(ErrorCode::Success),
    })
}

pub fn handle_access_passerby_npc_spawner_request(
    state: &mut State,
    _events: &mut EventQueue,
    req: AccessPasserbyNpcSpawnerRequest,
) -> Result<AccessPasserbyNpcSpawnerResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("passerby_spawner:{}", req.EntityId),
        i64::from(req.SplineConfigId),
    )
    .map_err(|e| e.to_string())?;
    if req.IsSplneNotValid
        && let Some(scene) = state.scene.as_mut()
    {
        let cfg_id = scene
            .entity(req.EntityId)
            .map(|e| e.config.config_id)
            .or_else(|| i32::try_from(req.EntityId).ok())
            .unwrap_or(0);
        if cfg_id > 0
            && let Some(spawner_cfg) = state
                .assets
                .find_level_entity(scene.instance_id, i64::from(cfg_id))
        {
            let filter_spline = (req.SplineConfigId > 0).then_some(req.SplineConfigId);
            let _ = sonoro_gamesv_logic::commands::entity::spawn_passerby_npcs_for_spawner(
                scene,
                &state.fs,
                &state.assets,
                &mut state.conn,
                &spawner_cfg,
                filter_spline,
            );
        }
    }
    Ok(AccessPasserbyNpcSpawnerResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

// =========================================================================
// Vehicles, Weather, Teleport, Dungeon, LevelPlay & Quest
// =========================================================================

pub fn handle_vehicle_platform_get_on_request(
    state: &mut State,
    req: VehiclePlatformGetOnRequest,
) -> Result<VehiclePlatformGetOnResponse, String> {
    let on_val = i64::from(req.IsGetOn);
    state
        .player_components
        .progress
        .info
        .set_key_int(&format!("vehicle:platform:{}", req.EntityId), on_val);
    if let Some(scene) = state.scene.as_ref() {
        let cfg_id = i64::from(scene.find_config_id_by_net_id(req.EntityId).unwrap_or(0));
        if req.IsGetOn && cfg_id > 0 {
            state
                .player_components
                .progress
                .info
                .set_key_int("vehicle:platform_cur", cfg_id);
        } else if !req.IsGetOn
            && (cfg_id == 0
                || state
                    .player_components
                    .progress
                    .info
                    .get_key_int("vehicle:platform_cur")
                    == cfg_id)
        {
            state
                .player_components
                .progress
                .info
                .set_key_int("vehicle:platform_cur", 0);
        }
    }
    state.dirty_saves.mark_progress_dirty();
    flush_quest_condition_changed(state);
    Ok(VehiclePlatformGetOnResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

fn weather_switch_to_weather_id(assets: &Assets, area_id: i32, switch_id: i32) -> i32 {
    if let Some(cfg) = assets.tables.weather_switch.get_data_by_id(&switch_id) {
        if area_id > 0
            && let Some(&wid) = cfg.Weather.get(&area_id.to_string())
        {
            return wid;
        }
        if let Some((_, &wid)) = cfg.Weather.iter().min_by_key(|(k, _)| k.as_str()) {
            return wid;
        }
    }
    if switch_id > 0 { switch_id } else { 1 }
}

pub fn handle_weather_control_info_request(
    state: &mut State,
    _req: WeatherControlInfoRequest,
) -> Result<WeatherControlInfoResponse, String> {
    let mut ids: Vec<i32> = if !state.assets.tables.weather_switch.as_slice().is_empty() {
        let eval_ctx = state.eval_context();
        let mut table_ids: Vec<i32> = state
            .assets
            .tables
            .weather_switch
            .as_slice()
            .iter()
            .filter(|cfg| {
                cfg.UnlockCondition == 0
                    || condition::eval_condition_group(&eval_ctx, cfg.UnlockCondition)
            })
            .map(|cfg| cfg.Id)
            .collect();
        table_ids.sort_unstable();
        table_ids.dedup();
        table_ids
    } else {
        (1..8).collect()
    };
    for &wid in &state
        .player_components
        .quest
        .info
        .env
        .unlocked_weather_switches
    {
        if !ids.contains(&wid) {
            ids.push(wid);
        }
    }
    let cur = state
        .player_components
        .progress
        .info
        .get_key_int("weather:switch_id");
    if let Ok(cid) = i32::try_from(cur)
        && cid > 0
        && !ids.contains(&cid)
    {
        ids.push(cid);
    }
    Ok(WeatherControlInfoResponse {
        UnlockedSwitchIds: ids,
        IncId: 0,
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_weather_control_request(
    state: &mut State,
    req: WeatherControlRequest,
) -> Result<WeatherControlResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        "weather:switch_id",
        i64::from(req.WeatherSwitchId),
    )
    .map_err(|e| e.to_string())?;
    let area_id = state.player_components.basic.info.attributes.area_id;
    let weather_id = weather_switch_to_weather_id(&state.assets, area_id, req.WeatherSwitchId);
    let mut events = EventQueue::new();
    {
        let mut qctx = state.quest_context(&mut events);
        quest_engine::change_weather(&mut qctx, weather_id).map_err(|e| e.to_string())?;
    }
    drain_event_queue_best_effort(&mut events, state);
    Ok(WeatherControlResponse {
        ErrorCode: Some(ErrorCode::Success),
        WeatherId: weather_id,
    })
}

pub fn handle_weather_switch_info_request(
    state: &mut State,
    _req: WeatherSwitchInfoRequest,
) -> Result<WeatherSwitchInfoResponse, String> {
    let mut ids = state
        .player_components
        .quest
        .info
        .env
        .unlocked_weather_switches
        .clone();
    let cur = state
        .player_components
        .progress
        .info
        .get_key_int("weather:switch_id");
    if let Ok(cid) = i32::try_from(cur)
        && cid > 0
        && !ids.contains(&cid)
    {
        ids.push(cid);
    }
    Ok(WeatherSwitchInfoResponse {
        UnlockedSwitchIds: ids,
    })
}

pub fn handle_seamless_teleport_request(
    state: &mut State,
    req: SeamlessTeleportRequest,
) -> Result<SeamlessTeleportResponse, String> {
    if let Some(loc) = &req.Location {
        if !finite_vec3([loc.X, loc.Y, loc.Z]) {
            return Ok(SeamlessTeleportResponse {
                ErrorCode: Some(ErrorCode::ErrTeleportPositionIllegal),
            });
        }
        let rotation = req.Rotation.as_ref().map(|r| [r.Roll, r.Pitch, r.Yaw]);
        if let Some(v) = rotation
            && !finite_vec3(v)
        {
            return Ok(SeamlessTeleportResponse {
                ErrorCode: Some(ErrorCode::ErrTeleportPositionIllegal),
            });
        }
        if req.VehicleId == 0 {
            state.dismount_active_vehicle();
        }
        let mut events = EventQueue::new();
        {
            let mut qctx = state.quest_context(&mut events);
            quest_actions::update_player_scene_state(&mut qctx, [loc.X, loc.Y, loc.Z], rotation)
                .map_err(|e| e.to_string())?;
        }
        if let Some(scene) = state.scene.as_mut() {
            scene.last_spatial_check_loc = [loc.X, loc.Y, loc.Z];
            events.enqueue(Event::SpatialSpawnsCheck {
                player_id: state.player_id,
            });
        }
        drain_event_queue_best_effort(&mut events, state);
        if let Some(coop) = state.coop_service.as_ref() {
            let role_nid = state
                .scene
                .as_ref()
                .map_or(0, |s| s.current_role_entity_id());
            coop.notify_teleport_state(
                state.player_id,
                EPlayerTeleportState::Default,
                role_nid,
                [loc.X, loc.Y, loc.Z],
                rotation.unwrap_or([0.0; 3]),
            );
        }
    }
    Ok(SeamlessTeleportResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_seamless_teleport_vehicle_request(
    state: &mut State,
    req: SeamlessTeleportVehicleRequest,
) -> Result<SeamlessTeleportVehicleResponse, String> {
    if let Some(loc) = &req.Location {
        let location = [loc.X, loc.Y, loc.Z];
        let player_rotation = req.Rotation.as_ref().map(|r| [r.Roll, r.Pitch, r.Yaw]);
        if !finite_vec3(location) || player_rotation.is_some_and(|v| !finite_vec3(v)) {
            return Ok(SeamlessTeleportVehicleResponse {
                ErrorCode: Some(ErrorCode::ErrTeleportPositionIllegal),
            });
        }
        let vehicle_net_id = {
            let Some(scene) = state.scene.as_ref() else {
                return Ok(SeamlessTeleportVehicleResponse {
                    ErrorCode: Some(ErrorCode::ErrSceneEntityNotExist),
                });
            };
            let vnid = if scene.net_id_map.contains_key(&req.VehicleEntityId) {
                req.VehicleEntityId
            } else {
                i32::try_from(req.VehicleEntityId)
                    .ok()
                    .and_then(|cid| scene.find_entity_net_id_by_config_id(cid))
                    .unwrap_or(0)
            };
            let Some(&vidx) = scene.net_id_map.get(&vnid) else {
                return Ok(SeamlessTeleportVehicleResponse {
                    ErrorCode: Some(ErrorCode::ErrSceneEntityNotExist),
                });
            };
            if scene.entities[vidx].vehicle.is_none() {
                return Ok(SeamlessTeleportVehicleResponse {
                    ErrorCode: Some(ErrorCode::ErrVehicleEntityTypeError),
                });
            }
            vnid
        };
        if !persist_world_entity_transform(
            state,
            vehicle_net_id,
            location,
            req.Rotation.clone(),
        )? {
            return Ok(SeamlessTeleportVehicleResponse {
                ErrorCode: Some(ErrorCode::ErrSceneEntityNotExist),
            });
        }
        state.dirty_saves.mark_progress_dirty();
        {
            let mut events = EventQueue::new();
            {
                let mut qctx = state.quest_context(&mut events);
                quest_actions::update_player_scene_state(&mut qctx, location, player_rotation)
                    .map_err(|e| e.to_string())?;
            }
            drain_event_queue_best_effort(&mut events, state);
        }
        if sonoro_gamesv_logic::helpers::entity_motion::entity_supports_move_package(
            state.scene.as_ref(),
            vehicle_net_id,
        ) {
            let rot_arr = req.Rotation.as_ref().map(|r| [r.Roll, r.Pitch, r.Yaw]);
            let notify = sonoro_gamesv_logic::helpers::entity_motion::build_move_package_notify(
                vehicle_net_id,
                location,
                rot_arr,
                sonoro_gamesv_logic::scene::now_millis(),
                true,
            );
            let _ = state.conn.push_msg(MovePackageNotify::MSG_ID, &notify);
        }
    }
    Ok(SeamlessTeleportVehicleResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_pass_portal_request(
    state: &mut State,
    req: PassPortalRequest,
) -> Result<PassPortalResponse, String> {
    if let Some(loc) = &req.Location {
        if !finite_vec3([loc.X, loc.Y, loc.Z]) {
            return Ok(PassPortalResponse {
                ErrorCode: Some(ErrorCode::ErrTeleportPositionIllegal),
            });
        }
        state.dismount_active_vehicle();
        let mut events = EventQueue::new();
        {
            let mut qctx = state.quest_context(&mut events);
            quest_actions::update_player_scene_state(&mut qctx, [loc.X, loc.Y, loc.Z], None)
                .map_err(|e| e.to_string())?;
        }
        if let Some(scene) = state.scene.as_mut() {
            scene.last_spatial_check_loc = [loc.X, loc.Y, loc.Z];
            events.enqueue(Event::SpatialSpawnsCheck {
                player_id: state.player_id,
            });
        }
        drain_event_queue_best_effort(&mut events, state);
    }
    let config_id = state
        .scene
        .as_ref()
        .and_then(|s| s.find_config_id_by_net_id(req.EntityId));
    if let Some(cid) = config_id {
        let mut events = EventQueue::new();
        {
            let mut qctx = state.quest_context(&mut events);
            quest_engine::on_portal_passed(&mut qctx, cid).map_err(|e| e.to_string())?;
        }
        drain_event_queue_best_effort(&mut events, state);
    }
    Ok(PassPortalResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

fn resolve_dynamic_portal_creator_model(
    state: &State,
    map_id: i32,
    cfg_id: i64,
) -> Option<(bool, serde_json::Map<String, Value>)> {
    let level_cfg = state.assets.find_level_entity(map_id, cfg_id)?;
    let mut disabled = false;
    let mut merged = serde_json::Map::new();
    let tpl_cfg = state.assets.find_template_config(&level_cfg.BlueprintType);
    if let Some(tpl) = tpl_cfg.as_ref() {
        for entry in &tpl.ComponentsData.extra {
            if let ExtraEntry::DynamicPortalCreatorComponent(dpc) = entry {
                if let Some(d) = dpc.Disabled {
                    disabled = d;
                }
                if let Some(Value::Object(obj)) = &dpc.Model {
                    for (k, v) in obj {
                        merged.insert(k.clone(), v.clone());
                    }
                }
            }
        }
    }
    let mut found_level = false;
    for entry in &level_cfg.ComponentsData.extra {
        if let ExtraEntry::DynamicPortalCreatorComponent(dpc) = entry {
            found_level = true;
            if let Some(d) = dpc.Disabled {
                disabled = d;
            }
            if let Some(Value::Object(obj)) = &dpc.Model {
                for (k, v) in obj {
                    merged.insert(k.clone(), v.clone());
                }
            }
        }
    }
    if !found_level && tpl_cfg.is_none() {
        return None;
    }
    Some((disabled, merged))
}

fn resolve_dynamic_portal_slot(
    model: Option<&serde_json::Map<String, Value>>,
    bullet_id: i32,
) -> Option<String> {
    if let Some(m) = model {
        for (slot_key, label) in [("TypeA", "A"), ("TypeB", "B")] {
            if let Some(obj) = m.get(slot_key).and_then(Value::as_object)
                && obj.get("BulletId").and_then(Value::as_i64) == Some(i64::from(bullet_id))
                && bullet_id != 0
            {
                let portal_model = obj
                    .get("PortalModel")
                    .and_then(Value::as_str)
                    .unwrap_or(label);
                return Some(portal_model.to_string());
            }
        }
        if bullet_id == 0
            && let Some(init_slot) = m.get("InitOpenPortal").and_then(Value::as_str)
            && !init_slot.is_empty()
        {
            return Some(init_slot.to_string());
        }
    }
    (bullet_id != 0).then(|| format!("bullet:{bullet_id}"))
}

pub fn handle_awake_dynamic_portal_request(
    state: &mut State,
    req: AwakeDynamicPortalRequest,
) -> Result<AwakeDynamicPortalResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("dyn_portal:awake:{}", req.EntityId),
        i64::from(req.IsAwake),
    )
    .map_err(|e| e.to_string())?;
    if req.BulletId != 0 {
        state.player_components.progress.info.set_key_int(
            &format!("dyn_portal:bullet:{}", req.EntityId),
            i64::from(req.BulletId),
        );
    }

    let (map_id, nid_opt, cfg_id_opt) = match state.scene.as_ref() {
        Some(scene) => {
            let nid = if scene.net_id_map.contains_key(&req.EntityId) {
                Some(req.EntityId)
            } else {
                i32::try_from(req.EntityId)
                    .ok()
                    .and_then(|cid| scene.find_entity_net_id_by_config_id(cid))
            };
            let cfg_id = nid
                .and_then(|id| scene.find_config_id_by_net_id(id).map(i64::from))
                .or(Some(req.EntityId));
            (scene.instance_id, nid, cfg_id)
        }
        None => (8, None, Some(req.EntityId)),
    };
    let creator_id = nid_opt.unwrap_or(req.EntityId);
    let model_info = cfg_id_opt
        .and_then(|cid| resolve_dynamic_portal_creator_model(state, map_id, cid));
    if model_info.as_ref().is_some_and(|(disabled, _)| *disabled) {
        return Ok(AwakeDynamicPortalResponse {
            ErrorCode: Some(ErrorCode::Success),
        });
    }
    let portal_slot = resolve_dynamic_portal_slot(
        model_info.as_ref().map(|(_, m)| m),
        req.BulletId,
    );

    let mut replaced_prev: Option<i64> = None;
    if let Some(slot) = portal_slot {
        let slot_key = format!("dyn_portal:slot:{map_id}:{slot}");
        let prev_creator = state.player_components.progress.info.get_key_int(&slot_key);
        if req.IsAwake {
            state
                .player_components
                .progress
                .info
                .set_key_int(&slot_key, creator_id);
            if prev_creator > 0 && prev_creator != creator_id {
                state
                    .player_components
                    .progress
                    .info
                    .set_key_int(&format!("dyn_portal:awake:{prev_creator}"), 0);
                replaced_prev = Some(prev_creator);
            }
        } else if prev_creator == creator_id {
            state
                .player_components
                .progress
                .info
                .set_key_int(&slot_key, 0);
        }
    }
    state.dirty_saves.mark_progress_dirty();

    if let Some(scene) = state.scene.as_mut() {
        if let Some(prev_id) = replaced_prev
            && let Some(upd) = scene.update_entity_state_tag(
                &state.assets.tables.gameplay_tag_remap,
                prev_id,
                "关卡.Common.状态.常态",
            )
        {
            quest_actions::emit_entity_state_tag_update_checked(
                scene,
                Some(&state.assets),
                &mut state.conn,
                prev_id,
                upd,
            );
        }
        if let Some(nid) = nid_opt {
            let state_name = if req.IsAwake {
                "关卡.Common.状态.激活"
            } else {
                "关卡.Common.状态.常态"
            };
            if let Some(upd) = scene.update_entity_state_tag(
                &state.assets.tables.gameplay_tag_remap,
                nid,
                state_name,
            ) {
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
    if let Some(prev_id) = replaced_prev {
        let _ = state.conn.push_msg(
            PortalReplaceNotify::MSG_ID,
            &PortalReplaceNotify {
                NewCreatorId: creator_id,
                EntityId: prev_id,
            },
        );
    }
    flush_quest_condition_changed(state);
    Ok(AwakeDynamicPortalResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_inst_entity_teleport_request(
    state: &mut State,
    req: InstEntityTeleportRequest,
) -> Result<InstEntityTeleportResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("inst:ent_tp:{}", req.InstId),
        i64::from(req.EntityConfigId),
    )
    .map_err(|e| e.to_string())?;
    let cur_inst = state
        .scene
        .as_ref()
        .map_or(state.player_components.scene.last_scene_info.instance_id, |s| s.instance_id);
    let target_inst = if req.InstId > 0 { req.InstId } else { cur_inst };
    let target_map = state.assets.resolve_map_config_id(target_inst);
    let tp_data = if req.EntityConfigId > 0 {
        state
            .assets
            .find_level_entity(target_map, i64::from(req.EntityConfigId))
            .or_else(|| {
                state
                    .assets
                    .find_level_entity(target_inst, i64::from(req.EntityConfigId))
            })
            .and_then(|cfg| {
                let pos = entity_world_pos(cfg.as_ref())?;
                let rot = entity_world_rot(cfg.as_ref());
                Some((target_inst, target_map, pos, rot))
            })
    } else {
        None
    };
    if let Some((inst_id, map_id, pos, rot)) = tp_data {
        let mut events = EventQueue::new();
        state.dismount_active_vehicle();
        if inst_id == cur_inst && state.scene.is_some() {
            {
                let mut qctx = state.quest_context(&mut events);
                quest_actions::update_player_scene_state(&mut qctx, pos, Some(rot))
                    .map_err(|e| e.to_string())?;
            }
            drain_event_queue_best_effort(&mut events, state);
            let _ = state.conn.push_msg(
                TeleportNotify::MSG_ID,
                &TeleportNotify {
                    MapId: map_id,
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
        } else {
            super::teleport::enqueue_scene_transfer(
                state,
                &mut events,
                inst_id,
                pos,
                rot[2],
                None,
            )?;
            drain_event_queue_best_effort(&mut events, state);
        }
    }
    flush_quest_condition_changed(state);
    Ok(InstEntityTeleportResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

fn extract_plot_pos_from_flow_state(val: &Value) -> Option<([f32; 3], Option<[f32; 3]>)> {
    let parse_vec = |v: &Value| -> Option<([f32; 3], Option<[f32; 3]>)> {
        let obj = v.as_object()?;
        let x = read_json_f32(obj.get("X")?)?;
        let y = read_json_f32(obj.get("Y")?)?;
        let z = read_json_f32(obj.get("Z")?)?;
        if !finite_vec3([x, y, z]) {
            return None;
        }
        let rot = obj
            .get("A")
            .and_then(read_json_f32)
            .filter(|a| a.is_finite())
            .map(|yaw| [0.0, 0.0, yaw]);
        Some(([x, y, z], rot))
    };
    if let Some(pos_val) = val.get("Pos")
        && let Some(parsed) = parse_vec(pos_val)
    {
        return Some(parsed);
    }
    if let Some(Value::Array(actions)) = val.get("Actions") {
        for action in actions {
            let Some(name) = action.get("Name").and_then(Value::as_str) else {
                continue;
            };
            if matches!(
                name,
                "SetPlayerPos" | "ClientSetPlayerPos" | "BeginFlowTemplate"
            ) && let Some(params) = action.get("Params")
                && let Some(pos_val) = params.get("Pos")
                && let Some(parsed) = parse_vec(pos_val)
            {
                return Some(parsed);
            }
        }
    }
    None
}

pub fn handle_flow_teleport_to_plot_pos_request(
    state: &mut State,
    req: FlowTeleportToPlotPosRequest,
) -> Result<FlowTeleportToPlotPosResponse, String> {
    let plot_target = state.scene.as_ref().and_then(|scene| {
        let inst_id = scene.instance_id;
        let (flow_name, flow_id, state_id) =
            if req.FlowIncId != 0 && scene.active_flow_inc_id == req.FlowIncId {
                (
                    &scene.active_flow_list_name,
                    scene.active_flow_id,
                    scene.active_flow_state_id,
                )
            } else if req.FlowIncId != 0
                && let Some(af) = scene.async_flows.iter().find(|af| af.inc_id == req.FlowIncId)
            {
                (&af.flow_list_name, af.flow_id, af.state_id)
            } else {
                (
                    &scene.active_flow_list_name,
                    scene.active_flow_id,
                    scene.active_flow_state_id,
                )
            };
        if flow_name.is_empty() || flow_id <= 0 {
            return None;
        }
        let mut found = state
            .assets
            .flow_states
            .get_flow_state(flow_name, flow_id, state_id)
            .ok()
            .flatten()
            .and_then(|v| extract_plot_pos_from_flow_state(&v));
        if found.is_none() && state_id != 1 {
            found = state
                .assets
                .flow_states
                .get_flow_state(flow_name, flow_id, 1)
                .ok()
                .flatten()
                .and_then(|v| extract_plot_pos_from_flow_state(&v));
        }
        found.map(|(pos, rot)| (inst_id, pos, rot))
    });
    if let Some((inst_id, pos, rot)) = plot_target {
        state.dismount_active_vehicle();
        let mut events = EventQueue::new();
        {
            let mut qctx = state.quest_context(&mut events);
            quest_actions::update_player_scene_state(&mut qctx, pos, rot)
                .map_err(|e| e.to_string())?;
        }
        drain_event_queue_best_effort(&mut events, state);
        let rot_vec = rot.unwrap_or([0.0, 0.0, 0.0]);
        let _ = state.conn.push_msg(
            TeleportNotify::MSG_ID,
            &TeleportNotify {
                MapId: state.assets.resolve_map_config_id(inst_id),
                Pos: Some(Vector {
                    X: pos[0],
                    Y: pos[1],
                    Z: pos[2],
                }),
                Rot: Some(Vector {
                    X: rot_vec[0],
                    Y: rot_vec[1],
                    Z: rot_vec[2],
                }),
                Reason: Some(TeleportReason::FlowAction),
                ..Default::default()
            },
        );
    }
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("flow:tp_plot:{}", req.FlowIncId),
    )
    .map_err(|e| e.to_string())?;
    flush_quest_condition_changed(state);
    Ok(FlowTeleportToPlotPosResponse {
        Code: Some(ErrorCode::Success),
    })
}

fn submit_fast_return_bt_node<S: sonoro_gamesv_logic::sink::PushSink + ?Sized>(
    qctx: &mut sonoro_gamesv_logic::helpers::quest_types::QuestContext<'_, S>,
    owner_id: i32,
    tree_inc_id: i64,
    node_id: i32,
) {
    let (is_lp, _) = decode_tree_inc_id(tree_inc_id);
    if is_lp {
        if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(qctx) {
            let _ = level_play::on_submit_level_play_node(&mut lp_ctx, owner_id, tree_inc_id, node_id);
        }
    } else {
        let err = quest_engine::on_submit_node(qctx, owner_id, tree_inc_id, node_id);
        if err.is_ok_and(|e| e != ErrorCode::Success)
            && tree_inc_id <= 0
            && let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(qctx)
        {
            let _ = level_play::on_submit_level_play_node(&mut lp_ctx, owner_id, tree_inc_id, node_id);
        }
    }
}

pub fn handle_quest_fast_return_pos_request(
    state: &mut State,
    req: QuestFastReturnPosRequest,
) -> Result<QuestFastReturnPosResponse, String> {
    if req.NodeId > 0 {
        let mut events = EventQueue::new();
        {
            let mut qctx = state.quest_context(&mut events);
            submit_fast_return_bt_node(&mut qctx, req.TreeOwnerId.max(0), req.TreeIncId, req.NodeId);
        }
        drain_event_queue_best_effort(&mut events, state);
    }
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("quest:fast_ret:{}", req.TreeIncId),
        i64::from(req.NodeId),
    )
    .map_err(|e| e.to_string())?;
    Ok(QuestFastReturnPosResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_fast_return_dungeon_request(
    state: &mut State,
    req: FastReturnDungeonRequest,
) -> Result<FastReturnDungeonResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("wp:fast_ret_node:{}", req.TreeIncId),
        i64::from(req.NodeId),
    )
    .map_err(|e| e.to_string())?;
    let mut events = EventQueue::new();
    {
        let mut qctx = state.quest_context(&mut events);
        if req.NodeId > 0 {
            submit_fast_return_bt_node(&mut qctx, req.TreeOwnerId.max(0), req.TreeIncId, req.NodeId);
        }
        if !req.ContinueInst {
            quest_actions::leave_current_dungeon(&mut qctx, 0).map_err(|e| e.to_string())?;
        }
    }
    drain_event_queue_best_effort(&mut events, state);
    Ok(FastReturnDungeonResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_un_opened_area_pullback_request(
    state: &mut State,
    req: UnOpenedAreaPullbackRequest,
) -> Result<UnOpenedAreaPullbackResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("wp:unopen_pullback:{}", req.TransferEffectId),
        1,
    )
    .map_err(|e| e.to_string())?;
    let pullback = state.scene.as_ref().and_then(|scene| {
        let player = scene.instance.players.first()?;
        let safe_loc = scene.last_spatial_check_loc;
        let cur_loc = player.location;
        let dx = cur_loc[0] - safe_loc[0];
        let dy = cur_loc[1] - safe_loc[1];
        let dz = cur_loc[2] - safe_loc[2];
        ((safe_loc[0] != 0.0 || safe_loc[1] != 0.0 || safe_loc[2] != 0.0)
            && (dx * dx + dy * dy + dz * dz > 1.0))
            .then_some((scene.instance_id, safe_loc))
    });
    if let Some((inst_id, safe_loc)) = pullback {
        state.dismount_active_vehicle();
        let mut events = EventQueue::new();
        {
            let mut qctx = state.quest_context(&mut events);
            quest_actions::update_player_scene_state(&mut qctx, safe_loc, None)
                .map_err(|e| e.to_string())?;
        }
        drain_event_queue_best_effort(&mut events, state);
        let _ = state.conn.push_msg(
            TeleportNotify::MSG_ID,
            &TeleportNotify {
                MapId: inst_id,
                Pos: Some(Vector {
                    X: safe_loc[0],
                    Y: safe_loc[1],
                    Z: safe_loc[2],
                }),
                Reason: Some(TeleportReason::Action),
                ..Default::default()
            },
        );
    }
    flush_quest_condition_changed(state);
    Ok(UnOpenedAreaPullbackResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_revive_request(
    state: &mut State,
    _req: ReviveRequest,
) -> Result<ReviveResponse, String> {
    let mut events = EventQueue::new();
    if let Some(scene) = state.scene.as_mut() {
        let _ = role_helper::push_revive_notify_and_heal_with_dirty(
            &mut state.conn,
            scene,
            &state.assets,
            &state.fs,
            &mut state.player_components.role,
            Some(&state.player_components.map.info),
            &mut events,
            1,
            None,
            Some(&mut state.dirty_saves),
        );
        state.dirty_saves.mark_last_scene_dirty();
    }
    drain_event_queue_best_effort(&mut events, state);
    Ok(ReviveResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_low_memory_change_scene_finish_request(
    state: &mut State,
    events: &mut EventQueue,
    _req: LowMemoryChangeSceneFinishRequest,
) -> Result<LowMemoryChangeSceneFinishResponse, String> {
    if state.scene.is_some() {
        let mut qctx = state.quest_context(events);
        let _ = quest_engine::events::on_program_special_process_finish(&mut qctx);
        let _ = quest_engine::on_scene_loading_finish(&mut qctx);
    }
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        "scene:low_mem_fin:1",
    )
    .map_err(|e| e.to_string())?;
    Ok(LowMemoryChangeSceneFinishResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_inst_entrance_detail_request(
    state: &mut State,
    req: InstEntranceDetailRequest,
) -> Result<InstEntranceDetailResponse, String> {
    let pc = &state.player_components.progress.info;
    let qc = &state.player_components.quest.info;
    let mut list = Vec::new();
    if let Some(entrance) = state
        .assets
        .tables
        .instance_dungeon_entrance
        .get_data_by_id(&req.EntranceId)
    {
        for &inst_id in &entrance.InstanceDungeonList {
            let done = qc.completed_dungeons.contains(&inst_id);
            let arch = match pc.get_key_int(&format!("inst:archive:{inst_id}")) {
                1 => ArchiveType::NormalArchive,
                2 => ArchiveType::OverdueVersion,
                3 => ArchiveType::OverdueTime,
                4 => ArchiveType::OverdueChangeSex,
                _ => ArchiveType::NoneArchive,
            };
            list.push(InstDetailEntry {
                InstId: inst_id,
                ResetTime: pc.get_key_int(&format!("inst:reset:{inst_id}")).max(0),
                Count: i32::from(done),
                ArchiveType: Some(arch),
            });
            if list.len() >= 32 {
                break;
            }
        }
    } else {
        for inst in &state.assets.tables.instance_dungeon.items {
            let done = qc.completed_dungeons.contains(&inst.Id);
            if done || inst.Id == req.EntranceId {
                list.push(InstDetailEntry {
                    InstId: inst.Id,
                    ResetTime: 0,
                    Count: i32::from(done),
                    ArchiveType: Some(ArchiveType::NoneArchive),
                });
                if list.len() >= 32 {
                    break;
                }
            }
        }
    }
    Ok(InstEntranceDetailResponse {
        ErrorCode: Some(ErrorCode::Success),
        LimitEndTime: pc
            .get_key_int(&format!("inst:limit_end:{}", req.EntranceId))
            .max(0),
        EntranceId: req.EntranceId,
        InstDetailEntryList: list,
    })
}

pub fn handle_invite_rechallenge_request(
    state: &mut State,
    _req: InviteRechallengeRequest,
) -> Result<InviteRechallengeResponse, String> {
    {
        let info = &mut state.player_components.progress.info;
        info.set_key_int("inst:rechallenge_invite:1", 1);
        info.set_key_int("inst:rechallenge_res:1", 0);
        info.set_key_int("inst:rechallenge_accept_cnt", 1);
    }
    state.dirty_saves.mark_progress_dirty();
    if let Some(coop) = state.coop_service.as_ref() {
        coop.broadcast_room_except(
            state.player_id,
            InviteRechallengeNotify::MSG_ID,
            &InviteRechallengeNotify {
                InviterPlayerId: state.player_id,
            },
        );
    }
    flush_quest_condition_changed(state);
    Ok(InviteRechallengeResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_receive_rechallenge_request(
    state: &mut State,
    req: ReceiveRechallengeRequest,
) -> Result<ReceiveRechallengeResponse, String> {
    let result = req.Result.unwrap_or(ERechallengeResultResult::Accept);
    let res_val = i64::from(result.to_i32());
    {
        let info = &mut state.player_components.progress.info;
        info.set_key_int("inst:rechallenge_res:1", res_val);
        if result == ERechallengeResultResult::Accept {
            info.add_key_int("inst:rechallenge_accept_cnt", 1);
        } else {
            info.set_key_int("inst:rechallenge_invite:1", 0);
        }
    }
    state.dirty_saves.mark_progress_dirty();
    let notify = ReceiveRechallengeNotify {
        PlayerId: state.player_id,
        Result: Some(result),
    };
    if let Some(coop) = state.coop_service.as_ref() {
        coop.broadcast_room_except(
            state.player_id,
            ReceiveRechallengeNotify::MSG_ID,
            &notify,
        );
    }
    flush_quest_condition_changed(state);
    Ok(ReceiveRechallengeResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_level_sequence_frame_event_action_request(
    state: &mut State,
    req: LevelSequenceFrameEventActionRequest,
) -> Result<LevelSequenceFrameEventActionResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("level_seq:evt:{}", req.EntityId),
    )
    .map_err(|e| e.to_string())?;
    let entity_config_id = state
        .scene
        .as_ref()
        .and_then(|s| s.find_config_id_by_net_id(req.EntityId))
        .or_else(|| i32::try_from(req.EntityId).ok())
        .unwrap_or(0);
    let key = String::from_utf8_lossy(&req.Key).into_owned();
    let seq_actions = state.scene.as_ref().and_then(|s| {
        if entity_config_id <= 0 {
            return None;
        }
        let lcfg = state
            .assets
            .find_level_entity(s.instance_id, i64::from(entity_config_id))?;
        let mut comps = lcfg.ComponentsData.clone();
        if let Some(tpl) = state.assets.find_template_config(&lcfg.BlueprintType) {
            tpl.ComponentsData.merge_into(&mut comps);
        }
        let comp = match comps.find_extra_entry(
            sonoro_gamesv_data::tables::entity_components::extra::ExtraKind::LevelSequenceFrameEventComponent,
        ) {
            Some(sonoro_gamesv_data::tables::entity_components::extra::ExtraEntry::LevelSequenceFrameEventComponent(c)) => c,
            _ => return None,
        };
        if comp.Disabled.unwrap_or(false) {
            return None;
        }
        let actions: Vec<Value> = comp
            .ForwardSections
            .iter()
            .chain(comp.BackWardSections.iter())
            .filter(|sec| sec.Key == key && !sec.ActionList.is_empty())
            .flat_map(|sec| sec.ActionList.iter().cloned())
            .collect();
        if actions.is_empty() { None } else { Some(actions) }
    });
    let mut events = EventQueue::new();
    {
        let mut qctx = state.quest_context(&mut events);
        if let Some(actions) = seq_actions {
            let _ = quest_engine::triggers::execute_entity_actions(
                &mut qctx,
                req.EntityId,
                entity_config_id,
                &actions,
            );
        }
        quest_engine::on_level_sequence_mark_reached(&mut qctx, entity_config_id, &key)
            .map_err(|e| e.to_string())?;
    }
    drain_event_queue_best_effort(&mut events, state);
    Ok(LevelSequenceFrameEventActionResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_loading_level_area_request(
    state: &mut State,
    _req: LoadingLevelAreaRequest,
) -> Result<LoadingLevelAreaResponse, String> {
    let configs = state
        .assets
        .tables
        .loading_level_area
        .items
        .iter()
        .filter(|row| row.BeginTime > 0 || row.EndTime > 0 || row.IsLimitShow)
        .map(|row| LoadingAreaConfig {
            Id: row.Id,
            BeginTime: row.BeginTime,
            EndTime: row.EndTime,
        })
        .collect();
    Ok(LoadingLevelAreaResponse {
        LimitConfigs: configs,
    })
}

pub fn handle_lst_battle_record_request(
    state: &mut State,
    _req: LstBattleRecordRequest,
) -> Result<LstBattleRecordResponse, String> {
    state
        .player_components
        .progress
        .info
        .add_key_int("battle:record_req", 1);
    state.dirty_saves.mark_progress_dirty();
    Ok(LstBattleRecordResponse {
        ErrorCode: Some(ErrorCode::Success),
        ..Default::default()
    })
}

pub fn handle_quest_ready_for_give_up_request(
    state: &mut State,
    req: QuestReadyForGiveUpRequest,
) -> Result<QuestReadyForGiveUpResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("quest:ready_giveup:{}", req.QuestId),
    )
    .map_err(|e| e.to_string())?;
    Ok(QuestReadyForGiveUpResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

// =========================================================================
// Formation, Roles, Shop, Cooking & Inventory
// =========================================================================

pub fn handle_update_fight_role_request(
    state: &mut State,
    req: UpdateFightRoleRequest,
) -> Result<UpdateFightRoleResponse, String> {
    let valid_role_ids: Vec<i32> = {
        let role_map = &state.player_components.role.role_map;
        req.RoleIds
            .iter()
            .copied()
            .filter(|rid| *rid > 0 && role_map.contains_key(rid))
            .collect()
    };
    if !valid_role_ids.is_empty()
        && let Some(idx) = state
            .scene
            .as_ref()
            .and_then(|s| usize::try_from(s.formation_info.cur_formation).ok())
    {
        let mut events = EventQueue::new();
        let now_ms = energy::now_seconds() * 1000;
        let err_opt = super::formation::apply_current_formation_roles(
            state,
            &mut events,
            idx,
            &valid_role_ids,
            req.CurRoleId,
            now_ms,
        )?;
        drain_event_queue_best_effort(&mut events, state);
        if let Some(err) = err_opt {
            return Ok(UpdateFightRoleResponse {
                ErrorCode: Some(err),
            });
        }
    }
    Ok(UpdateFightRoleResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_reorder_formation_request(
    state: &mut State,
    req: ReorderFormationRequest,
) -> Result<ReorderFormationResponse, String> {
    let mut events = EventQueue::new();
    if let Some(scene) = state.scene.as_mut()
        && !scene.formation_info.formations.is_empty()
    {
        let count = scene.formation_info.formations.len() as i32;
        if req.FormationId < 1
            || req.FormationId > count
            || req.TargetId < 1
            || req.TargetId > count
        {
            return Ok(ReorderFormationResponse {
                ErrorCode: Some(ErrorCode::ErrFormationIdOutOfRange),
            });
        }
        let src_idx = (req.FormationId - 1) as usize;
        let dst_idx = (req.TargetId - 1) as usize;
        if src_idx != dst_idx {
            if src_idx < dst_idx {
                scene.formation_info.formations[src_idx..=dst_idx].rotate_left(1);
            } else {
                scene.formation_info.formations[dst_idx..=src_idx].rotate_right(1);
            }
            if let Ok(cur) = usize::try_from(scene.formation_info.cur_formation) {
                scene.formation_info.cur_formation = if cur == src_idx {
                    dst_idx as i32
                } else if src_idx < dst_idx && cur > src_idx && cur <= dst_idx {
                    (cur - 1) as i32
                } else if src_idx > dst_idx && cur >= dst_idx && cur < src_idx {
                    (cur + 1) as i32
                } else {
                    cur as i32
                };
            }
            state.dirty_saves.mark_scene_persistent_dirty();
            events.enqueue(Event::UpdateFormations {
                player_id: state.player_id,
                formation_id: scene.formation_info.cur_formation + 1,
                role_ids: Vec::new(),
            });
        }
    }
    drain_event_queue_best_effort(&mut events, state);
    Ok(ReorderFormationResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_scene_group_data_and_cur_formation_entity_request(
    state: &mut State,
    _req: SceneGroupDataAndCurFormationEntityRequest,
) -> Result<SceneGroupDataAndCurFormationEntityResponse, String> {
    let saved_group = state
        .player_components
        .progress
        .info
        .get_key_int("scene_group:active");
    let cur_group = if saved_group > 0 {
        saved_group as i32
    } else {
        1
    };
    let mut groups = Vec::new();
    let mut cur_role_entities = Vec::new();
    let now_ms = energy::now_seconds() * 1000;
    let player_id = state.player_id;
    let assets = state.assets.clone();
    if let Some(scene) = state.scene.as_mut()
        && let Ok(idx) = usize::try_from(scene.formation_info.cur_formation)
        && let Some(form) = scene.formation_info.formations.get(idx).cloned()
    {
        let mut role_infos = Vec::new();
        for r in form.roles.iter().flatten() {
            role_infos.push(SceneRoleInformation {
                RoleId: r.role_id,
                EntityId: r.entity_id,
                OnStageOutOfControl: r.on_stage_without_control,
            });
            if r.entity_id > 0
                && let Ok(epb) = entity_proto::build_optional(
                    &assets,
                    scene,
                    Some(&mut state.buff_timers),
                    r.entity_id,
                    now_ms,
                )
            {
                cur_role_entities.push(epb);
            }
        }
        let living_status = role_helper::formation_living_status(scene, &form);
        groups.push(PlayerSceneGroupDataList {
            PlayerId: player_id,
            PlayerSceneGroupData: vec![PlayerSceneGroupData {
                Group: cur_group,
                FightRoleInfos: role_infos,
                CurRole: form.cur_role,
                LivingStatus: Some(living_status),
                ..Default::default()
            }],
            CurrentGroup: cur_group,
        });
    }
    Ok(SceneGroupDataAndCurFormationEntityResponse {
        ErrorCode: Some(ErrorCode::Success),
        PlayerSceneGroupDataList: groups,
        CurFormationRoleEntitys: cur_role_entities,
    })
}

pub fn handle_update_scene_group_data_request(
    state: &mut State,
    req: UpdateSceneGroupDataRequest,
) -> Result<UpdateSceneGroupDataResponse, String> {
    let target_enum = req.TargetGroup.unwrap_or_default();
    let grp = i64::from(target_enum.to_i32());
    let info = &mut state.player_components.progress.info;
    info.set_key_int("scene_group:active", grp);
    for (idx, &eid) in req.EntityIds.iter().enumerate() {
        info.set_key_int(&format!("scene_group:{grp}:{idx}"), eid);
    }
    state.dirty_saves.mark_progress_dirty();

    let mut phantom_switched = false;
    if let Some(scene) = state.scene.as_mut() {
        if target_enum == sonoro_proto::enums::ESceneRolesGroup::Phantom {
            let target_eid = (req.CurEntId > 0
                && scene.phantom_role_entity_ids.contains(&req.CurEntId))
            .then_some(req.CurEntId)
            .or_else(|| {
                req.EntityIds
                    .iter()
                    .copied()
                    .find(|eid| scene.phantom_role_entity_ids.contains(eid))
            })
            .or_else(|| scene.phantom_role_entity_ids.first().copied());
            if let Some(phantom_eid) = target_eid
                && let Some(phantom_rid) = scene.entity(phantom_eid).map(|s| s.config.config_id)
            {
                let cur_idx = scene.formation_info.cur_formation as usize;
                let battle_eids: Vec<i64> = scene
                    .formation_info
                    .formations
                    .get(cur_idx)
                    .map(|f| f.roles.iter().flatten().map(|r| r.entity_id).collect())
                    .unwrap_or_default();
                let mut vis_pack: Vec<sonoro_proto::pb::CombatReceiveData> = Vec::new();
                for eid in battle_eids {
                    if scene.entity(eid).is_some_and(|s| s.visible) {
                        let _ = scene.set_entity_visibility(eid, false, &mut vis_pack);
                    }
                }
                for eid in scene.phantom_role_entity_ids.clone() {
                    let should_vis = eid == phantom_eid;
                    if scene.entity(eid).is_some_and(|s| s.visible != should_vis) {
                        let _ = scene.set_entity_visibility(eid, should_vis, &mut vis_pack);
                    }
                }
                if !vis_pack.is_empty() {
                    let _ = state.conn.push_msg(
                        CombatReceivePackNotify::MSG_ID,
                        &CombatReceivePackNotify { Data: vis_pack },
                    );
                }
                phantom_switched = scene.phantom_cur_role != phantom_rid;
                scene.set_phantom_cur_role(
                    phantom_rid,
                    Some(&state.assets),
                    sonoro_gamesv_logic::scene::now_millis(),
                );
                let _ = state.conn.push_msg(
                    sonoro_proto::pb::SwitchSceneGroupNotify::MSG_ID,
                    &sonoro_proto::pb::SwitchSceneGroupNotify {
                        PlayerId: state.player_id,
                        Group: sonoro_proto::enums::ESceneRolesGroup::Phantom.to_i32(),
                    },
                );
            }
        } else if target_enum == sonoro_proto::enums::ESceneRolesGroup::Battle
            && scene.phantom_cur_role != 0
        {
            scene.set_phantom_cur_role(
                0,
                Some(&state.assets),
                sonoro_gamesv_logic::scene::now_millis(),
            );
            phantom_switched = true;
            let mut vis_pack: Vec<sonoro_proto::pb::CombatReceiveData> = Vec::new();
            for eid in scene.phantom_role_entity_ids.clone() {
                if scene.entity(eid).is_some_and(|s| s.visible) {
                    let _ = scene.set_entity_visibility(eid, false, &mut vis_pack);
                }
            }
            let battle_eid = scene.current_role_entity_id();
            if battle_eid > 0 && scene.entity(battle_eid).is_some_and(|s| !s.visible) {
                let _ = scene.set_entity_visibility(battle_eid, true, &mut vis_pack);
            }
            if !vis_pack.is_empty() {
                let _ = state.conn.push_msg(
                    CombatReceivePackNotify::MSG_ID,
                    &CombatReceivePackNotify { Data: vis_pack },
                );
            }
            let _ = state.conn.push_msg(
                sonoro_proto::pb::SwitchSceneGroupNotify::MSG_ID,
                &sonoro_proto::pb::SwitchSceneGroupNotify {
                    PlayerId: state.player_id,
                    Group: sonoro_proto::enums::ESceneRolesGroup::Battle.to_i32(),
                },
            );
        }
    }
    if phantom_switched {
        flush_quest_condition_changed(state);
    }
    Ok(UpdateSceneGroupDataResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_switch_battle_mode_request(
    state: &mut State,
    req: SwitchBattleModeRequest,
) -> Result<SwitchBattleModeResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        "battle:client_mode",
        i64::from(req.Client),
    )
    .map_err(|e| e.to_string())?;
    Ok(SwitchBattleModeResponse { Client: req.Client })
}

pub fn handle_resonant_chain_optional_limit_request(
    _state: &mut State,
    _req: ResonantChainOptionalLimitRequest,
) -> Result<ResonantChainOptionalLimitResponse, String> {
    Ok(ResonantChainOptionalLimitResponse {
        Limit: 10,
        ..Default::default()
    })
}

pub fn handle_food_process_request(
    state: &mut State,
    req: FoodProcessRequest,
) -> Result<FoodProcessResponse, String> {
    let count = req.CookCount;
    if count <= 0 {
        return Ok(FoodProcessResponse {
            Code: Some(ErrorCode::ErrCookingCount),
            Id: req.Id,
            ..Default::default()
        });
    }
    let Some(cp) = state
        .assets
        .tables
        .cook_processed
        .get_data_by_id(&req.Id)
    else {
        return Ok(FoodProcessResponse {
            Code: Some(ErrorCode::ErrCookingProcessNotFound),
            Id: req.Id,
            ..Default::default()
        });
    };
    let final_item_id = cp.FinalItemId;
    let mut costs = Vec::new();
    if !cp.ConsumeItemsId.is_empty() {
        for entry in &cp.ConsumeItemsId {
            if entry.ItemId <= 0 || entry.Count <= 0 {
                continue;
            }
            let Some(scaled) = entry.Count.checked_mul(count) else {
                return Ok(FoodProcessResponse {
                    Code: Some(ErrorCode::ErrCookingCount),
                    Id: req.Id,
                    ..Default::default()
                });
            };
            costs.push(CostItem {
                id: entry.ItemId,
                count: scaled,
            });
        }
    } else {
        for it in &req.PrimaryFood {
            if it.ItemId <= 0 || it.ItemNum <= 0 {
                continue;
            }
            let Some(scaled) = it.ItemNum.checked_mul(count) else {
                return Ok(FoodProcessResponse {
                    Code: Some(ErrorCode::ErrCookingCount),
                    Id: req.Id,
                    ..Default::default()
                });
            };
            costs.push(CostItem {
                id: it.ItemId,
                count: scaled,
            });
        }
    }
    drop(cp);
    if !costs.is_empty() {
        let ok = consume::consume_costs(
        &mut state.conn,
        Some(&mut state.dirty_saves),
        &state.fs,
            &mut state.player_components.basic,
            &mut state.player_components.inventory,
            &costs,
        )
        .map_err(|e| e.to_string())?;
        if !ok {
            return Ok(FoodProcessResponse {
                Code: Some(ErrorCode::ErrItemNotEnough),
                Id: req.Id,
                ..Default::default()
            });
        }
    }
    let mut final_food = Vec::new();
    if final_item_id > 0 {
        let mut rctx = state.reward_context();
        reward::grant_items(
            &mut rctx,
            req.Id,
            false,
            &[RewardItem {
                item_id: final_item_id,
                count,
            }],
            2,
        )
        .map_err(|e| e.to_string())?;
        final_food.push(SingleItemInfo {
            ItemId: final_item_id,
            ItemNum: count,
        });
    }
    Ok(FoodProcessResponse {
        Code: Some(ErrorCode::Success),
        FinalFood: final_food,
        Id: req.Id,
        ..Default::default()
    })
}

fn hide_discarded_weapon(state: &mut State, entity_id: i64) {
    if let Some(scene) = state.scene.as_mut() {
        let mut cpack = Vec::new();
        if scene.set_entity_visibility(entity_id, false, &mut cpack) && !cpack.is_empty() {
            let _ = state.conn.push_msg(
                sonoro_proto::pb::CombatReceivePackNotify::MSG_ID,
                &sonoro_proto::pb::CombatReceivePackNotify { Data: cpack },
            );
        }
    }
}

pub fn handle_discard_weapon_request(
    state: &mut State,
    req: DiscardWeaponRequest,
) -> Result<DiscardWeaponResponse, String> {
    hide_discarded_weapon(state, req.EntityId);
    Ok(DiscardWeaponResponse { DiscardSucc: true })
}

pub fn handle_discard_weapon_push(
    state: &mut State,
    push: DiscardWeaponPush,
) -> Result<(), String> {
    hide_discarded_weapon(state, push.EntityId);
    Ok(())
}

// =========================================================================
// Map, Explore, Skins, Music, Profile, Settings & Misc Sync
// =========================================================================

pub fn handle_last_big_scene_mini_map_info_request(
    state: &mut State,
    _req: LastBigSceneMiniMapInfoRequest,
) -> Result<LastBigSceneMiniMapInfoResponse, String> {
    let mut px = 0.0f32;
    let mut py = 0.0f32;
    let mut pz = 0.0f32;
    let mut pa = 0.0f32;
    if let Some(scene) = state.scene.as_ref() {
        for player in &scene.instance.players {
            if player.id == state.player_id {
                px = player.location[0];
                py = player.location[1];
                pz = player.location[2];
                pa = player.rotation[2];
                break;
            }
        }
    }
    Ok(LastBigSceneMiniMapInfoResponse {
        Code: Some(ErrorCode::Success),
        PosX: px,
        PosY: py,
        PosZ: pz,
        PosA: pa,
    })
}

fn dist_sq3(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    dx * dx + dy * dy + dz * dz
}

pub fn handle_navigation_find_path_request(
    state: &mut State,
    req: NavigationFindPathRequest,
) -> Result<NavigationFindPathResponse, String> {
    let mut path = Vec::new();
    if let Some(s) = &req.StartPos {
        path.push(s.clone());
    }
    if let (Some(s), Some(e)) = (&req.StartPos, &req.EndPos) {
        let start3 = [s.X, s.Y, s.Z];
        let end3 = [e.X, e.Y, e.Z];
        let map_id = state
            .assets
            .resolve_map_config_id(if req.MapId > 0 { req.MapId } else { 8 });
        let match_r2 = 1500.0f32 * 1500.0f32;
        for &idx in state.assets.indexes.spawnable_indices_for_map(map_id) {
            let Some(lcfg) = state.assets.get_level_entity_by_idx(idx) else {
                continue;
            };
            let Some(sc) = &lcfg.ComponentsData.SplineComponent else {
                continue;
            };
            let Some(pts) = sc
                .Option
                .as_ref()
                .and_then(Value::as_object)
                .and_then(|o| o.get("Points"))
                .and_then(Value::as_array)
            else {
                continue;
            };
            if pts.len() < 2 {
                continue;
            }
            let base = entity_world_pos(lcfg.as_ref()).unwrap_or([0.0; 3]);
            let rot = entity_world_rot(lcfg.as_ref());
            let (Some(fp), Some(lp)) = (
                pts.first()
                    .and_then(Value::as_object)
                    .and_then(|o| o.get("Position"))
                    .and_then(Value::as_object),
                pts.last()
                    .and_then(Value::as_object)
                    .and_then(|o| o.get("Position"))
                    .and_then(Value::as_object),
            ) else {
                continue;
            };
            let off0 = gravity::rotate_local_offset_ue(read_json_pos3_offsets(fp), rot);
            let off1 = gravity::rotate_local_offset_ue(read_json_pos3_offsets(lp), rot);
            let p0 = [base[0] + off0[0], base[1] + off0[1], base[2] + off0[2]];
            let p1 = [base[0] + off1[0], base[1] + off1[1], base[2] + off1[2]];
            let forward = dist_sq3(start3, p0) <= match_r2 && dist_sq3(end3, p1) <= match_r2;
            let reverse = dist_sq3(start3, p1) <= match_r2 && dist_sq3(end3, p0) <= match_r2;
            if !forward && !reverse {
                continue;
            }
            let iter: Box<dyn Iterator<Item = &Value>> = if forward {
                Box::new(pts.iter())
            } else {
                Box::new(pts.iter().rev())
            };
            for item in iter {
                let Some(pv) = item
                    .as_object()
                    .and_then(|o| o.get("Position"))
                    .and_then(Value::as_object)
                else {
                    continue;
                };
                let off = gravity::rotate_local_offset_ue(read_json_pos3_offsets(pv), rot);
                path.push(Vector {
                    X: base[0] + off[0],
                    Y: base[1] + off[1],
                    Z: base[2] + off[2],
                });
            }
            break;
        }
    }
    if let Some(e) = req.EndPos {
        path.push(e);
    }
    Ok(NavigationFindPathResponse {
        ErrorCode: Some(ErrorCode::Success),
        PosList: path,
    })
}

pub(crate) const MAX_TREASURE_BOX_SLOTS: usize = 3;

pub(crate) fn save_and_push_treasure_slots(
    state: &mut State,
    slots: &[i64],
) -> Result<(), String> {
    let trimmed: Vec<i64> = if slots.len() > MAX_TREASURE_BOX_SLOTS {
        slots[slots.len() - MAX_TREASURE_BOX_SLOTS..].to_vec()
    } else {
        slots.to_vec()
    };
    let str_buf: String = trimmed
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let pb_slots: Vec<TreasureBoxSlotInfo> = trimmed
        .iter()
        .map(|&id| TreasureBoxSlotInfo {
            DetectionSlotId: id,
            MarkId: 1,
        })
        .collect();
    state
        .player_components
        .progress
        .info
        .set_key_str("treasure_slots", &str_buf);
    state.dirty_saves.mark_progress_dirty();
    let _ = state.conn.push_msg(
        TreasureBoxSlotAllInfoNotify::MSG_ID,
        &TreasureBoxSlotAllInfoNotify {
            AllTreasureBoxSlotInfo: pb_slots,
        },
    );
    Ok(())
}

pub(crate) fn read_treasure_slots(state: &State, skip_id: Option<i64>) -> Vec<i64> {
    let raw = state
        .player_components
        .progress
        .info
        .get_key_str("treasure_slots");
    if raw.is_empty() {
        return Vec::new();
    }
    raw.split(',')
        .filter_map(|tok| tok.parse::<i64>().ok())
        .filter(|&v| v > 0 && skip_id != Some(v))
        .collect()
}

pub(crate) fn alloc_treasure_box_slot(state: &mut State) -> Result<i64, String> {
    let mut slots = read_treasure_slots(state, None);
    let slot_id = state
        .player_components
        .progress
        .info
        .add_key_int("treasure_slot:next", 1);
    slots.push(slot_id);
    if slots.len() > MAX_TREASURE_BOX_SLOTS {
        slots.drain(0..(slots.len() - MAX_TREASURE_BOX_SLOTS));
    }
    save_and_push_treasure_slots(state, &slots)?;
    Ok(slot_id)
}

pub fn handle_add_treasure_box_slot_request(
    state: &mut State,
    _req: AddTreasureBoxSlotRequest,
) -> Result<AddTreasureBoxSlotResponse, String> {
    let slot_id = alloc_treasure_box_slot(state)?;
    Ok(AddTreasureBoxSlotResponse {
        Code: Some(ErrorCode::Success),
        TreasureBoxSlotInfo: Some(TreasureBoxSlotInfo {
            DetectionSlotId: slot_id,
            MarkId: 1,
        }),
    })
}

pub fn handle_remove_treasure_box_slot_request(
    state: &mut State,
    req: RemoveTreasureBoxSlotRequest,
) -> Result<RemoveTreasureBoxSlotResponse, String> {
    let slots = read_treasure_slots(state, Some(req.DetectionSlotId));
    save_and_push_treasure_slots(state, &slots)?;
    Ok(RemoveTreasureBoxSlotResponse {
        Code: Some(ErrorCode::Success),
    })
}

pub fn handle_explore_activity_task_reward_request(
    state: &mut State,
    req: ExploreActivityTaskRewardRequest,
) -> Result<ExploreActivityTaskRewardResponse, String> {
    if req.TaskId <= 0
        || state
            .assets
            .reward_index
            .get_row("ExploreActivityTask", i64::from(req.TaskId))
            .is_none()
    {
        return Ok(ExploreActivityTaskRewardResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
        });
    }
    let key = format!("explore_task:{}", req.TaskId);
    if state.player_components.progress.info.mark_claim(&key) {
        let mut rctx = state.reward_context();
        reward::grant_table_reward(
            &mut rctx,
            "ExploreActivityTask",
            i64::from(req.TaskId),
            false,
            true,
            1,
            &[],
            None,
        )
        .map_err(|e| e.to_string())?;
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(ExploreActivityTaskRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_mul_fishing_illustrated_reward_request(
    state: &mut State,
    req: MulFishingIllustratedRewardRequest,
) -> Result<MulFishingIllustratedRewardResponse, String> {
    let mut claimed = Vec::new();
    for &rid in &req.RewardId {
        if rid <= 0
            || state
                .assets
                .reward_index
                .get_row("FishingIllustratedReward", i64::from(rid))
                .is_none()
        {
            continue;
        }
        if state
            .player_components
            .progress
            .info
            .mark_claim(&format!("fish_ill:{rid}"))
        {
            let mut rctx = state.reward_context();
            reward::grant_table_reward(
                &mut rctx,
                "FishingIllustratedReward",
                i64::from(rid),
                false,
                true,
                1,
                &[],
                None,
            )
            .map_err(|e| e.to_string())?;
            claimed.push(rid);
        }
    }
    if !claimed.is_empty() {
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(MulFishingIllustratedRewardResponse {
        RewardId: claimed,
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_online_motor_activity_level_request(
    state: &mut State,
    req: OnlineMotorActivityLevelRequest,
) -> Result<OnlineMotorActivityLevelResponse, String> {
    let rtype = req.RewardType.map(|t| t.to_i32()).unwrap_or(0);
    let mut claimed_any = false;
    for &rid in &req.RewardIds {
        if rid <= 0
            || state
                .assets
                .reward_index
                .get_row("OnlineMotorGlobalTask", i64::from(rid))
                .is_none()
        {
            continue;
        }
        if state
            .player_components
            .progress
            .info
            .mark_claim(&format!("online_motor:{rtype}:{rid}"))
        {
            let mut rctx = state.reward_context();
            reward::grant_table_reward(
                &mut rctx,
                "OnlineMotorGlobalTask",
                i64::from(rid),
                false,
                true,
                1,
                &[],
                None,
            )
            .map_err(|e| e.to_string())?;
            claimed_any = true;
        }
    }
    if claimed_any {
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(OnlineMotorActivityLevelResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_player_create_psn_session_request(
    state: &mut State,
    req: PlayerCreatePsnSessionRequest,
) -> Result<PlayerCreatePsnSessionResponse, String> {
    if !req.PsnSessionId.is_empty() {
        pb_kv::persist_str(&mut state.dirty_saves,
            &mut state.player_components.progress,
            "psn:session_id",
            &String::from_utf8_lossy(&req.PsnSessionId),
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(PlayerCreatePsnSessionResponse::default())
}

pub fn handle_player_psn_info_get_request(
    state: &mut State,
    req: PlayerPsnInfoGetRequest,
) -> Result<PlayerPsnInfoGetResponse, String> {
    if !req.PsnOnlineId.is_empty() {
        pb_kv::persist_str(&mut state.dirty_saves,
            &mut state.player_components.progress,
            "psn:online_id",
            &String::from_utf8_lossy(&req.PsnOnlineId),
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(PlayerPsnInfoGetResponse {
        ErrorCode: Some(ErrorCode::Success),
        ..Default::default()
    })
}

pub fn handle_player_xbox_info_get_request(
    state: &mut State,
    req: PlayerXboxInfoGetRequest,
) -> Result<PlayerXboxInfoGetResponse, String> {
    if !req.XboxOnlineId.is_empty() {
        pb_kv::persist_str(&mut state.dirty_saves,
            &mut state.player_components.progress,
            "xbox:online_id",
            &String::from_utf8_lossy(&req.XboxOnlineId),
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(PlayerXboxInfoGetResponse {
        ErrorCode: Some(ErrorCode::Success),
        ..Default::default()
    })
}

pub fn handle_psn_setting_update_request(
    state: &mut State,
    req: PsnSettingUpdateRequest,
) -> Result<PsnSettingUpdateResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        "psn:only_play",
        i64::from(req.MatchPsnUser),
    )
    .map_err(|e| e.to_string())?;
    Ok(PsnSettingUpdateResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_xbox_setting_update_request(
    state: &mut State,
    req: XboxSettingUpdateRequest,
) -> Result<XboxSettingUpdateResponse, String> {
    let info = &mut state.player_components.progress.info;
    info.set_key_int("setting:xbox_match", i64::from(req.MatchXboxUser));
    info.set_key_int(
        "setting:xbox_block_ugc",
        i64::from(req.XboxBlockUserCreatedContentViewing),
    );
    state.dirty_saves.mark_progress_dirty();
    Ok(XboxSettingUpdateResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_common_touch_ui_setting_update_request(
    state: &mut State,
    req: CommonTouchUiSettingUpdateRequest,
) -> Result<CommonTouchUiSettingUpdateResponse, String> {
    for btn in &req.MobileButtonSettings {
        pb_kv::save_msg(&mut state.dirty_saves,
            &mut state.player_components.progress,
            &format!("ui:touch_btn:{}", btn.Id),
            btn,
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(CommonTouchUiSettingUpdateResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_mobile_button_setting_update_request(
    state: &mut State,
    req: MobileButtonSettingUpdateRequest,
) -> Result<MobileButtonSettingUpdateResponse, String> {
    for btn in &req.MobileButtonSettings {
        pb_kv::save_msg(&mut state.dirty_saves,
            &mut state.player_components.progress,
            &format!("ui:mobile_btn:{}", btn.Id),
            btn,
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(MobileButtonSettingUpdateResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_chat_mute_player_request(
    state: &mut State,
    req: ChatMutePlayerRequest,
) -> Result<ChatMutePlayerResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("chat_mute:{}", req.TargetUID),
        i64::from(req.Mute),
    )
    .map_err(|e| e.to_string())?;
    Ok(ChatMutePlayerResponse {
        RemoveMutes: if !req.Mute {
            vec![req.TargetUID]
        } else {
            Vec::new()
        },
        ErrorCode: Some(ErrorCode::Success),
    })
}

// =========================================================================
// Client Pushes & UDP Movement Broadcast
// =========================================================================

pub fn handle_entity_simply_move_info_package_push(
    state: &mut State,
    push: EntitySimplyMoveInfoPackagePush,
) -> Result<(), String> {
    if state.scene.is_none() {
        return Ok(());
    }
    let mut changed = false;
    let mut moved_cfg_ids = Vec::new();
    for mv in push.MoveInfos {
        let Some(loc) = mv.Location else {
            continue;
        };
        let pos = [loc.X, loc.Y, loc.Z];
        if persist_world_entity_transform(state, mv.EntityId, pos, mv.Rotation)? {
            changed = true;
        }
        if clear_reached_scene_item_move_target(state, mv.EntityId, pos) {
            changed = true;
        }
        if let Some(cfg_id) = state
            .scene
            .as_ref()
            .and_then(|s| s.find_config_id_by_net_id(mv.EntityId))
            && cfg_id > 0
            && !moved_cfg_ids.contains(&cfg_id)
        {
            moved_cfg_ids.push(cfg_id);
        }
    }
    if changed {
        state.dirty_saves.mark_progress_dirty();
    }
    if !moved_cfg_ids.is_empty() {
        let mut events = EventQueue::new();
        {
            let mut qctx = state.quest_context(&mut events);
            let _ = quest_engine::events::on_non_player_entity_moves(&mut qctx, &moved_cfg_ids);
        }
        drain_event_queue_best_effort(&mut events, state);
    }
    Ok(())
}

pub fn handle_move_scene_item_push(
    state: &mut State,
    push: MoveSceneItemPush,
) -> Result<(), String> {
    if state.scene.is_none() {
        return Ok(());
    }
    let Some(combat_common) = push.CombatCommon else {
        return Ok(());
    };
    let Some(mv) = push.MoveInfos.into_iter().last() else {
        return Ok(());
    };
    let Some(loc) = mv.Location else {
        return Ok(());
    };
    let pos = [loc.X, loc.Y, loc.Z];
    let mut changed =
        persist_world_entity_transform(state, combat_common.EntityId, pos, mv.Rotation.clone())?;
    if clear_reached_scene_item_move_target(state, combat_common.EntityId, pos) {
        changed = true;
    }
    if changed {
        state.dirty_saves.mark_progress_dirty();
    }
    if let Some(cfg_id) = state
        .scene
        .as_ref()
        .and_then(|s| s.find_config_id_by_net_id(combat_common.EntityId))
        && cfg_id > 0
    {
        let projector_matched = mv.Rotation.as_ref().is_some_and(|rot| {
            let inst_id = state.scene.as_ref().map_or(8, |s| s.instance_id);
            projector_rotation_matched(&state.assets, inst_id, cfg_id, rot)
        });
        let mut events = EventQueue::new();
        {
            let mut qctx = state.quest_context(&mut events);
            if projector_matched {
                let mut cbs = quest_engine::action_callbacks();
                cbs.self_entity_config_id = cfg_id;
                let _ = quest_actions::apply_entity_state_change(
                    &mut qctx,
                    &cbs,
                    cfg_id,
                    "关卡.Common.状态.完成",
                );
            }
            let _ = quest_engine::events::on_non_player_entity_moves(&mut qctx, &[cfg_id]);
            if projector_matched {
                let _ = quest_engine::on_condition_state_changed(&mut qctx);
            }
        }
        drain_event_queue_best_effort(&mut events, state);
    }
    Ok(())
}

fn projector_rotation_matched(
    assets: &Assets,
    inst_id: i32,
    cfg_id: i32,
    rot: &Rotator,
) -> bool {
    let has_instance_listener = assets
        .find_level_entity(inst_id, i64::from(cfg_id))
        .and_then(|lcfg| lcfg.ComponentsData.ConditionListenerComponent.clone())
        .is_some_and(|cl| !cl.Disabled.unwrap_or(false));
    if has_instance_listener {
        return false;
    }
    let Some(resolved) = level_play::resolve_entity_config(assets, inst_id, i64::from(cfg_id))
    else {
        return false;
    };
    let Some(proj) = resolved
        .components
        .extra
        .iter()
        .chain(resolved.components.template_extra.iter())
        .find_map(|e| match e {
            ExtraEntry::ProjectorComponent(p) if !p.Disabled.unwrap_or(false) => Some(p),
            _ => None,
        })
    else {
        return false;
    };
    if proj.RotationTargetAngles.is_empty() {
        return false;
    }
    let tol = proj.MatchTolerance.unwrap_or(10).max(1) as f32;
    let angle_close = |cur: f32, target: f64| -> bool {
        let diff = ((cur - target as f32).rem_euclid(360.0) + 540.0).rem_euclid(360.0) - 180.0;
        diff.abs() <= tol
    };
    proj.RotationTargetAngles.iter().any(|entry| {
        let Some(obj) = entry.as_object() else {
            return false;
        };
        let x = obj.get("X").and_then(Value::as_f64).unwrap_or(0.0);
        let y = obj.get("Y").and_then(Value::as_f64).unwrap_or(0.0);
        let z = obj.get("Z").and_then(Value::as_f64).unwrap_or(0.0);
        angle_close(rot.Roll, x) && angle_close(rot.Pitch, y) && angle_close(rot.Yaw, z)
    })
}

fn clear_reached_scene_item_move_target(
    state: &mut State,
    net_id: i64,
    location: [f32; 3],
) -> bool {
    if !finite_vec3(location) {
        return false;
    }
    let Some((inst_id, config_id)) = state
        .scene
        .as_ref()
        .and_then(|s| s.net_id_map.get(&net_id).map(|&idx| (s.instance_id, s.entities[idx].config.config_id)))
    else {
        return false;
    };
    if config_id <= 0 {
        return false;
    }
    let cid = i64::from(config_id);
    let info = &mut state.player_components.progress.info;
    let active_val = sonoro_gamesv_logic::helpers::entity_motion::get_scoped_progress_int(
        info,
        Some(&state.assets),
        inst_id,
        "scene_item_move_target_active",
        cid,
        "",
    )
    .unwrap_or(0);
    if active_val != 1 {
        return false;
    }
    let mut target = [0.0f32; 3];
    for (i, field) in ["x", "y", "z"].into_iter().enumerate() {
        let Some(raw_i64) = sonoro_gamesv_logic::helpers::entity_motion::get_scoped_progress_int(
            info,
            Some(&state.assets),
            inst_id,
            "scene_item_move_target",
            cid,
            &format!(":{field}"),
        ) else {
            return false;
        };
        let Ok(raw) = u32::try_from(raw_i64) else {
            return false;
        };
        target[i] = f32::from_bits(raw);
        if !target[i].is_finite() {
            return false;
        }
    }
    if dist_sq3(location, target) > 1.0 {
        return false;
    }
    sonoro_gamesv_logic::helpers::entity_motion::set_scoped_progress_int(
        info,
        Some(&state.assets),
        inst_id,
        "scene_item_move_target_active",
        cid,
        "",
        0,
    );
    true
}

fn persist_world_entity_transform(
    state: &mut State,
    net_id: i64,
    location: [f32; 3],
    rotation_opt: Option<Rotator>,
) -> Result<bool, String> {
    if !finite_vec3(location) {
        return Ok(false);
    }
    if let Some(rot) = &rotation_opt
        && !finite_vec3([rot.Roll, rot.Pitch, rot.Yaw])
    {
        return Ok(false);
    }
    let (config_id, saved_pos) = {
        let Some(scene) = state.scene.as_mut() else {
            return Ok(false);
        };
        let Some(&index) = scene.net_id_map.get(&net_id) else {
            return Ok(false);
        };
        let config = scene.entities[index].config;
        if config.config_id <= 0
            || config.entity_type == EntityType::Player
            || config.entity_type == EntityType::PlayerEntity
            || scene.entities[index].player_id.is_some()
        {
            return Ok(false);
        }
        let yaw_opt = rotation_opt.as_ref().map(|r| r.Yaw);
        if !scene.set_entity_position(net_id, location, yaw_opt) {
            return Ok(false);
        }
        if let Some(rot) = &rotation_opt
            && let Some(position) = scene.entities[index].position.as_mut()
        {
            position.rotation = [rot.Roll, rot.Pitch, rot.Yaw];
        }
        state.dirty_saves.mark_entity_dirty(net_id);
        (config.config_id, scene.entities[index].position)
    };
    let Some(position) = saved_pos else {
        return Ok(true);
    };
    let parts = [
        ("x", position.location[0]),
        ("y", position.location[1]),
        ("z", position.location[2]),
        ("roll", position.rotation[0]),
        ("pitch", position.rotation[1]),
        ("yaw", position.rotation[2]),
    ];
    let inst_id = state.scene.as_ref().map_or(0, |s| s.instance_id);
    let info = &mut state.player_components.progress.info;
    for (part, value) in parts {
        sonoro_gamesv_logic::helpers::entity_motion::set_scoped_progress_int(
            info,
            Some(&state.assets),
            inst_id,
            "world_pos",
            i64::from(config_id),
            &format!(":{part}"),
            i64::from(value.to_bits()),
        );
    }
    Ok(true)
}

fn finite_vec3(value: [f32; 3]) -> bool {
    value[0].is_finite() && value[1].is_finite() && value[2].is_finite()
}

fn scene_item_movement_disabled(state: &State, instance_id: i32, config_id: i32) -> bool {
    let Some(config) = state
        .assets
        .find_level_entity(instance_id, i64::from(config_id))
    else {
        return false;
    };
    let mut components = config.ComponentsData.clone();
    if let Some(template) = state.assets.find_template_config(&config.BlueprintType) {
        template.ComponentsData.merge_into(&mut components);
    }
    components
        .SceneItemMovementComponent
        .and_then(|m| m.Disabled)
        .unwrap_or(false)
}

pub fn handle_character_move_to_point_end_push(
    state: &mut State,
    push: CharacterMoveToPointEndPush,
) -> Result<(), String> {
    let pos_opt = state
        .scene
        .as_ref()
        .and_then(|s| s.net_id_map.get(&push.EntityId).and_then(|&i| s.entities[i].position));
    let Some(pos) = pos_opt else {
        return Ok(());
    };
    if persist_world_entity_transform(
        state,
        push.EntityId,
        pos.location,
        Some(Rotator {
            Roll: pos.rotation[0],
            Pitch: pos.rotation[1],
            Yaw: pos.rotation[2],
        }),
    )? {
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(())
}

pub fn handle_follower_chair_presentation_push(
    state: &mut State,
    push: FollowerChairPresentationPush,
) -> Result<(), String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("chair:pres:{}", push.EntityId),
        i64::from(push.IsShow),
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn handle_hold_weapon_push(
    state: &mut State,
    push: HoldWeaponPush,
) -> Result<(), String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("role:hold_weapon:{}", push.EntityId),
        push.WeaponEntityId,
    )
    .map_err(|e| e.to_string())?;
    if let Some(scene) = state.scene.as_mut() {
        scene.mark_fsm_dirty(push.EntityId, wake_reason::BLACKBOARD);
    }
    flush_quest_condition_changed(state);
    Ok(())
}

pub fn handle_photograph_push(state: &mut State, _push: PhotographPush) -> Result<(), String> {
    let mut events = EventQueue::new();
    let handled = {
        let mut qctx = state.quest_context(&mut events);
        if let Some(mut lp_ctx) = level_play::LevelPlayContext::from_quest_ctx(&mut qctx) {
            let _ = level_play::on_submit_photo_level_play_node(&mut lp_ctx, 0, 0, 0);
            true
        } else {
            false
        }
    };
    drain_event_queue_best_effort(&mut events, state);
    if !handled {
        state
            .player_components
            .progress
            .info
            .add_key_int("explore:photo_cnt", 1);
    }
    state.dirty_saves.mark_progress_dirty();
    flush_quest_condition_changed(state);
    Ok(())
}

pub fn handle_play_entity_montage_push(
    state: &mut State,
    push: PlayEntityMontagePush,
) -> Result<(), String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        "ent:montage_hash",
        i64::from(push.MontageHashCode),
    )
    .map_err(|e| e.to_string())?;
    if let Some(scene) = state.scene.as_mut() {
        let dirty_nids: Vec<i64> = scene
            .entities
            .iter()
            .filter(|e| e.fsm.is_some())
            .map(|e| e.net_id)
            .collect();
        for nid in dirty_nids {
            scene.mark_fsm_dirty(nid, wake_reason::CLIENT_PASS);
        }
    }
    Ok(())
}

pub fn handle_road_network_entity_update_cur_road_push(
    state: &mut State,
    push: RoadNetworkEntityUpdateCurRoadPush,
) -> Result<(), String> {
    let mut cfg_id = i32::try_from(push.EntityId).unwrap_or(0);
    if let Some(scene) = state.scene.as_mut() {
        if let Some(cid) = scene.find_config_id_by_net_id(push.EntityId) {
            cfg_id = cid;
        }
        if let Some(st) = scene.entity_mut(push.EntityId) {
            st.world_item.road_network = Some((
                push.CurRoadId,
                push.CurRoadIndex,
                push.CurRoadId,
                push.CurRoadIndex,
            ));
        }
    }
    let info = &mut state.player_components.progress.info;
    info.set_key_int(&format!("road:cur:{}", push.EntityId), i64::from(push.CurRoadId));
    info.set_key_int(
        &format!("road:idx:{}", push.EntityId),
        i64::from(push.CurRoadIndex),
    );
    if cfg_id > 0 && i64::from(cfg_id) != push.EntityId {
        info.set_key_int(&format!("road:cur:{cfg_id}"), i64::from(push.CurRoadId));
        info.set_key_int(&format!("road:idx:{cfg_id}"), i64::from(push.CurRoadIndex));
    }
    state.dirty_saves.mark_progress_dirty();
    flush_quest_condition_changed(state);
    Ok(())
}

pub fn handle_test_spawn_template_entity_push(
    state: &mut State,
    push: TestSpawnTemplateEntityPush,
) -> Result<(), String> {
    if push.ConfigId > 0 {
        pb_kv::persist_int(&mut state.dirty_saves,
            &mut state.player_components.progress,
            &format!("debug:test_spawn:{}", push.ConfigId),
            i64::from(push.Level),
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn handle_player_net_state_back_server_push(
    _state: &mut State,
    _push: PlayerNetStateBackServerPush,
) -> Result<(), String> {
    Ok(())
}

pub fn handle_exit_game_push(_state: &mut State, _push: ExitGamePush) -> Result<(), String> {
    tracing::debug!(target: "world_puzzle", "client sent ExitGamePush");
    Ok(())
}

pub fn handle_udp_move_package_push(
    state: &mut State,
    push: UDPMovePackagePush,
) -> Result<(), String> {
    let sender_id = state.player_id;
    let assets = state.assets.clone();
    let mut events = EventQueue::new();
    let mut nexus_check_locs: Vec<[f32; 3]> = Vec::new();
    let mut move_quest_positions: Vec<[f32; 3]> = Vec::new();
    let mut non_player_moved_cfg_ids: Vec<i32> = Vec::new();
    let mut mode_changed_any = false;
    let mut sync_gravity: Option<[f32; 3]> = None;
    if let Some(scene) = state.scene.as_mut() {
        for data in &push.MovingEntities {
            let Some(&idx) = scene.net_id_map.get(&data.EntityId) else {
                continue;
            };
            if scene.entities[idx].position.is_none() {
                continue;
            }
            let is_occupied_player_vehicle = scene.entities[idx]
                .vehicle
                .as_ref()
                .map(|veh| {
                    veh.occupied
                        && scene.entities[idx]
                            .player_id
                            .map(|p| p == sender_id)
                            .unwrap_or(true)
                })
                .unwrap_or(false);
            let controlled_by_player = scene.entities[idx].direct_control
                || is_occupied_player_vehicle;
            let Some(last_move) = data.MoveInfos.last() else {
                continue;
            };
            let Some(loc) = &last_move.Location else {
                continue;
            };
            let next_location = [loc.X, loc.Y, loc.Z];
            if !finite_vec3(next_location) {
                continue;
            }
            if let Some(rot) = &last_move.Rotation
                && !finite_vec3([rot.Roll, rot.Pitch, rot.Yaw])
            {
                continue;
            }
            if controlled_by_player {
                if scene.is_stale_pre_teleport_move(
                    idx,
                    sender_id,
                    next_location,
                    sonoro_gamesv_logic::scene::now_millis(),
                ) {
                    continue;
                }
                let mode_changed =
                    !scene.has_player_movement_mode || scene.player_movement_mode != last_move.MovementMode;
                scene.player_movement_mode = last_move.MovementMode;
                scene.has_player_movement_mode = true;
                if mode_changed {
                    mode_changed_any = true;
                }
                let ent_gravity = scene.entities[idx]
                    .world_item
                    .gravity
                    .or_else(|| {
                        let role_eid = scene.current_role_entity_id();
                        (role_eid != 0)
                            .then(|| scene.entity(role_eid).and_then(|e| e.world_item.gravity))
                            .flatten()
                    })
                    .map(|g| g.location);
                if ent_gravity.is_some() {
                    sync_gravity = ent_gravity;
                }
                for player in &mut scene.instance.players {
                    if player.id == sender_id {
                        player.location = next_location;
                        let dx = player.location[0] - scene.last_spatial_check_loc[0];
                        let dy = player.location[1] - scene.last_spatial_check_loc[1];
                        let dz = player.location[2] - scene.last_spatial_check_loc[2];
                        if dx * dx + dy * dy + dz * dz >= 2500.0 * 2500.0 {
                            scene.last_spatial_check_loc = player.location;
                            events.enqueue(Event::SpatialSpawnsCheck {
                                player_id: sender_id,
                            });
                        }
                        if !scene.has_quest_move_loc
                            || dist_sq3(player.location, scene.last_quest_move_loc) >= 50.0 * 50.0
                        {
                            scene.last_quest_move_loc = player.location;
                            scene.has_quest_move_loc = true;
                            move_quest_positions.push(player.location);
                        }
                    }
                }
            }
            if let Some(pos) = scene.entities[idx].position.as_mut() {
                pos.location = next_location;
                if let Some(rot) = &last_move.Rotation {
                    let rvec = [rot.Roll, rot.Pitch, rot.Yaw];
                    if controlled_by_player {
                        for player in &mut scene.instance.players {
                            if player.id == sender_id {
                                player.rotation = rvec;
                            }
                        }
                    }
                    pos.rotation = rvec;
                }
                events.enqueue(Event::EntityMovement {
                    player_id: sender_id,
                    entity_net_id: data.EntityId,
                    pos: pos.location,
                    rot: pos.rotation,
                });
            }
            if controlled_by_player {
                nexus_check_locs.push(next_location);
            } else {
                let cfg_id = scene.entities[idx].config.config_id;
                if cfg_id > 0 && !non_player_moved_cfg_ids.contains(&cfg_id) {
                    non_player_moved_cfg_ids.push(cfg_id);
                }
            }
        }
    }
    for &loc in &nexus_check_locs {
        if let Some(scene) = state.scene.as_mut() {
            role_helper::heal_formation_if_near_nexus(
                &mut state.conn,
                scene,
                &assets,
                &mut state.player_components.role,
                &mut events,
                &state.fs,
                loc,
            );
        }
    }
    if !move_quest_positions.is_empty() {
        for pos in move_quest_positions {
            let mut qctx = state.quest_context(&mut events);
            quest_engine::events::on_player_move(&mut qctx, pos[0], pos[1], pos[2])
                .map_err(|e| e.to_string())?;
        }
    } else if mode_changed_any {
        let mut qctx = state.quest_context(&mut events);
        if let Err(err) = quest_engine::events::on_condition_state_changed(&mut qctx) {
            tracing::warn!(target: "world_puzzle", "on_udp_move_mode failed: {err}");
        }
    }
    if !non_player_moved_cfg_ids.is_empty() {
        let mut qctx = state.quest_context(&mut events);
        quest_engine::events::on_non_player_entity_moves(&mut qctx, &non_player_moved_cfg_ids)
            .map_err(|e| e.to_string())?;
    }
    drain_event_queue_best_effort(&mut events, state);
    if let Some(coop) = &state.coop_service {
        let sync_loc = if !nexus_check_locs.is_empty() {
            nexus_check_locs.last().copied().and_then(|loc| {
                state.scene.as_ref().map(|sc| {
                    let map_id = state.assets.resolve_map_config_id(sc.instance_id);
                    let area_id = state.player_components.basic.info.attributes.area_id;
                    (map_id, area_id, loc)
                })
            })
        } else {
            None
        };
        coop.broadcast_move_except(sender_id, push.MovingEntities);
        if let Some((map_id, area_id, loc)) = sync_loc {
            let gravity = sync_gravity.unwrap_or([0.0, 0.0, -1.0]);
            coop.broadcast_player_location(sender_id, map_id, area_id, loc, gravity);
        }
    }
    Ok(())
}

pub fn handle_interactive_update_request(
    state: &mut State,
    req: InteractiveUpdateRequest,
) -> Result<InteractiveUpdateResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("interact:upd:{}", req.InteractiveId),
    )
    .map_err(|e| e.to_string())?;
    flush_quest_condition_changed(state);
    Ok(InteractiveUpdateResponse {
        Code: Some(ErrorCode::Success),
        InteractiveId: req.InteractiveId,
    })
}

pub fn handle_scene_item_set_pos_sender_request(
    state: &mut State,
    req: SceneItemSetPosSenderRequest,
) -> Result<SceneItemSetPosSenderResponse, String> {
    let pos_sender = if req.IsControl { state.player_id } else { 0 };
    if let Some(scene) = state.scene.as_mut()
        && let Some(storage) = scene.entity_mut(req.EntityId)
    {
        if let Some(sc_item) = storage.world_item.scene_item.as_mut() {
            sc_item.pos_sender = pos_sender;
        } else {
            storage.world_item.scene_item = Some(SceneItemComponent {
                pos_sender,
                manipulatable_state: None,
            });
        }
        storage.world_item.be_controlled_player_id =
            req.IsControl.then_some(i64::from(state.player_id));
    }
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("scene_item:pos_sender:{}", req.EntityId),
        i64::from(req.IsControl),
    )
    .map_err(|e| e.to_string())?;
    let notify = SceneItemSetPosSenderNotify {
        EntityId: req.EntityId,
        PosSender: pos_sender,
    };
    let _ = state
        .conn
        .push_msg(SceneItemSetPosSenderNotify::MSG_ID, &notify);
    if let Some(coop) = state.coop_service.as_ref() {
        coop.broadcast_room_except(
            state.player_id,
            SceneItemSetPosSenderNotify::MSG_ID,
            &notify,
        );
    }
    Ok(SceneItemSetPosSenderResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

fn collect_arrived_condition_actions(
    opt_obj: &serde_json::Map<String, Value>,
    state: &State,
    cfg_id: i32,
    out: &mut Vec<Value>,
) {
    let Some(arrived) = opt_obj
        .get("ThrowInteractConfig")
        .and_then(Value::as_object)
        .and_then(|t| t.get("ArrivedConditionActions"))
        .and_then(Value::as_array)
    else {
        return;
    };
    for item in arrived {
        let Some(item_obj) = item.as_object() else {
            continue;
        };
        if let Some(cond) = item_obj.get("Condition")
            && cond.is_object()
        {
            let mut eval_ctx = state.eval_context();
            eval_ctx.self_entity_config_id = cfg_id;
            if !condition::eval_inline_condition_block(&eval_ctx, cond) {
                continue;
            }
        }
        if let Some(acts) = item_obj
            .get("Action")
            .or_else(|| item_obj.get("Actions"))
            .and_then(Value::as_array)
        {
            out.extend(acts.iter().cloned());
        }
    }
}

fn resolve_explore_skill_actions(state: &State, map_id: i32, cfg_id: i32) -> Vec<Value> {
    let Some(level_cfg) = state.assets.find_level_entity(map_id, i64::from(cfg_id)) else {
        return Vec::new();
    };
    let tpl_cfg = state.assets.find_template_config(&level_cfg.BlueprintType);
    let mut single_disabled = false;
    let mut single_condition: Option<Value> = None;
    let mut single_opt = serde_json::Map::new();
    let mut single_found = false;

    let mut group_disabled = false;
    let mut group_list: Vec<Value> = Vec::new();
    let mut group_found = false;

    for extra_slice in [
        tpl_cfg
            .as_ref()
            .map(|t| t.ComponentsData.extra.as_slice())
            .unwrap_or(&[]),
        level_cfg.ComponentsData.extra.as_slice(),
    ] {
        for entry in extra_slice {
            match entry {
                ExtraEntry::ExploreSkillInteractComponent(es) => {
                    single_found = true;
                    if let Some(d) = es.Disabled {
                        single_disabled = d;
                    }
                    if let Some(cond) = &es.Condition {
                        single_condition = Some(cond.clone());
                    }
                    if let Some(Value::Object(obj)) = &es.Option {
                        for (k, v) in obj {
                            if !v.is_null() {
                                single_opt.insert(k.clone(), v.clone());
                            }
                        }
                    }
                }
                ExtraEntry::ExploreSkillInteractGroupComponent(esg) => {
                    group_found = true;
                    if let Some(d) = esg.Disabled {
                        group_disabled = d;
                    }
                    if !esg.ExploreSkillInteractList.is_empty() {
                        group_list = esg.ExploreSkillInteractList.clone();
                    }
                }
                _ => {}
            }
        }
    }

    let mut out = Vec::new();
    if single_found && !single_disabled {
        let cond_ok = match single_condition.as_ref() {
            Some(cond) if cond.is_object() => {
                let mut eval_ctx = state.eval_context();
                eval_ctx.self_entity_config_id = cfg_id;
                condition::eval_inline_condition_block(&eval_ctx, cond)
            }
            _ => true,
        };
        if cond_ok {
            for field in ["Actions", "FinishedActions"] {
                if let Some(Value::Array(arr)) = single_opt.get(field) {
                    out.extend(arr.iter().cloned());
                }
            }
            collect_arrived_condition_actions(&single_opt, state, cfg_id, &mut out);
        }
    }

    if group_found && !group_disabled {
        for item in &group_list {
            let Some(item_obj) = item.as_object() else {
                continue;
            };
            if let Some(cond) = item_obj.get("Condition")
                && cond.is_object()
            {
                let mut eval_ctx = state.eval_context();
                eval_ctx.self_entity_config_id = cfg_id;
                if !condition::eval_inline_condition_block(&eval_ctx, cond) {
                    continue;
                }
            }
            if let Some(Value::Object(opt_obj)) = item_obj.get("Option") {
                for field in ["Actions", "FinishedActions"] {
                    if let Some(Value::Array(arr)) = opt_obj.get(field) {
                        out.extend(arr.iter().cloned());
                    }
                }
                collect_arrived_condition_actions(opt_obj, state, cfg_id, &mut out);
            }
        }
    }
    out
}

pub(super) fn execute_explore_skill_interact(
    state: &mut State,
    entity_id: i64,
    ctx_type: GameCtxType,
    prog_prefix: &str,
) -> Result<(), String> {
    let _ = state
        .player_components
        .progress
        .info
        .add_key_int(&format!("{prog_prefix}:{entity_id}"), 1);
    state.dirty_saves.mark_progress_dirty();

    let (map_id, net_id, cfg_id, player_id) = match state.scene.as_ref() {
        Some(scene) => {
            let nid = if scene.net_id_map.contains_key(&entity_id) {
                entity_id
            } else {
                i32::try_from(entity_id)
                    .ok()
                    .and_then(|cid| scene.find_entity_net_id_by_config_id(cid))
                    .unwrap_or(entity_id)
            };
            let cid = scene
                .find_config_id_by_net_id(nid)
                .or_else(|| i32::try_from(entity_id).ok())
                .unwrap_or(0);
            (scene.instance_id, nid, cid, scene.player_id)
        }
        None => (8, entity_id, i32::try_from(entity_id).unwrap_or(0), state.player_id),
    };

    if cfg_id > 0 {
        let actions = resolve_explore_skill_actions(state, map_id, cfg_id);
        if !actions.is_empty() {
            let mut events = EventQueue::new();
            {
                let mut qctx = state.quest_context(&mut events);
                quest_engine::triggers::execute_entity_actions(&mut qctx, net_id, cfg_id, &actions)
                    .map_err(|e| e.to_string())?;
            }
            drain_event_queue_best_effort(&mut events, state);
            let entity_ctx = Some(EntityCtxPb {
                ConfigId: cfg_id,
                IncId: net_id,
            });
            let ctx_info = match ctx_type {
                GameCtxType::ExploreSkillPullGiantAction => {
                    Some(GameCtxPbCtxInfoOneof::ExploreSkillPullGiantAction(
                        ExploreSkillPullGiantCtxPb {
                            EntityCtx: entity_ctx,
                        },
                    ))
                }
                GameCtxType::ExploreSkillCustomAction => {
                    Some(GameCtxPbCtxInfoOneof::ExploreSkillCustomAction(
                        ExploreSkillCustomCtxPb {
                            EntityCtx: entity_ctx,
                        },
                    ))
                }
                _ => Some(GameCtxPbCtxInfoOneof::ExploreSkillAction(
                    ExploreSkillActionCtxPb {
                        EntityCtx: entity_ctx,
                    },
                )),
            };
            for (start_idx, end_idx) in quest_actions::collect_client_action_ranges(&actions) {
                let inc_id = state
                    .scene
                    .as_mut()
                    .map(|s| s.alloc_action_inc_id())
                    .unwrap_or(0);
                let _ = state.conn.push_msg(
                    ActionNotify::MSG_ID,
                    &ActionNotify {
                        GameCtx: Some(GameCtxPb {
                            CtxType: Some(ctx_type),
                            CtxInfo: ctx_info.clone(),
                        }),
                        TotalCount: actions.len() as i32,
                        PlayerId: player_id,
                        StartIndex: start_idx as i32,
                        EndIndex: end_idx as i32,
                        NeedFinishReq: false,
                        IncId: inc_id,
                    },
                );
            }
        }
    }
    flush_quest_condition_changed(state);
    Ok(())
}

pub fn handle_explore_skill_pull_giant_request(
    state: &mut State,
    req: ExploreSkillPullGiantRequest,
) -> Result<ExploreSkillPullGiantResponse, String> {
    execute_explore_skill_interact(
        state,
        req.EntityId,
        GameCtxType::ExploreSkillPullGiantAction,
        "explore:pull_giant",
    )?;
    Ok(ExploreSkillPullGiantResponse {
        Code: Some(ErrorCode::Success),
        EntityId: req.EntityId,
    })
}

pub fn handle_explore_skill_custom_request(
    state: &mut State,
    req: ExploreSkillCustomRequest,
) -> Result<ExploreSkillCustomResponse, String> {
    execute_explore_skill_interact(
        state,
        req.EntityId,
        GameCtxType::ExploreSkillCustomAction,
        "explore:skill_custom",
    )?;
    Ok(ExploreSkillCustomResponse {
        EntityId: req.EntityId,
        Code: Some(ErrorCode::Success),
    })
}

pub fn handle_check_gear_request(
    state: &mut State,
    req: CheckGearRequest,
) -> Result<CheckGearResponse, String> {
    let cfg_id = state
        .scene
        .as_ref()
        .and_then(|s| s.find_config_id_by_net_id(req.EntityId))
        .or_else(|| i32::try_from(req.EntityId).ok())
        .unwrap_or(0);
    if cfg_id > 0 {
        state
            .player_components
            .progress
            .info
            .mark_claim(&format!("check_gear:{cfg_id}"));
    } else {
        state
            .player_components
            .progress
            .info
            .mark_claim(&format!("check_gear:{}", req.EntityId));
    }
    state.dirty_saves.mark_progress_dirty();
    let mut events = EventQueue::new();
    {
        let mut qctx = state.quest_context(&mut events);
        if cfg_id > 0 {
            let _ = quest_engine::events::evaluate_target_gear_groups_for_member(&mut qctx, cfg_id);
            let _ = quest_engine::events::evaluate_entity_group_triggers_for_member(&mut qctx, cfg_id);
        }
        let _ = quest_engine::on_condition_state_changed(&mut qctx);
    }
    drain_event_queue_best_effort(&mut events, state);
    Ok(CheckGearResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_gravity_gear_request(
    state: &mut State,
    req: GravityGearRequest,
) -> Result<GravityGearResponse, String> {
    let is_active = req.GravityGearOperate == Some(GravityGearOperate::Active);
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("gravity_gear:{}", req.EntityConfId),
        i64::from(is_active),
    )
    .map_err(|e| e.to_string())?;
    if req.EntityConfId > 0 {
        let target_state = if is_active {
            "关卡.Common.状态.激活"
        } else {
            "关卡.Common.状态.常态"
        };
        let mut events = EventQueue::new();
        {
            let mut qctx = state.quest_context(&mut events);
            let cbs = quest_engine::action_callbacks();
            let _ = quest_actions::apply_entity_state_change(
                &mut qctx,
                &cbs,
                req.EntityConfId,
                target_state,
            );
            let _ = quest_engine::on_condition_state_changed(&mut qctx);
        }
        drain_event_queue_best_effort(&mut events, state);
    } else {
        flush_quest_condition_changed(state);
    }
    Ok(GravityGearResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_pollute_grid_cell_request(
    state: &mut State,
    req: PolluteGridCellRequest,
) -> Result<PolluteGridCellResponse, String> {
    if let Some(info) = &req.TrapGridPlacementPbInfo {
        let actor = String::from_utf8_lossy(&info.ActorGuide);
        pb_kv::persist_int(&mut state.dirty_saves,
            &mut state.player_components.progress,
            &format!("pollute_grid:{actor}:{}:{}", info.X, info.Y),
            i64::from(req.IsPolluted),
        )
        .map_err(|e| e.to_string())?;
    }
    flush_quest_condition_changed(state);
    Ok(PolluteGridCellResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_add_revive_region_request(
    state: &mut State,
    req: AddReviveRegionRequest,
) -> Result<AddReviveRegionResponse, String> {
    state
        .player_components
        .progress
        .info
        .set_key_int(&format!("revive_region:{}", req.ReviveId), 1);
    state
        .player_components
        .progress
        .info
        .set_key_int("region:revive_id", i64::from(req.ReviveId));
    state.dirty_saves.mark_progress_dirty();
    flush_quest_condition_changed(state);
    Ok(AddReviveRegionResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_remove_revive_region_request(
    state: &mut State,
    req: RemoveReviveRegionRequest,
) -> Result<RemoveReviveRegionResponse, String> {
    state
        .player_components
        .progress
        .info
        .set_key_int(&format!("revive_region:{}", req.ReviveId), 0);
    if state
        .player_components
        .progress
        .info
        .get_key_int("region:revive_id")
        == i64::from(req.ReviveId)
    {
        state
            .player_components
            .progress
            .info
            .set_key_int("region:revive_id", 0);
    }
    state.dirty_saves.mark_progress_dirty();
    flush_quest_condition_changed(state);
    Ok(RemoveReviveRegionResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_special_item_equip_request(
    state: &mut State,
    req: SpecialItemEquipRequest,
) -> Result<SpecialItemEquipResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        "special_item:equip",
        i64::from(req.ItemId),
    )
    .map_err(|e| e.to_string())?;
    let _ = state.conn.push_msg(
        SpecialItemNotify::MSG_ID,
        &SpecialItemNotify {
            EquipItemId: req.ItemId,
        },
    );
    flush_quest_condition_changed(state);
    Ok(SpecialItemEquipResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_special_item_un_equip_request(
    state: &mut State,
    _req: SpecialItemUnEquipRequest,
) -> Result<SpecialItemUnEquipResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        "special_item:equip",
        0,
    )
    .map_err(|e| e.to_string())?;
    let _ = state
        .conn
        .push_msg(SpecialItemNotify::MSG_ID, &SpecialItemNotify { EquipItemId: 0 });
    flush_quest_condition_changed(state);
    Ok(SpecialItemUnEquipResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_unlock_inst_entrance_request(
    state: &mut State,
    req: UnlockInstEntranceRequest,
) -> Result<UnlockInstEntranceResponse, String> {
    state
        .player_components
        .progress
        .info
        .set_key_int(&format!("inst_entrance:unlock:{}", req.EntranceId), 1);
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("inst_entrance:unlock:{}", req.EntranceId),
    )
    .map_err(|e| e.to_string())?;
    flush_quest_condition_changed(state);
    Ok(UnlockInstEntranceResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_remove_instance_timer_request(
    state: &mut State,
    req: RemoveInstanceTimerRequest,
) -> Result<RemoveInstanceTimerResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("inst_timer:{}", req.TimerId),
        0,
    )
    .map_err(|e| e.to_string())?;
    Ok(RemoveInstanceTimerResponse {
        ErrorCode: Some(ErrorCode::Success),
        TimerId: req.TimerId,
    })
}

pub fn handle_schedule_npc_update_pos_request(
    state: &mut State,
    req: ScheduleNpcUpdatePosRequest,
) -> Result<ScheduleNpcUpdatePosResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("sched_npc:pos:{}", req.EntityId),
        i64::from(req.InstId),
    )
    .map_err(|e| e.to_string())?;
    Ok(ScheduleNpcUpdatePosResponse {
        ErrCode: Some(ErrorCode::Success),
    })
}

pub fn handle_part_component_init_request(
    state: &mut State,
    req: PartComponentInitRequest,
) -> Result<PartComponentInitResponse, String> {
    let coop_notify_pb = req.PartComponent.clone();
    if let (Some(scene), Some(pb_comp)) = (state.scene.as_mut(), req.PartComponent)
        && let Some(storage) = scene.entity_mut(req.EntityId)
    {
        let comp = storage.part.get_or_insert_with(PartComponent::default);
        for info in pb_comp.PartLifeInfos {
            if let Some(existing) = comp.parts.iter_mut().find(|p| p.index == info.PartIndex) {
                existing.life = info.LifeValue;
                existing.life_max = info.LifeMax;
                existing.activated = info.Activated;
                existing.part_tag = info.PartTag;
            } else {
                comp.parts.push(Part {
                    index: info.PartIndex,
                    name: format!("Part_{}", info.PartIndex),
                    life: info.LifeValue,
                    life_max: info.LifeMax,
                    activated: info.Activated,
                    birth_activated: info.Activated,
                    part_tag: info.PartTag,
                    active_tag_id: 0,
                    combine_socket: String::new(),
                });
            }
        }
        comp.sync_active_tags(storage.tag.as_mut());
    }
    if let Some(coop) = state.coop_service.as_ref()
        && coop.has_room_peers(state.player_id)
        && let Some(pb_comp) = coop_notify_pb
    {
        let mut pack = Vec::new();
        super::combat::push_combat_notify(
            &mut pack,
            Some(sonoro_proto::pb::CombatCommon {
                EntityId: req.EntityId,
                ..Default::default()
            }),
            sonoro_proto::pb::CombatNotifyDataMessageOneof::PartComponentInitNotify(
                sonoro_proto::pb::PartComponentInitNotify {
                    EntityId: req.EntityId,
                    PartComponent: Some(pb_comp),
                },
            ),
        );
        coop.broadcast_room_except(
            state.player_id,
            sonoro_proto::pb::CombatReceivePackNotify::MSG_ID,
            &sonoro_proto::pb::CombatReceivePackNotify { Data: pack },
        );
    }
    Ok(PartComponentInitResponse {})
}

pub fn handle_attribute_init_request(
    state: &mut State,
    req: AttributeInitRequest,
) -> Result<AttributeInitResponse, String> {
    let mut updated = false;
    if let Some(scene) = state.scene.as_mut()
        && let Some(storage) = scene.entity_mut(req.Id)
        && !matches!(
            storage.config.entity_type,
            EntityType::Monster | EntityType::Player | EntityType::PlayerEntity | EntityType::Npc
        )
    {
        if let Some(attr_comp) = storage.attribute.as_mut() {
            for entry in req.Attributes {
                let idx = entry.AttributeType.unwrap_or_default().to_i32();
                if idx >= 0
                    && let Some(slot) = attr_comp.attributes.get_mut(idx as usize)
                {
                    slot.base = entry.BaseValue;
                    slot.current = entry.CurrentValue;
                }
            }
        }
        updated = true;
    }
    Ok(AttributeInitResponse {
        Success: updated,
        Id: req.Id,
    })
}

pub fn handle_montage_play_request(
    state: &mut State,
    req: MontagePlayRequest,
) -> Result<MontagePlayResponse, String> {
    if let Some(scene) = state.scene.as_mut() {
        let dirty_nids: Vec<i64> = scene
            .entities
            .iter()
            .filter(|e| e.fsm.is_some())
            .map(|e| e.net_id)
            .collect();
        for nid in dirty_nids {
            scene.mark_fsm_dirty(nid, wake_reason::CLIENT_PASS);
        }
    }
    Ok(MontagePlayResponse {
        Error: None,
        MontageIndex: req.MontageIndex,
        SkillId: 0,
    })
}

pub fn handle_set_alert_ui_visible_request(
    state: &mut State,
    req: SetAlertUiVisibleRequest,
) -> Result<SetAlertUiVisibleResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("alert_ui:vis:{}", req.AreaId),
        i64::from(req.Visible),
    )
    .map_err(|e| e.to_string())?;
    Ok(SetAlertUiVisibleResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

fn push_yuxue_mode_info_notify(state: &mut State) {
    let info = &state.player_components.progress.info;
    let global_setting = info.get_key_int("yuxue:global") as i32;
    let mut bt_infos = Vec::new();
    for entry in &info.dynamic.ints {
        let Some(rest) = entry.key.strip_prefix("yuxue:bt:") else {
            continue;
        };
        let mut parts = rest.splitn(2, ':');
        let Some(bt_ty) = parts.next().and_then(|s| s.parse::<i32>().ok()) else {
            continue;
        };
        let Some(bt_id) = parts.next().and_then(|s| s.parse::<i32>().ok()) else {
            continue;
        };
        bt_infos.push(BtObjYuXueModeInfo {
            BtType: Some(BtType::from_i32_or_default(bt_ty)),
            BtObjId: bt_id,
            BtObjSetting: entry.val as i32,
        });
    }
    let _ = state.conn.push_msg(
        YuXueModeInfoNotify::MSG_ID,
        &YuXueModeInfoNotify {
            GlobalSetting: global_setting,
            BtObjYuXueModeInfos: bt_infos,
        },
    );
}

pub fn handle_set_player_yu_xue_mode_request(
    state: &mut State,
    req: SetPlayerYuXueModeRequest,
) -> Result<SetPlayerYuXueModeResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        "yuxue:global",
        i64::from(req.GlobalSetting),
    )
    .map_err(|e| e.to_string())?;
    push_yuxue_mode_info_notify(state);
    Ok(SetPlayerYuXueModeResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_set_bt_obj_yu_xue_mode_request(
    state: &mut State,
    req: SetBtObjYuXueModeRequest,
) -> Result<SetBtObjYuXueModeResponse, String> {
    let bt_type = req.BtType.unwrap_or_default().to_i32();
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("yuxue:bt:{bt_type}:{}", req.BtObjId),
        i64::from(req.BtObjSetting),
    )
    .map_err(|e| e.to_string())?;
    push_yuxue_mode_info_notify(state);
    Ok(SetBtObjYuXueModeResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_get_yu_xue_mode_info_request(
    state: &mut State,
    _req: GetYuXueModeInfoRequest,
) -> Result<GetYuXueModeInfoResponse, String> {
    push_yuxue_mode_info_notify(state);
    Ok(GetYuXueModeInfoResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_get_trace_quest_yu_xue_mode_request(
    state: &mut State,
    _req: GetTraceQuestYuXueModeRequest,
) -> Result<GetTraceQuestYuXueModeResponse, String> {
    let global_on = state
        .player_components
        .progress
        .info
        .get_key_int("yuxue:global")
        != 0;
    let tracked_qid = state.player_components.quest.info.tracked_quest_id;
    let quest_bt = BtType::BtTypeQuest.to_i32();
    let tracked_on = if tracked_qid > 0 {
        state
            .player_components
            .progress
            .info
            .get_key_int(&format!("yuxue:bt:{quest_bt}:{tracked_qid}"))
            > 0
    } else {
        state
            .player_components
            .progress
            .info
            .dynamic
            .ints
            .iter()
            .any(|kv| kv.key.starts_with("yuxue:bt:") && kv.val > 0)
    };
    Ok(GetTraceQuestYuXueModeResponse {
        ErrorCode: Some(ErrorCode::Success),
        InYuXueMode: global_on || tracked_on,
    })
}

pub fn handle_role_quest_point_state_request(
    state: &mut State,
    _req: RoleQuestPointStateRequest,
) -> Result<RoleQuestPointStateResponse, String> {
    let info = &state.player_components.progress.info;
    let curr = if info.has_claim("role_quest:point_init") {
        info.get_key_int("role_quest:point").clamp(0, 3) as i32
    } else {
        let raw = info.get_key_int("role_quest:point");
        if raw > 0 { raw.min(3) as i32 } else { 3 }
    };
    let last_ts = info.get_key_int("role_quest:last_ts");
    Ok(RoleQuestPointStateResponse {
        CurrPoint: curr,
        MaxPoint: 3,
        LastAddPointTime: last_ts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit_tests::shared_assets;

    #[test]
    fn material_replace_resolves_exchange_param_ratio() {
        let assets = shared_assets();
        assert_eq!(material_replace_entry(&assets, 41100011).map(|(_, r)| r), Some(2));
        assert_eq!(material_replace_entry(&assets, 999_999_999), None);
    }
}
