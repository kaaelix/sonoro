use sonoro_gamesv_data::Assets;
use sonoro_gamesv_logic::component::player::PlayerProgressComponent;
use sonoro_gamesv_logic::event_queue::EventQueue;
use sonoro_gamesv_logic::helpers::condition::{self, EvalContext};
use sonoro_gamesv_logic::helpers::{client_compat, energy, pb_kv, quest_engine};
use sonoro_gamesv_logic::sink::PushSink;
use sonoro_proto::PbMessage;
use sonoro_proto::enums::{
    ActivityOpenType, ActivityTaskState, ActivityType, ConditionTaskState, ErrorCode, SignState,
};
use sonoro_proto::pb::{
    ActivityBetHorsesData, ActivityData, ActivityDataDataOneof, ActivityInviteNewbie,
    ActivityLinkageData, ActivityRequest, ActivityResponse, ActivityTask, ActivityTaskData,
    ActivityUpdateNotify, AdvertisingPageInfo, AreaInfo, ArtemisActivityInfo,
    BeginnerCarnivalData, ConditionTask, CoopRoleInfo, CoopTaskCompleteInfo, CumulativeShopData,
    FurnitureDiySlotInfo, H5ViewActivityData, NewBieCourseActivity, NewPlayerSupportActivityData,
    NewPlayerSupportActivityV2Pb, NewbieAdventureV2Pb, NewbieCourseV2ActivityPb,
    NewbieMainActivityPb, PhantomBattleGuideActivity, RoleCoopActivityData, SignActivity,
    SolarSpeedContext, SolarisSpeedActivity, SpringFestivalActivityInfo, SpringSkipEntry,
    ThroughTrainSummaryActivityData, TotalTopUpActivityInfo,
};
use sonoro_proto::wire::PbEnum;

use super::super::aki_logic_bridge;
use super::{DispatchError, State, deliver_aki_response};

fn has_missing_build_asset(act_id: i32) -> bool {
    matches!(
        act_id,
        100100017
            | 100100018
            | 100100019
            | 100100020
            | 100100021
            | 100200001
            | 100600001
            | 101200001
            | 102000005
            | 103800001
            | 104000001
            | 104000002
            | 104200002
            | 105500002
            | 106300001
            | 108000001
            | 108200002
            | 108400002
            | 109000001
            | 109100001
            | 109100002
            | 109600001
            | 109900001
            | 110000001
            | 110100001
            | 110100002
            | 110300001
            | 110400001
            | 110500002
            | 110800001
            | 110900001
            | 111000001
            | 111100001
    )
}

fn has_valid_role_trial_config(assets: &Assets, act_id: i32) -> bool {
    let raw = assets.raw_json_cached("RoleTrialActivity");
    let Some(role_ids) = raw
        .iter()
        .filter_map(|v| v.as_object())
        .find(|o| {
            o.get("Id")
                .and_then(|v| v.as_i64())
                .and_then(|v| i32::try_from(v).ok())
                == Some(act_id)
        })
        .and_then(|o| o.get("RoleIdList"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_i64().and_then(|n| i32::try_from(n).ok()))
                .collect::<Vec<_>>()
        })
    else {
        return false;
    };
    !role_ids.is_empty()
        && role_ids
            .iter()
            .all(|rid| assets.tables.role_trial_info.get_data_by_id(rid).is_some())
}

fn has_unsupported_build_activity(assets: &Assets, act_id: i32) -> bool {
    if has_missing_build_asset(act_id) {
        return true;
    }
    let Some(def) = assets.tables.activity.get_data_by_id(&act_id) else {
        return false;
    };
    def.Type == ActivityType::Parkour as i32
        || def.Type == ActivityType::ConsumptiveActivity as i32
        || def.Type == ActivityType::CircumFluence as i32
        || def.Type == ActivityType::FirstPersonParkour as i32
        || def.Type == ActivityType::PhotoFight as i32
        || def.Type == ActivityType::NewRoleGuideActivity as i32
        || def.Type == ActivityType::BlackCoastTheme as i32
        || (def.Type == ActivityType::RoleTrialActivity as i32
            && !has_valid_role_trial_config(assets, act_id))
}

pub fn is_activity_unlocked(
    cond_ctx_opt: Option<&EvalContext<'_>>,
    assets: &Assets,
    act_id: i32,
) -> bool {
    if has_unsupported_build_activity(assets, act_id) {
        return false;
    }
    let Some(cond_ctx) = cond_ctx_opt else {
        return true;
    };
    if client_compat::is_player_pre_4_0(cond_ctx.basic_comp.player_id)
        && client_compat::is_v4_only_activity(act_id)
    {
        return false;
    }
    if !condition::is_function_open(cond_ctx, 10053) {
        return false;
    }
    let Some(def) = assets.tables.activity.get_data_by_id(&act_id) else {
        return false;
    };
    if def.OpenType == 1 || def.OpenType == 2 {
        return true;
    }
    if def.PreConditionGroupId <= 0 {
        return true;
    }
    condition::eval_condition_group(cond_ctx, def.PreConditionGroupId)
}

