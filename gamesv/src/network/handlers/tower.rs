use std::collections::BTreeMap;

use serde_json::Value;
use sonoro_gamesv_data::Assets;
use sonoro_gamesv_fs::role_info::RoleInfo;
use sonoro_gamesv_logic::component::comp_util;
use sonoro_gamesv_logic::event_queue::EventQueue;
use sonoro_gamesv_logic::helpers::{
    condition, craft, energy, quest_engine, reward, role as role_helper, role_stats,
};
use sonoro_proto::enums::ErrorCode;
use sonoro_proto::pb::{
    PbGetRoleListNotify, TowerApplyFloorDataRequest, TowerApplyFloorDataResponse, TowerAreaPb,
    TowerDifficultyPb, TowerDifficultyUpdateNotify, TowerFloorPb, TowerFloorUpdateNotify,
    TowerFormationRecommendRequest, TowerFormationRecommendResponse, TowerGuideActivityInfoRequest,
    TowerGuideActivityInfoResponse, TowerGuideActivityRewardRequest,
    TowerGuideActivityRewardResponse, TowerInfo, TowerRecommendFormation, TowerRecommendRole,
    TowerRequest, TowerResetRequest, TowerResetResponse, TowerResponse, TowerRewardRequest,
    TowerRewardResponse, TowerSeasonUpdateRequest, TowerSeasonUpdateResponse,
    TowerSeasonUpdateResponseTowersOneof, TowerStartRequest, TowerStartResponse,
    WeaponItemAddNotify,
};

use super::State;

fn tower_season_matches(cfg_season: i32, rec_season: i32, active_season: i32) -> bool {
    (cfg_season == 0 || cfg_season == active_season) && rec_season == active_season
}

fn parse_tower_formation(raw: &str) -> Vec<sonoro_proto::pb::TowerRolePb> {
    raw.split(',')
        .filter_map(|p| p.trim().parse::<i32>().ok())
        .filter(|&rid| rid > 0)
        .map(|rid| sonoro_proto::pb::TowerRolePb {
            RoleId: rid,
            LeaveSkillId: 0,
            SkillBranchId: 0,
        })
        .collect()
}

fn build_difficulty_pb(state: &State, diff: i32) -> TowerDifficultyPb {
    let progress = &state.player_components.progress.info;
    let season = progress.challenge.tower_season;
    let claimed: Vec<i32> = progress
        .challenge
        .tower_claimed_rewards
        .iter()
        .filter(|rec| rec.difficulty == diff && (rec.season == 0 || rec.season == season))
        .map(|rec| rec.reward_index)
        .collect();

    let mut area_nums = Vec::new();
    for cfg in &state.assets.tables.tower_config.items {
        if cfg.Difficulty == diff
            && (cfg.Season == 0 || cfg.Season == season)
            && !area_nums.contains(&cfg.AreaNum)
        {
            area_nums.push(cfg.AreaNum);
        }
    }

    let mut max_star = 0i32;
    let mut areas = Vec::new();
    for anum in area_nums {
        let mut floors = Vec::new();
        for fl in &progress.challenge.tower_floors {
            if fl.difficulty != diff
                || fl.area_num != anum
                || !tower_season_matches(0, fl.season, season)
            {
                continue;
            }
            let mut star_idx = Vec::new();
            for bit_i in 0..3 {
                if (fl.star_mask & (1 << bit_i)) != 0 {
                    star_idx.push(bit_i);
                }
            }
            let saved_form = parse_tower_formation(
                progress.get_key_str(&format!("tower:form:{}", fl.config_id)),
            );
            max_star += fl.star;
            floors.push(TowerFloorPb {
                TowerConfigId: fl.config_id,
                Star: fl.star,
                StarIndex: star_idx,
                Formation: saved_form,
                IsQuickPass: false,
            });
        }
        areas.push(TowerAreaPb {
            AreaNum: anum,
            TowerFloors: floors,
        });
    }

    TowerDifficultyPb {
        Difficulty: diff,
        RewardIndex: claimed,
        TowerAreas: areas,
        MaxStar: max_star,
    }
}

