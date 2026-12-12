use sonoro_gamesv_fs::basic_info::{DEFAULT_BACKGROUND_CARD_ID, normalize_birthday_mmdd};
use sonoro_gamesv_fs::file_util::serialize_zon;
use sonoro_gamesv_logic::coop_service::RoleShowRecord;
use sonoro_gamesv_logic::helpers::{client_compat, energy, pb_kv};
use sonoro_proto::enums::{ErrorCode, PlayerAttrKey, PlayerAttrType};
use sonoro_proto::pb::{
    BirthdayInfoUpdateNotify, BirthdayInitRequest, BirthdayInitResponse, BirthdayShowSetRequest,
    BirthdayShowSetResponse, ChangeCardRequest, ChangeCardResponse, ChangeHeadPhotoRequest,
    ChangeHeadPhotoResponse, ChangePlayerTitleRequest, ChangePlayerTitleResponse,
    DressPlayerTitleUpdateNotify, HeadIdUpdateNotify, ModifyNameRequest, ModifyNameResponse,
    ModifySignatureRequest, ModifySignatureResponse, NameModifyNotify, PlayerAttr,
    PlayerAttrNotify, PlayerAttrValueOneof, PlayerHeadDataRequest, PlayerHeadDataResponse,
    PlayerNameUpdateNotify, PlayerTitleInfo, PlayerTitleRequest, PlayerTitleResponse,
    ReadCardRequest, ReadCardResponse, RoleShowListUpdateRequest, RoleShowListUpdateResponse,
    SignatureUpdateNotify,
};

use super::State;

fn save_basic_info(state: &mut State) -> Result<(), String> {
    state.dirty_saves.mark_basic_dirty();
    Ok(())
}

fn build_role_show_records(state: &State) -> Vec<RoleShowRecord> {
    state
        .player_components
        .basic
        .info
        .role_show_list
        .iter()
        .filter_map(|&rid| {
            if rid <= 0 {
                return None;
            }
            let level = state
                .player_components
                .role
                .role_map
                .get(&rid)
                .map_or(1, |r| r.level.max(1));
            Some(RoleShowRecord {
                role_id: rid,
                level,
            })
        })
        .collect()
}

fn sync_coop_profile(state: &State) {
    let Some(coop) = state.coop_service.as_ref() else {
        return;
    };
    let info = &state.player_components.basic.info;
    let attrs = &info.attributes;
    let cur_card = if info.cur_card_id > 0 {
        info.cur_card_id
    } else {
        DEFAULT_BACKGROUND_CARD_ID
    };
    let birthday = normalize_birthday_mmdd(info.birthday);
    let role_show_list = build_role_show_records(state);
    let name = attrs.name.clone();
    let head_id = attrs.head_photo;
    let head_frame_id = attrs.head_frame;
    let signature = attrs.sign.clone();
    let sex = attrs.sex;
    let level = attrs.level;
    let origin_world_level = attrs.origin_world_level;
    let cur_world_level = attrs.cur_world_level;
    let display_birthday = info.display_birthday;
    let player_title_id = info.cur_player_title_id;
    let rsl_online = role_show_list.clone();

    coop.update_player_profile(state.player_id, |p| {
        p.name = name;
        p.level = level;
        p.origin_world_level = origin_world_level;
        p.cur_world_level = cur_world_level;
        p.head_id = head_id;
        p.head_frame_id = head_frame_id;
        p.signature = signature;
        p.sex = sex;
        p.cur_card = cur_card;
        p.card_show_list = vec![cur_card];
        p.role_show_list = rsl_online;
        p.birthday = birthday;
        p.display_birthday = display_birthday;
        p.player_title_id = player_title_id;
    });
    let _ = coop.sync_social_profile(&state.fs, state.player_id, info, role_show_list, None);
}

fn adjusted_modify_name_time() -> i64 {
    let client_cd = 72 * 60 * 60;
    let testing_cd = 5;
    (energy::now_seconds() - client_cd + testing_cd).max(0)
}

pub fn handle_player_head_data_request(
    state: &mut State,
    _req: PlayerHeadDataRequest,
) -> Result<PlayerHeadDataResponse, String> {
    let pre_4_0 = client_compat::is_player_pre_4_0(state.player_id);
    let ids = state
        .assets
        .tables
        .player_head_re
        .items
        .iter()
        .filter(|h| !pre_4_0 || !client_compat::is_v4_only_player_head(h.Id))
        .map(|h| h.Id)
        .collect();
    Ok(PlayerHeadDataResponse {
        PlayerHeadDataIds: ids,
    })
}