pub fn activity_story_meta(assets: &Assets, act_id: i32) -> (i32, Vec<i32>) {
    let raw_rows = assets.raw_json_cached("Activity");
    let Some(obj) = raw_rows
        .iter()
        .filter_map(|v| v.as_object())
        .find(|o| {
            o.get("Id")
                .and_then(|v| v.as_i64())
                .and_then(|v| i32::try_from(v).ok())
                == Some(act_id)
        })
    else {
        return (0, Vec::new());
    };
    let pre_open_cond = obj
        .get("PreOpenCondition")
        .and_then(|v| v.as_i64())
        .and_then(|v| i32::try_from(v).ok())
        .unwrap_or(0);
    let guide_quests = obj
        .get("PreShowGuideQuest")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_i64().and_then(|n| i32::try_from(n).ok()))
                .filter(|&q| q > 0)
                .collect()
        })
        .unwrap_or_default();
    (pre_open_cond, guide_quests)
}

pub fn resolve_activity_unlock_state(
    cond_ctx_opt: Option<&EvalContext<'_>>,
    assets: &Assets,
    act_id: i32,
) -> (bool, bool) {
    let Some(cond_ctx) = cond_ctx_opt else {
        return (true, false);
    };
    let Some(def) = assets.tables.activity.get_data_by_id(&act_id) else {
        return (true, false);
    };
    let (pre_open_cond, guide_quests) = activity_story_meta(assets, act_id);
    let already_pre_opened = cond_ctx
        .progress_comp
        .is_some_and(|pc| pc.info.has_claim(&format!("act:preopen:{act_id}")))
        || cond_ctx
            .quest_comp
            .info
            .progress
            .opened_activities
            .contains(&act_id);
    let already_has_guide_quest = guide_quests.iter().any(|&qid| {
        qid > 0
            && (cond_ctx.quest_comp.info.has_active_quest(qid)
                || cond_ctx.quest_comp.info.has_finished_quest(qid))
    });
    let cond_met = def.PreConditionGroupId <= 0
        || condition::eval_condition_group(cond_ctx, def.PreConditionGroupId);
    if already_pre_opened || already_has_guide_quest || cond_met {
        return (true, false);
    }
    if (def.OpenType == 1 || def.OpenType == 2)
        && !guide_quests.is_empty()
        && pre_open_cond > 0
        && condition::eval_condition_group(cond_ctx, pre_open_cond)
    {
        return (false, true);
    }
    (false, false)
}

pub fn activate_activity_guide_quests(
    state: &mut State,
    events: &mut EventQueue,
    act_id: i32,
) -> Result<bool, String> {
    let (_, guide_quests) = activity_story_meta(&state.assets, act_id);
    let mut added_opened = false;
    if act_id > 0
        && !state
            .player_components
            .quest
            .info
            .progress
            .opened_activities
            .contains(&act_id)
    {
        state
            .player_components
            .quest
            .info
            .progress
            .opened_activities
            .push(act_id);
        added_opened = true;
    }

    let pre_4_0 = client_compat::is_player_pre_4_0(state.player_id);
    let to_activate: Vec<i32> = guide_quests
        .into_iter()
        .filter(|&qid| {
            qid > 0
                && !(pre_4_0 && client_compat::is_v4_only_quest(qid))
                && !state.player_components.quest.info.has_active_quest(qid)
                && !state.player_components.quest.info.has_finished_quest(qid)
                && state.assets.quest_nodes.has_owner(qid)
        })
        .collect();

    let mut activated_any = false;
    if !to_activate.is_empty() {
        let mut qctx = state.quest_context(events);
        for qid in to_activate {
            if quest_engine::tree::activate_quest(&mut qctx, qid, true)
                .map_err(|e| e.to_string())?
            {
                activated_any = true;
            }
        }
        if activated_any {
            quest_engine::tree::finalize_progression(&mut qctx).map_err(|e| e.to_string())?;
        }
    }

    if added_opened && !activated_any {
        state.dirty_saves.mark_quest_dirty();
    }
    Ok(activated_any)
}

