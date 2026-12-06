use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde_json::Value;
use sonoro_gamesv_data::asset_indexes::entity_world_rot;
use sonoro_gamesv_data::tables::buff::FormationPolicy;
use sonoro_gamesv_data::tables::entity_components::extra::ExtraEntry;
use sonoro_gamesv_fs::map_info::MapInfo;
use sonoro_gamesv_logic::component::comp_util;
use sonoro_gamesv_logic::component::entity::small::{EntityType, GravityComponent};
use sonoro_gamesv_logic::event_queue::EventQueue;
use sonoro_gamesv_logic::events::{BuffAdditionEntry, Event};
use sonoro_gamesv_logic::helpers::consume::{self, CostItem};
use sonoro_gamesv_logic::helpers::{gravity as gravity_helper, quest_actions, quest_engine, reward::{self, RewardItem}};
use sonoro_proto::enums::{AccessRangeType, ErrorCode, InfrStatusPb, InfrV2StatusPb};
use sonoro_proto::pb::{
    AccessRangeResultMessage, AreaExploreInfo, CountryExploreLevel, CountryExploreScoreInfoRequest,
    CountryExploreScoreInfoResponse, CountryExploreScoreReceived, EntityAccessInfo,
    EntityAccessRangeRequest, EntityAccessRangeResponse, ExploreLevelNotify,
    ExploreProgressRequest, ExploreProgressResponse, ExploreProgressRewardIdsNotify,
    ExploreProgressRewardRequest, ExploreProgressRewardResponse, ExploreScoreRewardRequest,
    ExploreScoreRewardResponse, InfrFirePb, InfrInfoRequest, InfrInfoResponse, InfrOneRoad,
    InfrPb, InfrRoadPb, InfrV2FirePb, InfrV2InfoRequest, InfrV2InfoResponse, InfrV2OneTree,
    InfrV2Pb, InfrV2TreePb, InitRangeRequest, InitRangeResponse, MapCancelTraceRequest,
    MapCancelTraceResponse, MapMarkAddNotify, MapMarkInfoNotify, MapMarkInfoRequest,
    MapMarkInfoResponse, MapMarkInfoUpdateRequest, MapMarkInfoUpdateResponse, MapMarkRequest,
    MapMarkResponse, MapMarkShowInfo, MapRemoveAllMarkRequest, MapRemoveAllMarkResponse,
    MapRemoveMarkRequest, MapRemoveMarkResponse, MapReplaceMarkRequest, MapReplaceMarkResponse,
    MapTraceInfoRequest, MapTraceInfoResponse, MapTraceRequest, MapTraceResponse,
    MapTravelFullRewardRequest, MapTravelFullRewardResponse, MapTravelLevelUpRequest,
    MapTravelLevelUpResponse, MapUnlockFieldInfoRequest, MapUnlockFieldInfoResponse,
    MulExploreScoreRewardRequest, MulExploreScoreRewardResponse, MulMapTravelSoarRewardRequest,
    MulMapTravelSoarRewardResponse, MulMapTravelTaskRewardRequest, MulMapTravelTaskRewardResponse,
    MultiMapInfoNotify, PlayerAccessRangeRequest, PlayerAccessRangeResponse,
};

use super::State;

const LAHAI_ROI_DUNGEON_ID: i32 = 906;

fn save_map_info(state: &State) -> Result<(), String> {
    comp_util::save_struct(
        &state.fs,
        &state.player_components.map.info,
        &format!("player/{}/{}", state.player_id, MapInfo::DATA_PATH),
    )
    .map_err(|e| e.to_string())
}

fn append_custom_marks(state: &State) -> Vec<sonoro_proto::pb::MarkPointInfo> {
    state
        .player_components
        .map
        .info
        .custom_marks
        .iter()
        .map(|m| m.to_pb())
        .collect()
}

fn compute_area_explore_percent(state: &State, area_id: i32) -> i32 {
    sonoro_gamesv_logic::handlers::misc::compute_area_explore_percent(
        &state.assets,
        &state.player_components.map,
        &state.player_components.progress,
        area_id,
    )
}

fn append_max_explore_level_entries(
    state: &State,
    country_filter: Option<i32>,
) -> Vec<CountryExploreLevel> {
    sonoro_gamesv_logic::handlers::misc::build_country_explore_level_entries(
        &state.assets,
        &state.player_components.progress,
        country_filter,
    )
}

pub fn handle_map_trace_request(
    state: &mut State,
    req: MapTraceRequest,
) -> Result<MapTraceResponse, String> {
    state.player_components.map.info.track_mark(req.MarkId);
    save_map_info(state)?;
    Ok(MapTraceResponse {
        ErrorCode: Some(ErrorCode::Success),
        MarkId: req.MarkId,
    })
}

pub fn handle_map_cancel_trace_request(
    state: &mut State,
    req: MapCancelTraceRequest,
) -> Result<MapCancelTraceResponse, String> {
    state.player_components.map.info.untrack_mark(req.MarkId);
    save_map_info(state)?;
    Ok(MapCancelTraceResponse {
        ErrorCode: Some(ErrorCode::Success),
        MarkId: req.MarkId,
    })
}

pub fn handle_map_trace_info_request(
    state: &mut State,
    _req: MapTraceInfoRequest,
) -> Result<MapTraceInfoResponse, String> {
    Ok(MapTraceInfoResponse {
        ErrorCode: Some(ErrorCode::Success),
        MarkIdList: state.player_components.map.info.tracked_mark_ids.clone(),
    })
}

pub fn handle_map_mark_request(
    state: &mut State,
    req: MapMarkRequest,
) -> Result<MapMarkResponse, String> {
    let Some(request_mark) = req.MarkPointRequestInfo else {
        return Ok(MapMarkResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
            Info: None,
        });
    };
    let saved_mark = state
        .player_components
        .map
        .info
        .add_custom_mark(&request_mark);
    if request_mark.IsTrace {
        state.player_components.map.info.track_mark(saved_mark.id);
    }
    save_map_info(state)?;
    let mark = saved_mark.to_pb();
    let _ = state.conn.push_msg(
        MapMarkAddNotify::MSG_ID,
        &MapMarkAddNotify {
            Info: Some(mark.clone()),
            ..Default::default()
        },
    );
    Ok(MapMarkResponse {
        ErrorCode: Some(ErrorCode::Success),
        Info: Some(mark),
    })
}

pub fn handle_map_remove_mark_request(
    state: &mut State,
    req: MapRemoveMarkRequest,
) -> Result<MapRemoveMarkResponse, String> {
    state
        .player_components
        .map
        .info
        .delete_custom_marks(&req.MarkIds);
    save_map_info(state)?;
    let _ = state.conn.push_msg(
        MapMarkInfoNotify::MSG_ID,
        &MapMarkInfoNotify {
            InfoList: append_custom_marks(state),
            ..Default::default()
        },
    );
    Ok(MapRemoveMarkResponse {
        ErrorCode: Some(ErrorCode::Success),
        MarkIds: req.MarkIds,
    })
}

pub fn handle_map_mark_info_request(
    state: &mut State,
    _req: MapMarkInfoRequest,
) -> Result<MapMarkInfoResponse, String> {
    let show_ids = state
        .player_components
        .map
        .info
        .tracked_mark_ids
        .iter()
        .map(|&mid| MapMarkShowInfo {
            MarkId: mid,
            ShowFlag: 1,
        })
        .collect();
    Ok(MapMarkInfoResponse {
        ErrorCode: Some(ErrorCode::Success),
        InfoList: append_custom_marks(state),
        ShowMarkIds: show_ids,
    })
}

