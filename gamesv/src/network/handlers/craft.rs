use std::collections::BTreeMap;

use sonoro_gamesv_fs::progress_info::{IdRoleCount, ProgressInfo};
use sonoro_gamesv_logic::event_queue::EventQueue;
use sonoro_gamesv_logic::helpers::{client_compat, consume, craft, quest_engine};
use sonoro_gamesv_logic::sink::PushSink;
use sonoro_proto::enums::ErrorCode;
use sonoro_proto::pb::{
    BatchSynthesisItemRequest, BatchSynthesisItemResponse, CookFoodRequest, CookFoodResponse,
    CookFormulaRequest, CookFormulaResponse, CookingDataRequest, CookingDataResponse,
    CookingFormulaUpdateNotify, CookingInfo, CookingInfoUpdateNotify,
    ForgeFormulaUnlockRequest, ForgeFormulaUnlockResponse, ForgeInfoRequest, ForgeInfoResponse,
    ForgeItemInfoUpdateNotify, ForgeItemRequest, ForgeItemResponse, OneForgeConfig, OneForgeInfo,
    OneFormulaConfig, OneSynthesisConfig, OneSynthesisInfo, SingleFoodFormulaInfo,
    SingleProcessedFoodFormulaInfo,
    SynthesisFormulaUnlockRequest, SynthesisFormulaUnlockResponse, SynthesisInfoRequest,
    SynthesisInfoResponse, SynthesisInfoUpdateNotify, SynthesisItemRequest,
    SynthesisItemResponse, SynthesisLevelInfo, SynthesisLevelRewardRequest,
    SynthesisLevelRewardResponse, SynthesisLevelUpdateNotify,
};

use super::State;

pub fn handle_forge_info_request(
    state: &mut State,
    _req: ForgeInfoRequest,
) -> Result<ForgeInfoResponse, String> {
    let craft_state = &state.player_components.progress.info.craft;
    let mut list = Vec::new();
    let mut configs = Vec::with_capacity(state.assets.tables.forge_formula.items.len());
    for row in &state.assets.tables.forge_formula.items {
        configs.push(OneForgeConfig {
            Id: row.Id,
            ..Default::default()
        });
        let rec = ProgressInfo::find_id_role_count(&craft_state.forge_counts, row.Id);
        let unlocked = row.Unlock || craft_state.unlocked_forge.contains(&row.Id);
        if unlocked || rec.is_some() {
            list.push(OneForgeInfo {
                Id: row.Id,
                LastRoleId: rec.as_ref().map_or(0, |r| r.last_role_id),
                LimitForgeCount: rec.as_ref().map_or(0, |r| r.count),
                ..Default::default()
            });
        }
    }
    Ok(ForgeInfoResponse {
        ErrorCode: Some(ErrorCode::Success),
        ForgeInfoList: list,
        ForgeConfigs: configs,
        LimitRefreshTime: 0,
    })
}

pub fn handle_forge_formula_unlock_request(
    state: &mut State,
    req: ForgeFormulaUnlockRequest,
) -> Result<ForgeFormulaUnlockResponse, String> {
    let id = req.Id;
    let Some(row) = state
        .assets
        .tables
        .forge_formula
        .get_data_by_id(&id)
        .map(|r| r.into_owned())
    else {
        return Ok(ForgeFormulaUnlockResponse {
            Code: Some(ErrorCode::ErrForgeConfigNotFound),
            Id: id,
        });
    };
    if row.Unlock
        || state
            .player_components
            .progress
            .info
            .craft
            .unlocked_forge
            .contains(&id)
    {
        return Ok(ForgeFormulaUnlockResponse {
            Code: Some(ErrorCode::ErrForgeUnlocked),
            Id: id,
        });
    }
    if row.FormulaItemId > 0 {
        let costs = [consume::CostItem {
            id: row.FormulaItemId,
            count: 1,
        }];
        let paid = {
            let conn = &mut state.conn;
            let basic_comp = &mut state.player_components.basic;
            let inventory_comp = &mut state.player_components.inventory;
            consume::consume_costs(conn, Some(&mut state.dirty_saves), &state.fs, basic_comp, inventory_comp, &costs)
                .map_err(|e| e.to_string())?
        };
        if !paid {
            return Ok(ForgeFormulaUnlockResponse {
                Code: Some(ErrorCode::ErrItemNotEnough),
                Id: id,
            });
        }
    }
    ProgressInfo::append_unique_id(
        &mut state.player_components.progress.info.craft.unlocked_forge,
        id,
    );
    state.dirty_saves.mark_progress_dirty();
    Ok(ForgeFormulaUnlockResponse {
        Code: Some(ErrorCode::Success),
        Id: id,
    })
}

