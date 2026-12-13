use std::collections::BTreeMap;

use sonoro_gamesv_logic::event_queue::EventQueue;
use sonoro_gamesv_logic::helpers::reward::RewardItem;
use sonoro_gamesv_logic::helpers::{energy, pb_kv, quest_engine, reward};
use sonoro_proto::enums::{ErrorCode, RoverRogueGrade};
use sonoro_proto::pb::{
    MulRogueWeeklyRewardRequest, MulRogueWeeklyRewardResponse, MulRoguelikeWriteCatRewardRequest,
    MulRoguelikeWriteCatRewardResponse, PopularEntrie, RogueArchiveInfo,
    RogueArchiveListRequest, RogueArchiveListResponse, RogueArchiveSaveRequest,
    RogueArchiveSaveResponse, RogueBlackFlowerRequest, RogueBlackFlowerResponse,
    RogueInstExtraInfo, RogueInstExtraInfoRequest, RogueInstExtraInfoResponse,
    RogueResChangeFormationRequest, RogueResChangeFormationResponse, RogueResEndingRewardRequest,
    RogueResEndingRewardResponse, RogueResFormation, RogueResGotoNextRoomRequest,
    RogueResGotoNextRoomResponse, RogueResGridEventRequest, RogueResGridEventResponse,
    RogueResIllustrationAwardRequest, RogueResIllustrationAwardResponse, InstResultView,
    RogueResInstResultRequest, RogueResInstResultResponse, RogueResInstStartRequest,
    RogueResInstStartResponse, RogueResLastInstInfoRequest, RogueResLastInstInfoResponse,
    RogueResMoveRequest, RogueResMoveResponse, RogueResOpDoneRequest, RogueResOpDoneResponse,
    RogueResSwitchFormationRequest, RogueResSwitchFormationResponse,
    RogueResTalentSkillLevelRequest, RogueResTalentSkillLevelResponse, RogueResTaskAwardRequest,
    RogueResTaskAwardResponse, RogueTowerTrialGiveUpTempArchiveRequest,
    RogueTowerTrialGiveUpTempArchiveResponse, RogueTowerTrialResultInfo,
    RogueTowerTrialResultRequest, RogueTowerTrialResultResponse,
    RogueTowerTrialSelectBossRequest, RogueTowerTrialSelectBossResponse,
    RogueTowerTrialStartRequest, RogueTowerTrialStartResponse, RogueWeeklyArtifactInfoRequest,
    RogueWeeklyArtifactInfoResponse, RogueWeeklyArtifactSelectRequest,
    RogueWeeklyArtifactSelectResponse, RogueWeeklyBlackFlowerRequest,
    RogueWeeklyBlackFlowerResponse, RogueWeeklyEntry, RogueWeeklyGotoNextRoomRequest,
    RogueWeeklyGotoNextRoomResponse, RogueWeeklyLastInfo, RogueWeeklyLastInfoRequest,
    RogueWeeklyLastInfoResponse, RogueWeeklyOptionSelectRequest,
    RogueWeeklyOptionSelectResponse, RogueWeeklyResultRequest, RogueWeeklyResultResponse,
    RogueWeeklyRewardRequest, RogueWeeklyRewardResponse, RogueWeeklyStartRequest,
    RogueWeeklyStartResponse, RogueWhiteCatLimitedRewardRequest,
    RogueWhiteCatLimitedRewardResponse, RogueWhiteCatRecordRequest, RogueWhiteCatRecordResponse,
    RoguelikeChooseData, RoguelikeChooseDataNotify, RoguelikeChooseDataRequest,
    RoguelikeChooseDataResponse, RoguelikeChooseDataResultRequest,
    RoguelikeChooseDataResultResponse, RoguelikeGiveUpGainRequest, RoguelikeGiveUpGainResponse,
    RoguelikeGotoNextRoomRequest, RoguelikeGotoNextRoomResponse, RoguelikeLastInfo,
    RoguelikeLastInfoRequest, RoguelikeLastInfoResponse, RoguelikePopularEntriesChangeRequest,
    RoguelikePopularEntriesChangeResponse, RoguelikePopularEntriesInfoRequest,
    RoguelikePopularEntriesInfoResponse, RoguelikeQuitRequest, RoguelikeQuitResponse,
    RoguelikeRefreshGainRequest, RoguelikeRefreshGainResponse, RoguelikeResultInfo,
    RoguelikeResultRequest, RoguelikeResultResponse, RoguelikeRoleInstStartRequest,
    RoguelikeRoleInstStartResponse, RoguelikeRoleRoomSelectRequest,
    RoguelikeRoleRoomSelectResponse, RoguelikeSeasonRewardReceiveRequest,
    RoguelikeSeasonRewardReceiveResponse, RoguelikeStartRequest, RoguelikeStartResponse,
    RoguelikeTalentInfoRequest, RoguelikeTalentInfoResponse, RoguelikeTalentLevelUpRequest,
    RoguelikeTalentLevelUpResponse, RoguelikeTokenReceiveRequest, RoguelikeTokenReceiveResponse,
    RoguelikeTrialRoleInfoRequest, RoguelikeTrialRoleInfoResponse,
    RoguelikeWriteCatBossRewardRequest, RoguelikeWriteCatBossRewardResponse,
    RoguelikeWriteCatLevelPlayRewardRequest, RoguelikeWriteCatLevelPlayRewardResponse,
    RoguelikeWriteCatRewardRequest, RoguelikeWriteCatRewardResponse,
    RoverRogueBlessGroupSelectRequest, RoverRogueBlessGroupSelectResponse,
    RoverRogueChooseDataResultRequest, RoverRogueChooseDataResultResponse,
    RoverRogueEventSelectRequest, RoverRogueEventSelectResponse, RoverRogueGainEntry,
    RoverRogueGiveUpGainRequest, RoverRogueGiveUpGainResponse,
    RoverRogueGotoNextRoomCommitRequest, RoverRogueGotoNextRoomCommitResponse,
    RoverRogueInsEntry, RoverRogueInsListRequest, RoverRogueInsListResponse,
    RoverRogueLootChangeRequest, RoverRogueLootChangeResponse, RoverRogueLootInfoRequest,
    RoverRogueLootInfoResponse, RoverRogueQuitRequest, RoverRogueQuitResponse,
    RoverRogueChooseData, RoverRogueRefreshGainRequest, RoverRogueRefreshGainResponse,
    RoverRogueResultInfo, RoverRogueResultRequest, RoverRogueResultResponse,
    RoverRogueShopBuyRequest, RoverRogueShopBuyResponse, RoverRogueShopRefreshRequest,
    RoverRogueShopRefreshResponse, RoverRogueShopSnapshot, RoverRogueTalentUnlockRequest,
    RoverRogueTalentUnlockResponse, RoverRogueTaskRewardTakeRequest,
    RoverRogueTaskRewardTakeResponse,
};

use super::State;

fn reward_to_map(
    state: &mut State,
    table_name: &str,
    key: i64,
    fallback: &[RewardItem],
) -> Result<BTreeMap<i32, i32>, String> {
    let mut granted = Vec::new();
    let mut rctx = state.reward_context();
    reward::grant_table_reward(
        &mut rctx,
        table_name,
        key,
        false,
        true,
        19500,
        fallback,
        Some(&mut granted),
    )
    .map_err(|e| e.to_string())?;
    let mut map = BTreeMap::new();
    for it in granted {
        *map.entry(it.item_id).or_insert(0) += it.count;
    }
    Ok(map)
}

