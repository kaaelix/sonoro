use sonoro_gamesv_fs::progress_info::ProgressInfo;
use sonoro_gamesv_logic::event_queue::EventQueue;
use sonoro_gamesv_logic::helpers::{condition, level_play, quest_engine};
use sonoro_gamesv_logic::scene::Scene;
use sonoro_proto::enums::ErrorCode;
use sonoro_proto::pb::{
    EnterLevelPlayNotify, LevelPlayStateNotify, LordGymBeginRequest, LordGymBeginResponse,
    LordGymEntranceInfo, LordGymGroupInfo, LordGymInfoRequest, LordGymInfoResponse,
    LordGymPassRecord, LordGymReadRequest, LordGymReadResponse, RoleBrief,
};

use super::State;

fn current_formation_role_ids(scene: Option<&Scene>) -> Vec<i32> {
    let Some(scene) = scene else {
        return Vec::new();
    };
    let Ok(f_idx) = usize::try_from(scene.formation_info.cur_formation) else {
        return Vec::new();
    };
    scene
        .formation_info
        .formations
        .get(f_idx)
        .map(|form| {
            form.roles
                .iter()
                .flatten()
                .map(|slot| slot.role_id)
                .filter(|&rid| rid > 0)
                .collect()
        })
        .unwrap_or_default()
}

fn parse_role_ids_csv(raw: &str) -> Vec<i32> {
    raw.split(',')
        .filter_map(|part| part.trim().parse::<i32>().ok())
        .filter(|&id| id > 0)
        .collect()
}

fn is_lord_gym_unlocked(state: &State, gym: &sonoro_gamesv_data::tables::lord_gym::LordGym) -> bool {
    if gym.LockCon > 0
        && !condition::eval_condition_or_group(&state.eval_context(), gym.LockCon)
    {
        return false;
    }
    if gym.Difficulty <= 1 {
        return true;
    }
    let entrance = state
        .assets
        .tables
        .lord_gym_entrance
        .items
        .iter()
        .find(|ent| ent.LordGymList.contains(&gym.Id));
    let Some(ent) = entrance else {
        return true;
    };
    let prev_gym_id = ent
        .LordGymList
        .iter()
        .copied()
        .find(|&other_id| {
            state
                .assets
                .tables
                .lord_gym
                .get_data_by_id(&other_id)
                .is_some_and(|other| other.Difficulty == gym.Difficulty - 1)
        });
    prev_gym_id.is_none_or(|pid| {
        state
            .player_components
            .progress
            .info
            .has_passed_lord_gym(pid)
    })
}

pub fn handle_lord_gym_info_request(
    state: &mut State,
    _req: LordGymInfoRequest,
) -> Result<LordGymInfoResponse, String> {
    let unlock_ids: Vec<i32> = state
        .assets
        .tables
        .lord_gym
        .items
        .iter()
        .filter(|row| is_lord_gym_unlocked(state, row))
        .map(|row| row.Id)
        .collect();

    let read_ids = state
        .player_components
        .progress
        .info
        .challenge
        .read_lord_gyms
        .clone();

    let entrance_infos: Vec<LordGymEntranceInfo> = state
        .assets
        .tables
        .lord_gym_entrance
        .items
        .iter()
        .map(|row| LordGymEntranceInfo {
            ConfigId: row.Id,
            EffectBeginTime: 0,
            EffectEndTime: 0,
        })
        .collect();

    let fallback_roles: Vec<RoleBrief> = current_formation_role_ids(state.scene.as_ref())
        .into_iter()
        .map(|rid| RoleBrief {
            RoleId: rid,
            Level: state
                .player_components
                .role
                .role_map
                .get(&rid)
                .map_or(1, |r| r.level),
        })
        .collect();
    let pass_records: Vec<LordGymPassRecord> = state
        .player_components
        .progress
        .info
        .challenge
        .passed_lord_gyms
        .iter()
        .map(|rec| {
            let stored: Vec<RoleBrief> = parse_role_ids_csv(
                state
                    .player_components
                    .progress
                    .info
                    .get_key_str(&format!("lord_gym:roles:{}", rec.gym_id)),
            )
            .into_iter()
            .map(|rid| RoleBrief {
                RoleId: rid,
                Level: state
                    .player_components
                    .role
                    .role_map
                    .get(&rid)
                    .map_or(1, |r| r.level),
            })
            .collect();
            LordGymPassRecord {
                LoadGymId: rec.gym_id,
                PassTime: rec.pass_time,
                RoleIds: if stored.is_empty() {
                    fallback_roles.clone()
                } else {
                    stored
                },
            }
        })
        .collect();

    let mut max_by_filter: std::collections::BTreeMap<i32, i32> = std::collections::BTreeMap::new();
    for cfg in &state.assets.tables.lord_gym.items {
        if !state
            .player_components
            .progress
            .info
            .has_passed_lord_gym(cfg.Id)
        {
            continue;
        }
        let group_key = if cfg.FilterType > 0 {
            cfg.FilterType
        } else {
            state
                .assets
                .tables
                .lord_gym_entrance
                .items
                .iter()
                .find(|ent| ent.LordGymList.contains(&cfg.Id))
                .map_or(cfg.Id, |ent| ent.Id)
        };
        let entry = max_by_filter.entry(group_key).or_insert(0);
        if cfg.Difficulty > *entry {
            *entry = cfg.Difficulty;
        }
    }
    let group_infos: Vec<LordGymGroupInfo> = max_by_filter
        .into_iter()
        .map(|(GroupId, PassDiff)| LordGymGroupInfo { GroupId, PassDiff })
        .collect();

    Ok(LordGymInfoResponse {
        UnlockLoadGymIds: unlock_ids,
        ReadLoadGymIds: read_ids,
        LordGymPassRecords: pass_records,
        LordGymEntranceInfos: entrance_infos,
        LordGymGroupInfos: group_infos,
    })
}