pub fn handle_forge_item_request(
    state: &mut State,
    events: &mut EventQueue,
    req: ForgeItemRequest,
) -> Result<ForgeItemResponse, String> {
    let count = req.Count;
    if count <= 0 {
        return Ok(ForgeItemResponse {
            Code: Some(ErrorCode::ErrItemCount),
            Id: req.Id,
            RoleId: req.RoleId,
            ..Default::default()
        });
    }
    let Some(row) = state
        .assets
        .tables
        .forge_formula
        .get_data_by_id(&req.Id)
        .map(|r| r.into_owned())
    else {
        return Ok(ForgeItemResponse {
            Code: Some(ErrorCode::ErrForgeConfigNotFound),
            Id: req.Id,
            RoleId: req.RoleId,
            ..Default::default()
        });
    };
    let unlocked = row.Unlock
        || state
            .player_components
            .progress
            .info
            .craft
            .unlocked_forge
            .contains(&row.Id);
    if !unlocked {
        return Ok(ForgeItemResponse {
            Code: Some(ErrorCode::ErrForgeLocked),
            Id: req.Id,
            RoleId: req.RoleId,
            ..Default::default()
        });
    }

    let Ok(costs) = craft::build_scaled_costs(&row.ConsumeItems, count) else {
        return Ok(ForgeItemResponse {
            Code: Some(ErrorCode::ErrItemCount),
            Id: req.Id,
            RoleId: req.RoleId,
            ..Default::default()
        });
    };

    let outcome = {
        let mut ctx = state.craft_context();
        craft::consume_and_grant(&mut ctx, &costs, row.ItemId, count, 2)
            .map_err(|e| e.to_string())?
    };
    if !outcome.ok {
        return Ok(ForgeItemResponse {
            Code: Some(outcome.err),
            Id: req.Id,
            RoleId: req.RoleId,
            ..Default::default()
        });
    }

    ProgressInfo::add_id_role_count(
        &mut state.player_components.progress.info.craft.forge_counts,
        row.Id,
        count,
        req.RoleId,
    );
    state.dirty_saves.mark_progress_dirty();
    {
        let mut qctx = state.quest_context(events);
        if let Err(err) = quest_engine::on_ui_action(&mut qctx, "Forging") {
            tracing::warn!("on_ui_action(Forging) error: {err}");
        }
    }

    let forge_cnt = ProgressInfo::find_id_role_count(
        &state.player_components.progress.info.craft.forge_counts,
        row.Id,
    )
    .map_or(count, |r| r.count);
    state.conn.push(
        ForgeItemInfoUpdateNotify::MSG_ID,
        &ForgeItemInfoUpdateNotify {
            ForgeInfoList: vec![OneForgeInfo {
                Id: row.Id,
                LastRoleId: req.RoleId,
                LimitForgeCount: forge_cnt,
                ..Default::default()
            }],
        },
    );

    Ok(ForgeItemResponse {
        Code: Some(ErrorCode::Success),
        Id: row.Id,
        RoleId: req.RoleId,
        ItemInfos: outcome.items,
        ..Default::default()
    })
}

fn build_synth_info_pb(id: i32, limit_count: i32, rec: Option<IdRoleCount>) -> OneSynthesisInfo {
    let cnt = rec.as_ref().map_or(0, |r| r.count);
    OneSynthesisInfo {
        Id: id,
        Count: cnt,
        LastRoleId: rec.map_or(0, |r| r.last_role_id),
        LimitCount: limit_count,
        LimitSynthesisCount: cnt,
        ..Default::default()
    }
}

pub fn handle_synthesis_info_request(
    state: &mut State,
    _req: SynthesisInfoRequest,
) -> Result<SynthesisInfoResponse, String> {
    let pre_4_0 = client_compat::is_player_pre_4_0(state.player_id);
    let craft_state = &state.player_components.progress.info.craft;
    let mut infos = Vec::new();
    let mut configs = Vec::with_capacity(state.assets.tables.synthesis_formula.items.len());
    for row in &state.assets.tables.synthesis_formula.items {
        if pre_4_0 && client_compat::is_v4_only_synthesis_formula(row.Id) {
            continue;
        }
        configs.push(OneSynthesisConfig {
            Id: row.Id,
            ..Default::default()
        });
        let rec = ProgressInfo::find_id_role_count(&craft_state.synth_counts, row.Id);
        let unlocked = row.Unlock || craft_state.unlocked_synth.contains(&row.Id);
        if unlocked || rec.is_some() {
            infos.push(build_synth_info_pb(row.Id, row.LimitCount, rec));
        }
    }
    Ok(SynthesisInfoResponse {
        LevelInfo: Some(SynthesisLevelInfo {
            Level: craft_state.synth_level,
            TotalProficiency: craft_state.synth_proficiency,
        }),
        SynthesisConfigs: configs,
        Code: Some(ErrorCode::Success),
        SynthesisInfoList: infos,
        LimitRefreshTime: 0,
    })
}