pub fn handle_roguelike_start_request(
    state: &mut State,
    req: RoguelikeStartRequest,
) -> Result<RoguelikeStartResponse, String> {
    let info = &mut state.player_components.progress.info;
    info.set_key_int("rogue:season", i64::from(req.SeasonId));
    info.set_key_int("rogue:inst", i64::from(req.InstId));
    info.set_key_int("rogue:hot_group", i64::from(req.SelectHotEntryGroupId));
    if !req.ContinueLastProgress {
        info.set_key_int("rogue:layer", 1);
        info.set_key_int("rogue:gain_refresh", 0);
        info.set_key_int("rogue:gain_count", 0);
    }
    state.dirty_saves.mark_progress_dirty();
    Ok(RoguelikeStartResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_roguelike_last_info_request(
    state: &mut State,
    _req: RoguelikeLastInfoRequest,
) -> Result<RoguelikeLastInfoResponse, String> {
    let pc = &state.player_components.progress.info;
    let inst_id = pc.get_key_int("rogue:inst") as i32;
    let cur_layer = pc.get_key_int("rogue:layer").max(1) as i32;
    let infos = if inst_id > 0 {
        vec![RoguelikeLastInfo {
            InstId: inst_id,
            CurLayer: cur_layer,
            MaxLayer: 10,
            ..Default::default()
        }]
    } else {
        Vec::new()
    };
    Ok(RoguelikeLastInfoResponse {
        ErrorCode: Some(ErrorCode::Success),
        RoguelikeLastInfos: infos,
        HasData: inst_id > 0,
        ..Default::default()
    })
}

pub fn handle_roguelike_choose_data_request(
    state: &mut State,
    req: RoguelikeChooseDataRequest,
) -> Result<RoguelikeChooseDataResponse, String> {
    let pc = &state.player_components.progress.info;
    let layer = if req.Layer > 0 {
        req.Layer
    } else {
        pc.get_key_int("rogue:layer").max(1) as i32
    };
    let used = pc.get_key_int("rogue:gain_refresh").clamp(0, 3) as i32;
    Ok(RoguelikeChooseDataResponse {
        ErrorCode: Some(ErrorCode::Success),
        RoguelikeChooseData: Some(RoguelikeChooseData {
            Index: req.Index,
            Layer: layer,
            MaxTime: 3,
            UseTime: used,
            IsSelect: false,
            ..Default::default()
        }),
        ..Default::default()
    })
}

pub fn handle_roguelike_choose_data_result_request(
    state: &mut State,
    req: RoguelikeChooseDataResultRequest,
) -> Result<RoguelikeChooseDataResultResponse, String> {
    let info = &mut state.player_components.progress.info;
    info.set_key_int(
        &format!("rogue:gain:{}:{}", req.Layer, req.BindId),
        i64::from(req.Index),
    );
    info.add_key_int("rogue:gain_count", 1);
    state.dirty_saves.mark_progress_dirty();
    Ok(RoguelikeChooseDataResultResponse {
        ErrorCode: Some(ErrorCode::Success),
        IsSelect: true,
        RoguelikeChooseDataNotify: Some(RoguelikeChooseDataNotify::default()),
        ..Default::default()
    })
}

pub fn handle_roguelike_refresh_gain_request(
    state: &mut State,
    req: RoguelikeRefreshGainRequest,
) -> Result<RoguelikeRefreshGainResponse, String> {
    let cur = state
        .player_components
        .progress
        .info
        .get_key_int("rogue:gain_refresh")
        .max(0);
    if cur >= 3 {
        return Ok(RoguelikeRefreshGainResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
            RoguelikeChooseData: Some(RoguelikeChooseData {
                Index: req.BindId,
                Layer: req.Layer,
                MaxTime: 3,
                UseTime: 3,
                ..Default::default()
            }),
            ..Default::default()
        });
    }
    let cnt = state
        .player_components
        .progress
        .info
        .add_key_int("rogue:gain_refresh", 1)
        .clamp(0, 3) as i32;
    state.dirty_saves.mark_progress_dirty();
    Ok(RoguelikeRefreshGainResponse {
        ErrorCode: Some(ErrorCode::Success),
        RoguelikeChooseData: Some(RoguelikeChooseData {
            Index: req.BindId,
            Layer: req.Layer,
            MaxTime: 3,
            UseTime: cnt,
            ..Default::default()
        }),
        ..Default::default()
    })
}

pub fn handle_roguelike_give_up_gain_request(
    state: &mut State,
    req: RoguelikeGiveUpGainRequest,
) -> Result<RoguelikeGiveUpGainResponse, String> {
    let active_inst = state
        .player_components
        .progress
        .info
        .get_key_int("rogue:inst") as i32;
    if active_inst <= 0 {
        return Ok(RoguelikeGiveUpGainResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
            BindId: req.BindId,
            ItemMap: BTreeMap::new(),
        });
    }
    let giveup_key = format!("rogue:giveup_gain:{}:{}", req.Layer, req.BindId);
    state
        .player_components
        .progress
        .info
        .mark_claim(&giveup_key);
    let comp_tokens = 10;
    state
        .player_components
        .progress
        .info
        .add_key_int("rogue:currency", i64::from(comp_tokens));
    state.dirty_saves.mark_progress_dirty();
    let mut item_map = BTreeMap::new();
    item_map.insert(50000110, comp_tokens);
    Ok(RoguelikeGiveUpGainResponse {
        ErrorCode: Some(ErrorCode::Success),
        BindId: req.BindId,
        ItemMap: item_map,
    })
}