fn current_unlock_difficulty(state: &State) -> i32 {
    if !condition::is_function_open(&state.eval_context(), 10055) {
        return 0;
    }
    let challenge = &state.player_components.progress.info.challenge;
    let season = challenge.tower_season;
    let mut unlocked = 1i32;
    for d in 1..=3 {
        let mut any_floor = false;
        let mut all_cleared = true;
        for cfg in &state.assets.tables.tower_config.items {
            if cfg.Difficulty == d && (cfg.Season == 0 || cfg.Season == season) {
                any_floor = true;
                if !challenge
                    .tower_floors
                    .iter()
                    .any(|fl| {
                        fl.config_id == cfg.Id
                            && fl.star > 0
                            && (fl.season == 0 || fl.season == season)
                    })
                {
                    all_cleared = false;
                    break;
                }
            }
        }
        if any_floor && all_cleared {
            unlocked = d + 1;
        } else {
            break;
        }
    }
    unlocked
}

pub fn build_tower_info(state: &State, now_sec: i64) -> TowerInfo {
    let diffs = state
        .assets
        .tables
        .tower_difficulty
        .items
        .iter()
        .map(|d| build_difficulty_pb(state, d.Difficulty))
        .collect();
    let season = state.player_components.progress.info.challenge.tower_season;
    const TOWER_EPOCH: i64 = 1_704_067_200;
    const SEASON_SECS: i64 = 28 * 86_400;
    let (begin_time, end_time) = if now_sec >= TOWER_EPOCH {
        let idx = (now_sec - TOWER_EPOCH) / SEASON_SECS;
        let begin = TOWER_EPOCH + idx * SEASON_SECS;
        (begin, begin + SEASON_SECS)
    } else {
        (now_sec - 86_400, now_sec + SEASON_SECS)
    };
    TowerInfo {
        CurrentSeason: season,
        DataSeason: season,
        TowerDifficulties: diffs,
        BeginTime: begin_time,
        EndTime: end_time,
        MaxUnlockDifficulty: current_unlock_difficulty(state),
        QuickPassId: 0,
    }
}

pub fn handle_tower_request(
    state: &mut State,
    _req: TowerRequest,
) -> Result<TowerResponse, String> {
    Ok(TowerResponse {
        TowerInfo: Some(build_tower_info(state, energy::now_seconds())),
    })
}

pub fn handle_tower_season_update_request(
    state: &mut State,
    _req: TowerSeasonUpdateRequest,
) -> Result<TowerSeasonUpdateResponse, String> {
    const TOWER_EPOCH: i64 = 1_704_067_200;
    const SEASON_SECS: i64 = 28 * 86_400;
    let now_s = energy::now_seconds();
    let saved_end = state
        .player_components
        .progress
        .info
        .get_key_int("tower:season_end_s");
    let mut season_changed = false;
    if saved_end <= 0 {
        let cur_end = if now_s >= TOWER_EPOCH {
            let idx = (now_s - TOWER_EPOCH) / SEASON_SECS;
            TOWER_EPOCH + (idx + 1) * SEASON_SECS
        } else {
            now_s + SEASON_SECS
        };
        state
            .player_components
            .progress
            .info
            .set_key_int("tower:season_end_s", cur_end);
        state.dirty_saves.mark_progress_dirty();
    } else if now_s >= saved_end {
        let elapsed_cycles = ((now_s - saved_end) / SEASON_SECS + 1).max(1);
        let new_end = saved_end + elapsed_cycles * SEASON_SECS;
        let pc = &mut state.player_components.progress.info;
        pc.challenge.tower_season = pc.challenge.tower_season.saturating_add(elapsed_cycles as i32);
        pc.set_key_int("tower:season_end_s", new_end);
        pc.set_key_int("tower:last_floor_id", 0);
        pc.set_key_int("tower:pending_cfg", 0);
        state.dirty_saves.mark_progress_dirty();
        season_changed = true;
    }

    let unlock_diff = current_unlock_difficulty(state);
    let announced = state
        .player_components
        .progress
        .info
        .get_key_int("tower:announced_unlock_diff") as i32;
    let newly_unlocked = if unlock_diff > 0 && unlock_diff > announced {
        state
            .player_components
            .progress
            .info
            .set_key_int("tower:announced_unlock_diff", i64::from(unlock_diff));
        state.dirty_saves.mark_progress_dirty();
        unlock_diff
    } else {
        0
    };
    let towers = if season_changed {
        Some(TowerSeasonUpdateResponseTowersOneof::TowerInfo(
            build_tower_info(state, now_s),
        ))
    } else {
        None
    };
    Ok(TowerSeasonUpdateResponse {
        Towers: towers,
        MaxUnlockDifficulty: newly_unlocked,
    })
}