pub fn handle_synthesis_formula_unlock_request(
    state: &mut State,
    req: SynthesisFormulaUnlockRequest,
) -> Result<SynthesisFormulaUnlockResponse, String> {
    let id = req.Id;
    let Some(row) = state
        .assets
        .tables
        .synthesis_formula
        .get_data_by_id(&id)
        .map(|r| r.into_owned())
    else {
        return Ok(SynthesisFormulaUnlockResponse {
            Code: Some(ErrorCode::ErrSynthesisConfigNotFound),
            Id: id,
        });
    };
    if row.Unlock
        || state
            .player_components
            .progress
            .info
            .craft
            .unlocked_synth
            .contains(&id)
    {
        return Ok(SynthesisFormulaUnlockResponse {
            Code: Some(ErrorCode::ErrSynthesisUnlocked),
            Id: id,
        });
    }
    if row.FormulaItemId > 0 {
        let costs = [consume::CostItem {
            id: row.FormulaItemId,
            count: 1,
        }];
        let paid = {
            let conn = &mut state.conn;
            let basic_comp = &mut state.player_components.basic;
            let inventory_comp = &mut state.player_components.inventory;
            consume::consume_costs(conn, Some(&mut state.dirty_saves), &state.fs, basic_comp, inventory_comp, &costs)
                .map_err(|e| e.to_string())?
        };
        if !paid {
            return Ok(SynthesisFormulaUnlockResponse {
                Code: Some(ErrorCode::ErrItemNotEnough),
                Id: id,
            });
        }
    }
    ProgressInfo::append_unique_id(
        &mut state.player_components.progress.info.craft.unlocked_synth,
        id,
    );
    state.dirty_saves.mark_progress_dirty();
    Ok(SynthesisFormulaUnlockResponse {
        Code: Some(ErrorCode::Success),
        Id: id,
    })
}

pub fn handle_synthesis_item_request(
    state: &mut State,
    events: &mut EventQueue,
    req: SynthesisItemRequest,
) -> Result<SynthesisItemResponse, String> {
    let count = req.Count;
    if count <= 0 {
        return Ok(SynthesisItemResponse {
            Code: Some(ErrorCode::ErrItemCount),
            Id: req.Id,
            RoleId: req.RoleId,
            ..Default::default()
        });
    }
    let Some(row) = state
        .assets
        .tables
        .synthesis_formula
        .get_data_by_id(&req.Id)
        .map(|r| r.into_owned())
    else {
        return Ok(SynthesisItemResponse {
            Code: Some(ErrorCode::ErrSynthesisConfigNotFound),
            Id: req.Id,
            RoleId: req.RoleId,
            ..Default::default()
        });
    };
    let unlocked = row.Unlock
        || state
            .player_components
            .progress
            .info
            .craft
            .unlocked_synth
            .contains(&row.Id);
    if !unlocked {
        return Ok(SynthesisItemResponse {
            Code: Some(ErrorCode::ErrSynthesisLocked),
            Id: req.Id,
            RoleId: req.RoleId,
            ..Default::default()
        });
    }
    let prev_cnt = ProgressInfo::find_id_role_count(
        &state.player_components.progress.info.craft.synth_counts,
        row.Id,
    )
    .map_or(0, |r| r.count);
    if row.LimitCount > 0 && prev_cnt.saturating_add(count) > row.LimitCount {
        return Ok(SynthesisItemResponse {
            Code: Some(ErrorCode::ErrSynthesisCountLimit),
            Id: req.Id,
            RoleId: req.RoleId,
            ..Default::default()
        });
    }

    let Ok(costs) = craft::build_scaled_costs(&row.ConsumeItems, count) else {
        return Ok(SynthesisItemResponse {
            Code: Some(ErrorCode::ErrItemCount),
            Id: req.Id,
            RoleId: req.RoleId,
            ..Default::default()
        });
    };

    let outcome = {
        let mut ctx = state.craft_context();
        craft::consume_and_grant(&mut ctx, &costs, row.ItemId, count, 2)
            .map_err(|e| e.to_string())?
    };
    if !outcome.ok {
        return Ok(SynthesisItemResponse {
            Code: Some(outcome.err),
            Id: req.Id,
            RoleId: req.RoleId,
            ..Default::default()
        });
    }

    let prof_left = if row.MaxProficiencyCount > 0 {
        (row.MaxProficiencyCount - prev_cnt).max(0)
    } else {
        count
    };
    let prof_cnt = count.min(prof_left);
    let prof_gain = if row.Proficiency > 0 && prof_cnt > 0 {
        row.Proficiency * prof_cnt
    } else {
        0
    };
    let level_rows: Vec<(i32, i32)> = state
        .assets
        .tables
        .synthesis_level
        .items
        .iter()
        .map(|r| (r.Id, r.Completeness))
        .collect();
    let (leveled, synth_level, synth_proficiency) = {
        let craft_state = &mut state.player_components.progress.info.craft;
        ProgressInfo::add_id_role_count(&mut craft_state.synth_counts, row.Id, count, req.RoleId);
        let leveled = craft::add_proficiency_and_update_level(
            &mut craft_state.synth_level,
            &mut craft_state.synth_proficiency,
            prof_gain,
            level_rows,
        );
        (leveled, craft_state.synth_level, craft_state.synth_proficiency)
    };
    state.dirty_saves.mark_progress_dirty();
    {
        let mut qctx = state.quest_context(events);
        if let Err(err) = quest_engine::on_ui_action(&mut qctx, "Synthetic") {
            tracing::warn!("on_ui_action(Synthetic) error: {err}");
        }
    }

    if prof_gain > 0 || leveled {
        state.conn.push(
            SynthesisLevelUpdateNotify::MSG_ID,
            &SynthesisLevelUpdateNotify {
                LevelInfo: Some(SynthesisLevelInfo {
                    Level: synth_level,
                    TotalProficiency: synth_proficiency,
                }),
            },
        );
    }
    let rec = ProgressInfo::find_id_role_count(
        &state.player_components.progress.info.craft.synth_counts,
        row.Id,
    );
    state.conn.push(
        SynthesisInfoUpdateNotify::MSG_ID,
        &SynthesisInfoUpdateNotify {
            HideSynthesisIdList: Vec::new(),
            SynthesisInfoList: vec![build_synth_info_pb(row.Id, row.LimitCount, rec)],
        },
    );

    Ok(SynthesisItemResponse {
        Code: Some(ErrorCode::Success),
        Id: row.Id,
        RoleId: req.RoleId,
        ItemInfos: outcome.items,
        ..Default::default()
    })
}