fn activate_unlocked_story_activities(state: &mut State, activities: &[ActivityData]) {
    let pre_4_0 = client_compat::is_player_pre_4_0(state.player_id);
    let mut to_activate = Vec::new();
    for act in activities {
        if !act.IsUnlock {
            continue;
        }
        let Some(def) = state.assets.tables.activity.get_data_by_id(&act.Id) else {
            continue;
        };
        if def.OpenType != 1 && def.OpenType != 2 {
            continue;
        }
        let (_, guide_quests) = activity_story_meta(&state.assets, act.Id);
        let needs_activation = guide_quests.into_iter().any(|qid| {
            qid > 0
                && !(pre_4_0 && client_compat::is_v4_only_quest(qid))
                && !state.player_components.quest.info.has_active_quest(qid)
                && !state.player_components.quest.info.has_finished_quest(qid)
                && state.assets.quest_nodes.has_owner(qid)
        });
        if needs_activation {
            to_activate.push(act.Id);
        }
    }
    if to_activate.is_empty() {
        return;
    }
    let mut events = EventQueue::new();
    for act_id in to_activate {
        let _ = activate_activity_guide_quests(state, &mut events, act_id);
    }
    super::super::connection::drain_event_queue_best_effort(&mut events, state);
}

pub fn build_activity_entry(
    id: i32,
    raw_type: i32,
    now_s: i64,
    is_unlock: bool,
    data: Option<ActivityDataDataOneof>,
) -> Option<ActivityData> {
    build_activity_entry_with_open_type(
        id,
        raw_type,
        now_s,
        is_unlock,
        ActivityOpenType::Permanent,
        data,
    )
}

pub fn build_activity_entry_with_open_type(
    id: i32,
    raw_type: i32,
    now_s: i64,
    is_unlock: bool,
    open_type: ActivityOpenType,
    data: Option<ActivityDataDataOneof>,
) -> Option<ActivityData> {
    let act_type = ActivityType::from_i32_or_default(raw_type);
    if (act_type as i32) != raw_type {
        return None;
    }
    let begin_s = (now_s - 86_400).max(1);
    let end_s = begin_s + 30 * 86_400;
    Some(ActivityData {
        Id: id,
        Type: Some(act_type),
        BeginShowTime: begin_s,
        EndShowTime: end_s,
        BeginOpenTime: begin_s,
        EndOpenTime: end_s,
        IsUnlock: is_unlock,
        IsFirstOpen: false,
        ActivityOpenType: Some(open_type),
        IsPreOpen: false,
        StartTime: begin_s,
        EndTime: end_s,
        BeginRewardTimeInternal: begin_s,
        EndRewardTimeInternal: end_s,
        Data: data,
        ..Default::default()
    })
}

fn rogue_season_id_for_activity(assets: &Assets, activity_id: i32) -> i32 {
    super::activity_data::rogue_season_id_for_activity(assets, activity_id)
}

fn build_team_parkour_activity(
    assets: &Assets,
    progress_comp: &PlayerProgressComponent,
    activity_id: i32,
) -> SolarisSpeedActivity {
    let info = &progress_comp.info;
    let contexts: Vec<SolarSpeedContext> = assets
        .team_parkour_cfgs()
        .iter()
        .filter(|cfg| cfg.ActivityId == activity_id)
        .map(|cfg| {
            let score = info.get_key_int(&format!("team_pk:score:{}", cfg.Id)) as i32;
            let rank = info.get_key_int(&format!("team_pk:rank:{}", cfg.Id)) as i32;
            let lap = info.get_key_int(&format!("team_pk:lap:{}", cfg.Id)) as i32;
            SolarSpeedContext {
                LevelId: cfg.Id,
                Score: score,
                Ranking: rank,
                StartTime: 1,
                LapRecord: lap,
            }
        })
        .collect();
    let tasks: Vec<ActivityTask> = assets
        .team_parkour_rewards()
        .iter()
        .filter(|r| r.ActivityId == activity_id)
        .map(|r| {
            let target = r.RewardThreshold.max(1);
            let current = info
                .get_key_int(&format!("team_pk:prog:{activity_id}"))
                .clamp(0, i64::from(target)) as i32;
            let claimed = info.has_claim(&format!("team_pk:{activity_id}:{}", r.Id));
            ActivityTask {
                Id: r.Id,
                Current: if claimed { target } else { current },
                Target: target,
                Status: Some(if claimed {
                    ActivityTaskState::ActivityTaskTaken
                } else if current >= target {
                    ActivityTaskState::ActivityTaskFinish
                } else {
                    ActivityTaskState::ActivityTaskRunning
                }),
                ..Default::default()
            }
        })
        .collect();
    SolarisSpeedActivity {
        SolarSpeedContext: contexts,
        ActivityTaskDatas: Some(ActivityTaskData {
            ActivityTasks: tasks,
        }),
    }
}

