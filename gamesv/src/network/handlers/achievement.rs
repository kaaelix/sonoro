use std::collections::BTreeMap;

use sonoro_gamesv_fs::progress_info::ProgressInfo;
use sonoro_gamesv_logic::helpers::{achievement, client_compat, craft};
use sonoro_proto::enums::ErrorCode;
use sonoro_proto::pb::{
    AchievementEntry, AchievementFinishRequest, AchievementFinishResponse, AchievementGroupEntry,
    AchievementGroupInfo, AchievementGroupProgressNotify, AchievementInfoRequest,
    AchievementInfoResponse, AchievementProgress, AchievementProgressNotify,
    AchievementReceiveRequest, AchievementReceiveResponse, MulAchievementReceiveRequest,
    MulAchievementReceiveResponse, UpdateAchievementInfoRequest, UpdateAchievementInfoResponse,
};

use super::State;

pub fn sync_and_notify_achievements(state: &mut State) -> Result<(), String> {
    let now_ts = achievement::now_u32();
    let res = achievement::sync_player_achievements(
        &state.assets,
        &mut state.player_components.progress.info,
        &state.player_components.role,
        &state.player_components.echo,
        state.player_id,
        now_ts,
    );
    if res.dirty {
        state
            .player_components
            .progress
            .save(&state.fs)
            .map_err(|e| e.to_string())?;
        achievement::push_sync_notifications(
            &state.assets,
            &state.player_components.progress.info,
            &mut state.conn,
            state.player_id,
            &res,
        );
    }
    Ok(())
}

pub fn handle_achievement_info_request(
    state: &mut State,
    _req: AchievementInfoRequest,
) -> Result<AchievementInfoResponse, String> {
    let now_ts = achievement::now_u32();
    let res = achievement::sync_player_achievements(
        &state.assets,
        &mut state.player_components.progress.info,
        &state.player_components.role,
        &state.player_components.echo,
        state.player_id,
        now_ts,
    );
    if res.dirty {
        state
            .player_components
            .progress
            .save(&state.fs)
            .map_err(|e| e.to_string())?;
    }

    let pre_4_0 = client_compat::is_player_pre_4_0(state.player_id);
    let mut groups = Vec::new();
    let progress = &state.player_components.progress.info;
    for grp in &state.assets.tables.achievement_group.items {
        if !grp.Enable {
            continue;
        }
        let mut entries = Vec::new();
        let mut all_finished = true;
        let mut has_any = false;
        let mut max_finish_time = 0u32;
        for ach in &state.assets.tables.achievement.items {
            if ach.GroupId != grp.Id {
                continue;
            }
            if pre_4_0 && client_compat::is_v4_only_achievement(ach.Id) {
                continue;
            }
            has_any = true;
            if let Some(rec) = progress
                .achievement
                .entries
                .iter()
                .find(|r| r.id == ach.Id)
            {
                entries.push(achievement::entry_to_pb(rec));
                if rec.finish_time > 0 {
                    max_finish_time = max_finish_time.max(rec.finish_time);
                } else {
                    all_finished = false;
                }
            } else {
                all_finished = false;
                entries.push(AchievementEntry {
                    Id: ach.Id,
                    FinishTime: 0,
                    IsReceive: false,
                    Progress: Some(AchievementProgress {
                        CurProgress: 0,
                        TotalProgress: 1,
                    }),
                });
            }
        }
        if !has_any {
            continue;
        }
        let group_done = all_finished;
        let group_received = progress.achievement.claimed_groups.contains(&grp.Id);
        groups.push(AchievementGroupInfo {
            AchievementGroupEntry: Some(AchievementGroupEntry {
                Id: grp.Id,
                FinishTime: if group_done { max_finish_time.max(1) } else { 0 },
                IsReceive: group_received,
            }),
            AchievementEntryList: entries,
        });
    }

    let (finish_count, star_count) = achievement::compute_totals(
        &state.assets,
        &state.player_components.progress.info,
        pre_4_0,
    );
    Ok(AchievementInfoResponse {
        AchievementGroupInfoList: groups,
        AchievementFinishedStar: star_count,
        FinishedAchievementNum: finish_count,
    })
}

pub fn handle_update_achievement_info_request(
    state: &mut State,
    _req: UpdateAchievementInfoRequest,
) -> Result<UpdateAchievementInfoResponse, String> {
    sync_and_notify_achievements(state)?;
    let pre_4_0 = client_compat::is_player_pre_4_0(state.player_id);
    let list = state
        .player_components
        .progress
        .info
        .achievement
        .entries
        .iter()
        .filter(|r| !(pre_4_0 && client_compat::is_v4_only_achievement(r.id)))
        .map(achievement::entry_to_pb)
        .collect();
    Ok(UpdateAchievementInfoResponse {
        ErrorCode: Some(ErrorCode::Success),
        AchievementEntryList: list,
    })
}