fn is_valid_craft_item_id(state: &State, id: i32) -> bool {
    id > 0
        && ((2..=6).contains(&id)
            || state.assets.tables.item_info.get_data_by_id(&id).is_some())
}

pub fn handle_batch_synthesis_item_request(
    state: &mut State,
    req: BatchSynthesisItemRequest,
) -> Result<BatchSynthesisItemResponse, String> {
    let pre_4_0 = client_compat::is_player_pre_4_0(state.player_id);
    let mut out_items = BTreeMap::new();
    let mut any_changed = false;
    let mut leveled = false;
    let mut first_err: Option<ErrorCode> = None;
    let mut updated_synth_ids: Vec<i32> = Vec::new();
    let level_rows: Vec<(i32, i32)> = state
        .assets
        .tables
        .synthesis_level
        .items
        .iter()
        .map(|r| (r.Id, r.Completeness))
        .collect();

    for batch_entry in &req.BatchItems {
        if batch_entry.Id <= 0 || batch_entry.Count <= 0 {
            first_err.get_or_insert(ErrorCode::ErrItemCount);
            continue;
        }

        // Client BatchSynthesisItemRequest sends target output ItemId in BatchItem.Id
        // along with client-computed CostItems (including multi-tier purification chains
        // or supply-box substitutions for items that may not even have a SynthesisFormula).
        // Fall back to treating BatchItem.Id as SynthesisFormula.Id when CostItems is empty.
        let formula_by_item = state
            .assets
            .tables
            .synthesis_formula
            .items
            .iter()
            .filter(|r| {
                !(pre_4_0 && client_compat::is_v4_only_synthesis_formula(r.Id))
                    && r.ItemId == batch_entry.Id
            })
            .max_by_key(|r| (r.FormulaType == 3, r.Unlock))
            .cloned();

        let (row_opt, target_item_id) = if let Some(row) = formula_by_item {
            (Some(row), batch_entry.Id)
        } else if !batch_entry.CostItems.is_empty() && is_valid_craft_item_id(state, batch_entry.Id) {
            (None, batch_entry.Id)
        } else if batch_entry.CostItems.is_empty()
            && let Some(row) = state
                .assets
                .tables
                .synthesis_formula
                .get_data_by_id(&batch_entry.Id)
                .map(|r| r.into_owned())
                .filter(|r| !(pre_4_0 && client_compat::is_v4_only_synthesis_formula(r.Id)))
        {
            let tid = row.ItemId;
            (Some(row), tid)
        } else {
            first_err.get_or_insert(ErrorCode::ErrSynthesisConfigNotFound);
            continue;
        };

        if !is_valid_craft_item_id(state, target_item_id) {
            first_err.get_or_insert(ErrorCode::RequestParamError);
            continue;
        }

        let prev_cnt = if let Some(ref row) = row_opt {
            let unlocked = row.Unlock
                || state
                    .player_components
                    .progress
                    .info
                    .craft
                    .unlocked_synth
                    .contains(&row.Id);
            if !unlocked {
                first_err.get_or_insert(ErrorCode::ErrSynthesisLocked);
                continue;
            }
            let prev = ProgressInfo::find_id_role_count(
                &state.player_components.progress.info.craft.synth_counts,
                row.Id,
            )
            .map_or(0, |r| r.count);
            if row.LimitCount > 0 && prev.saturating_add(batch_entry.Count) > row.LimitCount {
                first_err.get_or_insert(ErrorCode::ErrSynthesisCountLimit);
                continue;
            }
            prev
        } else {
            let Some(target_cfg) = state
                .assets
                .tables
                .item_info
                .get_data_by_id(&target_item_id)
            else {
                first_err.get_or_insert(ErrorCode::ErrSynthesisConfigNotFound);
                continue;
            };
            if target_cfg.MainTypeId != 4 || !target_cfg.ShowTypes.contains(&22) {
                first_err.get_or_insert(ErrorCode::ErrSynthesisConfigNotFound);
                continue;
            }
            0
        };

        let Some(target_cfg) = state
            .assets
            .tables
            .item_info
            .get_data_by_id(&target_item_id)
            .map(|r| r.into_owned())
        else {
            first_err.get_or_insert(ErrorCode::ErrSynthesisConfigNotFound);
            continue;
        };

        let costs = if let Some(ref row) = row_opt {
            if batch_entry
                .CostItems
                .iter()
                .any(|ci| ci.ItemId == target_item_id)
            {
                first_err.get_or_insert(ErrorCode::RequestParamError);
                continue;
            }
            let Ok(expected) = craft::build_scaled_costs(&row.ConsumeItems, batch_entry.Count)
            else {
                first_err.get_or_insert(ErrorCode::ErrItemCount);
                continue;
            };
            expected
        } else if !batch_entry.CostItems.is_empty() {
            if target_cfg.MainTypeId != 4 || !target_cfg.ShowTypes.contains(&22) {
                first_err.get_or_insert(ErrorCode::ErrSynthesisConfigNotFound);
                continue;
            }
            let mut merged: BTreeMap<i32, i32> = BTreeMap::new();
            let mut invalid_cost = false;
            for ci in &batch_entry.CostItems {
                if !is_valid_craft_item_id(state, ci.ItemId)
                    || ci.ItemNum <= 0
                    || ci.ItemId == target_item_id
                {
                    invalid_cost = true;
                    break;
                }
                let next = merged
                    .get(&ci.ItemId)
                    .copied()
                    .unwrap_or(0)
                    .checked_add(ci.ItemNum);
                let Some(val) = next else {
                    invalid_cost = true;
                    break;
                };
                merged.insert(ci.ItemId, val);
            }
            if invalid_cost || merged.is_empty() {
                first_err.get_or_insert(ErrorCode::RequestParamError);
                continue;
            }
            let mut total_supply = 0i32;
            let mut valid_supply = true;
            for (&id, &num) in &merged {
                let Some(ci_cfg) = state.assets.tables.item_info.get_data_by_id(&id) else {
                    valid_supply = false;
                    break;
                };
                if ci_cfg.MainTypeId != 4
                    || ci_cfg.ShowTypes != target_cfg.ShowTypes
                    || ci_cfg.QualityId != target_cfg.QualityId
                {
                    valid_supply = false;
                    break;
                }
                let Some(next) = total_supply.checked_add(num) else {
                    valid_supply = false;
                    break;
                };
                total_supply = next;
            }
            if !valid_supply || total_supply < batch_entry.Count {
                first_err.get_or_insert(ErrorCode::RequestParamError);
                continue;
            }
            merged
                .into_iter()
                .map(|(id, count)| consume::CostItem { id, count })
                .collect()
        } else {
            first_err.get_or_insert(ErrorCode::ErrSynthesisConfigNotFound);
            continue;
        };

        let outcome = {
            let mut ctx = state.craft_context();
            craft::consume_and_grant(&mut ctx, &costs, target_item_id, batch_entry.Count, 2)
                .map_err(|e| e.to_string())?
        };
        if !outcome.ok {
            first_err.get_or_insert(outcome.err);
            continue;
        }

        any_changed = true;
        *out_items.entry(target_item_id).or_insert(0) += batch_entry.Count;

        if let Some(ref row) = row_opt {
            let prof_left = if row.MaxProficiencyCount > 0 {
                (row.MaxProficiencyCount - prev_cnt).max(0)
            } else {
                batch_entry.Count
            };
            let prof_cnt = batch_entry.Count.min(prof_left);
            let prof_gain = if row.Proficiency > 0 && prof_cnt > 0 {
                row.Proficiency * prof_cnt
            } else {
                0
            };
            {
                let craft_state = &mut state.player_components.progress.info.craft;
                ProgressInfo::add_id_role_count(
                    &mut craft_state.synth_counts,
                    row.Id,
                    batch_entry.Count,
                    0,
                );
                if craft::add_proficiency_and_update_level(
                    &mut craft_state.synth_level,
                    &mut craft_state.synth_proficiency,
                    prof_gain,
                    level_rows.iter().copied(),
                ) {
                    leveled = true;
                }
            }
            if prof_gain > 0 {
                leveled = true;
            }
            if !updated_synth_ids.contains(&row.Id) {
                updated_synth_ids.push(row.Id);
            }
        }
    }

    if !any_changed {
        return Ok(BatchSynthesisItemResponse {
            Items: out_items,
            Code: Some(first_err.unwrap_or(ErrorCode::RequestParamError)),
        });
    }

    state.dirty_saves.mark_progress_dirty();
    let mut q_events = EventQueue::new();
    {
        let mut qctx = state.quest_context(&mut q_events);
        if let Err(err) = quest_engine::events::on_ui_action(&mut qctx, "Synthetic") {
            tracing::warn!("on_ui_action(Synthetic) error: {err}");
        }
    }
    super::drain_event_queue_best_effort(&mut q_events, state);

    if !updated_synth_ids.is_empty() {
        let craft_state = &state.player_components.progress.info.craft;
        let synth_infos: Vec<OneSynthesisInfo> = updated_synth_ids
            .iter()
            .filter_map(|&fid| {
                let row = state.assets.tables.synthesis_formula.get_data_by_id(&fid)?;
                let rec = ProgressInfo::find_id_role_count(&craft_state.synth_counts, fid);
                Some(build_synth_info_pb(fid, row.LimitCount, rec))
            })
            .collect();
        if !synth_infos.is_empty() {
            state.conn.push(
                SynthesisInfoUpdateNotify::MSG_ID,
                &SynthesisInfoUpdateNotify {
                    HideSynthesisIdList: Vec::new(),
                    SynthesisInfoList: synth_infos,
                },
            );
        }
    }

    if leveled {
        let craft_state = &state.player_components.progress.info.craft;
        state.conn.push(
            SynthesisLevelUpdateNotify::MSG_ID,
            &SynthesisLevelUpdateNotify {
                LevelInfo: Some(SynthesisLevelInfo {
                    Level: craft_state.synth_level,
                    TotalProficiency: craft_state.synth_proficiency,
                }),
            },
        );
    }

    Ok(BatchSynthesisItemResponse {
        Items: out_items,
        Code: Some(ErrorCode::Success),
    })
}

