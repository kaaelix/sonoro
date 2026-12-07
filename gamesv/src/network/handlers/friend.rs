use sonoro_gamesv_fs::basic_info::{DEFAULT_BACKGROUND_CARD_ID, normalize_birthday_mmdd};
use sonoro_gamesv_logic::coop_service::CoopService;
use sonoro_proto::enums::ErrorCode;
use sonoro_proto::pb::{
    BlockListRequest, BlockListResponse, BlockPlayerRequest, BlockPlayerResponse, FriendAllRequest,
    FriendAllResponse, FriendApply, FriendApplyDeletedNotify, FriendApplyHandleRequest,
    FriendApplyHandleResponse, FriendApplySendRequest, FriendApplySendResponse,
    FriendDeleteRequest, FriendDeleteResponse, FriendInfo, FriendRecentlyTeamRequest,
    FriendRecentlyTeamResponse, FriendRemarkRequest, FriendRemarkResponse,
    PlayerBasicInfoGetRequest, PlayerBasicInfoGetResponse, PlayerDetails, RecentlyTeamInfo,
    ReportPlayerRequest, ReportPlayerResponse, RoleShowEntry, UnblockPlayerRequest,
    UnblockPlayerResponse,
};

use super::State;

fn resolve_player_details(state: &State, target_id: i32) -> Option<PlayerDetails> {
    if target_id <= 0 {
        return None;
    }
    if target_id == state.player_id {
        let info = &state.player_components.basic.info;
        let attrs = &info.attributes;
        let cur_card = if info.cur_card_id > 0 {
            info.cur_card_id
        } else {
            DEFAULT_BACKGROUND_CARD_ID
        };
        let role_show_list = info
            .role_show_list
            .iter()
            .filter_map(|&rid| {
                if rid <= 0 {
                    return None;
                }
                let lv = state
                    .player_components
                    .role
                    .role_map
                    .get(&rid)
                    .map_or(1, |r| r.level.max(1));
                Some(RoleShowEntry {
                    RoleId: rid,
                    Level: lv,
                })
            })
            .collect();
        let name_bytes = if attrs.name.is_empty() {
            format!("Rover {target_id}").into_bytes()
        } else {
            attrs.name.as_bytes().to_vec()
        };
        return Some(PlayerDetails {
            PlayerId: target_id,
            Name: name_bytes,
            Level: attrs.level.max(1),
            OriginWorldLevel: attrs.origin_world_level,
            CurWorldLevel: attrs.cur_world_level,
            HeadId: attrs.head_photo,
            HeadFrameId: attrs.head_frame,
            Signature: attrs.sign.as_bytes().to_vec(),
            IsOnline: true,
            IsCanLobbyOnline: state.coop_service.is_some(),
            TeamMemberCount: state
                .coop_service
                .as_ref()
                .map_or(1, |c| c.count_room_members(state.player_id).max(1)),
            Birthday: normalize_birthday_mmdd(info.birthday),
            RoleShowList: role_show_list,
            CardShowList: vec![cur_card],
            CurCard: cur_card,
            DisplayBirthday: info.display_birthday,
            CrossPlayEnabled: true,
            PlayerTitleId: info.cur_player_title_id,
            CurPlayerTitleId: i32::from(info.cur_player_title_id > 0),
            Sex: attrs.sex,
            ..Default::default()
        });
    }
    if let Some(coop) = state.coop_service.as_ref() {
        return coop.resolve_player_details(&state.fs, target_id);
    }
    CoopService::resolve_offline_details(&state.fs, target_id)
}