pub fn handle_tower_start_request(
    state: &mut State,
    events: &mut EventQueue,
    req: TowerStartRequest,
) -> Result<TowerStartResponse, String> {
    let Some(cfg) = state
        .assets
        .tables
        .tower_config
        .get_data_by_id(&req.TowerConfigId)
        .map(|c| c.into_owned())
    else {
        return Ok(TowerStartResponse {
            ErrorCode: Some(ErrorCode::ErrTowerConfigNotFound),
            NeedUpdateSeason: false,
        });
    };
    let unlock_diff = current_unlock_difficulty(state);
    if unlock_diff <= 0 {
        return Ok(TowerStartResponse {
            ErrorCode: Some(ErrorCode::ErrTowerChallengeNotOpen),
            NeedUpdateSeason: false,
        });
    }
    let season = state.player_components.progress.info.challenge.tower_season;
    if (cfg.Season != 0 && cfg.Season != season) || cfg.Difficulty > unlock_diff {
        return Ok(TowerStartResponse {
            ErrorCode: Some(ErrorCode::ErrTowerDifficultyNotClear),
            NeedUpdateSeason: false,
        });
    }
    if cfg.Floor > 1 {
        let prev_floor_cfg = state
            .assets
            .tables
            .tower_config
            .items
            .iter()
            .filter(|c| {
                c.Difficulty == cfg.Difficulty
                    && c.AreaNum == cfg.AreaNum
                    && (c.Season == 0 || c.Season == season)
                    && c.Floor < cfg.Floor
            })
            .max_by_key(|c| c.Floor);
        if let Some(prev_cfg) = prev_floor_cfg {
            let prev_cleared = state
                .player_components
                .progress
                .info
                .challenge
                .tower_floors
                .iter()
                .any(|fl| fl.config_id == prev_cfg.Id && fl.season == season && fl.star > 0);
            if !prev_cleared {
                return Ok(TowerStartResponse {
                    ErrorCode: Some(ErrorCode::ErrTowerDifficultyNotClear),
                    NeedUpdateSeason: false,
                });
            }
        }
    }
    if cfg.Cost > 0 && !req.Formation.is_empty() {
        const MAX_ROLE_VIGOR: i32 = 10;
        let pc_info = &state.player_components.progress.info;
        for role_entry in &req.Formation {
            let rid = role_entry.RoleId;
            if rid <= 0 {
                continue;
            }
            let mut used_vigor = 0i32;
            for fl in &pc_info.challenge.tower_floors {
                if fl.config_id == cfg.Id
                    || fl.difficulty != cfg.Difficulty
                    || fl.area_num != cfg.AreaNum
                    || fl.season != season
                {
                    continue;
                }
                let form = parse_tower_formation(
                    pc_info.get_key_str(&format!("tower:form:{}", fl.config_id)),
                );
                if form.iter().any(|r| r.RoleId == rid) {
                    let fl_cost = state
                        .assets
                        .tables
                        .tower_config
                        .get_data_by_id(&fl.config_id)
                        .map_or(0, |c| c.Cost.max(0));
                    used_vigor = used_vigor.saturating_add(fl_cost);
                }
            }
            if used_vigor.saturating_add(cfg.Cost) > MAX_ROLE_VIGOR {
                return Ok(TowerStartResponse {
                    ErrorCode: Some(ErrorCode::RequestParamError),
                    NeedUpdateSeason: false,
                });
            }
        }
    }
    let pc = &mut state.player_components.progress;
    pc.info.set_key_int("tower:last_floor_id", i64::from(cfg.Id));
    pc.info.set_key_int("tower:last_diff", i64::from(cfg.Difficulty));
    pc.info
        .set_key_int("tower:start_ms", energy::now_seconds().saturating_mul(1000));
    if !req.Formation.is_empty() {
        let csv = req
            .Formation
            .iter()
            .filter(|r| r.RoleId > 0)
            .map(|r| r.RoleId.to_string())
            .collect::<Vec<_>>()
            .join(",");
        pc.info
            .set_key_str(&format!("tower:pending_form:{}", cfg.Id), &csv);
        if pc
            .info
            .get_key_str(&format!("tower:form:{}", cfg.Id))
            .is_empty()
        {
            pc.info.set_key_str(&format!("tower:form:{}", cfg.Id), &csv);
        }
    }
    state.dirty_saves.mark_progress_dirty();
    if cfg.InstanceId > 0 {
        let mut qctx = state.quest_context(events);
        quest_engine::enter_inst(&mut qctx, cfg.InstanceId, 0).map_err(|e| e.to_string())?;
    }
    Ok(TowerStartResponse {
        ErrorCode: Some(ErrorCode::Success),
        NeedUpdateSeason: false,
    })
}