fn build_role_coop_activity(
    assets: &Assets,
    progress_comp: &PlayerProgressComponent,
    cond_ctx: Option<&EvalContext<'_>>,
    activity_id: i32,
) -> RoleCoopActivityData {
    let info = &progress_comp.info;
    let mut coop_roles = Vec::new();
    for role in assets.coop_roles() {
        let unlocked = role.UnlockQuestId <= 0
            || cond_ctx.is_some_and(|c| c.quest_comp.info.finished_quests.contains(&role.UnlockQuestId));
        let stored_lv = info.get_key_int(&format!("coop:role_lv:{}", role.Id)) as i32;
        let claimed_lv = assets
            .coop_role_levels()
            .iter()
            .filter(|lv| lv.CoopRoleId == role.Id && info.has_claim(&format!("coop:role:{}", lv.Id)))
            .map(|lv| lv.CoopLevel)
            .max()
            .unwrap_or(0);
        let role_lv = if stored_lv > 0 {
            stored_lv.max(claimed_lv)
        } else if unlocked {
            claimed_lv.max(1)
        } else {
            claimed_lv
        };
        let rw_lv = (info.get_key_int(&format!("coop:role_rw:{}", role.Id)) as i32).max(claimed_lv);
        coop_roles.push(CoopRoleInfo {
            CoopRoleId: role.Id,
            RoleLevel: role_lv,
            RewardLevel: rw_lv,
            FinishTime: 0,
        });
    }
    let sp_claimed: Vec<i32> = assets
        .coop_sp_rewards()
        .iter()
        .filter(|r| r.ActivityId == activity_id && info.has_claim(&format!("coop:sp:{}", r.Id)))
        .map(|r| r.Id)
        .collect();
    let task_infos: Vec<CoopTaskCompleteInfo> = assets
        .coop_tasks()
        .iter()
        .map(|t| {
            let cond_done = t.ConditionGroup <= 0
                || cond_ctx.is_none_or(|c| condition::eval_condition_group(c, t.ConditionGroup));
            let lp1_done = t.LevelId1 <= 0
                || cond_ctx.is_some_and(|c| {
                    c.quest_comp.info.completed_level_plays.contains(&t.LevelId1)
                        || c.quest_comp.info.finished_quests.contains(&t.CoopPreQuest)
                });
            let lp2_done = t.LevelId2 <= 0
                || cond_ctx.is_some_and(|c| {
                    c.quest_comp.info.completed_level_plays.contains(&t.LevelId2)
                });
            CoopTaskCompleteInfo {
                CoopTaskId: t.Id,
                Task: Some(ConditionTask {
                    Id: t.Id,
                    Current: i32::from(cond_done),
                    Target: 1,
                    Status: Some(if cond_done {
                        ConditionTaskState::ConditionTaskFinish
                    } else {
                        ConditionTaskState::ConditionTaskRunning
                    }),
                }),
                UnLockTime: 1,
                LevelPlay1Done: lp1_done,
                LevelPlay2Done: lp2_done,
            }
        })
        .collect();
    RoleCoopActivityData {
        CoopRoleInfos: coop_roles,
        RewardGetList: sp_claimed,
        CoopTaskCompleteInfos: task_infos,
        PreCompleteIds: Vec::new(),
    }
}