pub fn handle_synthesis_level_reward_request(
    state: &mut State,
    _req: SynthesisLevelRewardRequest,
) -> Result<SynthesisLevelRewardResponse, String> {
    let cur_lvl = state.player_components.progress.info.craft.synth_level;
    let claimed_lvl = state
        .player_components
        .progress
        .info
        .craft
        .synth_claimed_level;
    let drop_ids: Vec<i32> = state
        .assets
        .tables
        .synthesis_level
        .items
        .iter()
        .filter(|r| r.Id <= cur_lvl && r.Id > claimed_lvl && r.DropIds > 0)
        .map(|r| r.DropIds)
        .collect();

    let mut reward_map = BTreeMap::new();
    for drop_id in drop_ids {
        let mut ctx = state.craft_context();
        craft::grant_drop_and_collect_items(&mut ctx, drop_id, 0, 0, 2, &mut reward_map)
            .map_err(|e| e.to_string())?;
    }
    if cur_lvl > claimed_lvl {
        state
            .player_components
            .progress
            .info
            .craft
            .synth_claimed_level = cur_lvl;
        state.dirty_saves.mark_progress_dirty();
    }
    let craft_state = &state.player_components.progress.info.craft;
    Ok(SynthesisLevelRewardResponse {
        Code: Some(ErrorCode::Success),
        LevelInfo: Some(SynthesisLevelInfo {
            Level: craft_state.synth_level,
            TotalProficiency: craft_state.synth_proficiency,
        }),
    })
}