pub fn handle_friend_all_request(
    state: &mut State,
    _req: FriendAllRequest,
) -> Result<FriendAllResponse, String> {
    let rec = CoopService::load_social(&state.fs, state.player_id).unwrap_or_default();
    let friends = rec
        .friends
        .iter()
        .filter_map(|f| {
            let info = resolve_player_details(state, f.id)?;
            Some(FriendInfo {
                Info: Some(info),
                Remark: f.remark.as_bytes().to_vec(),
            })
        })
        .collect();
    let applies = rec
        .pending_applies
        .iter()
        .filter_map(|&from_id| {
            let info = resolve_player_details(state, from_id)?;
            let created_time = rec
                .pending_apply_times
                .iter()
                .find(|t| t.id == from_id)
                .map_or(1, |t| t.created_time.max(1));
            Some(FriendApply {
                Info: Some(info),
                CreatedTime: created_time,
            })
        })
        .collect();

    Ok(FriendAllResponse {
        FriendInfoList: friends,
        FriendApplyList: applies,
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_player_basic_info_get_request(
    state: &mut State,
    req: PlayerBasicInfoGetRequest,
) -> Result<PlayerBasicInfoGetResponse, String> {
    if req.Id == state.player_id {
        return Ok(PlayerBasicInfoGetResponse {
            Info: None,
            ErrorCode: Some(ErrorCode::ErrCanNotGetSelfBasicInfo),
        });
    }
    if req.Id <= 0 {
        return Ok(PlayerBasicInfoGetResponse {
            Info: None,
            ErrorCode: Some(ErrorCode::InvalidUserId),
        });
    }
    let Some(info) = resolve_player_details(state, req.Id) else {
        return Ok(PlayerBasicInfoGetResponse {
            Info: None,
            ErrorCode: Some(ErrorCode::InvalidUserId),
        });
    };
    Ok(PlayerBasicInfoGetResponse {
        Info: Some(info),
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_friend_apply_send_request(
    state: &mut State,
    req: FriendApplySendRequest,
) -> Result<FriendApplySendResponse, String> {
    let Some(coop) = state.coop_service.as_ref() else {
        return Ok(FriendApplySendResponse {
            ErrorCode: Some(ErrorCode::InternalError),
        });
    };
    let err = coop
        .send_friend_apply(&state.fs, state.player_id, req.Id)
        .map_err(|e| e.to_string())?;
    Ok(FriendApplySendResponse {
        ErrorCode: Some(err),
    })
}

pub fn handle_friend_apply_handle_request(
    state: &mut State,
    req: FriendApplyHandleRequest,
) -> Result<FriendApplyHandleResponse, String> {
    let Some(coop) = state.coop_service.as_ref() else {
        return Ok(FriendApplyHandleResponse {
            ErrorCode: Some(ErrorCode::InternalError),
            ..Default::default()
        });
    };
    let accept = req
        .Operator
        .is_none_or(|op| op == sonoro_proto::enums::FriendApplyOperator::Approve);
    let mut handled = std::collections::BTreeMap::new();
    for from_id in req.Ids {
        let code = match coop.handle_friend_apply(&state.fs, state.player_id, from_id, accept) {
            Ok(()) => ErrorCode::Success,
            Err(_) => ErrorCode::InternalError,
        };
        handled.insert(from_id, code);
        let _ = state.conn.push_msg(
            FriendApplyDeletedNotify::MSG_ID,
            &FriendApplyDeletedNotify { Id: from_id },
        );
    }
    Ok(FriendApplyHandleResponse {
        ErrorCode: Some(ErrorCode::Success),
        HandledMap: handled,
    })
}

pub fn handle_friend_delete_request(
    state: &mut State,
    req: FriendDeleteRequest,
) -> Result<FriendDeleteResponse, String> {
    let Some(coop) = state.coop_service.as_ref() else {
        return Ok(FriendDeleteResponse {
            ErrorCode: Some(ErrorCode::InternalError),
        });
    };
    if req.Id == state.player_id || req.Id <= 0 {
        return Ok(FriendDeleteResponse {
            ErrorCode: Some(ErrorCode::ErrNotOnFriendList),
        });
    }
    let rec = CoopService::load_social(&state.fs, state.player_id).unwrap_or_default();
    if !rec.friends.iter().any(|f| f.id == req.Id) {
        return Ok(FriendDeleteResponse {
            ErrorCode: Some(ErrorCode::ErrNotOnFriendList),
        });
    }
    coop.delete_friend(&state.fs, state.player_id, req.Id)
        .map_err(|e| e.to_string())?;
    Ok(FriendDeleteResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_friend_remark_request(
    state: &mut State,
    req: FriendRemarkRequest,
) -> Result<FriendRemarkResponse, String> {
    let Some(coop) = state.coop_service.as_ref() else {
        return Ok(FriendRemarkResponse {
            ErrorCode: Some(ErrorCode::InternalError),
        });
    };
    let err = {
        let _guard = coop.social_lock();
        let mut rec = CoopService::load_social(&state.fs, state.player_id).unwrap_or_default();
        let remark = String::from_utf8_lossy(&req.Remark).into_owned();
        if let Some(friend) = rec.friends.iter_mut().find(|f| f.id == req.Id) {
            friend.remark = remark;
            let _ = CoopService::save_social(&state.fs, state.player_id, &rec);
            ErrorCode::Success
        } else {
            ErrorCode::RequestParamError
        }
    };
    Ok(FriendRemarkResponse {
        ErrorCode: Some(err),
    })
}

pub fn handle_friend_recently_team_request(
    state: &mut State,
    _req: FriendRecentlyTeamRequest,
) -> Result<FriendRecentlyTeamResponse, String> {
    let rec = CoopService::load_social(&state.fs, state.player_id).unwrap_or_default();
    let infos = rec
        .recent_teams
        .iter()
        .filter_map(|rt| {
            let info = resolve_player_details(state, rt.id)?;
            Some(RecentlyTeamInfo {
                Info: Some(info),
                TeamTime: rt.team_time,
            })
        })
        .collect();
    Ok(FriendRecentlyTeamResponse {
        Infos: infos,
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_block_player_request(
    state: &mut State,
    req: BlockPlayerRequest,
) -> Result<BlockPlayerResponse, String> {
    let Some(coop) = state.coop_service.as_ref() else {
        return Ok(BlockPlayerResponse {
            ErrorCode: Some(ErrorCode::InternalError),
            Info: None,
        });
    };
    if req.Id == state.player_id || req.Id <= 0 {
        return Ok(BlockPlayerResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
            Info: None,
        });
    }
    if !coop.is_online(req.Id) && !CoopService::player_exists_on_disk(&state.fs, req.Id) {
        return Ok(BlockPlayerResponse {
            ErrorCode: Some(ErrorCode::InvalidUserId),
            Info: None,
        });
    }
    coop.block_player_with_cleanup(&state.fs, state.player_id, req.Id, true)
        .map_err(|e| e.to_string())?;
    Ok(BlockPlayerResponse {
        ErrorCode: Some(ErrorCode::Success),
        Info: resolve_player_details(state, req.Id),
    })
}

pub fn handle_unblock_player_request(
    state: &mut State,
    req: UnblockPlayerRequest,
) -> Result<UnblockPlayerResponse, String> {
    let Some(coop) = state.coop_service.as_ref() else {
        return Ok(UnblockPlayerResponse {
            ErrorCode: Some(ErrorCode::InternalError),
        });
    };
    if req.Id == state.player_id || req.Id <= 0 {
        return Ok(UnblockPlayerResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
        });
    }
    coop.block_player_with_cleanup(&state.fs, state.player_id, req.Id, false)
        .map_err(|e| e.to_string())?;
    Ok(UnblockPlayerResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_block_list_request(
    state: &mut State,
    _req: BlockListRequest,
) -> Result<BlockListResponse, String> {
    let rec = CoopService::load_social(&state.fs, state.player_id).unwrap_or_default();
    let list = rec
        .blocked
        .iter()
        .filter_map(|&bid| resolve_player_details(state, bid))
        .collect();
    Ok(BlockListResponse {
        BlockList: list,
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_report_player_request(
    state: &mut State,
    req: ReportPlayerRequest,
) -> Result<ReportPlayerResponse, String> {
    if req.TargetPlayerId == state.player_id || req.TargetPlayerId <= 0 {
        return Ok(ReportPlayerResponse {
            ReportCount: 0,
            ErrorCode: Some(ErrorCode::RequestParamError),
        });
    }
    let key = format!("social:report:{}", req.TargetPlayerId);
    let cnt = state
        .player_components
        .progress
        .info
        .add_key_int(&key, 1);
    let _ = state.player_components.progress.save(&state.fs);
    tracing::info!(
        target: "social",
        "player {} reported {} (reason={}, source={})",
        state.player_id,
        req.TargetPlayerId,
        req.ReportReason,
        req.ReportSource
    );
    Ok(ReportPlayerResponse {
        ReportCount: cnt.clamp(0, i64::from(i32::MAX)) as i32,
        ErrorCode: Some(ErrorCode::Success),
    })
}