pub fn handle_tower_reset_request(
    state: &mut State,
    req: TowerResetRequest,
) -> Result<TowerResetResponse, String> {
    let id = req.TowerConfigId;
    let Some(cfg) = state
        .assets
        .tables
        .tower_config
        .get_data_by_id(&id)
        .map(|c| c.into_owned())
    else {
        return Ok(TowerResetResponse {
            TowerConfigId: id,
            ErrorCode: Some(ErrorCode::ErrTowerConfigNotFound),
            ..Default::default()
        });
    };

    let floors = &mut state.player_components.progress.info.challenge.tower_floors;
    let before = floors.len();
    floors.retain(|fl| fl.config_id != id);
    if floors.len() < before {
        state.dirty_saves.mark_progress_dirty();
    }

    let _ = state.conn.push_msg(
        TowerFloorUpdateNotify::MSG_ID,
        &TowerFloorUpdateNotify {
            TowerFloors: vec![TowerFloorPb {
                TowerConfigId: id,
                Star: 0,
                IsQuickPass: false,
                ..Default::default()
            }],
        },
    );
    let diff_pb = build_difficulty_pb(state, cfg.Difficulty);
    let _ = state.conn.push_msg(
        TowerDifficultyUpdateNotify::MSG_ID,
        &TowerDifficultyUpdateNotify {
            TowerDifficulties: vec![diff_pb],
        },
    );

    Ok(TowerResetResponse {
        NeedUpdateSeason: false,
        TowerConfigId: id,
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_tower_reward_request(
    state: &mut State,
    req: TowerRewardRequest,
) -> Result<TowerRewardResponse, String> {
    let diff = req.Difficulty;
    let season = state.player_components.progress.info.challenge.tower_season;
    let reward_group = state
        .assets
        .raw_json_cached("TowerSeason")
        .iter()
        .filter_map(|v| v.as_object())
        .find(|o| o.get("Id").and_then(|v| v.as_i64()) == Some(i64::from(season)))
        .and_then(|o| o.get("RewardGroup").and_then(|v| v.as_i64()))
        .and_then(|v| i32::try_from(v).ok())
        .unwrap_or(1);
    let reward_list = state
        .assets
        .tables
        .tower_season_reward
        .items
        .iter()
        .find(|sr| sr.Difficulty == diff && sr.RewardGroup == reward_group)
        .map(|sr| sr.Reward.clone())
        .or_else(|| {
            state
                .assets
                .tables
                .tower_difficulty
                .get_data_by_id(&diff)
                .map(|c| c.Reward.clone())
        });
    let Some(reward_list) = reward_list else {
        return Ok(TowerRewardResponse {
            ErrorCode: Some(ErrorCode::ErrTowerRewardNotFound),
            ..Default::default()
        });
    };

    let indices: Vec<i32> = if !req.RewardIndexList.is_empty() {
        req.RewardIndexList
    } else if req.RewardIndex >= 0 {
        vec![req.RewardIndex]
    } else {
        Vec::new()
    };

    let stars: i32 = state
        .player_components
        .progress
        .info
        .challenge
        .tower_floors
        .iter()
        .filter(|fl| fl.difficulty == diff && fl.season == season)
        .map(|fl| fl.star)
        .sum();

    let mut claimed = Vec::new();
    let mut item_map = BTreeMap::new();
    let mut changed = false;

    for ridx in indices {
        if ridx < 0 || (ridx as usize) >= reward_list.len() {
            continue;
        }
        let entry = &reward_list[ridx as usize];
        if stars < entry.Item1 {
            continue;
        }
        if !state
            .player_components
            .progress
            .info
            .claim_tower_reward_season(diff, ridx, season)
        {
            continue;
        }
        let mut cctx = state.craft_context();
        craft::grant_drop_and_collect_items(&mut cctx, entry.Item2, 0, 0, 19500, &mut item_map)
            .map_err(|e| e.to_string())?;
        claimed.push(ridx);
        changed = true;
    }

    if changed {
        state.dirty_saves.mark_progress_dirty();
        let diff_pb = build_difficulty_pb(state, diff);
        let _ = state.conn.push_msg(
            TowerDifficultyUpdateNotify::MSG_ID,
            &TowerDifficultyUpdateNotify {
                TowerDifficulties: vec![diff_pb],
            },
        );
    }

    Ok(TowerRewardResponse {
        NeedUpdateSeason: false,
        ErrorCode: Some(ErrorCode::Success),
        RewardIndexList: claimed,
    })
}

pub fn handle_tower_apply_floor_data_request(
    state: &mut State,
    req: TowerApplyFloorDataRequest,
) -> Result<TowerApplyFloorDataResponse, String> {
    let pc = &mut state.player_components.progress.info;
    let pending_cfg = pc.get_key_int("tower:pending_cfg") as i32;
    let last_diff = pc.get_key_int("tower:last_diff") as i32;
    let mut notify_diff = last_diff;
    if pending_cfg > 0 {
        let season = pc.challenge.tower_season;
        if req.Apply {
            let p_diff = pc.get_key_int("tower:pending_diff") as i32;
            let p_area = pc.get_key_int("tower:pending_area") as i32;
            let p_star = pc.get_key_int("tower:pending_star") as i32;
            let p_mask = pc.get_key_int("tower:pending_mask") as i32;
            let p_form = pc.get_key_str(&format!("tower:pending_form:{pending_cfg}")).to_string();
            if p_star > 0 {
                pc.record_tower_floor(pending_cfg, p_diff, p_area, p_star, p_mask);
            }
            if !p_form.is_empty() {
                pc.set_key_str(&format!("tower:form:{pending_cfg}"), &p_form);
            }
            pc.set_key_int("tower:apply_floor", 1);
            notify_diff = if p_diff > 0 { p_diff } else { notify_diff };
        } else {
            let prev_had = pc.get_key_int("tower:pending_prev_had") > 0;
            let prev_star = pc.get_key_int("tower:pending_prev_star") as i32;
            let prev_mask = pc.get_key_int("tower:pending_prev_mask") as i32;
            if prev_had {
                if let Some(rec) = pc
                    .challenge
                    .tower_floors
                    .iter_mut()
                    .find(|r| r.config_id == pending_cfg && r.season == season)
                {
                    rec.star = prev_star;
                    rec.star_mask = prev_mask;
                }
            } else {
                pc.challenge
                    .tower_floors
                    .retain(|r| !(r.config_id == pending_cfg && r.season == season));
            }
        }
        pc.set_key_int("tower:pending_cfg", 0);
        pc.set_key_int("tower:pending_star", 0);
        pc.set_key_int("tower:pending_mask", 0);
        state.dirty_saves.mark_progress_dirty();
    } else if req.Apply {
        pc.set_key_int("tower:apply_floor", 1);
        state.dirty_saves.mark_progress_dirty();
    }
    if notify_diff > 0 {
        let diff_pb = build_difficulty_pb(state, notify_diff);
        let _ = state.conn.push_msg(
            TowerDifficultyUpdateNotify::MSG_ID,
            &TowerDifficultyUpdateNotify {
                TowerDifficulties: vec![diff_pb],
            },
        );
    }
    Ok(TowerApplyFloorDataResponse {
        ErrorCode: Some(ErrorCode::Success),
        NeedUpdateSeason: false,
    })
}

pub fn handle_tower_formation_recommend_request(
    state: &mut State,
    req: TowerFormationRecommendRequest,
) -> Result<TowerFormationRecommendResponse, String> {
    let roles: Vec<TowerRecommendRole> = state
        .assets
        .tables
        .role_info
        .items
        .iter()
        .filter(|r| (1000..2000).contains(&r.Id))
        .take(3)
        .map(|r| TowerRecommendRole {
            RoleId: r.Id,
            Level: 90,
            ..Default::default()
        })
        .collect();
    let recs = if roles.is_empty() {
        Vec::new()
    } else {
        vec![TowerRecommendFormation {
            Formation: roles,
            Usage: 100,
        }]
    };
    Ok(TowerFormationRecommendResponse {
        ErrorCode: Some(ErrorCode::Success),
        TowerConfigId: req.TowerConfigId,
        Formations: recs,
        NeedUpdateSeason: false,
    })
}

pub fn handle_tower_guide_activity_info_request(
    state: &mut State,
    _req: TowerGuideActivityInfoRequest,
) -> Result<TowerGuideActivityInfoResponse, String> {
    let ids = state
        .player_components
        .progress
        .info
        .dynamic
        .claims
        .iter()
        .filter_map(|k| k.strip_prefix("tower_guide:")?.parse::<i32>().ok())
        .collect();
    Ok(TowerGuideActivityInfoResponse { TowerGuideId: ids })
}

fn is_tower_difficulty_completed(state: &State, difficulty: i32) -> bool {
    if difficulty <= 0 {
        return false;
    }
    let challenge = &state.player_components.progress.info.challenge;
    let season = challenge.tower_season;
    let mut any_floor = false;
    for cfg in &state.assets.tables.tower_config.items {
        if cfg.Difficulty == difficulty && (cfg.Season == 0 || cfg.Season == season) {
            any_floor = true;
            if !challenge
                .tower_floors
                .iter()
                .any(|fl| {
                    fl.config_id == cfg.Id
                        && fl.star > 0
                        && (fl.season == 0 || fl.season == season)
                })
            {
                return false;
            }
        }
    }
    any_floor
}

fn guide_role_waveband_id(assets: &Assets, role_id: i32) -> Option<i32> {
    let role = assets.tables.role_info.get_data_by_id(&role_id)?;
    if role.ResonantChainGroupId == 0 {
        return None;
    }
    assets
        .tables
        .resonant_chain
        .items
        .iter()
        .find(|chain| chain.GroupId == role.ResonantChainGroupId && chain.GroupIndex == 1)
        .and_then(|chain| chain.ActivateConsume.keys().next().copied())
}

fn grant_tower_guide_rewards(
    state: &mut State,
    raw_items: &[reward::RewardItem],
) -> Result<(), String> {
    let mut normal_items = Vec::new();
    let mut starter_weapons = Vec::new();
    let mut has_new_roles = false;

    for &entry in raw_items {
        if entry.item_id <= 0 || entry.count <= 0 {
            continue;
        }
        if state
            .assets
            .tables
            .role_info
            .get_data_by_id(&entry.item_id)
            .is_some()
        {
            for _ in 0..entry.count {
                if state
                    .player_components
                    .role
                    .role_map
                    .contains_key(&entry.item_id)
                {
                    let wb = guide_role_waveband_id(&state.assets, entry.item_id).unwrap_or(50004);
                    normal_items.push(reward::RewardItem {
                        item_id: wb,
                        count: if wb == 50004 { 3 } else { 1 },
                    });
                } else {
                    let new_role = RoleInfo::create_default(&state.assets, entry.item_id)
                        .map_err(|e| e.to_string())?;
                    state
                        .player_components
                        .role
                        .role_map
                        .insert(entry.item_id, new_role.clone());
                    state.dirty_saves.mark_role_dirty(entry.item_id);
                    if role_helper::ensure_role_weapon_with_dirty(
                        &state.fs,
                        &state.assets,
                        &mut state.player_components.role,
                        &mut state.player_components.weapon,
                        entry.item_id,
                        Some(&mut state.dirty_saves),
                    )
                    .unwrap_or(false)
                        && let Some(rinfo) = state.player_components.role.role_map.get(&entry.item_id)
                        && let Some(witem) = state.player_components.weapon.weapon_map.get(&rinfo.weapon)
                    {
                        starter_weapons.push(witem.to_proto(rinfo.weapon));
                    }
                    has_new_roles = true;
                }
            }
        } else {
            normal_items.push(entry);
        }
    }

    if !starter_weapons.is_empty() {
        let _ = state.conn.push_msg(
            WeaponItemAddNotify::MSG_ID,
            &WeaponItemAddNotify {
                WeaponItemList: starter_weapons,
                AddFromRole: true,
                Reason: 1,
            },
        );
    }

    if !normal_items.is_empty() {
        let mut rctx = state.reward_context();
        reward::grant_items(&mut rctx, 0, true, &normal_items, 19500)
            .map_err(|e| e.to_string())?;
    }

    if has_new_roles {
        let selected_main_role = role_helper::selected_main_role_id(
            &state.assets,
            &state.player_components.role,
            state.player_components.basic.info.attributes.sex,
            state.player_components.basic.info.selected_main_role_id,
        );
        let role_ids: Vec<i32> = state
            .player_components
            .role
            .role_map
            .keys()
            .copied()
            .filter(|&id| {
                (1000..=1999).contains(&id)
                    && selected_main_role.is_none_or(|selected| {
                        !role_helper::is_main_role(&state.assets, id) || id == selected
                    })
            })
            .collect();
        let mut role_list = Vec::with_capacity(role_ids.len());
        for role_id in role_ids {
            let Some(role_info) = state.player_components.role.role_map.get(&role_id).cloned()
            else {
                continue;
            };
            let pb_role = role_stats::to_client_role_info(
                &state.assets,
                &mut state.player_components.role,
                role_id,
                &role_info,
                &state.player_components.weapon,
                &state.player_components.echo,
            )
            .map_err(|e| e.to_string())?;
            role_list.push(pb_role);
        }
        let _ = state.conn.push_msg(
            PbGetRoleListNotify::MSG_ID,
            &PbGetRoleListNotify {
                RoleList: role_list,
            },
        );
    }
    Ok(())
}

pub fn handle_tower_guide_activity_reward_request(
    state: &mut State,
    req: TowerGuideActivityRewardRequest,
) -> Result<TowerGuideActivityRewardResponse, String> {
    let guide_row = state
        .assets
        .raw_json_cached("TowerGuide")
        .iter()
        .find(|row| row.get("Id").and_then(Value::as_i64) == Some(i64::from(req.TowerGuideId)))
        .cloned();
    let Some(row) = guide_row else {
        return Ok(TowerGuideActivityRewardResponse {
            ErrorCode: Some(ErrorCode::ErrTowerGuideConfig),
        });
    };

    let difficulty = row
        .get("Difficulty")
        .and_then(Value::as_i64)
        .unwrap_or(0) as i32;
    if !is_tower_difficulty_completed(state, difficulty) {
        return Ok(TowerGuideActivityRewardResponse {
            ErrorCode: Some(ErrorCode::ErrTowerGuideNoOpen),
        });
    }

    let key = format!("tower_guide:{}", req.TowerGuideId);
    if !state.player_components.progress.info.mark_claim(&key) {
        return Ok(TowerGuideActivityRewardResponse {
            ErrorCode: Some(ErrorCode::ErrTowerGuideRewardHad),
        });
    }
    state.dirty_saves.mark_progress_dirty();

    let mut ordered_items: BTreeMap<i32, i32> = BTreeMap::new();
    if let Some(reward_obj) = row.get("RewardItem").and_then(Value::as_object) {
        for (k, v) in reward_obj {
            if let (Ok(item_id), Some(count)) = (k.parse::<i32>(), v.as_i64())
                && item_id > 0
                && count > 0
            {
                *ordered_items.entry(item_id).or_default() += count as i32;
            }
        }
    }
    let reward_items: Vec<reward::RewardItem> = ordered_items
        .into_iter()
        .map(|(item_id, count)| reward::RewardItem { item_id, count })
        .collect();
    if !reward_items.is_empty() {
        grant_tower_guide_rewards(state, &reward_items)?;
    }

    Ok(TowerGuideActivityRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}