pub fn handle_cooking_data_request(
    state: &mut State,
    _req: CookingDataRequest,
) -> Result<CookingDataResponse, String> {
    let pre_4_0 = client_compat::is_player_pre_4_0(state.player_id);
    let craft_state = &state.player_components.progress.info.craft;
    let mut formulas = Vec::new();
    let mut configs = Vec::with_capacity(state.assets.tables.cook_formula.items.len());
    for row in &state.assets.tables.cook_formula.items {
        if pre_4_0 && client_compat::is_v4_only_cook_formula(row.Id) {
            continue;
        }
        configs.push(OneFormulaConfig {
            Id: row.Id,
            ..Default::default()
        });
        let rec = ProgressInfo::find_id_role_count(&craft_state.cook_counts, row.Id);
        let unlocked = row.Unlock || craft_state.unlocked_cook.contains(&row.Id);
        if unlocked || rec.is_some() {
            formulas.push(SingleFoodFormulaInfo {
                Id: row.Id,
                CookCount: rec.as_ref().map_or(0, |r| r.count),
                LastRoleId: rec.as_ref().map_or(0, |r| r.last_role_id),
                ..Default::default()
            });
        }
    }

    let mut processed = Vec::with_capacity(state.assets.tables.cook_processed.items.len());
    for row in &state.assets.tables.cook_processed.items {
        let unlocked = row.Unlock || craft_state.unlocked_processed.contains(&row.Id);
        processed.push(SingleProcessedFoodFormulaInfo {
            Id: row.Id,
            LockState: unlocked,
            Interations: row.InterationId.clone(),
            UnlockParams: Vec::new(),
        });
    }

    Ok(CookingDataResponse {
        ProcessedFoodFormulaInfos: processed,
        FormulaConfigs: configs,
        FoodFormulaInfos: formulas,
        Code: Some(ErrorCode::Success),
        LimitRefreshTime: 0,
        CookingInfo: Some(CookingInfo {
            CookingLevel: craft_state.cook_level,
            TotalProficiencys: craft_state.cook_proficiency,
        }),
    })
}