pub fn handle_map_remove_all_mark_request(
    state: &mut State,
    req: MapRemoveAllMarkRequest,
) -> Result<MapRemoveAllMarkResponse, String> {
    let removed: Vec<i32> = state
        .player_components
        .map
        .info
        .custom_marks
        .iter()
        .filter(|m| req.MarkType == 0 || m.mark_type == req.MarkType)
        .map(|m| m.id)
        .collect();
    if !removed.is_empty() {
        state
            .player_components
            .map
            .info
            .delete_custom_marks(&removed);
        save_map_info(state)?;
        let _ = state.conn.push_msg(
            MapMarkInfoNotify::MSG_ID,
            &MapMarkInfoNotify {
                InfoList: append_custom_marks(state),
                ..Default::default()
            },
        );
    }
    Ok(MapRemoveAllMarkResponse {
        ErrorCode: Some(ErrorCode::Success),
        MarkIdList: removed,
    })
}

pub fn handle_map_unlock_field_info_request(
    state: &mut State,
    _req: MapUnlockFieldInfoRequest,
) -> Result<MapUnlockFieldInfoResponse, String> {
    let cur_inst = state
        .scene
        .as_ref()
        .map_or(state.player_components.scene.last_scene_info.instance_id, |s| s.instance_id);
    let multi_map_notify = sonoro_gamesv_logic::handlers::misc::build_multi_map_info_notify(
        &state.assets,
        &state.player_components.map,
        &state.player_components.progress,
        &state.player_components.quest,
        cur_inst,
    );
    let _ = state
        .conn
        .push_msg(MultiMapInfoNotify::MSG_ID, &multi_map_notify);
    Ok(MapUnlockFieldInfoResponse {
        ErrorCode: Some(ErrorCode::Success),
        FieldId: state.player_components.map.info.unlocked_fogs.clone(),
    })
}

pub fn handle_explore_progress_request(
    state: &mut State,
    req: ExploreProgressRequest,
) -> Result<ExploreProgressResponse, String> {
    let _ = state.conn.push_msg(
        ExploreLevelNotify::MSG_ID,
        &ExploreLevelNotify {
            CountryExploreLevel: append_max_explore_level_entries(state, None),
        },
    );
    let _ = state.conn.push_msg(
        ExploreProgressRewardIdsNotify::MSG_ID,
        &ExploreProgressRewardIdsNotify {
            AreaStageRewardDataList: state
                .player_components
                .map
                .info
                .claimed_area_rewards
                .clone(),
        },
    );
    let area_progress = req
        .AreaIds
        .into_iter()
        .map(|area_id| AreaExploreInfo {
            AreaId: area_id,
            ExplorePercent: compute_area_explore_percent(state, area_id),
            ..Default::default()
        })
        .collect();
    Ok(ExploreProgressResponse {
        AreaProgress: area_progress,
    })
}

pub fn handle_explore_progress_reward_request(
    state: &mut State,
    req: ExploreProgressRewardRequest,
) -> Result<ExploreProgressRewardResponse, String> {
    let mut claimed_ids = Vec::new();
    let mut dirty = false;
    for reward_id in req.RewardIds {
        let Some(drop_reward) = state
            .assets
            .tables
            .explore_progress_reward
            .get_data_by_id(&reward_id)
            .map(|c| c.DropReward)
        else {
            continue;
        };
        if !state.player_components.map.info.claim_area_reward(reward_id) {
            continue;
        }
        dirty = true;
        if drop_reward > 0 {
            let mut rctx = state.reward_context();
            let _ = reward::grant_drop_package_popup(&mut rctx, drop_reward, 19500)
                .map_err(|e| e.to_string())?;
        }
        claimed_ids.push(reward_id);
    }
    if dirty {
        save_map_info(state)?;
    }
    Ok(ExploreProgressRewardResponse {
        RewardIds: claimed_ids,
    })
}

pub fn handle_country_explore_score_info_request(
    state: &mut State,
    req: CountryExploreScoreInfoRequest,
) -> Result<CountryExploreScoreInfoResponse, String> {
    let mut received = Vec::new();
    let mut total_score = 0i32;
    for area in &state.assets.tables.area.items {
        if area.CountryId != req.CountryId {
            continue;
        }
        let Some(es) = state
            .assets
            .tables
            .explore_score
            .get_data_by_id(&area.AreaId)
        else {
            continue;
        };
        let mut steps = Vec::new();
        for (&step, &pts) in es.Score.iter() {
            let key = format!("explore_score:{}:{step}", area.AreaId);
            if state.player_components.progress.info.has_claim(&key) {
                total_score += pts;
                steps.push(step);
            }
        }
        if !steps.is_empty() {
            received.push(CountryExploreScoreReceived {
                AreaId: area.AreaId,
                ExploreProgress: steps,
            });
        }
    }

    let _ = state.conn.push_msg(
        ExploreLevelNotify::MSG_ID,
        &ExploreLevelNotify {
            CountryExploreLevel: append_max_explore_level_entries(state, Some(req.CountryId)),
        },
    );
    Ok(CountryExploreScoreInfoResponse {
        ExploreScore: total_score,
        CountryExploreScoreReceived: received,
    })
}

fn claim_explore_score_step(
    state: &mut State,
    area_id: i32,
    progress_step: i32,
) -> Result<bool, String> {
    let key = format!("explore_score:{area_id}:{progress_step}");
    if !state.player_components.progress.info.mark_claim(&key) {
        return Ok(false);
    }
    let table_id = if state
        .assets
        .tables
        .explore_score
        .get_data_by_id(&area_id)
        .is_some()
    {
        i64::from(area_id)
    } else {
        i64::from(progress_step)
    };
    let mut rctx = state.reward_context();
    let _ = reward::grant_table_reward(
        &mut rctx,
        "ExploreScoreReward",
        table_id,
        false,
        true,
        1,
        &[
            RewardItem {
                item_id: 3,
                count: 40,
            },
            RewardItem {
                item_id: 2,
                count: 15_000,
            },
        ],
        None,
    )
    .map_err(|e| e.to_string())?;
    Ok(true)
}