pub fn handle_player_title_request(
    state: &mut State,
    _req: PlayerTitleRequest,
) -> Result<PlayerTitleResponse, String> {
    let pre_4_0 = client_compat::is_player_pre_4_0(state.player_id);
    let unlock_time = energy::now_seconds();
    let infos = state
        .assets
        .tables
        .player_title
        .items
        .iter()
        .filter(|title| !pre_4_0 || !client_compat::is_v4_only_player_title(title.Id))
        .map(|title| PlayerTitleInfo {
            PlayerTitleId: title.Id,
            IsUnlock: true,
            UnlockTime: unlock_time,
            ..Default::default()
        })
        .collect();
    Ok(PlayerTitleResponse {
        PlayerTitleInfo: infos,
        PlayerTitleLimitInfos: Vec::new(),
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_role_show_list_update_request(
    state: &mut State,
    req: RoleShowListUpdateRequest,
) -> Result<RoleShowListUpdateResponse, String> {
    let mut role_ids = Vec::with_capacity(3);
    for role_id in req.RoleList {
        if role_ids.len() == 3 {
            break;
        }
        if !state.player_components.role.role_map.contains_key(&role_id) {
            continue;
        }
        if !role_ids.contains(&role_id) {
            role_ids.push(role_id);
        }
    }
    state.player_components.basic.info.role_show_list = role_ids;
    save_basic_info(state)?;
    sync_coop_profile(state);
    Ok(RoleShowListUpdateResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_change_card_request(
    state: &mut State,
    req: ChangeCardRequest,
) -> Result<ChangeCardResponse, String> {
    if state
        .assets
        .tables
        .background_card
        .get_data_by_id(&req.CardId)
        .is_some()
    {
        state.player_components.basic.info.cur_card_id = req.CardId;
        save_basic_info(state)?;
        sync_coop_profile(state);
    }
    Ok(ChangeCardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_read_card_request(
    state: &mut State,
    req: ReadCardRequest,
) -> Result<ReadCardResponse, String> {
    let key = format!("profile:read_card:{}", req.CardId);
    pb_kv::persist_claim(&mut state.dirty_saves, &mut state.player_components.progress, &key)
        .map_err(|e| e.to_string())?;
    Ok(ReadCardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_change_player_title_request(
    state: &mut State,
    req: ChangePlayerTitleRequest,
) -> Result<ChangePlayerTitleResponse, String> {
    if req.PlayerTitleId == 0
        || state
            .assets
            .tables
            .player_title
            .get_data_by_id(&req.PlayerTitleId)
            .is_some()
    {
        state.player_components.basic.info.cur_player_title_id = req.PlayerTitleId;
        save_basic_info(state)?;
        sync_coop_profile(state);
        let _ = state.conn.push_msg(
            DressPlayerTitleUpdateNotify::MSG_ID,
            &DressPlayerTitleUpdateNotify {
                PlayerTitleId: req.PlayerTitleId,
                PlayerTitleExtraParam: if req.PlayerTitleId == 0 { 0 } else { 1 },
            },
        );
        if let Some(coop) = state.coop_service.as_ref() {
            coop.notify_player_info_change(
                state.player_id,
                sonoro_proto::enums::WorldTeamPlayerChangeType::PlayerTitle,
                req.PlayerTitleId,
                "",
            );
        }
    }
    Ok(ChangePlayerTitleResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_modify_name_request(
    state: &mut State,
    req: ModifyNameRequest,
) -> Result<ModifyNameResponse, String> {
    let raw_name = String::from_utf8_lossy(&req.Name);
    let trimmed = raw_name.trim();
    if trimmed.is_empty() {
        return Ok(ModifyNameResponse {
            Name: state
                .player_components
                .basic
                .info
                .attributes
                .name
                .as_bytes()
                .to_vec(),
            ErrorCode: Some(ErrorCode::ErrRoleNameEmpty),
            ..Default::default()
        });
    }
    if trimmed.len() > 64 {
        return Ok(ModifyNameResponse {
            Name: state
                .player_components
                .basic
                .info
                .attributes
                .name
                .as_bytes()
                .to_vec(),
            ErrorCode: Some(ErrorCode::ErrRoleInvalidNameLength),
            ..Default::default()
        });
    }

    let last_modify = adjusted_modify_name_time();
    state.player_components.basic.info.attributes.name = trimmed.to_string();
    state.player_components.basic.info.last_modify_name_time = last_modify;
    save_basic_info(state)?;
    sync_coop_profile(state);

    let name_bytes = state
        .player_components
        .basic
        .info
        .attributes
        .name
        .as_bytes()
        .to_vec();
    let _ = state.conn.push_msg(
        PlayerNameUpdateNotify::MSG_ID,
        &PlayerNameUpdateNotify {
            Name: name_bytes.clone(),
            LastModifyNameTime: last_modify,
        },
    );
    let _ = state.conn.push_msg(
        NameModifyNotify::MSG_ID,
        &NameModifyNotify {
            LastModifyNameTime: last_modify,
            Name: name_bytes.clone(),
        },
    );
    if let Some(coop) = state.coop_service.as_ref() {
        coop.notify_player_info_change(
            state.player_id,
            sonoro_proto::enums::WorldTeamPlayerChangeType::Name,
            0,
            &state.player_components.basic.info.attributes.name,
        );
    }

    Ok(ModifyNameResponse {
        Name: name_bytes,
        ErrorCode: Some(ErrorCode::Success),
        LastModifyNameTime: last_modify,
        ModifyNameTime: Vec::new(),
    })
}

pub fn handle_change_head_photo_request(
    state: &mut State,
    req: ChangeHeadPhotoRequest,
) -> Result<ChangeHeadPhotoResponse, String> {
    if state
        .assets
        .tables
        .player_head_re
        .get_data_by_id(&req.HeadPhotoId)
        .is_some()
    {
        state.player_components.basic.info.attributes.head_photo = req.HeadPhotoId;
        save_basic_info(state)?;
        sync_coop_profile(state);
        let _ = state.conn.push_msg(
            HeadIdUpdateNotify::MSG_ID,
            &HeadIdUpdateNotify {
                HeadId: req.HeadPhotoId,
            },
        );
        if let Some(coop) = state.coop_service.as_ref() {
            coop.notify_player_info_change(
                state.player_id,
                sonoro_proto::enums::WorldTeamPlayerChangeType::Head,
                req.HeadPhotoId,
                "",
            );
        }
    }
    Ok(ChangeHeadPhotoResponse {
        HeadPhotoId: state.player_components.basic.info.attributes.head_photo,
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_modify_signature_request(
    state: &mut State,
    req: ModifySignatureRequest,
) -> Result<ModifySignatureResponse, String> {
    let raw_sig = String::from_utf8_lossy(&req.Signature);
    let trimmed = raw_sig.trim();
    if trimmed.len() > 128 {
        return Ok(ModifySignatureResponse {
            Signature: state
                .player_components
                .basic
                .info
                .attributes
                .sign
                .as_bytes()
                .to_vec(),
            ErrorCode: Some(ErrorCode::RequestParamError),
        });
    }

    state.player_components.basic.info.attributes.sign = trimmed.to_string();
    save_basic_info(state)?;
    sync_coop_profile(state);
    let sig_bytes = state
        .player_components
        .basic
        .info
        .attributes
        .sign
        .as_bytes()
        .to_vec();

    let _ = state.conn.push_msg(
        PlayerAttrNotify::MSG_ID,
        &PlayerAttrNotify {
            Attributes: vec![PlayerAttr {
                Key: Some(PlayerAttrKey::Sign),
                ValueType: Some(PlayerAttrType::String),
                Value: Some(PlayerAttrValueOneof::StringValue(sig_bytes.clone())),
            }],
        },
    );
    let _ = state.conn.push_msg(
        SignatureUpdateNotify::MSG_ID,
        &SignatureUpdateNotify {
            Signature: sig_bytes.clone(),
        },
    );
    if let Some(coop) = state.coop_service.as_ref() {
        coop.notify_player_info_change(
            state.player_id,
            sonoro_proto::enums::WorldTeamPlayerChangeType::Signature,
            0,
            &state.player_components.basic.info.attributes.sign,
        );
    }

    Ok(ModifySignatureResponse {
        Signature: sig_bytes,
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_birthday_init_request(
    state: &mut State,
    req: BirthdayInitRequest,
) -> Result<BirthdayInitResponse, String> {
    if req.Birthday > 0 {
        let normalized = normalize_birthday_mmdd(req.Birthday);
        if normalized <= 0 {
            return Ok(BirthdayInitResponse {
                ErrorCode: Some(ErrorCode::RequestParamError),
            });
        }
        state.player_components.basic.info.birthday = normalized;
        state.player_components.basic.info.display_birthday = true;
        save_basic_info(state)?;
        sync_coop_profile(state);
        let reward_year = state
            .player_components
            .progress
            .info
            .get_key_int("birthday:reward_year")
            .max(0) as i32;
        let _ = state.conn.push_msg(
            BirthdayInfoUpdateNotify::MSG_ID,
            &BirthdayInfoUpdateNotify {
                BirthDayReset: true,
                RecentRewardTime: reward_year,
                Roles: Vec::new(),
            },
        );
    }
    Ok(BirthdayInitResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_birthday_show_set_request(
    state: &mut State,
    req: BirthdayShowSetRequest,
) -> Result<BirthdayShowSetResponse, String> {
    state.player_components.basic.info.display_birthday = req.DisPlay;
    save_basic_info(state)?;
    sync_coop_profile(state);
    Ok(BirthdayShowSetResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}