pub fn handle_cook_formula_request(
    state: &mut State,
    req: CookFormulaRequest,
) -> Result<CookFormulaResponse, String> {
    let id = req.CookFormulaId;
    if let Some(cf) = state
        .assets
        .tables
        .cook_formula
        .get_data_by_id(&id)
        .map(|r| r.into_owned())
    {
        let already_unlocked = state
            .player_components
            .progress
            .info
            .craft
            .unlocked_cook
            .contains(&id);
        if cf.FormulaItemId > 0 && !cf.Unlock && !already_unlocked {
            let costs = [consume::CostItem {
                id: cf.FormulaItemId,
                count: 1,
            }];
            let paid = {
                let conn = &mut state.conn;
                let basic_comp = &mut state.player_components.basic;
                let inventory_comp = &mut state.player_components.inventory;
                consume::consume_costs(conn, Some(&mut state.dirty_saves), &state.fs, basic_comp, inventory_comp, &costs)
                    .map_err(|e| e.to_string())?
            };
            if !paid {
                return Ok(CookFormulaResponse {
                    Code: Some(ErrorCode::ErrItemNotEnough),
                    CookFormulaId: id,
                });
            }
        }
        ProgressInfo::append_unique_id(
            &mut state.player_components.progress.info.craft.unlocked_cook,
            id,
        );
    } else if state
        .assets
        .tables
        .cook_processed
        .get_data_by_id(&id)
        .is_some()
    {
        ProgressInfo::append_unique_id(
            &mut state
                .player_components
                .progress
                .info
                .craft
                .unlocked_processed,
            id,
        );
    } else {
        return Ok(CookFormulaResponse {
            Code: Some(ErrorCode::ErrCookingFormulaNotFound),
            CookFormulaId: id,
        });
    }
    state.dirty_saves.mark_progress_dirty();
    Ok(CookFormulaResponse {
        Code: Some(ErrorCode::Success),
        CookFormulaId: id,
    })
}