fn default_data_for_type(
    act_type: ActivityType,
    id: i32,
    now_s: i64,
    assets: &Assets,
    progress_comp: &PlayerProgressComponent,
    cond_ctx: Option<&EvalContext<'_>>,
) -> Option<ActivityDataDataOneof> {
    if act_type == ActivityType::TeamParkOurActivity {
        return Some(ActivityDataDataOneof::SolarisSpeedActivity(
            build_team_parkour_activity(assets, progress_comp, id),
        ));
    }
    if act_type == ActivityType::CoopActivity {
        return Some(ActivityDataDataOneof::RoleCoopActivityData(
            build_role_coop_activity(assets, progress_comp, cond_ctx, id),
        ));
    }
    if let Some(built) =
        super::activity_data::build_activity_data(act_type, id, now_s, assets, progress_comp, cond_ctx)
    {
        return Some(built);
    }
    let _end_s = now_s + 30 * 86_400;
    let _ = rogue_season_id_for_activity(assets, id);
    Some(match act_type {
        ActivityType::TowerGuide | ActivityType::TowerGuideNew | ActivityType::CircumFluence
        | ActivityType::TrackMoonPhase => return None,
        ActivityType::BetHorses => {
            ActivityDataDataOneof::ActivityBetHorsesData(ActivityBetHorsesData {
                ActivityId: id,
                ..Default::default()
            })
        }
        ActivityType::H5CircumFluence => {
            ActivityDataDataOneof::ActivityInviteNewbie(ActivityInviteNewbie::default())
        }
        ActivityType::H5View => {
            ActivityDataDataOneof::H5ViewActivityData(H5ViewActivityData::default())
        }
        ActivityType::ActivityLinkage => {
            ActivityDataDataOneof::ActivityLinkageData(ActivityLinkageData {
                ActivityId: id,
                ..Default::default()
            })
        }
        ActivityType::ConsumptiveActivity => {
            ActivityDataDataOneof::CumulativeShopData(CumulativeShopData {
                ActivityId: id,
                TotalScore: progress_comp.info.get_key_int("cons:score") as i32,
                ..Default::default()
            })
        }
        ActivityType::PhantomBattleRecordGuide => {
            ActivityDataDataOneof::PhantomBattleGuideActivity(PhantomBattleGuideActivity {
                RecordActId: 107000001,
                ..Default::default()
            })
        }
        ActivityType::AdvanceNoticeActivity => {
            ActivityDataDataOneof::AdvertisingPageInfo(AdvertisingPageInfo::default())
        }
        ActivityType::ArtemisActivity => {
            ActivityDataDataOneof::ArtemisActivityInfo(ArtemisActivityInfo::default())
        }
        ActivityType::NewbieCarnival => {
            ActivityDataDataOneof::BeginnerCarnivalData(BeginnerCarnivalData::default())
        }
        ActivityType::NewPlayerSupportActivity => {
            ActivityDataDataOneof::NewPlayerSupportActivityData(
                NewPlayerSupportActivityData::default(),
            )
        }
        ActivityType::TotalTopUp => {
            ActivityDataDataOneof::TotalTopUpActivityInfo(TotalTopUpActivityInfo {
                Score: progress_comp.info.get_key_int("topup:score") as i32,
                ..Default::default()
            })
        }
        ActivityType::ThroughTrainSummary => ActivityDataDataOneof::ThroughTrainSummaryActivityData(
            ThroughTrainSummaryActivityData::default(),
        ),
        ActivityType::NewPlayerSupportActivityV2 => {
            ActivityDataDataOneof::NewPlayerSupportActivityV2Pb(
                NewPlayerSupportActivityV2Pb::default(),
            )
        }
        ActivityType::NewbieAdventureV2 => {
            ActivityDataDataOneof::NewbieAdventureV2Pb(NewbieAdventureV2Pb::default())
        }
        ActivityType::NewbieCourseV2 => {
            ActivityDataDataOneof::NewbieCourseV2ActivityPb(NewbieCourseV2ActivityPb::default())
        }
        ActivityType::NewbieMain => {
            ActivityDataDataOneof::NewbieMainActivityPb(NewbieMainActivityPb::default())
        }
        _ => return None,
    })
}

fn supports_base_only(act_type: ActivityType) -> bool {
    matches!(
        act_type,
        ActivityType::WorldNewJourney
            | ActivityType::NewRoleGuideActivity
            | ActivityType::PhotoMemoryActivity
            | ActivityType::NewLordGym
            | ActivityType::SlashAndTowerLevelPlay
            | ActivityType::PreHeatTaskActivity
            | ActivityType::InfrThemeV2
            | ActivityType::SheriffActivity
            | ActivityType::PurePreviewActivity
            | ActivityType::TowerGuide
            | ActivityType::TowerGuideNew
            | ActivityType::PureUiactivity
    )
}

pub fn spring_festival_atmosphere(
    assets: &Assets,
    progress_comp: &PlayerProgressComponent,
    act_id: i32,
) -> (i32, i32) {
    let mut computed_atm = 0i32;
    for area in &assets.spring_festival_areas {
        if area.ActivityId != act_id {
            continue;
        }
        let key = format!("diy_slots:{act_id}:{}", area.Id);
        if let Some(saved) = pb_kv::load_msg::<AreaInfo>(progress_comp, &key) {
            computed_atm = computed_atm.saturating_add(saved.Atmosphere);
        } else {
            for &slot_id in &area.SlotEntityIds {
                let root_furn = progress_comp
                    .info
                    .get_key_int(&format!("furn_slot:{slot_id}"))
                    .max(0) as i32;
                let root_furn = if root_furn > 0 {
                    root_furn
                } else {
                    area.DefaultFurnitures
                        .get(&slot_id.to_string())
                        .and_then(|d| d.ArrayInt.first().copied())
                        .unwrap_or(0)
                };
                if root_furn > 0
                    && let Some(fc) = assets.furniture_configs.get(&root_furn)
                {
                    computed_atm = computed_atm.saturating_add(fc.Atmosphere);
                }
            }
        }
    }
    let saved_atm_score = progress_comp.info.get_key_int("spring:atmosphere_score") as i32;
    let atmosphere = saved_atm_score.max(computed_atm).max(0);
    let mut atmosphere_level = 0i32;
    for v in assets.raw_json_cached("AtmosphereLevel").iter() {
        let Some(obj) = v.as_object() else {
            continue;
        };
        let row_act = obj
            .get("ActivityId")
            .and_then(|x| x.as_i64())
            .and_then(|x| i32::try_from(x).ok())
            .unwrap_or(0);
        if row_act != 0 && row_act != act_id {
            continue;
        }
        let need = obj
            .get("AtmosphereNeed")
            .and_then(|x| x.as_i64())
            .and_then(|x| i32::try_from(x).ok())
            .unwrap_or(0);
        let lv = obj
            .get("Level")
            .or_else(|| obj.get("Id"))
            .and_then(|x| x.as_i64())
            .and_then(|x| i32::try_from(x).ok())
            .unwrap_or(0);
        if atmosphere >= need {
            atmosphere_level = atmosphere_level.max(lv);
        }
    }
    (atmosphere, atmosphere_level)
}