pub fn handle_roguelike_goto_next_room_request(
    state: &mut State,
    _req: RoguelikeGotoNextRoomRequest,
) -> Result<RoguelikeGotoNextRoomResponse, String> {
    state
        .player_components
        .progress
        .info
        .add_key_int("rogue:layer", 1);
    state.dirty_saves.mark_progress_dirty();
    Ok(RoguelikeGotoNextRoomResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_roguelike_quit_request(
    state: &mut State,
    _req: RoguelikeQuitRequest,
) -> Result<RoguelikeQuitResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        "rogue:inst",
        0,
    )
    .map_err(|e| e.to_string())?;
    Ok(RoguelikeQuitResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_roguelike_result_request(
    state: &mut State,
    req: RoguelikeResultRequest,
) -> Result<RoguelikeResultResponse, String> {
    let pc = &state.player_components.progress.info;
    let active_inst = pc.get_key_int("rogue:inst") as i32;
    if active_inst <= 0 {
        return Ok(RoguelikeResultResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
            ..Default::default()
        });
    }
    let inst_id = if req.InstId > 0 { req.InstId } else { active_inst };
    let cur_layer = pc.get_key_int("rogue:layer").max(1) as i32;
    let gain_count = pc.get_key_int("rogue:gain_count").max(0) as i32;
    pb_kv::persist_int(
        &mut state.dirty_saves,
        &mut state.player_components.progress,
        "rogue:inst",
        0,
    )
    .map_err(|e| e.to_string())?;
    let rewards = reward_to_map(state, "RogueSeasonReward", i64::from(inst_id), &[])?;
    Ok(RoguelikeResultResponse {
        ErrorCode: Some(ErrorCode::Success),
        RoguelikeResultInfo: Some(RoguelikeResultInfo {
            InstId: inst_id,
            CurLayer: cur_layer,
            MaxLayer: 10,
            GetGainCount: gain_count,
            Rewards: rewards,
            Time: energy::now_seconds().clamp(0, i64::from(u32::MAX)) as u32,
            ..Default::default()
        }),
    })
}

pub fn handle_roguelike_popular_entries_info_request(
    state: &mut State,
    req: RoguelikePopularEntriesInfoRequest,
) -> Result<RoguelikePopularEntriesInfoResponse, String> {
    let saved = state
        .player_components
        .progress
        .info
        .get_key_int("rogue:pop_entry");
    let entries = if saved > 0 {
        vec![saved as i32]
    } else {
        Vec::new()
    };
    Ok(RoguelikePopularEntriesInfoResponse {
        ErrorCode: Some(ErrorCode::Success),
        PopularEntrie: Some(PopularEntrie {
            InstId: req.InstId,
            SeasonId: req.SeasonId,
            Entries: entries,
        }),
    })
}

pub fn handle_roguelike_popular_entries_change_request(
    state: &mut State,
    req: RoguelikePopularEntriesChangeRequest,
) -> Result<RoguelikePopularEntriesChangeResponse, String> {
    if let Some(&first) = req.Entries.first() {
        pb_kv::persist_int(&mut state.dirty_saves,
            &mut state.player_components.progress,
            "rogue:pop_entry",
            i64::from(first),
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(RoguelikePopularEntriesChangeResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_roguelike_season_reward_receive_request(
    state: &mut State,
    req: RoguelikeSeasonRewardReceiveRequest,
) -> Result<RoguelikeSeasonRewardReceiveResponse, String> {
    let mut item_map = BTreeMap::new();
    for idx in req.Index {
        let key = format!("rogue:season_rw:{}:{idx}", req.SeasonId);
        if state.player_components.progress.info.mark_claim(&key) {
            let m = reward_to_map(
                state,
                "RogueSeasonReward",
                i64::from(idx),
                &[
                    RewardItem {
                        item_id: 3,
                        count: 50,
                    },
                    RewardItem {
                        item_id: 2,
                        count: 15000,
                    },
                ],
            )?;
            for (k, v) in m {
                *item_map.entry(k).or_insert(0) += v;
            }
        }
    }
    state.dirty_saves.mark_progress_dirty();
    Ok(RoguelikeSeasonRewardReceiveResponse {
        ErrorCode: Some(ErrorCode::Success),
        ItemMap: item_map,
    })
}

pub fn handle_roguelike_token_receive_request(
    state: &mut State,
    req: RoguelikeTokenReceiveRequest,
) -> Result<RoguelikeTokenReceiveResponse, String> {
    let key = format!("rogue:token:{}:{}", req.SeasonId, req.Id);
    let mut item_map = BTreeMap::new();
    if state.player_components.progress.info.mark_claim(&key) {
        item_map = reward_to_map(
            state,
            "RogueToken",
            i64::from(req.Id),
            &[RewardItem {
                item_id: 3,
                count: 40,
            }],
        )?;
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(RoguelikeTokenReceiveResponse {
        ErrorCode: Some(ErrorCode::Success),
        ItemMap: item_map,
    })
}

pub fn handle_roguelike_talent_info_request(
    state: &mut State,
    _req: RoguelikeTalentInfoRequest,
) -> Result<RoguelikeTalentInfoResponse, String> {
    let dict = state
        .player_components
        .progress
        .info
        .dynamic
        .ints
        .iter()
        .filter_map(|e| {
            let sid = e.key.strip_prefix("rogue:talent:")?.parse::<i32>().ok()?;
            Some((sid, e.val as i32))
        })
        .collect();
    Ok(RoguelikeTalentInfoResponse {
        ErrorCode: Some(ErrorCode::Success),
        TalentSkillDict: dict,
    })
}

pub fn handle_roguelike_talent_level_up_request(
    state: &mut State,
    req: RoguelikeTalentLevelUpRequest,
) -> Result<RoguelikeTalentLevelUpResponse, String> {
    let lv = state
        .player_components
        .progress
        .info
        .add_key_int(&format!("rogue:talent:{}", req.SkillId), 1) as i32;
    state.dirty_saves.mark_progress_dirty();
    Ok(RoguelikeTalentLevelUpResponse {
        ErrorCode: Some(ErrorCode::Success),
        Level: lv,
    })
}

pub fn handle_roguelike_trial_role_info_request(
    _state: &mut State,
    req: RoguelikeTrialRoleInfoRequest,
) -> Result<RoguelikeTrialRoleInfoResponse, String> {
    Ok(RoguelikeTrialRoleInfoResponse {
        ErrorCode: Some(ErrorCode::Success),
        ValidTrialRoleIds: req.TrialRoleIds,
        RoleLevel: 90,
        MaxLevel: 90,
        WeaponLevel: 90,
        ..Default::default()
    })
}

pub fn handle_roguelike_role_inst_start_request(
    state: &mut State,
    req: RoguelikeRoleInstStartRequest,
) -> Result<RoguelikeRoleInstStartResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        "rogue:role_inst_idx",
        i64::from(req.Index),
    )
    .map_err(|e| e.to_string())?;
    Ok(RoguelikeRoleInstStartResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_roguelike_role_room_select_request(
    state: &mut State,
    req: RoguelikeRoleRoomSelectRequest,
) -> Result<RoguelikeRoleRoomSelectResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("rogue:role_room:{}", req.RoleRoomId),
        i64::from(req.Index),
    )
    .map_err(|e| e.to_string())?;
    Ok(RoguelikeRoleRoomSelectResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rogue_inst_extra_info_request(
    _state: &mut State,
    req: RogueInstExtraInfoRequest,
) -> Result<RogueInstExtraInfoResponse, String> {
    Ok(RogueInstExtraInfoResponse {
        ErrorCode: Some(ErrorCode::Success),
        RogueInstExtraInfo: Some(RogueInstExtraInfo {
            SeasonId: req.SeasonId,
            ..Default::default()
        }),
    })
}

pub fn handle_rogue_archive_save_request(
    state: &mut State,
    req: RogueArchiveSaveRequest,
) -> Result<RogueArchiveSaveResponse, String> {
    let now_s = energy::now_seconds();
    let info = &mut state.player_components.progress.info;
    let inst = info.get_key_int("rogue:inst");
    info.set_key_int(&format!("rogue:arch_time:{}", req.SlotId), now_s);
    info.set_key_int(&format!("rogue:arch_inst:{}", req.SlotId), inst);
    state.dirty_saves.mark_progress_dirty();
    Ok(RogueArchiveSaveResponse {
        SaveTime: now_s,
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rogue_archive_list_request(
    state: &mut State,
    req: RogueArchiveListRequest,
) -> Result<RogueArchiveListResponse, String> {
    let pc = &state.player_components.progress.info;
    let list = (1..=4)
        .map(|slot| {
            let stime = pc.get_key_int(&format!("rogue:arch_time:{slot}"));
            let inst = pc.get_key_int(&format!("rogue:arch_inst:{slot}"));
            RogueArchiveInfo {
                SlotId: slot,
                HasData: stime > 0,
                SaveTime: stime,
                InstId: inst as i32,
                SeasonId: req.SeasonId,
                ..Default::default()
            }
        })
        .collect();
    Ok(RogueArchiveListResponse {
        ErrorCode: Some(ErrorCode::Success),
        ArchiveInfos: list,
    })
}

pub fn handle_rogue_black_flower_request(
    state: &mut State,
    req: RogueBlackFlowerRequest,
) -> Result<RogueBlackFlowerResponse, String> {
    let claim_key = format!("rogue:bf:{}", req.EntityConfigId);
    if req.Ret
        && req.EntityConfigId > 0
        && state
            .player_components
            .progress
            .info
            .mark_claim(&claim_key)
    {
        state.dirty_saves.mark_progress_dirty();
        let mut rctx = state.reward_context();
        reward::grant_table_reward(
            &mut rctx,
            "RogueSeasonReward",
            i64::from(req.EntityConfigId),
            false,
            true,
            1,
            &[],
            None,
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(RogueBlackFlowerResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rogue_res_inst_start_request(
    state: &mut State,
    req: RogueResInstStartRequest,
) -> Result<RogueResInstStartResponse, String> {
    let info = &mut state.player_components.progress.info;
    info.set_key_int("rogue_res:inst", i64::from(req.InstId));
    info.set_key_int("rogue_res:room", 1);
    state.dirty_saves.mark_progress_dirty();
    Ok(RogueResInstStartResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rogue_res_last_inst_info_request(
    state: &mut State,
    _req: RogueResLastInstInfoRequest,
) -> Result<RogueResLastInstInfoResponse, String> {
    Ok(RogueResLastInstInfoResponse {
        InstId: state
            .player_components
            .progress
            .info
            .get_key_int("rogue_res:inst") as i32,
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rogue_res_goto_next_room_request(
    state: &mut State,
    _req: RogueResGotoNextRoomRequest,
) -> Result<RogueResGotoNextRoomResponse, String> {
    state
        .player_components
        .progress
        .info
        .add_key_int("rogue_res:room", 1);
    state.dirty_saves.mark_progress_dirty();
    Ok(RogueResGotoNextRoomResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rogue_res_move_request(
    state: &mut State,
    req: RogueResMoveRequest,
) -> Result<RogueResMoveResponse, String> {
    let info = &mut state.player_components.progress.info;
    if let Some(op) = req.MoveOp
        && let Some(&last) = op.Paths.last()
    {
        info.set_key_int("rogue_res:grid", i64::from(last));
    }
    info.add_key_int("rogue_res:mood_cost", 1);
    state.dirty_saves.mark_progress_dirty();
    Ok(RogueResMoveResponse {
        ErrCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rogue_res_grid_event_request(
    state: &mut State,
    req: RogueResGridEventRequest,
) -> Result<RogueResGridEventResponse, String> {
    let info = &mut state.player_components.progress.info;
    info.mark_claim(&format!("rogue_res:evt:{}", req.GridIndex));
    info.set_key_int(
        &format!("rogue_res:evt_step:{}", req.GridIndex),
        i64::from(req.OptionIndex),
    );
    info.add_key_int("rogue_res:evt", 1);
    state.dirty_saves.mark_progress_dirty();
    Ok(RogueResGridEventResponse {
        ErrCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rogue_res_op_done_request(
    state: &mut State,
    req: RogueResOpDoneRequest,
) -> Result<RogueResOpDoneResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("rogue_res:op:{}", req.IncId),
        i64::from(req.ClientSelectId),
    )
    .map_err(|e| e.to_string())?;
    Ok(RogueResOpDoneResponse {
        ErrCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rogue_res_change_formation_request(
    state: &mut State,
    req: RogueResChangeFormationRequest,
) -> Result<RogueResChangeFormationResponse, String> {
    if let Some(ref form) = req.RogueResFormation {
        pb_kv::save_msg::<RogueResFormation>(&mut state.dirty_saves,
            &mut state.player_components.progress,
            &format!("rogue_res:form:{}", req.Index),
            form,
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(RogueResChangeFormationResponse {
        ErrorCode: Some(ErrorCode::Success),
        RogueResFormation: req.RogueResFormation,
    })
}

pub fn handle_rogue_res_switch_formation_request(
    state: &mut State,
    req: RogueResSwitchFormationRequest,
) -> Result<RogueResSwitchFormationResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        "rogue_res:form_idx",
        i64::from(req.Index),
    )
    .map_err(|e| e.to_string())?;
    Ok(RogueResSwitchFormationResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rogue_res_talent_skill_level_request(
    state: &mut State,
    req: RogueResTalentSkillLevelRequest,
) -> Result<RogueResTalentSkillLevelResponse, String> {
    let lv = state
        .player_components
        .progress
        .info
        .add_key_int(&format!("rogue_res:skill:{}", req.SkillId), 1) as i32;
    state.dirty_saves.mark_progress_dirty();
    Ok(RogueResTalentSkillLevelResponse {
        Level: lv,
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rogue_res_inst_result_request(
    state: &mut State,
    _req: RogueResInstResultRequest,
) -> Result<RogueResInstResultResponse, String> {
    let info = &mut state.player_components.progress.info;
    let inst_id = info.get_key_int("rogue_res:inst") as i32;
    let rooms = info.get_key_int("rogue_res:room").max(0) as i32;
    let evt_cnt = info.get_key_int("rogue_res:evt").max(0) as i32;
    let mood_consume = info.get_key_int("rogue_res:mood_cost").max(0) as i32;
    let recorded_score = info.get_key_int("rogue_res:score").max(0) as i32;
    let score = if recorded_score > 0 {
        recorded_score
    } else if inst_id > 0 {
        rooms * 200 + evt_cnt * 100
    } else {
        0
    };
    let is_succ = inst_id > 0 && rooms > 0;
    if score > 0 {
        let best = info.get_key_int("rogue_res:best_score").max(i64::from(score));
        info.set_key_int("rogue_res:best_score", best);
    }
    info.set_key_int("rogue_res:inst", 0);
    info.set_key_int("rogue_res:room", 0);
    info.set_key_int("rogue_res:evt", 0);
    info.set_key_int("rogue_res:mood_cost", 0);
    info.set_key_int("rogue_res:score", 0);
    state.dirty_saves.mark_progress_dirty();
    Ok(RogueResInstResultResponse {
        ErrorCode: Some(ErrorCode::Success),
        InstResultView: Some(InstResultView {
            InstId: inst_id,
            IsSucc: is_succ,
            Score: score,
            EventCount: evt_cnt,
            SumMoodConsume: mood_consume,
            ..Default::default()
        }),
    })
}

pub fn handle_rogue_res_ending_reward_request(
    state: &mut State,
    req: RogueResEndingRewardRequest,
) -> Result<RogueResEndingRewardResponse, String> {
    let award_id = state
        .assets
        .raw_json_cached("RogueResEndAward")
        .iter()
        .filter_map(|v| v.as_object())
        .find(|o| {
            o.get("SeasonId").and_then(|v| v.as_i64()) == Some(i64::from(req.SeasonId))
                && o.get("Index").and_then(|v| v.as_i64()) == Some(i64::from(req.Index))
        })
        .and_then(|o| o.get("Award").and_then(|v| v.as_i64()))
        .and_then(|v| i32::try_from(v).ok())
        .unwrap_or(0);
    if award_id > 0 {
        let key = format!("rogue_res:end:{}:{}", req.SeasonId, req.Index);
        if state.player_components.progress.info.mark_claim(&key) {
            let mut rctx = state.reward_context();
            reward::grant_drop_package_popup(&mut rctx, award_id, 19500)
                .map_err(|e| e.to_string())?;
            state.dirty_saves.mark_progress_dirty();
        }
    }
    Ok(RogueResEndingRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rogue_res_illustration_award_request(
    state: &mut State,
    req: RogueResIllustrationAwardRequest,
) -> Result<RogueResIllustrationAwardResponse, String> {
    let mut dirty = false;
    for cid in req.ConfigIds {
        if cid > 0
            && state
                .assets
                .reward_index
                .get_row("RogueResIllustration", i64::from(cid))
                .is_some()
            && state
                .player_components
                .progress
                .info
                .mark_claim(&format!("rogue_res:ill:{cid}"))
        {
            dirty = true;
            let mut rctx = state.reward_context();
            reward::grant_table_reward(
                &mut rctx,
                "RogueResIllustration",
                i64::from(cid),
                false,
                true,
                1,
                &[],
                None,
            )
            .map_err(|e| e.to_string())?;
        }
    }
    if dirty {
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(RogueResIllustrationAwardResponse {
        ErrorCode: Some(ErrorCode::Success),
        IsFull: false,
    })
}

pub fn handle_rogue_res_task_award_request(
    state: &mut State,
    req: RogueResTaskAwardRequest,
) -> Result<RogueResTaskAwardResponse, String> {
    if state
        .player_components
        .progress
        .info
        .mark_claim(&format!("rogue_res:task:{}", req.ConfigId))
    {
        let mut rctx = state.reward_context();
        reward::grant_table_reward(
            &mut rctx,
            "RogueResTask",
            i64::from(req.ConfigId),
            false,
            true,
            1,
            &[],
            None,
        )
        .map_err(|e| e.to_string())?;
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(RogueResTaskAwardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rogue_tower_trial_start_request(
    state: &mut State,
    req: RogueTowerTrialStartRequest,
) -> Result<RogueTowerTrialStartResponse, String> {
    let info = &mut state.player_components.progress.info;
    info.set_key_int("rogue_trial:inst", i64::from(req.InstId));
    info.set_key_int("rogue_trial:slot", i64::from(req.SlotId));
    state.dirty_saves.mark_progress_dirty();
    Ok(RogueTowerTrialStartResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rogue_tower_trial_select_boss_request(
    state: &mut State,
    req: RogueTowerTrialSelectBossRequest,
) -> Result<RogueTowerTrialSelectBossResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        "rogue_trial:boss",
        i64::from(req.Id),
    )
    .map_err(|e| e.to_string())?;
    Ok(RogueTowerTrialSelectBossResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rogue_tower_trial_give_up_temp_archive_request(
    state: &mut State,
    _req: RogueTowerTrialGiveUpTempArchiveRequest,
) -> Result<RogueTowerTrialGiveUpTempArchiveResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        "rogue_trial:slot",
        0,
    )
    .map_err(|e| e.to_string())?;
    Ok(RogueTowerTrialGiveUpTempArchiveResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rogue_tower_trial_result_request(
    state: &mut State,
    _req: RogueTowerTrialResultRequest,
) -> Result<RogueTowerTrialResultResponse, String> {
    let pc = &state.player_components.progress.info;
    Ok(RogueTowerTrialResultResponse {
        ErrorCode: Some(ErrorCode::Success),
        RogueTowerTrialResultInfo: Some(RogueTowerTrialResultInfo {
            SlotId: pc.get_key_int("rogue_trial:slot") as i32,
            ChallengingBossId: pc.get_key_int("rogue_trial:boss") as i32,
            ..Default::default()
        }),
    })
}

pub fn handle_rogue_weekly_start_request(
    state: &mut State,
    req: RogueWeeklyStartRequest,
) -> Result<RogueWeeklyStartResponse, String> {
    let info = &mut state.player_components.progress.info;
    info.set_key_int("rogue_weekly:cycle", i64::from(req.CycleId));
    info.set_key_int("rogue_weekly:layer", 1);
    state.dirty_saves.mark_progress_dirty();
    Ok(RogueWeeklyStartResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rogue_weekly_last_info_request(
    state: &mut State,
    _req: RogueWeeklyLastInfoRequest,
) -> Result<RogueWeeklyLastInfoResponse, String> {
    let pc = &state.player_components.progress.info;
    Ok(RogueWeeklyLastInfoResponse {
        ErrorCode: Some(ErrorCode::Success),
        RogueWeeklyLastInfo: Some(RogueWeeklyLastInfo {
            InstId: pc.get_key_int("rogue_weekly:cycle") as i32,
            CurLayer: pc.get_key_int("rogue_weekly:layer").max(1) as i32,
            MaxLayer: 4,
            WorldLevel: 1,
        }),
    })
}

pub fn handle_rogue_weekly_artifact_info_request(
    state: &mut State,
    _req: RogueWeeklyArtifactInfoRequest,
) -> Result<RogueWeeklyArtifactInfoResponse, String> {
    let entries = state
        .assets
        .reward_index
        .get_rows("RogueWeeklyBF")
        .iter()
        .take(6)
        .enumerate()
        .map(|(i, row)| RogueWeeklyEntry {
            Index: i as i32,
            ConfigId: row.key as i32,
            ..Default::default()
        })
        .collect();
    Ok(RogueWeeklyArtifactInfoResponse {
        ErrorCode: Some(ErrorCode::Success),
        RogueWeeklyEntrys: entries,
    })
}

pub fn handle_rogue_weekly_artifact_select_request(
    state: &mut State,
    req: RogueWeeklyArtifactSelectRequest,
) -> Result<RogueWeeklyArtifactSelectResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        "rogue_weekly:artifact",
        i64::from(req.Index),
    )
    .map_err(|e| e.to_string())?;
    Ok(RogueWeeklyArtifactSelectResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rogue_weekly_option_select_request(
    state: &mut State,
    req: RogueWeeklyOptionSelectRequest,
) -> Result<RogueWeeklyOptionSelectResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("rogue_weekly:opt:{}", req.BindId),
        i64::from(req.Index),
    )
    .map_err(|e| e.to_string())?;
    Ok(RogueWeeklyOptionSelectResponse {
        ErrorCode: Some(ErrorCode::Success),
        ..Default::default()
    })
}

pub fn handle_rogue_weekly_goto_next_room_request(
    state: &mut State,
    req: RogueWeeklyGotoNextRoomRequest,
) -> Result<RogueWeeklyGotoNextRoomResponse, String> {
    if req.Confirm {
        state
            .player_components
            .progress
            .info
            .add_key_int("rogue_weekly:layer", 1);
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(RogueWeeklyGotoNextRoomResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rogue_weekly_black_flower_request(
    state: &mut State,
    req: RogueWeeklyBlackFlowerRequest,
) -> Result<RogueWeeklyBlackFlowerResponse, String> {
    const WEEK_EPOCH_S: i64 = 1_704_067_200;
    const WEEK_SECS: i64 = 7 * 86_400;
    let cur_cycle = (energy::now_seconds() - WEEK_EPOCH_S).max(0) / WEEK_SECS + 1;
    let saved_cycle = state
        .player_components
        .progress
        .info
        .get_key_int("rogue_weekly:bf_cycle");
    if saved_cycle != cur_cycle {
        let info = &mut state.player_components.progress.info;
        info.set_key_int("rogue_weekly:bf_cycle", cur_cycle);
        info.set_key_int("rogue_weekly:bf_used", 0);
        state.dirty_saves.mark_progress_dirty();
    }
    let prev_used = state
        .player_components
        .progress
        .info
        .get_key_int("rogue_weekly:bf_used")
        .clamp(0, 3);
    if !req.Ret {
        return Ok(RogueWeeklyBlackFlowerResponse {
            ErrorCode: Some(ErrorCode::Success),
            MaxFreeCount: 3,
            UseFreeCount: prev_used as i32,
        });
    }
    let mult = if req.IsDouble { 2i32 } else { 1i32 };
    let free_rem = (3 - prev_used) as i32;
    let free_spend = free_rem.min(mult).max(0);
    let wp_claims = mult - free_spend;
    if wp_claims > 0 {
        let wp_cost = 60i32.saturating_mul(wp_claims);
        let wp_ok = {
            let State {
                conn,
                dirty_saves,
                player_components,
                ..
            } = state;
            energy::consume_waveplate(conn, dirty_saves, &mut player_components.basic, wp_cost)
                .map_err(|e| e.to_string())?
        };
        if !wp_ok {
            return Ok(RogueWeeklyBlackFlowerResponse {
                ErrorCode: Some(ErrorCode::ErrItemNotEnough),
                MaxFreeCount: 3,
                UseFreeCount: prev_used as i32,
            });
        }
    }
    let used = if free_spend > 0 {
        state
            .player_components
            .progress
            .info
            .add_key_int("rogue_weekly:bf_used", i64::from(free_spend))
            .clamp(0, 3) as i32
    } else {
        prev_used as i32
    };
    let matched_bf = state
        .assets
        .raw_json_cached("RogueWeeklyBF")
        .iter()
        .filter_map(|v| v.as_object())
        .find(|o| {
            o.get("SilentAreaDetectionId").and_then(|v| v.as_i64())
                == Some(i64::from(req.SilentAreaId))
                || o.get("Id").and_then(|v| v.as_i64()) == Some(i64::from(req.SilentAreaId))
        })
        .map(|o| {
            let rid = o
                .get("Id")
                .and_then(|v| v.as_i64())
                .and_then(|v| i32::try_from(v).ok())
                .unwrap_or(req.SilentAreaId);
            let ex_id = o
                .get("ExchangeRewardId")
                .and_then(|v| v.as_i64())
                .and_then(|v| i32::try_from(v).ok())
                .unwrap_or(0);
            (rid, ex_id)
        });
    let mut rctx = state.reward_context();
    for _ in 0..mult {
        if let Some((row_id, exchange_drop_id)) = matched_bf
            && exchange_drop_id > 0
        {
            reward::grant_table_reward(
                &mut rctx,
                "RogueWeeklyBF",
                i64::from(row_id),
                false,
                true,
                1,
                &[],
                None,
            )
            .map_err(|e| e.to_string())?;
        } else {
            reward::grant_table_reward(
                &mut rctx,
                "RogueWeeklyReward",
                i64::from(req.SilentAreaId),
                false,
                true,
                1,
                &[],
                None,
            )
            .map_err(|e| e.to_string())?;
        }
    }
    state.dirty_saves.mark_progress_dirty();
    Ok(RogueWeeklyBlackFlowerResponse {
        ErrorCode: Some(ErrorCode::Success),
        MaxFreeCount: 3,
        UseFreeCount: used,
    })
}

pub fn handle_rogue_weekly_result_request(
    state: &mut State,
    _req: RogueWeeklyResultRequest,
) -> Result<RogueWeeklyResultResponse, String> {
    let info = &mut state.player_components.progress.info;
    let cleared_layers = info.get_key_int("rogue_weekly:layer").max(0);
    let run_score = info.get_key_int("rogue_weekly:run_score").max(0);
    let delta = if run_score > 0 {
        run_score
    } else {
        cleared_layers * 150
    };
    if delta > 0 {
        info.add_key_int("rogue_weekly:score", delta);
    }
    info.set_key_int("rogue_weekly:layer", 0);
    info.set_key_int("rogue_weekly:run_score", 0);
    state.dirty_saves.mark_progress_dirty();
    Ok(RogueWeeklyResultResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rogue_weekly_reward_request(
    state: &mut State,
    req: RogueWeeklyRewardRequest,
) -> Result<RogueWeeklyRewardResponse, String> {
    if req.ConfigId <= 0
        || state
            .assets
            .reward_index
            .get_row("RogueWeeklyReward", i64::from(req.ConfigId))
            .is_none()
    {
        return Ok(RogueWeeklyRewardResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
        });
    }
    let _ = handle_mul_rogue_weekly_reward_request(
        state,
        MulRogueWeeklyRewardRequest {
            ActivityId: req.ActivityId,
            ConfigId: vec![req.ConfigId],
        },
    )?;
    Ok(RogueWeeklyRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_mul_rogue_weekly_reward_request(
    state: &mut State,
    req: MulRogueWeeklyRewardRequest,
) -> Result<MulRogueWeeklyRewardResponse, String> {
    let mut dirty = false;
    let mut claimed = Vec::new();
    for &cid in &req.ConfigId {
        if cid <= 0
            || state
                .assets
                .reward_index
                .get_row("RogueWeeklyReward", i64::from(cid))
                .is_none()
        {
            continue;
        }
        let key = format!("rogue_weekly:rw:{}:{cid}", req.ActivityId);
        if state.player_components.progress.info.mark_claim(&key) {
            dirty = true;
            claimed.push(cid);
            let mut rctx = state.reward_context();
            reward::grant_table_reward(
                &mut rctx,
                "RogueWeeklyReward",
                i64::from(cid),
                false,
                true,
                1,
                &[],
                None,
            )
            .map_err(|e| e.to_string())?;
        }
    }
    if dirty {
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(MulRogueWeeklyRewardResponse {
        ConfigId: claimed,
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rogue_white_cat_limited_reward_request(
    state: &mut State,
    req: RogueWhiteCatLimitedRewardRequest,
) -> Result<RogueWhiteCatLimitedRewardResponse, String> {
    if state
        .player_components
        .progress
        .info
        .mark_claim(&format!("rogue_cat:lim:{}", req.Index))
    {
        let mut rctx = state.reward_context();
        reward::grant_table_reward(
            &mut rctx,
            "RogueLimitTimeReward",
            i64::from(req.Index),
            false,
            true,
            1,
            &[],
            None,
        )
        .map_err(|e| e.to_string())?;
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(RogueWhiteCatLimitedRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rogue_white_cat_record_request(
    state: &mut State,
    req: RogueWhiteCatRecordRequest,
) -> Result<RogueWhiteCatRecordResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("rogue_cat:rec:{}", req.ActivityId),
        i64::from(req.Value),
    )
    .map_err(|e| e.to_string())?;
    Ok(RogueWhiteCatRecordResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_roguelike_write_cat_reward_request(
    state: &mut State,
    req: RoguelikeWriteCatRewardRequest,
) -> Result<RoguelikeWriteCatRewardResponse, String> {
    if req.Index <= 0
        || state
            .assets
            .reward_index
            .get_row("RogueWhiteCatReward", i64::from(req.Index))
            .is_none()
    {
        return Ok(RoguelikeWriteCatRewardResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
        });
    }
    let _ = handle_mul_roguelike_write_cat_reward_request(
        state,
        MulRoguelikeWriteCatRewardRequest {
            ActivityId: req.ActivityId,
            Index: vec![req.Index],
        },
    )?;
    Ok(RoguelikeWriteCatRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_mul_roguelike_write_cat_reward_request(
    state: &mut State,
    req: MulRoguelikeWriteCatRewardRequest,
) -> Result<MulRoguelikeWriteCatRewardResponse, String> {
    let mut dirty = false;
    let mut claimed = Vec::new();
    for &idx in &req.Index {
        if idx <= 0
            || state
                .assets
                .reward_index
                .get_row("RogueWhiteCatReward", i64::from(idx))
                .is_none()
        {
            continue;
        }
        let key = format!("rogue_cat:rw:{}:{idx}", req.ActivityId);
        if state.player_components.progress.info.mark_claim(&key) {
            dirty = true;
            claimed.push(idx);
            let mut rctx = state.reward_context();
            reward::grant_table_reward(
                &mut rctx,
                "RogueWhiteCatReward",
                i64::from(idx),
                false,
                true,
                1,
                &[],
                None,
            )
            .map_err(|e| e.to_string())?;
        }
    }
    if dirty {
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(MulRoguelikeWriteCatRewardResponse {
        Index: claimed,
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_roguelike_write_cat_boss_reward_request(
    state: &mut State,
    req: RoguelikeWriteCatBossRewardRequest,
) -> Result<RoguelikeWriteCatBossRewardResponse, String> {
    let key = format!("rogue_cat:boss:{}:{}", req.ActivityId, req.Index);
    if state.player_components.progress.info.mark_claim(&key) {
        let mut rctx = state.reward_context();
        reward::grant_table_reward(
            &mut rctx,
            "RogueWhiteCatBossReward",
            i64::from(req.Index),
            false,
            true,
            1,
            &[],
            None,
        )
        .map_err(|e| e.to_string())?;
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(RoguelikeWriteCatBossRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_roguelike_write_cat_level_play_reward_request(
    state: &mut State,
    req: RoguelikeWriteCatLevelPlayRewardRequest,
) -> Result<RoguelikeWriteCatLevelPlayRewardResponse, String> {
    let key = format!("rogue_cat:lp:{}:{}", req.ActivityId, req.Index);
    if state.player_components.progress.info.mark_claim(&key) {
        let mut rctx = state.reward_context();
        reward::grant_table_reward(
            &mut rctx,
            "RogueWhiteCatReward",
            i64::from(req.Index),
            false,
            true,
            1,
            &[],
            None,
        )
        .map_err(|e| e.to_string())?;
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(RoguelikeWriteCatLevelPlayRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rover_rogue_ins_list_request(
    state: &mut State,
    _req: RoverRogueInsListRequest,
) -> Result<RoverRogueInsListResponse, String> {
    let info = &state.player_components.progress.info;
    let rows = state.assets.reward_index.get_rows("RoverRogueIns");
    let mut prev_cleared = true;
    let list = rows
        .iter()
        .enumerate()
        .map(|(idx, row)| {
            let inst_id = row.key as i32;
            let cleared = info.has_claim(&format!("rover_rogue:clear:{inst_id}"))
                || info.challenge.finished_rogue_insts.contains(&inst_id);
            let unlocked = idx == 0 || prev_cleared || cleared;
            prev_cleared = cleared;
            let best_grade = match info.get_key_int(&format!("rover_rogue:grade:{inst_id}")) {
                1 => Some(RoverRogueGrade::RoverRogueGradeB),
                2 => Some(RoverRogueGrade::RoverRogueGradeA),
                3 => Some(RoverRogueGrade::RoverRogueGradeS),
                4 => Some(RoverRogueGrade::RoverRogueGradeSSS),
                _ if cleared => Some(RoverRogueGrade::RoverRogueGradeS),
                _ => None,
            };
            RoverRogueInsEntry {
                instId: inst_id,
                Level: info.get_key_int(&format!("rover_rogue:lv:{inst_id}")).max(1) as i32,
                Unlocked: unlocked,
                BestGrade: best_grade,
                ..Default::default()
            }
        })
        .collect();
    Ok(RoverRogueInsListResponse {
        ErrorCode: Some(ErrorCode::Success),
        List: list,
    })
}

pub fn handle_rover_rogue_bless_group_select_request(
    state: &mut State,
    events: &mut EventQueue,
    req: RoverRogueBlessGroupSelectRequest,
) -> Result<RoverRogueBlessGroupSelectResponse, String> {
    let info = &mut state.player_components.progress.info;
    info.set_key_int("rover_rogue:bless_group", i64::from(req.BlessGroupId));
    info.mark_claim("rover_rogue:select:BlessGroup");
    state.dirty_saves.mark_progress_dirty();
    if state.scene.is_some() {
        let mut qctx = state.quest_context(events);
        let _ = quest_engine::events::on_condition_state_changed(&mut qctx);
    }
    Ok(RoverRogueBlessGroupSelectResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rover_rogue_choose_data_result_request(
    state: &mut State,
    events: &mut EventQueue,
    req: RoverRogueChooseDataResultRequest,
) -> Result<RoverRogueChooseDataResultResponse, String> {
    let info = &mut state.player_components.progress.info;
    info.set_key_int(&format!("rover_rogue:gain:{}", req.BindId), i64::from(req.IncId));
    info.mark_claim("rover_rogue:select:Gain");
    state.dirty_saves.mark_progress_dirty();
    if state.scene.is_some() {
        let mut qctx = state.quest_context(events);
        let _ = quest_engine::events::on_condition_state_changed(&mut qctx);
    }
    Ok(RoverRogueChooseDataResultResponse {
        IsSelect: true,
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rover_rogue_event_select_request(
    state: &mut State,
    events: &mut EventQueue,
    req: RoverRogueEventSelectRequest,
) -> Result<RoverRogueEventSelectResponse, String> {
    let info = &mut state.player_components.progress.info;
    info.set_key_int(
        &format!("rover_rogue:evt:{}", req.EventIncId),
        i64::from(req.ChoiceId),
    );
    info.mark_claim("rover_rogue:select:Event");
    state.dirty_saves.mark_progress_dirty();
    if state.scene.is_some() {
        let mut qctx = state.quest_context(events);
        let _ = quest_engine::events::on_condition_state_changed(&mut qctx);
    }
    Ok(RoverRogueEventSelectResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rover_rogue_give_up_gain_request(
    state: &mut State,
    _req: RoverRogueGiveUpGainRequest,
) -> Result<RoverRogueGiveUpGainResponse, String> {
    state
        .player_components
        .progress
        .info
        .add_key_int("rover_rogue:giveup_cnt", 1);
    state.dirty_saves.mark_progress_dirty();
    Ok(RoverRogueGiveUpGainResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rover_rogue_goto_next_room_commit_request(
    state: &mut State,
    _req: RoverRogueGotoNextRoomCommitRequest,
) -> Result<RoverRogueGotoNextRoomCommitResponse, String> {
    state
        .player_components
        .progress
        .info
        .add_key_int("rover_rogue:layer", 1);
    state.dirty_saves.mark_progress_dirty();
    Ok(RoverRogueGotoNextRoomCommitResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rover_rogue_loot_info_request(
    state: &mut State,
    _req: RoverRogueLootInfoRequest,
) -> Result<RoverRogueLootInfoResponse, String> {
    let mut loots: Vec<RoverRogueGainEntry> = state
        .player_components
        .progress
        .info
        .dynamic
        .ints
        .iter()
        .filter_map(|e| {
            let inc_id = e.key.strip_prefix("rover_rogue:loot:")?.parse::<i32>().ok()?;
            let loot_id = i32::try_from(e.val).ok()?;
            if loot_id <= 0 {
                return None;
            }
            Some(RoverRogueGainEntry {
                ConfigId: loot_id,
                IncId: inc_id,
                ..Default::default()
            })
        })
        .collect();
    for c in &state.player_components.progress.info.dynamic.claims {
        if let Some(rest) = c.strip_prefix("rover_rogue:loot:")
            && let Ok(lid) = rest.parse::<i32>()
            && !loots.iter().any(|x| x.IncId == lid || x.ConfigId == lid)
        {
            loots.push(RoverRogueGainEntry {
                ConfigId: lid,
                IncId: lid,
                ..Default::default()
            });
        }
    }
    Ok(RoverRogueLootInfoResponse {
        ErrorCode: Some(ErrorCode::Success),
        Loots: loots,
    })
}

pub fn handle_rover_rogue_loot_change_request(
    state: &mut State,
    req: RoverRogueLootChangeRequest,
) -> Result<RoverRogueLootChangeResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("rover_rogue:loot:{}", req.IncId),
        i64::from(req.LootId),
    )
    .map_err(|e| e.to_string())?;
    Ok(RoverRogueLootChangeResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rover_rogue_refresh_gain_request(
    state: &mut State,
    req: RoverRogueRefreshGainRequest,
) -> Result<RoverRogueRefreshGainResponse, String> {
    let prev = state
        .player_components
        .progress
        .info
        .get_key_int("rover_rogue:gain_refresh");
    if prev >= 3 {
        return Ok(RoverRogueRefreshGainResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
            ..Default::default()
        });
    }
    let cnt = state
        .player_components
        .progress
        .info
        .add_key_int("rover_rogue:gain_refresh", 1) as i32;
    state.dirty_saves.mark_progress_dirty();
    let layer = state
        .player_components
        .progress
        .info
        .get_key_int("rover_rogue:layer")
        .max(1) as i32;
    Ok(RoverRogueRefreshGainResponse {
        ErrorCode: Some(ErrorCode::Success),
        ChooseData: Some(RoverRogueChooseData {
            BindId: req.BindId,
            Layer: layer,
            MaxTime: 3,
            UseTime: cnt,
            ..Default::default()
        }),
    })
}

pub fn handle_rover_rogue_shop_refresh_request(
    state: &mut State,
    _req: RoverRogueShopRefreshRequest,
) -> Result<RoverRogueShopRefreshResponse, String> {
    let prev = state
        .player_components
        .progress
        .info
        .get_key_int("rover_rogue:shop_refresh");
    if prev >= 5 {
        return Ok(RoverRogueShopRefreshResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
            ..Default::default()
        });
    }
    let cnt = state
        .player_components
        .progress
        .info
        .add_key_int("rover_rogue:shop_refresh", 1) as i32;
    state.dirty_saves.mark_progress_dirty();
    Ok(RoverRogueShopRefreshResponse {
        ErrorCode: Some(ErrorCode::Success),
        Snapshot: Some(RoverRogueShopSnapshot {
            RefreshCount: cnt,
            MaxRefreshCount: 5,
            ..Default::default()
        }),
    })
}

pub fn handle_rover_rogue_shop_buy_request(
    state: &mut State,
    events: &mut EventQueue,
    req: RoverRogueShopBuyRequest,
) -> Result<RoverRogueShopBuyResponse, String> {
    let info = &mut state.player_components.progress.info;
    info.mark_claim(&format!("rover_rogue:buy:{}", req.GoodIncId));
    info.mark_claim("rover_rogue:select:Shop");
    state.dirty_saves.mark_progress_dirty();
    if state.scene.is_some() {
        let mut qctx = state.quest_context(events);
        let _ = quest_engine::events::on_condition_state_changed(&mut qctx);
    }
    Ok(RoverRogueShopBuyResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rover_rogue_talent_unlock_request(
    state: &mut State,
    req: RoverRogueTalentUnlockRequest,
) -> Result<RoverRogueTalentUnlockResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("rover_rogue:talent:{}", req.TalentId),
    )
    .map_err(|e| e.to_string())?;
    Ok(RoverRogueTalentUnlockResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_rover_rogue_task_reward_take_request(
    state: &mut State,
    req: RoverRogueTaskRewardTakeRequest,
) -> Result<RoverRogueTaskRewardTakeResponse, String> {
    let mut dirty = false;
    let mut claimed = Vec::new();
    for &rid in &req.RewardIds {
        if rid <= 0
            || state
                .assets
                .reward_index
                .get_row("RoverRogueReward", i64::from(rid))
                .is_none()
        {
            continue;
        }
        let key = format!("rover_rogue:task:{}:{rid}", req.ActivityId);
        if state.player_components.progress.info.mark_claim(&key) {
            dirty = true;
            claimed.push(rid);
            let mut rctx = state.reward_context();
            reward::grant_table_reward(
                &mut rctx,
                "RoverRogueReward",
                i64::from(rid),
                false,
                true,
                1,
                &[],
                None,
            )
            .map_err(|e| e.to_string())?;
        }
    }
    if dirty {
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(RoverRogueTaskRewardTakeResponse {
        ErrorCode: Some(ErrorCode::Success),
        SuccessRewardIds: claimed,
    })
}

pub fn handle_rover_rogue_result_request(
    state: &mut State,
    req: RoverRogueResultRequest,
) -> Result<RoverRogueResultResponse, String> {
    let info = &mut state.player_components.progress.info;
    let active_inst = info.get_key_int("rover_rogue:inst") as i32;
    let inst_id = if req.InstId > 0 { req.InstId } else { active_inst };
    let raw_layer = info.get_key_int("rover_rogue:layer").max(0) as i32;
    let gain_loots: Vec<RoverRogueGainEntry> = info
        .dynamic
        .ints
        .iter()
        .filter_map(|e| {
            let inc_id = e.key.strip_prefix("rover_rogue:loot:")?.parse::<i32>().ok()?;
            let loot_id = i32::try_from(e.val).ok()?;
            if loot_id <= 0 {
                return None;
            }
            Some(RoverRogueGainEntry {
                ConfigId: loot_id,
                IncId: inc_id,
                ..Default::default()
            })
        })
        .collect();
    let max_layer = raw_layer.max(5);
    let grade = if raw_layer >= max_layer {
        RoverRogueGrade::RoverRogueGradeS
    } else if raw_layer >= 3 {
        RoverRogueGrade::RoverRogueGradeA
    } else {
        RoverRogueGrade::RoverRogueGradeB
    };
    let gain_count = gain_loots.len() as i32;
    let gain_loot_ids: Vec<i32> = gain_loots.iter().map(|g| g.ConfigId).collect();
    let grade_val = match grade {
        RoverRogueGrade::RoverRogueGradeB => 1,
        RoverRogueGrade::RoverRogueGradeA => 2,
        RoverRogueGrade::RoverRogueGradeS => 3,
        RoverRogueGrade::RoverRogueGradeSSS => 4,
    };
    let grade_key = format!("rover_rogue:grade:{inst_id}");
    if grade_val > info.get_key_int(&grade_key) {
        info.set_key_int(&grade_key, grade_val);
    }
    if inst_id > 0 && raw_layer > 0 {
        let _ = info.mark_claim(&format!("rover_rogue:clear:{inst_id}"));
    }
    info.set_key_int("rover_rogue:layer", 0);
    info.set_key_int("rover_rogue:inst", 0);
    state.dirty_saves.mark_progress_dirty();
    Ok(RoverRogueResultResponse {
        ErrorCode: Some(ErrorCode::Success),
        ResultInfo: Some(RoverRogueResultInfo {
            InstId: inst_id,
            Grade: Some(grade),
            CurLayer: raw_layer,
            MaxLayer: max_layer,
            GainCount: gain_count,
            RoomPassedCount: raw_layer,
            GainLootConfId: gain_loot_ids,
            GainLootInfo: gain_loots,
            ..Default::default()
        }),
    })
}

pub fn handle_rover_rogue_quit_request(
    state: &mut State,
    _req: RoverRogueQuitRequest,
) -> Result<RoverRogueQuitResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        "rover_rogue:layer",
        0,
    )
    .map_err(|e| e.to_string())?;
    Ok(RoverRogueQuitResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}