pub fn handle_cook_food_request(
    state: &mut State,
    events: &mut EventQueue,
    req: CookFoodRequest,
) -> Result<CookFoodResponse, String> {
    let count = req.CookCount;
    if count <= 0 {
        return Ok(CookFoodResponse {
            Code: Some(ErrorCode::ErrCookingCount),
            Id: req.Id,
            RoleId: req.RoleId,
            ..Default::default()
        });
    }

    let (out_item_id, prof_per, max_prof_cnt, raw_costs) = if let Some(cf) = state
        .assets
        .tables
        .cook_formula
        .get_data_by_id(&req.Id)
        .map(|r| r.into_owned())
    {
        if !cf.Unlock
            && !state
                .player_components
                .progress
                .info
                .craft
                .unlocked_cook
                .contains(&req.Id)
        {
            return Ok(CookFoodResponse {
                Code: Some(ErrorCode::ErrCookingFormulaNotFound),
                Id: req.Id,
                RoleId: req.RoleId,
                ..Default::default()
            });
        }
        (
            cf.FoodItemId,
            cf.Proficiency,
            cf.MaxProficiencyCount,
            cf.ConsumeItems,
        )
    } else if let Some(cp) = state
        .assets
        .tables
        .cook_processed
        .get_data_by_id(&req.Id)
        .map(|r| r.into_owned())
    {
        if !cp.Unlock
            && !state
                .player_components
                .progress
                .info
                .craft
                .unlocked_processed
                .contains(&req.Id)
        {
            return Ok(CookFoodResponse {
                Code: Some(ErrorCode::ErrCookingProcessNotFound),
                Id: req.Id,
                RoleId: req.RoleId,
                ..Default::default()
            });
        }
        (cp.FinalItemId, 0, 0, cp.ConsumeItemsId)
    } else {
        return Ok(CookFoodResponse {
            Code: Some(ErrorCode::ErrCookingFormulaNotFound),
            Id: req.Id,
            RoleId: req.RoleId,
            ..Default::default()
        });
    };

    let Ok(costs) = craft::build_scaled_costs(&raw_costs, count) else {
        return Ok(CookFoodResponse {
            Code: Some(ErrorCode::ErrCookingCount),
            Id: req.Id,
            RoleId: req.RoleId,
            ..Default::default()
        });
    };

    let outcome = {
        let mut ctx = state.craft_context();
        craft::consume_and_grant(&mut ctx, &costs, out_item_id, count, 2)
            .map_err(|e| e.to_string())?
    };
    if !outcome.ok {
        return Ok(CookFoodResponse {
            Code: Some(outcome.err),
            Id: req.Id,
            RoleId: req.RoleId,
            ..Default::default()
        });
    }

    let level_rows: Vec<(i32, i32)> = state
        .assets
        .tables
        .cook_level
        .items
        .iter()
        .map(|r| (r.Id, r.Completeness))
        .collect();
    let is_cook_formula = state.assets.tables.cook_formula.get_data_by_id(&req.Id).is_some();
    let (prof_gain, leveled, cook_level, cook_proficiency) = {
        let craft_state = &mut state.player_components.progress.info.craft;
        let prev_cnt = ProgressInfo::find_id_role_count(&craft_state.cook_counts, req.Id)
            .map_or(0, |r| r.count);
        let prof_left = if max_prof_cnt > 0 {
            (max_prof_cnt - prev_cnt).max(0)
        } else {
            count
        };
        let prof_cnt = count.min(prof_left);
        let prof_gain = if prof_per > 0 && prof_cnt > 0 {
            prof_per.saturating_mul(prof_cnt)
        } else {
            0
        };
        ProgressInfo::add_id_role_count(&mut craft_state.cook_counts, req.Id, count, req.RoleId);
        let leveled = craft::add_proficiency_and_update_level(
            &mut craft_state.cook_level,
            &mut craft_state.cook_proficiency,
            prof_gain,
            level_rows,
        );
        (
            prof_gain,
            leveled,
            craft_state.cook_level,
            craft_state.cook_proficiency,
        )
    };
    state.dirty_saves.mark_progress_dirty();
    {
        let mut qctx = state.quest_context(events);
        if let Err(err) = quest_engine::on_ui_action(&mut qctx, "Cook") {
            tracing::warn!("on_ui_action(Cook) error: {err}");
        }
    }

    if prof_gain > 0 || leveled {
        state.conn.push(
            CookingInfoUpdateNotify::MSG_ID,
            &CookingInfoUpdateNotify {
                CookingInfo: Some(CookingInfo {
                    CookingLevel: cook_level,
                    TotalProficiencys: cook_proficiency,
                }),
            },
        );
    }
    if is_cook_formula
        && let Some(rec) = ProgressInfo::find_id_role_count(
            &state.player_components.progress.info.craft.cook_counts,
            req.Id,
        )
    {
        state.conn.push(
            CookingFormulaUpdateNotify::MSG_ID,
            &CookingFormulaUpdateNotify {
                ProcessedFoodFormulaInfos: Vec::new(),
                FoodFormulaInfos: vec![SingleFoodFormulaInfo {
                    Id: req.Id,
                    CookCount: rec.count,
                    LastRoleId: rec.last_role_id,
                    ..Default::default()
                }],
            },
        );
    }

    Ok(CookFoodResponse {
        ItemInfos: outcome.items,
        Code: Some(ErrorCode::Success),
        Id: req.Id,
        RoleId: req.RoleId,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit_tests::TestHarness;
    use sonoro_proto::pb::{BatchItem, SingleItemInfo};

    #[test]
    fn synthesis_and_cooking_filter_v4_formulas_for_pre_4_0_and_batch_synth_accepts_output_ids() {
        let mut h = TestHarness::new("craft_pre4_test", None);
        h.state.player_id = 998_101;
        h.state.player_components.basic.player_id = 998_101;
        h.state.player_components.inventory.player_id = 998_101;
        h.state.player_components.progress.player_id = 998_101;

        client_compat::set_player_pre_4_0(998_101, true);
        let synth_resp = handle_synthesis_info_request(&mut h.state, SynthesisInfoRequest {}).unwrap();
        assert!(!synth_resp.SynthesisConfigs.iter().any(|c| c.Id == 273));
        assert!(synth_resp.SynthesisConfigs.iter().any(|c| c.Id == 272));

        let cook_resp = handle_cooking_data_request(&mut h.state, CookingDataRequest {}).unwrap();
        assert!(!cook_resp.FormulaConfigs.iter().any(|c| c.Id == 10099));

        // 4.0 player still receives v4 formulas.
        client_compat::set_player_pre_4_0(998_102, false);
        h.state.player_id = 998_102;
        let synth_4_resp = handle_synthesis_info_request(&mut h.state, SynthesisInfoRequest {}).unwrap();
        assert!(synth_4_resp.SynthesisConfigs.iter().any(|c| c.Id == 273));

        // Pre-4.0 batch auto-supplement: output ItemId + client CostItems (formula & same-quality supply-box swap).
        h.state.player_id = 998_101;
        h.state.player_components.inventory.info.add_normal_item(43020051, 6);
        h.state.player_components.inventory.info.add_normal_item(36000004, 1);
        h.state.player_components.inventory.info.add_normal_item(36000003, 1);
        h.state.player_components.basic.info.attributes.coin = 50_000;

        let batch_resp = handle_batch_synthesis_item_request(
            &mut h.state,
            BatchSynthesisItemRequest {
                BatchItems: vec![
                    BatchItem {
                        Id: 43020052,
                        Count: 2,
                        CostItems: vec![SingleItemInfo {
                            ItemId: 43020051,
                            ItemNum: 6,
                        }],
                    },
                    BatchItem {
                        Id: 44010028,
                        Count: 1,
                        CostItems: vec![SingleItemInfo {
                            ItemId: 36000004,
                            ItemNum: 1,
                        }],
                    },
                ],
            },
        )
        .unwrap();

        assert_eq!(batch_resp.Code, Some(ErrorCode::Success));
        assert_eq!(batch_resp.Items.get(&43020052).copied(), Some(2));
        assert_eq!(batch_resp.Items.get(&44010028).copied(), Some(1));
        assert_eq!(h.state.player_components.inventory.info.normal_item_count(43020051), 0);
        assert_eq!(h.state.player_components.inventory.info.normal_item_count(43020052), 2);
        assert_eq!(h.state.player_components.inventory.info.normal_item_count(36000004), 0);
        assert_eq!(h.state.player_components.inventory.info.normal_item_count(44010028), 1);

        // Cross-quality 1:1 conversion (Quality 4 -> 5) must be rejected.
        let blocked_resp = handle_batch_synthesis_item_request(
            &mut h.state,
            BatchSynthesisItemRequest {
                BatchItems: vec![BatchItem {
                    Id: 36000004,
                    Count: 1,
                    CostItems: vec![SingleItemInfo {
                        ItemId: 36000003,
                        ItemNum: 1,
                    }],
                }],
            },
        )
        .unwrap();
        assert_ne!(blocked_resp.Code, Some(ErrorCode::Success));
        assert_eq!(h.state.player_components.inventory.info.normal_item_count(36000004), 0);
    }
}