fn build_spring_festival_activity(
    assets: &Assets,
    progress_comp: &PlayerProgressComponent,
    cond_ctx: Option<&EvalContext<'_>>,
    act_id: i32,
) -> SpringFestivalActivityInfo {
    let mut area_infos = Vec::new();
    let mut computed_atm = 0i32;
    for area in &assets.spring_festival_areas {
        if area.ActivityId != act_id {
            continue;
        }
        let key = format!("diy_slots:{act_id}:{}", area.Id);
        let area_info = if let Some(saved) = pb_kv::load_msg::<AreaInfo>(progress_comp, &key)
        {
            saved
        } else {
            let mut slot_infos = Vec::new();
            let mut default_atm = 0i32;
            for &slot_id in &area.SlotEntityIds {
                let root_furn = progress_comp
                    .info
                    .get_key_int(&format!("furn_slot:{slot_id}"))
                    .max(0) as i32;
                let root_furn = if root_furn > 0 {
                    root_furn
                } else {
                    area.DefaultFurnitures
                        .get(&slot_id.to_string())
                        .and_then(|d| d.ArrayInt.first().copied())
                        .unwrap_or(0)
                };
                if root_furn > 0
                    && let Some(fc) = assets.furniture_configs.get(&root_furn)
                {
                    default_atm = default_atm.saturating_add(fc.Atmosphere);
                }
                slot_infos.push(FurnitureDiySlotInfo {
                    SlotEntityCfgId: slot_id,
                    RootFurnitureId: root_furn,
                    SubFurnitureIds: Vec::new(),
                });
            }
            AreaInfo {
                AreaId: area.Id,
                Atmosphere: default_atm,
                FurnitureDiySlotInfos: slot_infos,
            }
        };
        computed_atm = computed_atm.saturating_add(area_info.Atmosphere);
        area_infos.push(area_info);
    }

    let mut unlock_furnitures: Vec<i32> = assets
        .furniture_configs
        .values()
        .filter(|f| f.ActivityId == act_id || f.ActivityId == 0)
        .map(|f| f.Id)
        .collect();
    unlock_furnitures.sort_unstable();
    unlock_furnitures.dedup();

    let claims = &progress_comp.info.dynamic.claims;
    let mut reward_score_ids = Vec::new();
    append_int_claim_suffixes(claims, "sf_score:", &mut reward_score_ids);
    let mut reward_level_ids = Vec::new();
    append_int_claim_suffixes(claims, "sf_atm:", &mut reward_level_ids);

    let (atmosphere, atmosphere_level) = spring_festival_atmosphere(assets, progress_comp, act_id);

    let condition_tasks = assets
        .spring_festival_rewards
        .iter()
        .filter(|r| r.ActivityId == act_id)
        .map(|r| {
            let taken = progress_comp
                .info
                .has_claim(&format!("sf_task:{}", r.Id));
            let finished = taken
                || (r.ConditionGroup > 0
                    && cond_ctx.is_some_and(|c| condition::eval_condition_group(c, r.ConditionGroup)));
            ConditionTask {
                Id: r.Id,
                Current: i32::from(finished),
                Target: 1,
                Status: Some(if taken {
                    ConditionTaskState::ConditionTaskTaken
                } else if finished {
                    ConditionTaskState::ConditionTaskFinish
                } else {
                    ConditionTaskState::ConditionTaskRunning
                }),
            }
        })
        .collect();

    let spring_skip_entries = assets
        .spring_festival_skip_entries
        .iter()
        .filter(|e| e.Activity == act_id)
        .map(|e| SpringSkipEntry {
            Id: e.Id,
            UnLock: e.UnlockCondition <= 0
                || cond_ctx.is_some_and(|c| condition::eval_condition_group(c, e.UnlockCondition)),
            Finish: e.FinishCondition > 0
                && cond_ctx.is_some_and(|c| condition::eval_condition_group(c, e.FinishCondition)),
        })
        .collect();

    SpringFestivalActivityInfo {
        AreaInfos: area_infos,
        UnlockFurnitures: unlock_furnitures,
        ConditionTasks: condition_tasks,
        RewardScoreIds: reward_score_ids,
        RewardLevelIds: reward_level_ids,
        Atmosphere: atmosphere,
        AtmosphereLevel: atmosphere_level,
        SpringSkipEntries: spring_skip_entries,
        ..Default::default()
    }
}