pub fn handle_achievement_finish_request(
    state: &mut State,
    req: AchievementFinishRequest,
) -> Result<AchievementFinishResponse, String> {
    let pre_4_0 = client_compat::is_player_pre_4_0(state.player_id);
    let Some(cfg) = state
        .assets
        .tables
        .achievement
        .get_data_by_id(&req.Id)
        .map(|c| c.into_owned())
    else {
        return Ok(AchievementFinishResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
        });
    };
    if !cfg.ClientTrigger || (pre_4_0 && client_compat::is_v4_only_achievement(req.Id)) {
        return Ok(AchievementFinishResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
        });
    }
    let now_u32 = achievement::now_u32();
    if achievement::unlock_achievement_and_notify(
        &state.assets,
        &mut state.player_components.progress.info,
        &mut state.conn,
        state.player_id,
        req.Id,
        now_u32,
    ) {
        state
            .player_components
            .progress
            .save(&state.fs)
            .map_err(|e| e.to_string())?;
    }
    Ok(AchievementFinishResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

fn claim_single_achievement(
    state: &mut State,
    id: i32,
    is_group: bool,
    out_items: &mut BTreeMap<i32, i32>,
) -> Result<bool, String> {
    let pre_4_0 = client_compat::is_player_pre_4_0(state.player_id);
    if is_group {
        let Some(grp) = state
            .assets
            .tables
            .achievement_group
            .get_data_by_id(&id)
            .map(|c| c.into_owned())
        else {
            return Ok(false);
        };
        if !grp.Enable || grp.DropId <= 0 {
            return Ok(false);
        }
        if state
            .player_components
            .progress
            .info
            .achievement
            .claimed_groups
            .contains(&id)
        {
            return Ok(false);
        }
        let Some(grp_time) = achievement::group_completion_time(
            &state.assets,
            &state.player_components.progress.info,
            id,
            pre_4_0,
        ) else {
            return Ok(false);
        };
        ProgressInfo::append_unique_id(
            &mut state.player_components.progress.info.achievement.claimed_groups,
            id,
        );
        let mut cctx = state.craft_context();
        craft::grant_drop_and_collect_items(&mut cctx, grp.DropId, 3, 20, 19101, out_items)
            .map_err(|e| e.to_string())?;
        let _ = state.conn.push_msg(
            AchievementGroupProgressNotify::MSG_ID,
            &AchievementGroupProgressNotify {
                AchievementGroupEntry: Some(AchievementGroupEntry {
                    Id: id,
                    FinishTime: grp_time,
                    IsReceive: true,
                }),
            },
        );
        return Ok(true);
    }

    if pre_4_0 && client_compat::is_v4_only_achievement(id) {
        return Ok(false);
    }
    let Some(cfg) = state
        .assets
        .tables
        .achievement
        .get_data_by_id(&id)
        .map(|c| c.into_owned())
    else {
        return Ok(false);
    };
    let entry_pb = {
        let Some(rec) = state
            .player_components
            .progress
            .info
            .find_achievement_mut(id)
        else {
            return Ok(false);
        };
        if rec.finish_time == 0 || rec.received {
            return Ok(false);
        }
        rec.received = true;
        achievement::entry_to_pb(rec)
    };
    let drop_id = achievement::resolve_achievement_drop_id(&state.assets, &cfg);
    let fallback_astrite = achievement::fallback_astrite_for_level(cfg.Level);
    let mut cctx = state.craft_context();
    craft::grant_drop_and_collect_items(
        &mut cctx,
        drop_id,
        3,
        fallback_astrite,
        19100,
        out_items,
    )
    .map_err(|e| e.to_string())?;
    let _ = state.conn.push_msg(
        AchievementProgressNotify::MSG_ID,
        &AchievementProgressNotify {
            AchievementEntry: Some(entry_pb),
        },
    );
    Ok(true)
}

pub fn handle_achievement_receive_request(
    state: &mut State,
    req: AchievementReceiveRequest,
) -> Result<AchievementReceiveResponse, String> {
    let mut out_items = BTreeMap::new();
    if !claim_single_achievement(state, req.Id, req.IsGroupId, &mut out_items)? {
        return Ok(AchievementReceiveResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
            ..Default::default()
        });
    }
    state
        .player_components
        .progress
        .save(&state.fs)
        .map_err(|e| e.to_string())?;
    Ok(AchievementReceiveResponse {
        ErrorCode: Some(ErrorCode::Success),
        ItemMap: out_items,
        ..Default::default()
    })
}

pub fn handle_mul_achievement_receive_request(
    state: &mut State,
    req: MulAchievementReceiveRequest,
) -> Result<MulAchievementReceiveResponse, String> {
    let mut out_items = BTreeMap::new();
    let mut claimed_ids = Vec::new();
    let mut claimed_groups = Vec::new();
    let mut changed = false;

    for aid in req.AchievementIds {
        if claim_single_achievement(state, aid, false, &mut out_items)? {
            claimed_ids.push(aid);
            changed = true;
        }
    }
    for gid in req.AchievementGroupIds {
        if claim_single_achievement(state, gid, true, &mut out_items)? {
            claimed_groups.push(gid);
            changed = true;
        }
    }
    if changed {
        state
            .player_components
            .progress
            .save(&state.fs)
            .map_err(|e| e.to_string())?;
    }

    Ok(MulAchievementReceiveResponse {
        AchievementIds: claimed_ids,
        ErrorCode: Some(ErrorCode::Success),
        AchievementGroupIds: claimed_groups,
    })
}