pub fn handle_lord_gym_read_request(
    state: &mut State,
    req: LordGymReadRequest,
) -> Result<LordGymReadResponse, String> {
    if state
        .assets
        .tables
        .lord_gym
        .get_data_by_id(&req.LoadGymId)
        .is_none()
    {
        return Ok(LordGymReadResponse {
            ErrorCode: Some(ErrorCode::ErrLordGymConfigNotFound),
        });
    }
    let pc = &mut state.player_components.progress;
    if ProgressInfo::append_unique_id(&mut pc.info.challenge.read_lord_gyms, req.LoadGymId) {
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(LordGymReadResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_lord_gym_begin_request(
    state: &mut State,
    events: &mut EventQueue,
    req: LordGymBeginRequest,
) -> Result<LordGymBeginResponse, String> {
    let Some(gym) = state
        .assets
        .tables
        .lord_gym
        .get_data_by_id(&req.LoadGymId)
        .map(|row| row.into_owned())
    else {
        return Ok(LordGymBeginResponse {
            ErrorCode: Some(ErrorCode::ErrLordGymConfigNotFound),
        });
    };
    if !is_lord_gym_unlocked(state, &gym) {
        return Ok(LordGymBeginResponse {
            ErrorCode: Some(ErrorCode::ErrLordGymLock),
        });
    }

    state
        .player_components
        .progress
        .info
        .set_key_int("lord_gym:active_id", i64::from(gym.Id));
    state.dirty_saves.mark_progress_dirty();

    let role_ids = current_formation_role_ids(state.scene.as_ref());
    if !role_ids.is_empty() {
        let csv = role_ids
            .iter()
            .map(|id| id.to_string())
            .collect::<Vec<_>>()
            .join(",");
        state
            .player_components
            .progress
            .info
            .set_key_str(&format!("lord_gym:roles:{}", gym.Id), &csv);
        state.dirty_saves.mark_progress_dirty();
    }

    if gym.PlayId > 0 {
        if let Some(lp) = state
            .assets
            .tables
            .level_play_data
            .get_data_by_id(&gym.PlayId)
        {
            let target_inst = if lp.Data.InstanceId != 0 {
                lp.Data.InstanceId
            } else {
                lp.Data.LevelId
            };
            let cur_inst = state.scene.as_ref().map_or(0, |s| s.instance_id);
            let in_lord_gym_inst = state
                .assets
                .tables
                .instance_dungeon
                .get_data_by_id(&cur_inst)
                .is_some_and(|inst| inst.InstSubType == 48);
            if target_inst > 0
                && target_inst != cur_inst
                && !in_lord_gym_inst
                && state
                    .assets
                    .tables
                    .instance_dungeon
                    .get_data_by_id(&target_inst)
                    .is_some()
            {
                let mut qctx = state.quest_context(events);
                let _ = quest_engine::enter_inst(&mut qctx, target_inst, 0);
            }
        }

        let mut started_in_scene = false;
        {
            let mut qctx = state.quest_context(events);
            if let Some(mut lp_ctx) = level_play::LevelPlayContext::from_quest_ctx(&mut qctx) {
                let _ = level_play::on_level_play_enabled(&mut lp_ctx, gym.PlayId, true);
                started_in_scene = true;
            }
        }
        if !started_in_scene {
            let _ = state.conn.push_msg(
                EnterLevelPlayNotify::MSG_ID,
                &EnterLevelPlayNotify {
                    Id: gym.PlayId,
                    State: 1,
                    CanGetReward: false,
                },
            );
            let _ = state.conn.push_msg(
                LevelPlayStateNotify::MSG_ID,
                &LevelPlayStateNotify {
                    Id: gym.PlayId,
                    State: 1,
                    CompleteNumber: 0,
                },
            );
        }
    }

    Ok(LordGymBeginResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}