fn append_int_claim_suffixes(claims: &[String], prefix: &str, target: &mut Vec<i32>) {
    for c in claims {
        if let Some(rest) = c.strip_prefix(prefix)
            && let Ok(parsed) = rest.parse::<i32>()
            && parsed > 0
            && !target.contains(&parsed)
        {
            target.push(parsed);
        }
    }
}

pub fn build_activity_list(
    assets: &Assets,
    progress_comp: &PlayerProgressComponent,
    cond_ctx: Option<&EvalContext<'_>>,
) -> Vec<ActivityData> {
    let now_s = energy::now_seconds();
    let mut activities = Vec::new();

    for def in &assets.tables.activity.items {
        if matches!(
            def.Type,
            13 | 18
                | 22
                | 30
                | 38
                | 40
                | 41
                | 42
                | 50
                | 51
                | 58
                | 61
                | 63
                | 66
                | 69
                | 80
                | 82
                | 83
                | 91
                | 97
                | 103
                | 104
                | 107
                | 108
                | 109
                | 110
                | 111
                | 113
        ) {
            continue;
        }
        let act_type = ActivityType::from_i32_or_default(def.Type);
        if (act_type as i32) != def.Type {
            continue;
        }

        let act_data = if act_type == ActivityType::Sign {
            let today_idx = (energy::now_seconds() - 4 * 3_600).div_euclid(86_400);
            let signed_today = progress_comp
                .info
                .get_key_int(&format!("sign_day:{}", def.Id))
                == today_idx;
            let mut sign_states = Vec::with_capacity(7);
            let mut prev_claimed = !signed_today;
            for day_idx in 0..7 {
                let key = format!("sign_act:{}:{day_idx}", def.Id);
                if progress_comp.info.has_claim(&key) {
                    sign_states.push(SignState::IsReceive);
                } else if prev_claimed {
                    sign_states.push(SignState::Unlock);
                    prev_claimed = false;
                } else {
                    sign_states.push(SignState::Lock);
                }
            }
            let free_key = format!("sign_free:{}", def.Id);
            Some(ActivityDataDataOneof::SignActivity(SignActivity {
                SignStateList: sign_states,
                RewardFree: progress_comp.info.has_claim(&free_key),
            }))
        } else if act_type == ActivityType::NewBieCourse {
            let mut claimed = Vec::new();
            let claims = &progress_comp.info.dynamic.claims;
            append_int_claim_suffixes(claims, "region_prog:NewBieCourseRewardRequest:", &mut claimed);
            append_int_claim_suffixes(claims, "newbie:course:", &mut claimed);
            Some(ActivityDataDataOneof::NewBieCourseActivity(
                NewBieCourseActivity {
                    HadTakeReward: claimed,
                },
            ))
        } else if act_type == ActivityType::SpringFestivalActivity {
            Some(ActivityDataDataOneof::SpringFestivalActivityInfo(
                build_spring_festival_activity(assets, progress_comp, cond_ctx, def.Id),
            ))
        } else {
            default_data_for_type(act_type, def.Id, now_s, assets, progress_comp, cond_ctx)
        };

        if act_data.is_none() && !supports_base_only(act_type) {
            continue;
        }
        if !is_activity_unlocked(cond_ctx, assets, def.Id) {
            continue;
        }
        let open_type = match def.OpenType {
            1 => ActivityOpenType::Permanent,
            2 => ActivityOpenType::LimitToPermanent,
            _ => ActivityOpenType::TimeLimited,
        };
        let (is_unlock, is_pre_open) = resolve_activity_unlock_state(cond_ctx, assets, def.Id);
        if let Some(mut entry) = build_activity_entry_with_open_type(
            def.Id,
            def.Type,
            now_s,
            is_unlock,
            open_type,
            act_data,
        ) {
            entry.IsPreOpen = is_pre_open;
            activities.push(entry);
        }
    }

    activities
}