pub fn handle_explore_score_reward_request(
    state: &mut State,
    req: ExploreScoreRewardRequest,
) -> Result<ExploreScoreRewardResponse, String> {
    if claim_explore_score_step(state, req.AreaId, req.ExploreProgress)? {
        state
            .player_components
            .progress
            .save(&state.fs)
            .map_err(|e| e.to_string())?;
        let _ = state.conn.push_msg(
            ExploreLevelNotify::MSG_ID,
            &ExploreLevelNotify {
                CountryExploreLevel: append_max_explore_level_entries(state, None),
            },
        );
    }
    Ok(ExploreScoreRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_mul_explore_score_reward_request(
    state: &mut State,
    req: MulExploreScoreRewardRequest,
) -> Result<MulExploreScoreRewardResponse, String> {
    let mut dirty = false;
    for (area_id, step) in req.Rewards {
        if claim_explore_score_step(state, area_id, step)? {
            dirty = true;
        }
    }
    if dirty {
        state
            .player_components
            .progress
            .save(&state.fs)
            .map_err(|e| e.to_string())?;
        let _ = state.conn.push_msg(
            ExploreLevelNotify::MSG_ID,
            &ExploreLevelNotify {
                CountryExploreLevel: append_max_explore_level_entries(state, None),
            },
        );
    }
    Ok(MulExploreScoreRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

fn entity_matches_range_filter(
    state: &State,
    map_id: i32,
    scene: &sonoro_gamesv_logic::scene::Scene,
    candidate_eid: i64,
    match_val: Option<&Value>,
    match_role_opt: &[Value],
) -> bool {
    let ent_opt = scene.entity(candidate_eid);
    let is_role = candidate_eid == scene.current_role_entity_id()
        || ent_opt.is_some_and(|e| {
            matches!(
                e.config.entity_type,
                EntityType::Player | EntityType::PlayerEntity
            )
        });

    if is_role && !match_role_opt.is_empty() {
        let role_cfg = ent_opt.map(|e| e.config.config_id).unwrap_or(0);
        let role_phantom = ent_opt
            .and_then(|e| e.concomitant.as_ref())
            .map(|c| c.phantom_role_id)
            .filter(|&id| id > 0);
        let is_phantom_ent = ent_opt.is_some_and(|e| e.summoner.is_some() || e.config.config_id >= 5_000_000);
        let role_ok = match_role_opt.iter().any(|opt| {
            let ty = opt.get("Type").and_then(Value::as_str).unwrap_or("");
            match ty {
                "Player" => !is_phantom_ent,
                "Phantom" => {
                    let want_id = opt.get("Id").and_then(Value::as_i64).unwrap_or(0) as i32;
                    want_id > 0 && (role_cfg == want_id || role_phantom == Some(i64::from(want_id)))
                }
                _ => false,
            }
        });
        if !role_ok {
            return false;
        }
    }

    let Some(Value::Object(m)) = match_val else {
        return true;
    };

    let only_player = m.get("OnlyPlayer").and_then(Value::as_bool);
    let cats = m
        .get("Categories")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty());
    let eids = m
        .get("EntityIds")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty());
    let states = m
        .get("States")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty());

    if is_role {
        if only_player == Some(true) {
            return true;
        }
        if only_player == Some(false) {
            return false;
        }
        return cats.is_none() && eids.is_none();
    }

    if only_player == Some(true) && cats.is_none() && eids.is_none() {
        return false;
    }

    let candidate_cfg = scene
        .find_config_id_by_net_id(candidate_eid)
        .or_else(|| i32::try_from(candidate_eid).ok())
        .unwrap_or(0);
    if let Some(ex) = m.get("ExcludeEntityIds").and_then(Value::as_array)
        && ex
            .iter()
            .filter_map(Value::as_i64)
            .any(|id| id == i64::from(candidate_cfg))
    {
        return false;
    }

    let eid_matched = if let Some(arr) = eids {
        let hit = candidate_cfg > 0
            && arr
                .iter()
                .filter_map(Value::as_i64)
                .any(|id| id == i64::from(candidate_cfg));
        if !hit && cats.is_none() {
            return false;
        }
        hit
    } else {
        false
    };

    if let Some(arr) = cats
        && !eid_matched
    {
        let cat_opt = (candidate_cfg > 0)
            .then(|| {
                sonoro_gamesv_logic::helpers::level_play::resolve_entity_config(
                    &state.assets,
                    map_id,
                    i64::from(candidate_cfg),
                )
                .and_then(|r| r.components.BaseInfoComponent)
                .and_then(|b| b.Category)
            })
            .flatten();
        let Some(ref cat) = cat_opt else {
            return false;
        };
        if !arr
            .iter()
            .any(|c| super::events_misc::info_category_matches_json(cat, c))
        {
            return false;
        }
    }

    if let Some(arr) = states
        && candidate_cfg > 0
    {
        let cur_state =
            super::events_misc::resolve_entity_current_state(state, map_id, candidate_cfg);
        let state_ok = arr.iter().any(|sv| {
            sv.as_str()
                .or_else(|| sv.get("State").and_then(Value::as_str))
                .is_some_and(|want| !want.is_empty() && want == cur_state)
        });
        if !state_ok {
            return false;
        }
    }

    true
}

fn current_player_matches_range_filter(
    state: &State,
    match_val: Option<&Value>,
    match_role_opt: &[Value],
) -> bool {
    let Some(scene) = state.scene.as_ref() else {
        return true;
    };
    let role_nid = scene.current_role_entity_id();
    let map_id = state.assets.resolve_map_config_id(scene.instance_id);
    if role_nid <= 0 {
        return match_val
            .and_then(|m| m.get("OnlyPlayer"))
            .and_then(Value::as_bool)
            != Some(false);
    }
    entity_matches_range_filter(state, map_id, scene, role_nid, match_val, match_role_opt)
}

pub(crate) fn detach_entity_from_scene_ranges(
    state: &mut State,
    entity_net_id: i64,
) -> Result<(), String> {
    if entity_net_id <= 0 {
        return Ok(());
    }
    let range_eids: Vec<i64> = {
        let Some(scene) = state.scene.as_mut() else {
            return Ok(());
        };
        let mut affected = Vec::new();
        for ent in &mut scene.entities {
            let wi = &mut ent.world_item;
            let mut i = 0usize;
            let mut removed = false;
            while i < usize::from(wi.in_range_entity_len) {
                if wi.in_range_entity_ids[i] == entity_net_id {
                    wi.in_range_entity_len -= 1;
                    let last = usize::from(wi.in_range_entity_len);
                    wi.in_range_entity_ids[i] = wi.in_range_entity_ids[last];
                    wi.in_range_entity_ids[last] = 0;
                    removed = true;
                } else {
                    i += 1;
                }
            }
            if removed {
                affected.push(ent.net_id);
            }
        }
        affected
    };
    if range_eids.is_empty() {
        return Ok(());
    }
    let mut events = EventQueue::new();
    let mut progress_dirty = false;
    for reid in range_eids {
        let ekey = format!("range:ent:{reid}:{entity_net_id}");
        if state.player_components.progress.info.get_key_int(&ekey) != 0 {
            state.player_components.progress.info.set_key_int(&ekey, 0);
            progress_dirty = true;
        }
        let mut results = BTreeMap::new();
        let resolved = track_range_area(
            state,
            &mut events,
            reid,
            false,
            false,
            false,
            &mut results,
            &mut progress_dirty,
        )?;
        let (next_count, player_in, trample_down) = state
            .scene
            .as_ref()
            .and_then(|s| s.entity(reid))
            .map_or((0usize, false, false), |ent| {
                (
                    usize::from(ent.world_item.in_range_entity_len),
                    ent.world_item.in_range_player_id > 0,
                    ent.world_item.trample_down,
                )
            });
        if next_count == 0 {
            if let Some(ref tc) = resolved.trample
                && trample_down
                && (!player_in
                    || !current_player_matches_range_filter(
                        state,
                        tc.Match.as_ref(),
                        &tc.MatchRoleOption,
                    ))
            {
                let mut qctx = state.quest_context(&mut events);
                if quest_engine::triggers::handle_entity_trample_transition(
                    &mut qctx,
                    reid,
                    resolved.cfg_id,
                    tc,
                    false,
                )
                .map_err(|e| e.to_string())?
                {
                    progress_dirty = true;
                }
            } else if let Some(ref trig) = resolved.trigger
                && !trig.Disabled.unwrap_or(false)
                && !player_in
            {
                let mut qctx = state.quest_context(&mut events);
                if quest_engine::triggers::handle_entity_range_trigger(
                    &mut qctx,
                    reid,
                    resolved.cfg_id,
                    trig,
                    false,
                )
                .map_err(|e| e.to_string())?
                {
                    progress_dirty = true;
                }
            }
        }
    }
    if progress_dirty {
        state
            .player_components
            .progress
            .save(&state.fs)
            .map_err(|e| e.to_string())?;
    }
    {
        let mut qctx = state.quest_context(&mut events);
        let _ = quest_engine::events::on_condition_state_changed(&mut qctx);
    }
    crate::network::connection::drain_event_queue_best_effort(&mut events, state);
    Ok(())
}

struct RangeEntityResolved {
    cfg_id: i32,
    trample: Option<sonoro_gamesv_data::tables::entity_components::extra::TrampleComponent>,
    trigger: Option<sonoro_gamesv_data::tables::entity_components::trigger::TriggerComponent>,
    wuwago_entity: Option<Value>,
}

fn trigger_wuwago_pressure_actions(
    state: &mut State,
    events: &mut EventQueue,
    range_entity_id: i64,
    cfg_id: i32,
    wuwago_entity: Option<&Value>,
    is_enter: bool,
) -> Result<bool, String> {
    let Some(we) = wuwago_entity else {
        return Ok(false);
    };
    let key = if is_enter {
        "EnterActionList"
    } else {
        "ExitActionList"
    };
    let Some(actions) = we.get(key).and_then(Value::as_array) else {
        return Ok(false);
    };
    if actions.is_empty() {
        return Ok(false);
    }
    let mut qctx = state.quest_context(events);
    quest_engine::triggers::execute_entity_actions(&mut qctx, range_entity_id, cfg_id, actions)
        .map_err(|e| e.to_string())?;
    Ok(true)
}

fn merge_trample_component(
    base: &mut sonoro_gamesv_data::tables::entity_components::extra::TrampleComponent,
    overlay: &sonoro_gamesv_data::tables::entity_components::extra::TrampleComponent,
) {
    if overlay.Condition.is_some() {
        base.Condition = overlay.Condition.clone();
    }
    if overlay.Disabled.is_some() {
        base.Disabled = overlay.Disabled;
    }
    if overlay.DownTime.is_some() {
        base.DownTime = overlay.DownTime;
    }
    if !overlay.EnterActions.is_empty() {
        base.EnterActions = overlay.EnterActions.clone();
    }
    if !overlay.ExitActions.is_empty() {
        base.ExitActions = overlay.ExitActions.clone();
    }
    if overlay.IsResetGear.is_some() {
        base.IsResetGear = overlay.IsResetGear;
    }
    if overlay.Match.is_some() {
        base.Match = overlay.Match.clone();
    }
    if !overlay.MatchRoleOption.is_empty() {
        base.MatchRoleOption = overlay.MatchRoleOption.clone();
    }
    if overlay.RayDetectionCondition.is_some() {
        base.RayDetectionCondition = overlay.RayDetectionCondition.clone();
    }
    if overlay.ShowLandTipRadius.is_some() {
        base.ShowLandTipRadius = overlay.ShowLandTipRadius.clone();
    }
    if overlay.StayTime.is_some() {
        base.StayTime = overlay.StayTime;
    }
    if overlay.StopTeleControlMove.is_some() {
        base.StopTeleControlMove = overlay.StopTeleControlMove;
    }
    if overlay.TrampleTipOption.is_some() {
        base.TrampleTipOption = overlay.TrampleTipOption.clone();
    }
    if overlay.UpTime.is_some() {
        base.UpTime = overlay.UpTime;
    }
}

#[allow(clippy::too_many_arguments)]
fn track_range_area(
    state: &mut State,
    events: &mut EventQueue,
    range_entity_id: i64,
    is_enter: bool,
    is_player_range: bool,
    trigger_events: bool,
    out_results: &mut BTreeMap<i32, ErrorCode>,
    progress_dirty: &mut bool,
) -> Result<RangeEntityResolved, String> {
    let mut area_id = 0i32;
    let mut resolved_in_world = false;
    let mut has_range_comp = false;
    let mut has_trample = false;
    let mut has_portal = false;
    let mut has_air_passage = false;
    let mut has_gravity_flip = false;
    let mut has_gravity_volume = false;
    let mut resolved_gravity_dir: Option<[f32; 3]> = None;
    let mut has_roll_block = false;
    let mut cfg_id = i32::try_from(range_entity_id).unwrap_or(0);
    let mut trample_comp = None;
    let mut trigger_comp = None;
    let mut client_trigger_comp = None;
    let mut wuwago_entity: Option<Value> = None;
    let mut effect_area_comp: Option<
        sonoro_gamesv_data::tables::entity_components::extra::EffectAreaComponent,
    > = None;
    let mut range_default_state = "关卡.Common.状态.常态".to_string();

    if let Some(scene) = state.scene.as_mut() {
        if scene.net_id_map.contains_key(&range_entity_id) {
            resolved_in_world = true;
        }
        let resolved = scene
            .find_config_id_by_net_id(range_entity_id)
            .map_or(range_entity_id, i64::from);
        if let Ok(cid32) = i32::try_from(resolved) {
            cfg_id = cid32;
        }
        if let Some(lcfg) = state.assets.find_level_entity(scene.instance_id, resolved) {
            resolved_in_world = true;
            area_id = lcfg.AreaId;
            let mut components = lcfg.ComponentsData.clone();
            if let Some(tpl) = state.assets.find_template_config(&lcfg.BlueprintType) {
                tpl.ComponentsData.merge_into(&mut components);
            }
            has_range_comp = components.RangeComponent.is_some();
            has_portal = components.PortalComponent.is_some()
                || components.NoRenderPortalComponent.is_some();
            if let Some(gf) = components.GravityFlipComponent.as_ref() {
                has_gravity_flip = !gf.Disabled.unwrap_or(false);
            }
            let trig_enabled = components
                .TriggerComponent
                .as_ref()
                .is_some_and(|tc| !tc.Disabled.unwrap_or(false));
            let is_gravity_volume_candidate = !trig_enabled
                && !components.has_extra(sonoro_gamesv_data::tables::entity_components::extra::ExtraKind::ClientTriggerComponent)
                && !components.has_extra(sonoro_gamesv_data::tables::entity_components::extra::ExtraKind::LevelQteComponent)
                && !components.has_extra(sonoro_gamesv_data::tables::entity_components::extra::ExtraKind::HookLockPoint);
            if is_gravity_volume_candidate && components.BaseInfoComponent.is_some() {
                let gres = gravity_helper::resolve_components_gravity(
                    &components,
                    entity_world_rot(&lcfg),
                );
                if gres.configured {
                    has_gravity_volume = true;
                    resolved_gravity_dir = Some(gres.dir);
                }
            }
            trigger_comp = components.TriggerComponent.clone();
            has_air_passage = lcfg.BlueprintType.contains("AirPassage");
            has_roll_block = lcfg.BlueprintType.contains("RollBlock");
            if let Some(st) = components
                .EntityStateComponent
                .as_ref()
                .and_then(|e| e.State.as_ref())
                .filter(|s| !s.is_empty())
            {
                range_default_state = st.clone();
            }
            for entry in components.template_extra.iter().chain(components.extra.iter()) {
                match entry {
                    ExtraEntry::TrampleComponent(tc) => {
                        if let Some(ref mut existing) = trample_comp {
                            merge_trample_component(existing, tc);
                        } else {
                            trample_comp = Some((**tc).clone());
                        }
                    }
                    ExtraEntry::EffectAreaComponent(ea) => {
                        if let Some(ref mut existing) = effect_area_comp {
                            if ea.Disabled.is_some() {
                                existing.Disabled = ea.Disabled;
                            }
                            if let Some(new_cfg) = &ea.Config {
                                match (&mut existing.Config, new_cfg) {
                                    (
                                        Some(Value::Object(base_map)),
                                        Value::Object(override_map),
                                    ) => {
                                        for (k, v) in override_map {
                                            if !v.is_null() {
                                                base_map.insert(k.clone(), v.clone());
                                            }
                                        }
                                    }
                                    _ => existing.Config = Some(new_cfg.clone()),
                                }
                            }
                        } else {
                            effect_area_comp = Some((**ea).clone());
                        }
                    }
                    ExtraEntry::AirPassageComponent(_) => has_air_passage = true,
                    ExtraEntry::RollBlockComponent(_)
                    | ExtraEntry::RollBlockFloorComponent(_)
                    | ExtraEntry::RollBlockItemComponent(_) => has_roll_block = true,
                    ExtraEntry::ClientTriggerComponent(ct) => {
                        client_trigger_comp = Some((**ct).clone());
                    }
                    ExtraEntry::WuWaGoComponent(w) => {
                        if let Some(ref we) = w.WuWaGoEntity {
                            wuwago_entity = Some(we.clone());
                        }
                    }
                    _ => {}
                }
            }
            if effect_area_comp
                .as_ref()
                .is_some_and(|ea| ea.Disabled.unwrap_or(false))
            {
                effect_area_comp = None;
            }
            if trample_comp
                .as_ref()
                .is_some_and(|tc| tc.Disabled.unwrap_or(false))
            {
                trample_comp = None;
            } else if trample_comp.is_some() {
                has_trample = true;
            }
            if client_trigger_comp
                .as_ref()
                .is_some_and(|ct| !ct.Disabled.unwrap_or(false))
                && components.SplineComponent.is_some()
            {
                has_air_passage = true;
            }
        }
        if resolved_in_world || is_player_range {
            out_results.insert(5, ErrorCode::Success);
        }
        if is_player_range {
            let pid = scene.player_id;
            if cfg_id > 0 {
                scene.player_reported_range_state.insert(cfg_id, is_enter);
            }
            if let Some(ent) = scene.entity_mut(range_entity_id) {
                ent.world_item.in_range_player_id = if is_enter { pid } else { 0 };
            }
            if has_gravity_volume {
                let role_nid = scene.current_role_entity_id();
                if let Some(role_ent) = scene.entity_mut(role_nid) {
                    role_ent.world_item.gravity = if is_enter {
                        resolved_gravity_dir.map(|location| GravityComponent { location })
                    } else {
                        None
                    };
                }
            }
            if let Some(ref ea) = effect_area_comp
                && let Some(cfg) = ea.Config.as_ref()
                && cfg.get("Type").and_then(Value::as_str) == Some("BuffArea")
                && let Some(buff_cfgs) = cfg.get("BuffConfigs").and_then(Value::as_array)
            {
                let cur_state = if cfg_id > 0 {
                    let cid64 = i64::from(cfg_id);
                    state
                        .player_components
                        .quest
                        .info
                        .get_entity_state_in_map(
                            scene.instance_id,
                            cid64,
                            quest_actions::is_multi_map_entity(&state.assets, cid64),
                        )
                        .unwrap_or(&range_default_state)
                } else {
                    range_default_state.as_str()
                };
                let mut buff_ids = Vec::new();
                for bc in buff_cfgs {
                    let state_ok = if is_enter {
                        bc.get("State")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .is_none_or(|want| want == cur_state)
                    } else {
                        true
                    };
                    if state_ok
                        && let Some(ids) = bc.get("BuffIds").and_then(Value::as_array)
                    {
                        for bid in ids.iter().filter_map(Value::as_i64) {
                            if bid > 0 && !buff_ids.contains(&bid) {
                                buff_ids.push(bid);
                            }
                        }
                    }
                }
                let role_handle = scene.entity_handle(scene.current_role_entity_id());
                let player_handle = scene
                    .entities
                    .iter()
                    .find(|e| e.config.entity_type == EntityType::Player)
                    .and_then(|e| scene.entity_handle(e.net_id));
                for bid in buff_ids {
                    let use_player_target = state
                        .assets
                        .tables
                        .buff
                        .get_data_by_id(&bid)
                        .is_some_and(|bd| {
                            matches!(
                                bd.FormationPolicy,
                                FormationPolicy::FormationBuff | FormationPolicy::SharedByFormation
                            )
                        });
                    let target_ent = if use_player_target {
                        player_handle.or(role_handle)
                    } else {
                        role_handle
                    };
                    if let Some(ent) = target_ent {
                        if is_enter {
                            events.enqueue(Event::BuffAddition {
                                target: ent,
                                instigator: ent,
                                buffs: vec![BuffAdditionEntry {
                                    id: bid,
                                    stack_count: 1,
                                    is_active: true,
                                    ..Default::default()
                                }],
                            });
                        } else {
                            events.enqueue(Event::BuffRemovalById {
                                entity: ent,
                                buff_id: bid,
                            });
                        }
                    }
                }
            }
            let mut qctx = state.quest_context(events);
            quest_engine::events::on_condition_state_changed(&mut qctx)
                .map_err(|e| e.to_string())?;
            if is_enter && cfg_id > 0 {
                quest_engine::events::on_player_enter_range(&mut qctx, cfg_id)
                    .map_err(|e| e.to_string())?;
            }
        }
    } else {
        out_results.insert(5, ErrorCode::Success);
    }

    if has_trample {
        out_results.insert(1, ErrorCode::Success);
    }
    if has_portal {
        out_results.insert(2, ErrorCode::Success);
    }
    if has_range_comp {
        out_results.insert(3, ErrorCode::Success);
    }
    if has_air_passage {
        out_results.insert(4, ErrorCode::Success);
    }
    if has_gravity_flip {
        out_results.insert(6, ErrorCode::Success);
    }
    if has_roll_block {
        out_results.insert(7, ErrorCode::Success);
    }
    if wuwago_entity
        .as_ref()
        .is_some_and(|we| we.get("EnterActionList").is_some() || we.get("ExitActionList").is_some())
    {
        out_results.insert(0, ErrorCode::Success);
    }

    if let Some(ref trig) = trigger_comp
        && !trig.Disabled.unwrap_or(false)
    {
        let player_matches_trig = !is_player_range
            || current_player_matches_range_filter(
                state,
                trig.Match.as_ref(),
                &trig.MatchRoleOption,
            );
        if player_matches_trig {
            if trigger_events
                && let Some(scene) = state.scene.as_mut()
                && let Some(ent) = scene.entity_mut(range_entity_id)
            {
                if is_enter {
                    ent.world_item.trigger_count = ent.world_item.trigger_count.saturating_add(1);
                } else {
                    ent.world_item.exit_trigger_count =
                        ent.world_item.exit_trigger_count.saturating_add(1);
                }
            }
            out_results.insert(0, ErrorCode::Success);
            if trigger_events {
                if is_enter
                    && quest_engine::triggers::trigger_has_preload_action(trig)
                    && let Some(sc) = state.scene.as_mut()
                    && let Some(st) = sc.player_range_states.get_mut(&range_entity_id)
                {
                    // Client sends PlayerAccessRange after the entity finishes spawning; re-emit
                    // Preload even if position-based sweep previously set enter_fired pre-load.
                    st.enter_fired = false;
                }
                let mut qctx = state.quest_context(events);
                if quest_engine::triggers::handle_entity_range_trigger(
                    &mut qctx,
                    range_entity_id,
                    cfg_id,
                    trig,
                    is_enter,
                )
                .map_err(|e| e.to_string())?
                {
                    *progress_dirty = true;
                }
            }
        }
    }
    if let Some(ref ct) = client_trigger_comp
        && trigger_events
    {
        let mut qctx = state.quest_context(events);
        quest_engine::triggers::handle_client_trigger_actions(
            &mut qctx,
            range_entity_id,
            cfg_id,
            ct,
            is_enter,
        )
        .map_err(|e| e.to_string())?;
        *progress_dirty = true;
    }
    if trigger_events && is_enter {
        let mut qctx = state.quest_context(events);
        if sonoro_gamesv_logic::helpers::roll_block::try_launch_for_trigger(
            &mut qctx,
            "Range",
            cfg_id,
        )
        .map_err(|e| e.to_string())?
        {
            out_results.insert(7, ErrorCode::Success);
            *progress_dirty = true;
        }
    }

    if is_enter
        && area_id > 0
        && state.player_components.map.info.unlock_area(area_id)
    {
        save_map_info(state)?;
    }
    Ok(RangeEntityResolved {
        cfg_id,
        trample: trample_comp,
        trigger: trigger_comp,
        wuwago_entity,
    })
}

pub fn handle_player_access_range_request(
    state: &mut State,
    events: &mut EventQueue,
    req: PlayerAccessRangeRequest,
) -> Result<PlayerAccessRangeResponse, String> {
    let rtype = req.AccessRangeType.unwrap_or(AccessRangeType::RangeEnter);
    let is_enter = matches!(
        rtype,
        AccessRangeType::RangeEnter | AccessRangeType::RangeInit
    );
    let mut results = BTreeMap::new();
    let mut progress_dirty = false;
    let resolved = track_range_area(
        state,
        events,
        req.RangeEntityId,
        is_enter,
        true,
        true,
        &mut results,
        &mut progress_dirty,
    )?;
    if let Some(ref tc) = resolved.trample
        && !tc.Disabled.unwrap_or(false)
        && current_player_matches_range_filter(state, tc.Match.as_ref(), &tc.MatchRoleOption)
    {
        let (other_count, trample_down) = state
            .scene
            .as_ref()
            .and_then(|s| s.entity(req.RangeEntityId))
            .map_or((0usize, false), |ent| {
                (
                    usize::from(ent.world_item.in_range_entity_len),
                    ent.world_item.trample_down,
                )
            });
        let should_press = is_enter && !trample_down;
        let should_release = !is_enter && other_count == 0 && trample_down;
        if should_press || should_release {
            let mut qctx = state.quest_context(events);
            if quest_engine::triggers::handle_entity_trample_transition(
                &mut qctx,
                req.RangeEntityId,
                resolved.cfg_id,
                tc,
                should_press,
            )
            .map_err(|e| e.to_string())?
            {
                progress_dirty = true;
            }
        }
    }
    if trigger_wuwago_pressure_actions(
        state,
        events,
        req.RangeEntityId,
        resolved.cfg_id,
        resolved.wuwago_entity.as_ref(),
        is_enter,
    )? {
        progress_dirty = true;
    }
    if progress_dirty {
        state
            .player_components
            .progress
            .save(&state.fs)
            .map_err(|e| e.to_string())?;
    }
    Ok(PlayerAccessRangeResponse {
        AccessRangeResult: Some(AccessRangeResultMessage {
            AccessEntityId: req.RangeEntityId,
            AccessRangeType: req.AccessRangeType,
            AccessRangeResults: results,
        }),
        RangeEntityId: req.RangeEntityId,
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_entity_access_range_request(
    state: &mut State,
    events: &mut EventQueue,
    req: EntityAccessRangeRequest,
) -> Result<EntityAccessRangeResponse, String> {
    let rtype = req
        .RangeType
        .unwrap_or(sonoro_proto::enums::RangeType::RangeEnter);
    let is_enter = matches!(
        rtype,
        sonoro_proto::enums::RangeType::RangeEnter | sonoro_proto::enums::RangeType::RangeInit
    );
    let mut range_results = BTreeMap::new();
    let mut progress_dirty = false;
    let resolved = track_range_area(
        state,
        events,
        req.EntityId,
        is_enter,
        false,
        false,
        &mut range_results,
        &mut progress_dirty,
    )?;

    let (prev_count, prev_trample_down, role_nid, map_id, player_in_trample_range) = state
        .scene
        .as_ref()
        .map_or((0usize, false, 0i64, 8i32, false), |scene| {
            let (cnt, down, p_in) = scene.entity(req.EntityId).map_or((0usize, false, false), |ent| {
                (
                    usize::from(ent.world_item.in_range_entity_len),
                    ent.world_item.trample_down,
                    ent.world_item.in_range_player_id > 0,
                )
            });
            (
                cnt,
                down,
                scene.current_role_entity_id(),
                state.assets.resolve_map_config_id(scene.instance_id),
                p_in,
            )
        });

    let active_filter: Option<(Option<&Value>, &[Value])> = if let Some(ref tc) = resolved.trample
        && !tc.Disabled.unwrap_or(false)
    {
        Some((tc.Match.as_ref(), &tc.MatchRoleOption))
    } else if let Some(ref trig) = resolved.trigger
        && !trig.Disabled.unwrap_or(false)
    {
        Some((trig.Match.as_ref(), &trig.MatchRoleOption))
    } else {
        None
    };

    let next_val = i64::from(is_enter);
    let mut infos = Vec::with_capacity(req.EntitiesToCheck.len());
    let mut has_non_role = false;
    let mut any_matched_enter = false;
    let mut role_left_via_entity_check = false;
    for &eid in &req.EntitiesToCheck {
        let matched_filter = match (state.scene.as_ref(), active_filter) {
            (Some(sc), Some((m_val, m_roles))) => {
                entity_matches_range_filter(state, map_id, sc, eid, m_val, m_roles)
            }
            _ => true,
        };
        if is_enter && matched_filter {
            any_matched_enter = true;
            if role_nid > 0 && eid != role_nid {
                has_non_role = true;
            }
        } else if !is_enter && role_nid > 0 && eid == role_nid {
            role_left_via_entity_check = true;
        } else if !is_enter && role_nid > 0 && eid != role_nid {
            has_non_role = true;
        }
        let ekey = format!("range:ent:{}:{eid}", req.EntityId);
        if state.player_components.progress.info.get_key_int(&ekey) != next_val {
            state
                .player_components
                .progress
                .info
                .set_key_int(&ekey, next_val);
            progress_dirty = true;
        }
        if let Some(scene) = state.scene.as_mut()
            && let Some(ent) = scene.entity_mut(req.EntityId)
        {
            let wi = &mut ent.world_item;
            if is_enter {
                let n = usize::from(wi.in_range_entity_len).min(wi.in_range_entity_ids.len());
                if eid > 0
                    && matched_filter
                    && !wi.in_range_entity_ids[..n].contains(&eid)
                    && n < wi.in_range_entity_ids.len()
                {
                    wi.in_range_entity_ids[n] = eid;
                    wi.in_range_entity_len += 1;
                }
            } else {
                if role_nid > 0 && eid == role_nid {
                    wi.in_range_player_id = 0;
                }
                let mut i = 0usize;
                while i < usize::from(wi.in_range_entity_len) {
                    if wi.in_range_entity_ids[i] == eid {
                        wi.in_range_entity_len -= 1;
                        let last = usize::from(wi.in_range_entity_len);
                        wi.in_range_entity_ids[i] = wi.in_range_entity_ids[last];
                        wi.in_range_entity_ids[last] = 0;
                    } else {
                        i += 1;
                    }
                }
            }
        }
        infos.push(EntityAccessInfo {
            EntityId: eid,
            RangeType: req.RangeType,
            AcessRangeResults: range_results.clone(),
        });
    }

    let next_count = state
        .scene
        .as_ref()
        .and_then(|s| s.entity(req.EntityId))
        .map_or(0usize, |ent| usize::from(ent.world_item.in_range_entity_len));

    if let Some(ref tc) = resolved.trample {
        let player_still_holds = player_in_trample_range
            && !role_left_via_entity_check
            && current_player_matches_range_filter(state, tc.Match.as_ref(), &tc.MatchRoleOption);
        let should_press = is_enter && any_matched_enter && next_count > 0 && !prev_trample_down;
        let should_release =
            !is_enter && next_count == 0 && !player_still_holds && prev_trample_down;
        if should_press || should_release {
            let mut qctx = state.quest_context(events);
            if quest_engine::triggers::handle_entity_trample_transition(
                &mut qctx,
                req.EntityId,
                resolved.cfg_id,
                tc,
                should_press,
            )
            .map_err(|e| e.to_string())?
            {
                progress_dirty = true;
            }
        }
    } else if let Some(ref trig) = resolved.trigger
        && !trig.Disabled.unwrap_or(false)
    {
        let should_fire = (is_enter && any_matched_enter && prev_count == 0 && next_count > 0)
            || (!is_enter && prev_count > 0 && next_count == 0);
        if should_fire && has_non_role {
            if is_enter
                && let Some(sc) = state.scene.as_mut()
                && let Some(st) = sc.player_range_states.get_mut(&req.EntityId)
                && st.enter_fired
            {
                // Player proximity may have marked enter_fired earlier; reset so object placement fires.
                st.enter_fired = false;
            }
            let mut qctx = state.quest_context(events);
            if quest_engine::triggers::handle_entity_range_trigger(
                &mut qctx,
                req.EntityId,
                resolved.cfg_id,
                trig,
                is_enter,
            )
            .map_err(|e| e.to_string())?
            {
                progress_dirty = true;
            }
        }
    }
    if ((is_enter && prev_count == 0 && next_count > 0 && has_non_role)
        || (!is_enter && prev_count > 0 && next_count == 0))
        && trigger_wuwago_pressure_actions(
            state,
            events,
            req.EntityId,
            resolved.cfg_id,
            resolved.wuwago_entity.as_ref(),
            is_enter,
        )?
    {
        progress_dirty = true;
    }
    if is_enter && prev_count == 0 && next_count > 0 && has_non_role {
        let mut qctx = state.quest_context(events);
        if sonoro_gamesv_logic::helpers::roll_block::try_launch_for_trigger(
            &mut qctx,
            "Range",
            resolved.cfg_id,
        )
        .map_err(|e| e.to_string())?
        {
            progress_dirty = true;
        }
    }

    if progress_dirty {
        state
            .player_components
            .progress
            .save(&state.fs)
            .map_err(|e| e.to_string())?;
    }
    Ok(EntityAccessRangeResponse {
        ErrorCode: Some(ErrorCode::Success),
        EntityId: req.EntityId,
        Info: infos,
    })
}

pub fn handle_init_range_request(
    state: &mut State,
    events: &mut EventQueue,
    req: InitRangeRequest,
) -> Result<InitRangeResponse, String> {
    let mut range_results = BTreeMap::new();
    let mut progress_dirty = false;
    track_range_area(
        state,
        events,
        req.EntityId,
        req.IsPlayerInRange,
        true,
        req.IsPlayerInRange,
        &mut range_results,
        &mut progress_dirty,
    )?;

    let mut infos = Vec::with_capacity(req.EntitiesToRequest.len());
    for eid in req.EntitiesToRequest {
        let ekey = format!("range:ent:{}:{eid}", req.EntityId);
        if state.player_components.progress.info.get_key_int(&ekey) != 1 {
            state.player_components.progress.info.set_key_int(&ekey, 1);
            progress_dirty = true;
        }
        infos.push(EntityAccessInfo {
            EntityId: eid,
            RangeType: Some(sonoro_proto::enums::RangeType::RangeInit),
            AcessRangeResults: range_results.clone(),
        });
    }
    if progress_dirty {
        state
            .player_components
            .progress
            .save(&state.fs)
            .map_err(|e| e.to_string())?;
    }
    Ok(InitRangeResponse {
        ErrorCode: Some(ErrorCode::Success),
        EntityId: req.EntityId,
        Info: infos,
        PlayerAccessRangeResult: Some(EntityAccessInfo {
            EntityId: req.EntityId,
            RangeType: Some(sonoro_proto::enums::RangeType::RangeInit),
            AcessRangeResults: range_results,
        }),
    })
}

fn infr_v2_pre_quests(assets: &sonoro_gamesv_data::Assets) -> &'static BTreeMap<i32, i32> {
    static PRE_QUESTS: OnceLock<BTreeMap<i32, i32>> = OnceLock::new();
    PRE_QUESTS.get_or_init(|| {
        let mut out = BTreeMap::new();
        for row in &assets.read_raw_json_array("InfrV2TreeBuild") {
            let id = row.get("Id").and_then(Value::as_i64).unwrap_or(0) as i32;
            let pre = row.get("PreQuest").and_then(Value::as_i64).unwrap_or(0) as i32;
            if id > 0 && pre > 0 {
                out.insert(id, pre);
            }
        }
        out
    })
}

fn map_travel_config(assets: &sonoro_gamesv_data::Assets) -> (i32, i32, i32) {
    static CFG: OnceLock<(i32, i32, i32)> = OnceLock::new();
    *CFG.get_or_init(|| {
        let rows = assets.read_raw_json_array("MapTravelConfig");
        rows.first()
            .map(|row| {
                let max_lv = row
                    .get("MaxLevel")
                    .and_then(Value::as_i64)
                    .unwrap_or(10)
                    .max(1) as i32;
                let exp_item = row
                    .get("ExpItemId")
                    .and_then(Value::as_i64)
                    .unwrap_or(26) as i32;
                let final_rwd = row
                    .get("FinalRewardId")
                    .and_then(Value::as_i64)
                    .unwrap_or(0) as i32;
                (max_lv, exp_item, final_rwd)
            })
            .unwrap_or((10, 26, 0))
    })
}

fn map_travel_level_cost_reward(
    assets: &sonoro_gamesv_data::Assets,
    cur_level: i32,
) -> Option<(i32, i32)> {
    static LEVELS: OnceLock<BTreeMap<i32, (i32, i32)>> = OnceLock::new();
    let table = LEVELS.get_or_init(|| {
        let mut out = BTreeMap::new();
        for row in &assets.read_raw_json_array("MapLevelExp") {
            let lv = row.get("Level").and_then(Value::as_i64).unwrap_or(-1) as i32;
            let need_exp = row
                .get("NeedExp")
                .and_then(Value::as_i64)
                .unwrap_or(0)
                .max(0) as i32;
            let reward_drop = row
                .get("RewardDropId")
                .and_then(Value::as_i64)
                .unwrap_or(0)
                .max(0) as i32;
            if lv >= 0 {
                out.insert(lv, (need_exp, reward_drop));
            }
        }
        out
    });
    table.get(&cur_level).copied()
}

pub fn handle_infr_v2_info_request(
    state: &mut State,
    _req: InfrV2InfoRequest,
) -> Result<InfrV2InfoResponse, String> {
    let progress = &state.player_components.progress.info;
    let completed_quests = &state.player_components.quest.info.finished_quests;
    let pre_quests = infr_v2_pre_quests(&state.assets);
    let fire_lv = progress.get_key_int("infr2:lvl").max(0) as i32;
    let trace_tree = progress.get_key_int("infr2:trace_tree").max(0) as i32;

    let tree_list = state
        .assets
        .tables
        .infr_v2_tree_build
        .items
        .iter()
        .map(|cfg| {
            let done = progress.has_claim(&format!("infr2:tree:{}", cfg.Id))
                || progress.get_key_int(&format!("infr2:tree:{}", cfg.Id)) > 0;
            let locked = pre_quests
                .get(&cfg.Id)
                .is_some_and(|pre| !completed_quests.contains(pre));
            let status = if done {
                InfrV2StatusPb::InfrV2StatusComplete
            } else if locked {
                InfrV2StatusPb::InfrV2StatusLock
            } else {
                InfrV2StatusPb::InfrV2StatusProgress
            };
            InfrV2OneTree {
                TreeId: cfg.Id,
                status: Some(status),
                ..Default::default()
            }
        })
        .collect();
    Ok(InfrV2InfoResponse {
        ErrorCode: Some(ErrorCode::Success),
        InfrInfo: Some(InfrV2Pb {
            FireInfo: Some(InfrV2FirePb {
                FireLevel: fire_lv,
                FireStatus: Some(if fire_lv > 0 {
                    InfrV2StatusPb::InfrV2StatusComplete
                } else {
                    InfrV2StatusPb::InfrV2StatusProgress
                }),
                ..Default::default()
            }),
            TreeInfo: Some(InfrV2TreePb {
                Trees: tree_list,
                ManualTraceTree: trace_tree,
            }),
            ..Default::default()
        }),
    })
}

pub fn handle_infr_info_request(
    state: &mut State,
    _req: InfrInfoRequest,
) -> Result<InfrInfoResponse, String> {
    let progress = &state.player_components.progress.info;
    let fire_lv = progress
        .get_key_int("infr:lvl")
        .max(progress.get_key_int("infr:lv"))
        .max(0) as i32;
    let fire_exp = progress.get_key_int("infr:exp").max(0);
    let trace_road = progress.get_key_int("infr:trace_road").max(0) as i32;

    let roads = state
        .assets
        .tables
        .infr_road_build
        .items
        .iter()
        .filter(|cfg| cfg.DungeonId == LAHAI_ROI_DUNGEON_ID)
        .map(|cfg| {
            let done = progress.has_claim(&format!("infr:road:{}", cfg.Id))
                || progress.get_key_int(&format!("infr:road:{}", cfg.Id)) > 0;
            InfrOneRoad {
                RoadId: cfg.Id,
                status: Some(if done {
                    InfrStatusPb::InfrStatusComplete
                } else {
                    InfrStatusPb::InfrStatusProgress
                }),
                ..Default::default()
            }
        })
        .collect();
    Ok(InfrInfoResponse {
        ErrorCode: Some(ErrorCode::Success),
        InfrInfo: Some(InfrPb {
            FireInfo: Some(InfrFirePb {
                FireExp: fire_exp,
                FireLevel: fire_lv,
                FireLevelReachTime: 0,
                FireStatus: Some(if fire_lv > 0 {
                    InfrStatusPb::InfrStatusComplete
                } else {
                    InfrStatusPb::InfrStatusProgress
                }),
            }),
            RoadInfo: Some(InfrRoadPb {
                Roads: roads,
                ManualTraceRoad: trace_road,
                ..Default::default()
            }),
            ..Default::default()
        }),
    })
}

pub fn handle_map_travel_level_up_request(
    state: &mut State,
    _req: MapTravelLevelUpRequest,
) -> Result<MapTravelLevelUpResponse, String> {
    let (max_level, exp_item_id, _final_reward) = map_travel_config(&state.assets);
    let cur_lvl = {
        let info = &state.player_components.progress.info;
        info.get_key_int("map_travel:lv")
            .max(info.get_key_int("map_travel:lvl"))
            .max(1) as i32
    };
    if cur_lvl >= max_level {
        return Ok(MapTravelLevelUpResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
        });
    }
    let (need_exp, reward_drop_id) = map_travel_level_cost_reward(&state.assets, cur_lvl)
        .or_else(|| map_travel_level_cost_reward(&state.assets, cur_lvl - 1))
        .unwrap_or((100, 0));
    if exp_item_id > 0 && need_exp > 0 {
        let ok = consume::consume_costs(
            &mut state.conn,
            &state.fs,
            &mut state.player_components.basic,
            &mut state.player_components.inventory,
            &[CostItem {
                id: exp_item_id,
                count: need_exp,
            }],
        )
        .map_err(|e| e.to_string())?;
        if !ok {
            return Ok(MapTravelLevelUpResponse {
                ErrorCode: Some(ErrorCode::ErrItemNotEnough),
            });
        }
    }
    let next_lvl = (cur_lvl + 1).min(max_level);
    {
        let info = &mut state.player_components.progress.info;
        info.set_key_int("map_travel:lv", i64::from(next_lvl));
        info.set_key_int("map_travel:lvl", i64::from(next_lvl));
    }
    state
        .player_components
        .progress
        .save(&state.fs)
        .map_err(|e| e.to_string())?;

    let mut rctx = state.reward_context();
    if reward_drop_id > 0 {
        let _ = reward::grant_drop_package_popup(&mut rctx, reward_drop_id, 19500)
            .map_err(|e| e.to_string())?;
    } else {
        let _ = reward::grant_table_reward(
            &mut rctx,
            "MapTravelLevel",
            i64::from(next_lvl),
            false,
            true,
            1,
            &[
                RewardItem {
                    item_id: 3,
                    count: 50,
                },
                RewardItem {
                    item_id: 2,
                    count: 10_000,
                },
            ],
            None,
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(MapTravelLevelUpResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_map_travel_full_reward_request(
    state: &mut State,
    _req: MapTravelFullRewardRequest,
) -> Result<MapTravelFullRewardResponse, String> {
    if state
        .player_components
        .progress
        .info
        .mark_claim("map_travel:full_reward")
    {
        state
            .player_components
            .progress
            .save(&state.fs)
            .map_err(|e| e.to_string())?;
        let cfg_key = state
            .assets
            .reward_index
            .get_rows("MapTravelLevel")
            .first()
            .map_or(1, |r| r.key);
        let mut rctx = state.reward_context();
        let _ = reward::grant_table_reward(
            &mut rctx,
            "MapTravelLevel",
            cfg_key,
            false,
            true,
            1,
            &[
                RewardItem {
                    item_id: 3,
                    count: 160,
                },
                RewardItem {
                    item_id: 2,
                    count: 30_000,
                },
            ],
            None,
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(MapTravelFullRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_mul_map_travel_soar_reward_request(
    state: &mut State,
    req: MulMapTravelSoarRewardRequest,
) -> Result<MulMapTravelSoarRewardResponse, String> {
    let mut claimed = Vec::new();
    let mut dirty = false;
    for tid in req.TaskIds {
        if !state
            .player_components
            .progress
            .info
            .mark_claim(&format!("map_travel_soar:{tid}"))
        {
            continue;
        }
        dirty = true;
        claimed.push(tid);
        let mut rctx = state.reward_context();
        let _ = reward::grant_table_reward(
            &mut rctx,
            "MapTravelTask",
            i64::from(tid),
            false,
            true,
            1,
            &[RewardItem {
                item_id: 3,
                count: 30,
            }],
            None,
        )
        .map_err(|e| e.to_string())?;
    }
    if dirty {
        state
            .player_components
            .progress
            .save(&state.fs)
            .map_err(|e| e.to_string())?;
    }
    Ok(MulMapTravelSoarRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
        TaskIds: claimed,
    })
}

pub fn handle_mul_map_travel_task_reward_request(
    state: &mut State,
    req: MulMapTravelTaskRewardRequest,
) -> Result<MulMapTravelTaskRewardResponse, String> {
    let mut claimed = Vec::new();
    let mut dirty = false;
    for tid in req.TaskId {
        if !state
            .player_components
            .progress
            .info
            .mark_claim(&format!("map_travel_task:{tid}"))
        {
            continue;
        }
        dirty = true;
        claimed.push(tid);
        let mut rctx = state.reward_context();
        let _ = reward::grant_table_reward(
            &mut rctx,
            "MapTravelTask",
            i64::from(tid),
            false,
            true,
            1,
            &[RewardItem {
                item_id: 3,
                count: 30,
            }],
            None,
        )
        .map_err(|e| e.to_string())?;
    }
    if dirty {
        state
            .player_components
            .progress
            .save(&state.fs)
            .map_err(|e| e.to_string())?;
    }
    Ok(MulMapTravelTaskRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
        TaskId: claimed,
    })
}

pub fn handle_map_replace_mark_request(
    state: &mut State,
    req: MapReplaceMarkRequest,
) -> Result<MapReplaceMarkResponse, String> {
    let mut changed = false;
    for mark in &mut state.player_components.map.info.custom_marks {
        if mark.id == req.MarkId {
            mark.config_id = req.ConfigId;
            changed = true;
            break;
        }
    }
    if changed {
        save_map_info(state)?;
    }
    Ok(MapReplaceMarkResponse {
        ErrorCode: Some(ErrorCode::Success),
        MarkId: req.MarkId,
        ConfigId: req.ConfigId,
    })
}

pub fn handle_map_mark_info_update_request(
    state: &mut State,
    req: MapMarkInfoUpdateRequest,
) -> Result<MapMarkInfoUpdateResponse, String> {
    if let Some(pos) = req.Pos {
        let mut changed = false;
        for mark in &mut state.player_components.map.info.custom_marks {
            if mark.id == req.MarkId {
                mark.x = pos.X;
                mark.y = pos.Y;
                mark.z = pos.Z;
                changed = true;
                break;
            }
        }
        if changed {
            save_map_info(state)?;
        }
    }
    Ok(MapMarkInfoUpdateResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}