pub fn normalize_activity_list(
    assets: &Assets,
    cond_ctx: &EvalContext<'_>,
    activities: &mut Vec<ActivityData>,
) {
    activities.retain(|act| is_activity_unlocked(Some(cond_ctx), assets, act.Id));
    for act in activities.iter_mut() {
        let (is_unlock, is_pre_open) = resolve_activity_unlock_state(Some(cond_ctx), assets, act.Id);
        act.IsUnlock = is_unlock;
        act.IsPreOpen = is_pre_open;
        if let Some(def) = assets.tables.activity.get_data_by_id(&act.Id) {
            match def.OpenType {
                1 => act.ActivityOpenType = Some(ActivityOpenType::Permanent),
                2 => act.ActivityOpenType = Some(ActivityOpenType::LimitToPermanent),
                _ => {}
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn push_activity_update_notify<S: PushSink + ?Sized>(
    sink: &mut S,
    assets: &Assets,
    progress_comp: &PlayerProgressComponent,
    basic_comp: &sonoro_gamesv_logic::component::player::PlayerBasicComponent,
    echo_comp: &sonoro_gamesv_logic::component::player::PlayerEchoComponent,
    inventory_comp: &sonoro_gamesv_logic::component::player::PlayerInventoryComponent,
    map_comp: &sonoro_gamesv_logic::component::player::PlayerMapComponent,
    quest_comp: &sonoro_gamesv_logic::component::player::PlayerQuestComponent,
    role_comp: Option<&sonoro_gamesv_logic::component::player::PlayerRoleComponent>,
    player_id: i32,
) {
    let cond_ctx = EvalContext {
        assets: Some(assets),
        basic_comp,
        echo_comp,
        inventory_comp,
        map_comp,
        progress_comp: Some(progress_comp),
        quest_comp,
        role_comp,
        weapon_comp: None,
        guide_comp: None,
        scene: None,
        owner_quest_id: 0,
        owner_is_level_play: false,
        target_role_id: 0,
        self_entity_config_id: 0,
    };

    if let Ok(resp) = aki_logic_bridge::call_player(player_id, 0, ActivityUpdateNotify::MSG_ID, &[])
        && resp.msg_id == ActivityUpdateNotify::MSG_ID
        && !resp.payload.is_empty()
        && let Ok(mut decoded) = ActivityUpdateNotify::decode(&resp.payload)
    {
        normalize_activity_list(assets, &cond_ctx, &mut decoded.Activities);
        sink.push(ActivityUpdateNotify::MSG_ID, &decoded);
        return;
    }

    let acts = build_activity_list(assets, progress_comp, Some(&cond_ctx));
    sink.push(
        ActivityUpdateNotify::MSG_ID,
        &ActivityUpdateNotify { Activities: acts },
    );
}

pub fn on_activity_request(
    state: &mut State,
    rpc_id: u16,
    raw_payload: &[u8],
) -> Result<(), DispatchError> {
    if ActivityRequest::decode(raw_payload).is_err() {
        let _ = state.conn.respond_with_msg_id(
            rpc_id,
            ActivityResponse::MSG_ID,
            &ActivityResponse {
                ErrorCode: Some(ErrorCode::InternalError),
                ..Default::default()
            },
        );
        return Ok(());
    }

    if let Ok(resp) = aki_logic_bridge::call_player(state.player_id, 0, 16076, raw_payload) {
        if resp.msg_id == ActivityResponse::MSG_ID
            && !resp.payload.is_empty()
            && let Ok(mut decoded) = ActivityResponse::decode(&resp.payload)
        {
            {
                let cond_ctx = state.eval_context();
                normalize_activity_list(&state.assets, &cond_ctx, &mut decoded.Activities);
            }
            activate_unlocked_story_activities(state, &decoded.Activities);
            state
                .conn
                .respond_with_msg_id(rpc_id, ActivityResponse::MSG_ID, &decoded)
                .map_err(|_| DispatchError::Closed)?;
            return Ok(());
        }
        if resp.msg_id != 0 {
            return deliver_aki_response(state, rpc_id, resp);
        }
    }

    let activities = {
        let cond_ctx = state.eval_context();
        build_activity_list(
            &state.assets,
            &state.player_components.progress,
            Some(&cond_ctx),
        )
    };
    activate_unlocked_story_activities(state, &activities);
    state
        .conn
        .respond_with_msg_id(
            rpc_id,
            ActivityResponse::MSG_ID,
            &ActivityResponse {
                Activities: activities,
                ErrorCode: Some(ErrorCode::Success),
            },
        )
        .map_err(|_| DispatchError::Closed)?;
    Ok(())
}
