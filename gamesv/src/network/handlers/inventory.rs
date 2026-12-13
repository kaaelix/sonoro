use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use serde_json::Value;
use sonoro_gamesv_data::Assets;
use sonoro_gamesv_data::tables::gift_package::GiftPackage;
use sonoro_gamesv_data::tables::item_info::ItemInfo as ItemConfig;
use sonoro_gamesv_fs::role_info::RoleInfo;
use sonoro_gamesv_logic::component::comp_util;
use sonoro_gamesv_logic::component::player::{PlayerEchoComponent, PlayerWeaponComponent};
use sonoro_gamesv_logic::event_queue::EventQueue;
use sonoro_gamesv_logic::helpers::{
    consume, energy, level_play::{self, LevelPlayContext}, quest_engine,
    quest_types::decode_tree_inc_id, reward, role as role_helper, role_stats,
};
use sonoro_gamesv_logic::sink::PushSink;
use sonoro_proto::enums::ErrorCode;
use sonoro_proto::pb::{
    AddCountItemInfo, DecomposeItemInfo, GetInstExchangeRewardRequest,
    GetInstExchangeRewardResponse, GiftPackPreviewRequest, GiftPackPreviewResponse,
    HandInItemRequest, HandInItemResponse, HandInMingSuRequest, HandInMingSuResponse,
    ItemDecomposePreviewRequest, ItemDecomposePreviewResponse, ItemDecomposeRequest,
    ItemDecomposeResponse, ItemDisuseRequest,
    ItemDisuseResponse, ItemFuncValueUpdateNotify, ItemGiftUseRequest, ItemGiftUseResponse,
    ItemLockRequest, ItemLockResponse, ItemUseRequest, ItemUseResponse, MingSuHandRewardRequest,
    MingSuHandRewardResponse, NewHandInItemRequest, NewHandInItemResponse, NormalItem,
    NormalItemRequest, NormalItemResponse, PbGetRoleListNotify, PhantomItem,
    PhantomItemRemoveNotify, PhantomItemUpdateNotify, WeaponItemAddNotify, WeaponItemRemoveNotify,
};

use super::State;

fn append_normal_item(list: &mut Vec<NormalItem>, id: i32, count: i32) {
    if count <= 0 {
        return;
    }
    if let Some(item) = list.iter_mut().find(|item| item.Id == id) {
        item.Count = count;
        return;
    }
    list.push(NormalItem {
        Id: id,
        Count: count,
        ExpireTime: 0,
    });
}

pub fn handle_normal_item_request(
    state: &mut State,
    _req: NormalItemRequest,
) -> Result<NormalItemResponse, String> {
    let mut normal_items = state.player_components.inventory.info.normal_item_list();
    append_normal_item(
        &mut normal_items,
        2,
        state.player_components.basic.info.attributes.coin,
    );
    append_normal_item(
        &mut normal_items,
        3,
        state.player_components.basic.info.attributes.rare_coin,
    );
    Ok(NormalItemResponse {
        NormalItemList: normal_items,
    })
}

pub fn handle_item_lock_request(
    state: &mut State,
    req: ItemLockRequest,
) -> Result<ItemLockResponse, String> {
    let lock = req.ItemId == 1;
    let next_func = |old: i32| if lock { (old | 1) & !2 } else { old & !1 };
    if let Some(item) = state.player_components.weapon.weapon_map.get_mut(&req.IncrId) {
        let func_value = next_func(item.func_value);
        item.func_value = func_value;
        state.dirty_saves.mark_weapon_dirty(req.IncrId);
        state.conn.push(
            ItemFuncValueUpdateNotify::MSG_ID,
            &ItemFuncValueUpdateNotify {
                IncrId: req.IncrId,
                FuncValue: func_value,
            },
        );
        return Ok(ItemLockResponse {
            ErrorCode: Some(ErrorCode::Success),
        });
    }

    let Some(item) = state.player_components.echo.echo_map.get_mut(&req.IncrId) else {
        return Ok(ItemLockResponse {
            ErrorCode: Some(ErrorCode::ErrPhantomItemNotExist),
        });
    };
    let func_value = next_func(item.func_value);
    item.func_value = func_value;
    state.dirty_saves.mark_echo_dirty(req.IncrId);
    state.conn.push(
        ItemFuncValueUpdateNotify::MSG_ID,
        &ItemFuncValueUpdateNotify {
            IncrId: req.IncrId,
            FuncValue: func_value,
        },
    );
    Ok(ItemLockResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

fn apply_item_func_value_update(
    state: &mut State,
    incr_id: i32,
    disuse: bool,
) -> Result<ErrorCode, String> {
    let next_func = |old: i32| if disuse { (old | 2) & !1 } else { old & !2 };
    let updated_func = if let Some(item) = state.player_components.echo.echo_map.get_mut(&incr_id) {
        let val = next_func(item.func_value);
        item.func_value = val;
        state.dirty_saves.mark_echo_dirty(incr_id);
        val
    } else if let Some(weapon) = state.player_components.weapon.weapon_map.get_mut(&incr_id) {
        let val = next_func(weapon.func_value);
        weapon.func_value = val;
        state.dirty_saves.mark_weapon_dirty(incr_id);
        val
    } else {
        return Ok(ErrorCode::ErrPhantomItemNotExist);
    };

    state.conn.push(
        ItemFuncValueUpdateNotify::MSG_ID,
        &ItemFuncValueUpdateNotify {
            IncrId: incr_id,
            FuncValue: updated_func,
        },
    );
    Ok(ErrorCode::Success)
}

pub fn handle_item_disuse_request(
    state: &mut State,
    req: ItemDisuseRequest,
) -> Result<ItemDisuseResponse, String> {
    let err = apply_item_func_value_update(state, req.IncrId, req.Oper == 1)?;
    Ok(ItemDisuseResponse { ErrCode: Some(err) })
}

fn find_gift_package(assets: &Assets, item_cfg: &ItemConfig) -> Option<GiftPackage> {
    for key in [1, 2, 4, 8] {
        if let Some(&pkg_id) = item_cfg.Parameters.get(&key)
            && let Some(pkg) = assets.tables.gift_package.get_data_by_id(&pkg_id)
        {
            return Some(pkg.into_owned());
        }
    }
    None
}

fn roll_random_usize(upper: usize) -> Result<usize, String> {
    if upper <= 1 {
        return Ok(0);
    }
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|e| format!("rng failed: {e}"))?;
    Ok((u64::from_le_bytes(bytes) % upper as u64) as usize)
}

fn expand_gift_package(
    pkg: &GiftPackage,
    open_count: i32,
) -> Result<Vec<reward::RewardItem>, String> {
    let mut out = Vec::new();
    if pkg.Content.is_empty() || open_count <= 0 {
        return Ok(out);
    }

    if pkg.Type == 0 {
        for (&item_id, &cnt) in pkg.Content.iter() {
            if item_id > 0 && cnt > 0 {
                let Some(total_cnt) = cnt.checked_mul(open_count) else {
                    return Err("gift reward count overflow".to_string());
                };
                out.push(reward::RewardItem {
                    item_id,
                    count: total_cnt,
                });
            }
        }
        return Ok(out);
    }

    let mut pool_ids = Vec::new();
    let mut pool_counts = Vec::new();
    let mut pool_weights = Vec::new();
    for (&item_id, &cnt) in pkg.Content.iter() {
        if item_id <= 0 || cnt <= 0 {
            continue;
        }
        pool_ids.push(item_id);
        pool_counts.push(cnt);
        let w = pkg.Weight.get(&item_id).copied().unwrap_or(1).max(1);
        pool_weights.push(w as usize);
    }
    if pool_ids.is_empty() {
        return Ok(out);
    }

    let picks_per_open = pkg.AvailableNum.max(1) as usize;
    for _ in 0..open_count {
        if matches!(pkg.Type, 1 | 5 | 6) {
            let mut rem_indices: Vec<usize> = (0..pool_ids.len()).collect();
            let target = picks_per_open.min(rem_indices.len());
            for _ in 0..target {
                let total_weight: usize = rem_indices.iter().map(|&i| pool_weights[i]).sum();
                let mut target_w = if total_weight > 0 {
                    roll_random_usize(total_weight)?
                } else {
                    0
                };
                let mut pick_pos = 0usize;
                for (pos, &orig_idx) in rem_indices.iter().enumerate() {
                    let w = pool_weights[orig_idx];
                    if target_w < w {
                        pick_pos = pos;
                        break;
                    }
                    target_w -= w;
                }
                let chosen = rem_indices.remove(pick_pos);
                out.push(reward::RewardItem {
                    item_id: pool_ids[chosen],
                    count: pool_counts[chosen],
                });
            }
        } else {
            let total_weight: usize = pool_weights.iter().sum();
            for _ in 0..picks_per_open {
                let mut target = if total_weight > 0 {
                    roll_random_usize(total_weight)?
                } else {
                    0
                };
                let mut chosen_idx = 0usize;
                for (idx, &w) in pool_weights.iter().enumerate() {
                    if target < w {
                        chosen_idx = idx;
                        break;
                    }
                    target -= w;
                }
                out.push(reward::RewardItem {
                    item_id: pool_ids[chosen_idx],
                    count: pool_counts[chosen_idx],
                });
            }
        }
    }

    Ok(out)
}

fn role_waveband_id(assets: &Assets, role_id: i32) -> Option<i32> {
    let role = assets.tables.role_info.get_data_by_id(&role_id)?;
    if role.ResonantChainGroupId == 0 {
        return None;
    }
    for chain in &assets.tables.resonant_chain.items {
        if chain.GroupId == role.ResonantChainGroupId && chain.GroupIndex == 1 {
            return chain.ActivateConsume.keys().next().copied();
        }
    }
    None
}

fn max_resonant_chain_index(assets: &Assets, role_id: i32) -> i32 {
    let Some(role) = assets.tables.role_info.get_data_by_id(&role_id) else {
        return 6;
    };
    if role.ResonantChainGroupId == 0 {
        return 6;
    }
    let max_idx = assets
        .tables
        .resonant_chain
        .items
        .iter()
        .filter(|c| c.GroupId == role.ResonantChainGroupId)
        .map(|c| c.GroupIndex)
        .max()
        .unwrap_or(0);
    if max_idx > 0 { max_idx } else { 6 }
}

fn grant_gift_rewards(state: &mut State, raw_items: &[reward::RewardItem]) -> Result<(), String> {
    let mut normal_items = Vec::new();
    let mut starter_weapons = Vec::new();
    let mut has_new_roles = false;
    let mut pending_wavebands: HashMap<i32, i32> = HashMap::new();

    for &entry in raw_items {
        if entry.item_id <= 0 || entry.count <= 0 {
            continue;
        }
        if let Some(role_cfg) = state
            .assets
            .tables
            .role_info
            .get_data_by_id(&entry.item_id)
            .map(|r| r.into_owned())
        {
            let is_five_star = role_cfg.QualityId >= 5;
            let max_chain = max_resonant_chain_index(&state.assets, entry.item_id);
            let wb_opt = role_waveband_id(&state.assets, entry.item_id);
            for _ in 0..entry.count {
                if let Some(existing) = state
                    .player_components
                    .role
                    .role_map
                    .get(&entry.item_id)
                    .cloned()
                {
                    let owned_wb = wb_opt.map_or(0, |wb| {
                        state.player_components.inventory.info.normal_item_count(wb)
                    });
                    let pending_wb = pending_wavebands.get(&entry.item_id).copied().unwrap_or(0);
                    if existing.resonant_chain_group_index + owned_wb + pending_wb < max_chain {
                        if let Some(wb) = wb_opt {
                            *pending_wavebands.entry(entry.item_id).or_insert(0) += 1;
                            normal_items.push(reward::RewardItem {
                                item_id: wb,
                                count: 1,
                            });
                        }
                        normal_items.push(reward::RewardItem {
                            item_id: 50004,
                            count: if is_five_star { 15 } else { 3 },
                        });
                    } else {
                        normal_items.push(reward::RewardItem {
                            item_id: 50004,
                            count: if is_five_star { 40 } else { 8 },
                        });
                    }
                } else {
                    let new_role = RoleInfo::create_default(&state.assets, entry.item_id)
                        .map_err(|e| e.to_string())?;
                    let item_id = entry.item_id;
                    state
                        .player_components
                        .role
                        .role_map
                        .insert(item_id, new_role.clone());
                    state.dirty_saves.mark_role_dirty(item_id);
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
        state.conn.push(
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
        reward::grant_items(&mut rctx, 0, true, &normal_items, 1).map_err(|e| e.to_string())?;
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
        state.conn.push(
            PbGetRoleListNotify::MSG_ID,
            &PbGetRoleListNotify {
                RoleList: role_list,
            },
        );
    }

    Ok(())
}

pub fn handle_item_use_request(
    state: &mut State,
    events: &mut EventQueue,
    req: ItemUseRequest,
) -> Result<ItemUseResponse, String> {
    let item_id = req.ItemId;
    let count = req.Count;
    if item_id <= 0 || count <= 0 {
        return Ok(ItemUseResponse {
            ErrCode: Some(ErrorCode::ErrItemCount),
        });
    }

    if let Some(cfg) = state
        .assets
        .tables
        .item_info
        .get_data_by_id(&item_id)
        .map(|r| r.into_owned())
    {
        if cfg.UseLevel > 0 && state.player_components.basic.info.attributes.level < cfg.UseLevel {
            return Ok(ItemUseResponse {
                ErrCode: Some(ErrorCode::ErrItemUseLevelLimit),
            });
        }
        if cfg.UseCountLimit > 0 && count > cfg.UseCountLimit {
            return Ok(ItemUseResponse {
                ErrCode: Some(ErrorCode::ErrGiftPackUseLimit),
            });
        }

        if item_id == 10800 {
            let costs = [consume::CostItem { id: item_id, count }];
            if !consume::has_costs(
                &state.player_components.basic,
                &state.player_components.inventory,
                &costs,
            ) {
                return Ok(ItemUseResponse {
                    ErrCode: Some(ErrorCode::ErrItemNotEnough),
                });
            }
            let Some(waveplate_gain) = 60i32.checked_mul(count) else {
                return Ok(ItemUseResponse {
                    ErrCode: Some(ErrorCode::ErrItemCount),
                });
            };
            if !energy::can_add_waveplate(&mut state.player_components.basic, waveplate_gain) {
                return Ok(ItemUseResponse {
                    ErrCode: Some(ErrorCode::ErrEnergyMaxCharge),
                });
            }
            let consumed = {
                let State {
                    conn,
                    dirty_saves,
                    fs,
                    player_components,
                    ..
                } = state;
                consume::consume_costs(
                    conn,
                    Some(dirty_saves),
                    fs,
                    &mut player_components.basic,
                    &mut player_components.inventory,
                    &costs,
                )
                .map_err(|e| e.to_string())?
            };
            if !consumed {
                return Ok(ItemUseResponse {
                    ErrCode: Some(ErrorCode::ErrItemNotEnough),
                });
            }
            let State {
                conn,
                dirty_saves,
                player_components,
                ..
            } = state;
            let _ = energy::add_waveplate(conn, dirty_saves, &mut player_components.basic, waveplate_gain)
                .map_err(|e| e.to_string())?;
            let mut qctx = state.quest_context(events);
            quest_engine::on_use_item(&mut qctx, item_id, count).map_err(|e| e.to_string())?;
            return Ok(ItemUseResponse {
                ErrCode: Some(ErrorCode::Success),
            });
        }

        if let Some(pkg) = find_gift_package(&state.assets, &cfg) {
            let costs = [consume::CostItem { id: item_id, count }];
            if !consume::has_costs(
                &state.player_components.basic,
                &state.player_components.inventory,
                &costs,
            ) {
                return Ok(ItemUseResponse {
                    ErrCode: Some(ErrorCode::ErrItemNotEnough),
                });
            }
            let expanded = expand_gift_package(&pkg, count)?;
            let consumed = {
                let State {
                    conn,
                    dirty_saves,
                    fs,
                    player_components,
                    ..
                } = state;
                consume::consume_costs(
                    conn,
                    Some(dirty_saves),
                    fs,
                    &mut player_components.basic,
                    &mut player_components.inventory,
                    &costs,
                )
                .map_err(|e| e.to_string())?
            };
            if !consumed {
                return Ok(ItemUseResponse {
                    ErrCode: Some(ErrorCode::ErrItemNotEnough),
                });
            }
            grant_gift_rewards(state, &expanded)?;
            let mut qctx = state.quest_context(events);
            quest_engine::on_use_item(&mut qctx, item_id, count).map_err(|e| e.to_string())?;
            return Ok(ItemUseResponse {
                ErrCode: Some(ErrorCode::Success),
            });
        }

        if !cfg.ConvertItems.is_empty() {
            let costs = [consume::CostItem { id: item_id, count }];
            if !consume::has_costs(
                &state.player_components.basic,
                &state.player_components.inventory,
                &costs,
            ) {
                return Ok(ItemUseResponse {
                    ErrCode: Some(ErrorCode::ErrItemNotEnough),
                });
            }
            let mut rewards = Vec::with_capacity(cfg.ConvertItems.len());
            for (&k, &v) in cfg.ConvertItems.iter() {
                if k <= 0 || v <= 0 {
                    continue;
                }
                let Some(total_cnt) = v.checked_mul(count) else {
                    return Ok(ItemUseResponse {
                        ErrCode: Some(ErrorCode::ErrItemCount),
                    });
                };
                rewards.push(reward::RewardItem {
                    item_id: k,
                    count: total_cnt,
                });
            }
            let consumed = {
                let State {
                    conn,
                    dirty_saves,
                    fs,
                    player_components,
                    ..
                } = state;
                consume::consume_costs(
                    conn,
                    Some(dirty_saves),
                    fs,
                    &mut player_components.basic,
                    &mut player_components.inventory,
                    &costs,
                )
                .map_err(|e| e.to_string())?
            };
            if !consumed {
                return Ok(ItemUseResponse {
                    ErrCode: Some(ErrorCode::ErrItemNotEnough),
                });
            }
            grant_gift_rewards(state, &rewards)?;
            let mut qctx = state.quest_context(events);
            quest_engine::on_use_item(&mut qctx, item_id, count).map_err(|e| e.to_string())?;
            return Ok(ItemUseResponse {
                ErrCode: Some(ErrorCode::Success),
            });
        }

        if !matches!(cfg.ItemType, 7 | 8 | 13) && cfg.ShowUseButton {
            let mut unlocked_formula = false;
            let mut formula_cook = None;
            let mut formula_forge = None;
            let mut formula_synth = None;
            if let Some(cf) = state
                .assets
                .tables
                .cook_formula
                .items
                .iter()
                .find(|r| r.FormulaItemId == item_id)
            {
                formula_cook = Some(cf.Id);
            } else if let Some(ff) = state
                .assets
                .tables
                .forge_formula
                .items
                .iter()
                .find(|r| r.FormulaItemId == item_id)
            {
                formula_forge = Some(ff.Id);
            } else if let Some(sf) = state
                .assets
                .tables
                .synthesis_formula
                .items
                .iter()
                .find(|r| r.FormulaItemId == item_id)
            {
                formula_synth = Some(sf.Id);
            }

            let month_card_days = cfg
                .Parameters
                .get(&13)
                .or_else(|| cfg.Parameters.get(&14))
                .and_then(|&mc_id| {
                    let per_item_days = match mc_id {
                        1 => 30i64,
                        2 => 7i64,
                        3 => 30i64,
                        4 => 15i64,
                        _ => 0i64,
                    };
                    (per_item_days > 0)
                        .then(|| per_item_days.checked_mul(i64::from(count)))
                        .flatten()
                });
            if let Some(add_days) = month_card_days {
                let cur_days = state
                    .player_components
                    .progress
                    .info
                    .get_key_int("month_card:days")
                    .max(0);
                if cur_days.saturating_add(add_days) > 180 {
                    return Ok(ItemUseResponse {
                        ErrCode: Some(ErrorCode::ErrGiftPackUseLimit),
                    });
                }
            }

            let consume_cnt = if formula_cook.is_some()
                || formula_forge.is_some()
                || formula_synth.is_some()
            {
                1
            } else {
                count
            };
            let costs = [consume::CostItem {
                id: item_id,
                count: consume_cnt,
            }];
            let consumed = {
                let State {
                    conn,
                    dirty_saves,
                    fs,
                    player_components,
                    ..
                } = state;
                consume::consume_costs(
                    conn,
                    Some(dirty_saves),
                    fs,
                    &mut player_components.basic,
                    &mut player_components.inventory,
                    &costs,
                )
                .map_err(|e| e.to_string())?
            };
            if !consumed {
                return Ok(ItemUseResponse {
                    ErrCode: Some(ErrorCode::ErrItemNotEnough),
                });
            }

            if let Some(cid) = formula_cook {
                unlocked_formula = sonoro_gamesv_fs::progress_info::ProgressInfo::append_unique_id(
                    &mut state.player_components.progress.info.craft.unlocked_cook,
                    cid,
                );
            } else if let Some(fid) = formula_forge {
                unlocked_formula = sonoro_gamesv_fs::progress_info::ProgressInfo::append_unique_id(
                    &mut state.player_components.progress.info.craft.unlocked_forge,
                    fid,
                );
            } else if let Some(sid) = formula_synth {
                unlocked_formula = sonoro_gamesv_fs::progress_info::ProgressInfo::append_unique_id(
                    &mut state.player_components.progress.info.craft.unlocked_synth,
                    sid,
                );
            } else if let Some(add_days) = month_card_days {
                state
                    .player_components
                    .progress
                    .info
                    .set_key_int("month_card:bought", 1);
                state
                    .player_components
                    .progress
                    .info
                    .add_key_int("month_card:days", add_days);
                unlocked_formula = true;
            } else if let Some(row) = state
                .assets
                .reward_index
                .get_row("ItemInfo", i64::from(item_id))
                && (!row.items.is_empty() || row.drop_id > 0)
            {
                let mut rctx = state.reward_context();
                for _ in 0..count {
                    reward::grant_table_reward(&mut rctx, "ItemInfo", i64::from(item_id), false, true, 1, &[], None)
                        .map_err(|e| e.to_string())?;
                }
            }
            if unlocked_formula {
                state.dirty_saves.mark_progress_dirty();
            }
        }
    }

    let mut qctx = state.quest_context(events);
    quest_engine::on_use_item(&mut qctx, item_id, count).map_err(|e| e.to_string())?;
    Ok(ItemUseResponse {
        ErrCode: Some(ErrorCode::Success),
    })
}

pub fn handle_item_gift_use_request(
    state: &mut State,
    events: &mut EventQueue,
    req: ItemGiftUseRequest,
) -> Result<ItemGiftUseResponse, String> {
    let item_id = req.ItemId;
    let count = req.Count;
    if item_id <= 0 || count <= 0 {
        return Ok(ItemGiftUseResponse {
            ErrorCode: Some(ErrorCode::ErrItemCount),
            ..Default::default()
        });
    }

    let Some(cfg) = state
        .assets
        .tables
        .item_info
        .get_data_by_id(&item_id)
        .map(|r| r.into_owned())
    else {
        return Ok(ItemGiftUseResponse {
            ErrorCode: Some(ErrorCode::ErrItemCfgNotFound),
            Infos: Vec::new(),
        });
    };
    if cfg.UseLevel > 0 && state.player_components.basic.info.attributes.level < cfg.UseLevel {
        return Ok(ItemGiftUseResponse {
            ErrorCode: Some(ErrorCode::ErrItemUseLevelLimit),
            Infos: Vec::new(),
        });
    }
    if cfg.UseCountLimit > 0 && count > cfg.UseCountLimit {
        return Ok(ItemGiftUseResponse {
            ErrorCode: Some(ErrorCode::ErrGiftPackUseLimit),
            Infos: Vec::new(),
        });
    }

    let costs = [consume::CostItem { id: item_id, count }];
    if !consume::has_costs(
        &state.player_components.basic,
        &state.player_components.inventory,
        &costs,
    ) {
        return Ok(ItemGiftUseResponse {
            ErrorCode: Some(ErrorCode::ErrItemNotEnough),
            ..Default::default()
        });
    }

    let Some(pkg) = find_gift_package(&state.assets, &cfg) else {
        return Ok(ItemGiftUseResponse {
            ErrorCode: Some(ErrorCode::ErrItemCfgNotFound),
            Infos: Vec::new(),
        });
    };

    let mut rewards = Vec::new();
    let is_optional = matches!(pkg.Type, 1 | 5 | 6);
    if is_optional {
        let need_sel = pkg.AvailableNum.max(1) as usize;
        let mut seen_sel = HashSet::with_capacity(req.SelectedId.len());
        for &sel_id in &req.SelectedId {
            if sel_id <= 0 || !seen_sel.insert(sel_id) {
                return Ok(ItemGiftUseResponse {
                    ErrorCode: Some(ErrorCode::RequestParamError),
                    Infos: Vec::new(),
                });
            }
            let Some(&raw_unit) = pkg.Content.get(&sel_id) else {
                return Ok(ItemGiftUseResponse {
                    ErrorCode: Some(ErrorCode::RequestParamError),
                    Infos: Vec::new(),
                });
            };
            if raw_unit <= 0 {
                return Ok(ItemGiftUseResponse {
                    ErrorCode: Some(ErrorCode::RequestParamError),
                    Infos: Vec::new(),
                });
            }
            let Some(mul_cnt) = raw_unit.checked_mul(count) else {
                return Ok(ItemGiftUseResponse {
                    ErrorCode: Some(ErrorCode::ErrItemCount),
                    Infos: Vec::new(),
                });
            };
            rewards.push(reward::RewardItem {
                item_id: sel_id,
                count: mul_cnt,
            });
        }
        if rewards.len() != need_sel {
            return Ok(ItemGiftUseResponse {
                ErrorCode: Some(ErrorCode::RequestParamError),
                Infos: Vec::new(),
            });
        }
    } else {
        if !req.SelectedId.is_empty() {
            return Ok(ItemGiftUseResponse {
                ErrorCode: Some(ErrorCode::RequestParamError),
                Infos: Vec::new(),
            });
        }
        rewards = expand_gift_package(&pkg, count)?;
    }
    if rewards.is_empty() {
        return Ok(ItemGiftUseResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
            Infos: Vec::new(),
        });
    }

    let consumed = {
        let State {
            conn,
            dirty_saves,
            fs,
            player_components,
            ..
        } = state;
        consume::consume_costs(
            conn,
            Some(dirty_saves),
            fs,
            &mut player_components.basic,
            &mut player_components.inventory,
            &costs,
        )
        .map_err(|e| e.to_string())?
    };
    if !consumed {
        return Ok(ItemGiftUseResponse {
            ErrorCode: Some(ErrorCode::ErrItemNotEnough),
            ..Default::default()
        });
    }

    grant_gift_rewards(state, &rewards)?;
    let mut qctx = state.quest_context(events);
    quest_engine::on_use_item(&mut qctx, item_id, count).map_err(|e| e.to_string())?;

    let infos = rewards
        .into_iter()
        .map(|r| AddCountItemInfo {
            Id: r.item_id,
            Count: r.count,
            IncrId: 0,
        })
        .collect();
    Ok(ItemGiftUseResponse {
        ErrorCode: Some(ErrorCode::Success),
        Infos: infos,
    })
}

fn calc_decompose_rewards(
    assets: &Assets,
    weapon_comp: &PlayerWeaponComponent,
    echo_comp: &PlayerEchoComponent,
    items: &[DecomposeItemInfo],
) -> Vec<reward::RewardItem> {
    let mut rewards = Vec::new();
    for entry in items {
        if entry.IncrId > 0 {
            if let Some(w) = weapon_comp.weapon_map.get(&entry.IncrId) {
                let tier = w.level.max(1);
                rewards.push(reward::RewardItem {
                    item_id: 43010001,
                    count: (tier / 2).max(1),
                });
                rewards.push(reward::RewardItem {
                    item_id: 2,
                    count: tier * 100,
                });
            } else if let Some(e) = echo_comp.echo_map.get(&entry.IncrId) {
                let stack_used = if entry.Count > 0 {
                    entry.Count.min(e.stack_count.max(1))
                } else {
                    e.stack_count.max(1)
                };
                let cfg_opt = assets.tables.phantom_item.get_data_by_id(&e.id);
                let quality = cfg_opt.as_ref().map_or(2, |p| p.QualityId.max(1));
                let group_id = cfg_opt.as_ref().map_or(0, |p| p.LevelUpGroupId);
                let mut total_exp = i64::from(e.exp.max(0));
                if group_id > 0 && e.level > 0 {
                    for lv in 1..=e.level {
                        let lv_exp = assets
                            .tables
                            .phantom_level
                            .items
                            .iter()
                            .find(|r| r.GroupId == group_id && r.Level == lv)
                            .map_or(0, |r| r.Exp.max(0));
                        total_exp = total_exp.saturating_add(i64::from(lv_exp));
                    }
                }
                let mut rem_exp = ((total_exp * 75) / 100).saturating_mul(i64::from(stack_used));
                for (exp_item_id, exp_val) in
                    [(41_100_023, 5000i64), (41_100_022, 2000i64), (41_100_021, 500i64)]
                {
                    let cnt = rem_exp / exp_val;
                    if cnt > 0 {
                        rewards.push(reward::RewardItem {
                            item_id: exp_item_id,
                            count: cnt.min(i64::from(i32::MAX)) as i32,
                        });
                        rem_exp %= exp_val;
                    }
                }
                let sub_cnt = e.sub_prop.len() as i32;
                let tuner_per_copy = if sub_cnt > 0 {
                    (sub_cnt * 10 * 30) / 100
                } else {
                    quality.max(1)
                };
                let tuner_total = tuner_per_copy.saturating_mul(stack_used);
                if tuner_total > 0 {
                    rewards.push(reward::RewardItem {
                        item_id: 41_100_011,
                        count: tuner_total,
                    });
                }
                let coin_total = (quality * 250 + e.level * 100).saturating_mul(stack_used);
                rewards.push(reward::RewardItem {
                    item_id: 2,
                    count: coin_total,
                });
            }
        } else if entry.ItemId > 0
            && entry.Count > 0
            && let Some(cfg) = assets.tables.item_info.get_data_by_id(&entry.ItemId)
            && cfg.Destructible
            && !cfg.DecomposeInfo.is_empty()
        {
            for (&out_id, &out_cnt) in cfg.DecomposeInfo.iter() {
                if out_id > 0 && out_cnt > 0 {
                    let total_out = out_cnt.saturating_mul(entry.Count);
                    if total_out > 0 {
                        rewards.push(reward::RewardItem {
                            item_id: out_id,
                            count: total_out,
                        });
                    }
                }
            }
        }
    }
    rewards
}

pub fn handle_item_decompose_preview_request(
    state: &mut State,
    req: ItemDecomposePreviewRequest,
) -> Result<ItemDecomposePreviewResponse, String> {
    let rewards = calc_decompose_rewards(
        &state.assets,
        &state.player_components.weapon,
        &state.player_components.echo,
        &req.ItemList,
    );
    let mut item_map: std::collections::BTreeMap<i32, i32> = std::collections::BTreeMap::new();
    for r in rewards {
        let e = item_map.entry(r.item_id).or_insert(0);
        *e = e.saturating_add(r.count);
    }
    Ok(ItemDecomposePreviewResponse {
        ErrorCode: Some(ErrorCode::Success),
        ItemMap: item_map,
    })
}

pub fn handle_item_decompose_request(
    state: &mut State,
    req: ItemDecomposeRequest,
) -> Result<ItemDecomposeResponse, String> {
    if req.ItemList.is_empty() {
        return Ok(ItemDecomposeResponse {
            ErrCode: Some(ErrorCode::ErrItemCount),
        });
    }

    let mut seen_incr = HashSet::new();
    let mut costs = Vec::new();
    let mut incr_weapons = Vec::new();
    let mut incr_echoes = Vec::new();

    for entry in &req.ItemList {
        if entry.IncrId > 0 {
            if !seen_incr.insert(entry.IncrId) {
                return Ok(ItemDecomposeResponse {
                    ErrCode: Some(ErrorCode::ErrPhantomConsumeItemIncrDuplicate),
                });
            }
            if let Some(w) = state.player_components.weapon.weapon_map.get(&entry.IncrId) {
                if (w.func_value & 1) != 0 || w.role_id.is_some() {
                    return Ok(ItemDecomposeResponse {
                        ErrCode: Some(if w.role_id.is_some() {
                            ErrorCode::ErrPhantomDecomposeEquiped
                        } else {
                            ErrorCode::ErrPhantomLevelUpMaterialLock
                        }),
                    });
                }
                incr_weapons.push(entry.IncrId);
            } else if let Some(e) = state.player_components.echo.echo_map.get(&entry.IncrId) {
                if (e.func_value & 1) != 0 || e.role_id.is_some() {
                    return Ok(ItemDecomposeResponse {
                        ErrCode: Some(if e.role_id.is_some() {
                            ErrorCode::ErrPhantomDecomposeEquiped
                        } else {
                            ErrorCode::ErrPhantomLevelUpMaterialLock
                        }),
                    });
                }
                let stack_max = e.stack_count.max(1);
                if entry.Count < 0 || entry.Count > stack_max {
                    return Ok(ItemDecomposeResponse {
                        ErrCode: Some(ErrorCode::ErrItemCount),
                    });
                }
                let used = if entry.Count == 0 { stack_max } else { entry.Count };
                incr_echoes.push((entry.IncrId, used));
            } else {
                return Ok(ItemDecomposeResponse {
                    ErrCode: Some(ErrorCode::ErrPhantomItemNotExist),
                });
            }
        } else if entry.ItemId > 0 && entry.Count > 0 {
            let Some(cfg) = state.assets.tables.item_info.get_data_by_id(&entry.ItemId) else {
                return Ok(ItemDecomposeResponse {
                    ErrCode: Some(ErrorCode::ErrItemCfgNotFound),
                });
            };
            if !cfg.Destructible
                || cfg.DecomposeInfo.is_empty()
                || cfg
                    .DecomposeInfo
                    .values()
                    .any(|&out_cnt| out_cnt > 0 && out_cnt.checked_mul(entry.Count).is_none())
            {
                return Ok(ItemDecomposeResponse {
                    ErrCode: Some(ErrorCode::ErrItemCount),
                });
            }
            costs.push(consume::CostItem {
                id: entry.ItemId,
                count: entry.Count,
            });
        } else {
            return Ok(ItemDecomposeResponse {
                ErrCode: Some(ErrorCode::ErrItemCount),
            });
        }
    }

    let rewards = calc_decompose_rewards(
        &state.assets,
        &state.player_components.weapon,
        &state.player_components.echo,
        &req.ItemList,
    );

    if !costs.is_empty() {
        let ok = {
            let State {
                conn,
                dirty_saves,
                fs,
                player_components,
                ..
            } = state;
            consume::consume_costs(
                conn,
                Some(dirty_saves),
                fs,
                &mut player_components.basic,
                &mut player_components.inventory,
                &costs,
            )
            .map_err(|e| e.to_string())?
        };
        if !ok {
            return Ok(ItemDecomposeResponse {
                ErrCode: Some(ErrorCode::ErrItemNotEnough),
            });
        }
    }

    for &incr_id in &incr_weapons {
        state.player_components.weapon.weapon_map.remove(&incr_id);
        PlayerWeaponComponent::delete_weapon_file(
            &state.fs,
            state.player_components.weapon.player_id,
            incr_id,
        )
        .map_err(|e| e.to_string())?;
    }
    let mut removed_echoes = Vec::new();
    let mut updated_echoes = Vec::new();
    for &(incr_id, used_count) in &incr_echoes {
        let remove_full = if let Some(e) = state.player_components.echo.echo_map.get_mut(&incr_id) {
            let remaining = e.stack_count.max(1) - used_count;
            if remaining <= 0 {
                true
            } else {
                e.stack_count = remaining;
                updated_echoes.push(e.to_proto(incr_id));
                false
            }
        } else {
            false
        };
        if remove_full {
            state.player_components.echo.echo_map.remove(&incr_id);
            PlayerEchoComponent::delete_echo_file(
                &state.fs,
                state.player_components.echo.player_id,
                incr_id,
            )
            .map_err(|e| e.to_string())?;
            removed_echoes.push(incr_id);
        } else {
            state.dirty_saves.mark_echo_dirty(incr_id);
        }
    }

    if !incr_weapons.is_empty() {
        state.dirty_saves.mark_weapon_all_dirty();
        state.conn.push(
            WeaponItemRemoveNotify::MSG_ID,
            &WeaponItemRemoveNotify {
                WeaponItemIncrIdList: incr_weapons,
            },
        );
    }
    if !removed_echoes.is_empty() {
        state.dirty_saves.mark_echo_all_dirty();
        state.conn.push(
            PhantomItemRemoveNotify::MSG_ID,
            &PhantomItemRemoveNotify {
                PhantomItemIncrIdList: removed_echoes,
            },
        );
    }
    if !updated_echoes.is_empty() {
        state.conn.push(
            PhantomItemUpdateNotify::MSG_ID,
            &PhantomItemUpdateNotify {
                UpdateInfo: updated_echoes,
            },
        );
    }
    if !rewards.is_empty() {
        let mut rctx = state.reward_context();
        reward::grant_items(&mut rctx, 0, true, &rewards, 1).map_err(|e| e.to_string())?;
    }
    Ok(ItemDecomposeResponse {
        ErrCode: Some(ErrorCode::Success),
    })
}

pub fn handle_gift_pack_preview_request(
    state: &mut State,
    req: GiftPackPreviewRequest,
) -> Result<GiftPackPreviewResponse, String> {
    let mut preview = std::collections::BTreeMap::new();
    if let Some(pkg) = state
        .assets
        .tables
        .gift_package
        .get_data_by_id(&req.GiftPackId)
    {
        for &k in pkg.Content.keys() {
            if state
                .assets
                .tables
                .phantom_item
                .get_data_by_id(&k)
                .is_some()
            {
                preview.insert(
                    k,
                    PhantomItem {
                        Id: k,
                        PhantomLevel: 0,
                        ..Default::default()
                    },
                );
            }
        }
    }
    Ok(GiftPackPreviewResponse {
        PhantomPreview: preview,
    })
}

#[derive(Clone)]
struct InstExchangeCfg {
    waveplate_cost: i32,
    drops_by_world_level: std::collections::BTreeMap<i32, i32>,
}

fn inst_exchange_cfg(assets: &Assets, exchange_id: i32) -> Option<InstExchangeCfg> {
    if exchange_id <= 0 {
        return None;
    }
    static CACHE: OnceLock<HashMap<i32, InstExchangeCfg>> = OnceLock::new();
    let map = CACHE.get_or_init(|| {
        let mut out = HashMap::new();
        for entry in assets.read_raw_json_array("ExchangeReward") {
            let Some(obj) = entry.as_object() else {
                continue;
            };
            let Some(id) = obj.get("Id").and_then(Value::as_i64).and_then(|v| i32::try_from(v).ok()) else {
                continue;
            };
            let wp = obj
                .get("Cost")
                .and_then(Value::as_object)
                .and_then(|m| m.get("5"))
                .and_then(Value::as_i64)
                .map_or(0, |v| v.clamp(0, i64::from(i32::MAX)) as i32);
            let mut drops = std::collections::BTreeMap::new();
            if let Some(rew_obj) = obj.get("RewardId").and_then(Value::as_object) {
                for (k, v) in rew_obj {
                    if let (Ok(wl), Some(did)) = (k.parse::<i32>(), v.as_i64())
                        && did > 0
                    {
                        drops.insert(wl, did.clamp(0, i64::from(i32::MAX)) as i32);
                    }
                }
            }
            out.insert(
                id,
                InstExchangeCfg {
                    waveplate_cost: wp,
                    drops_by_world_level: drops,
                },
            );
        }
        out
    });
    map.get(&exchange_id).cloned()
}

pub fn handle_get_inst_exchange_reward_request(
    state: &mut State,
    req: GetInstExchangeRewardRequest,
) -> Result<GetInstExchangeRewardResponse, String> {
    let cnt = req.ExchangeCount;
    if cnt <= 0 {
        return Ok(GetInstExchangeRewardResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
        });
    }
    let inst_id = state.scene.as_ref().map_or(0, |s| s.instance_id);
    let inst_cfg = if inst_id > 0 {
        state
            .assets
            .tables
            .instance_dungeon
            .get_data_by_id(&inst_id)
            .map(|r| r.into_owned())
    } else {
        None
    };
    let candidate_ids = inst_cfg.as_ref().map_or([0, 0, 0], |ic| {
        [ic.ExchangeRewardId, ic.RepeatRewardId, ic.RewardId]
    });
    let mut matched_ex: Option<InstExchangeCfg> = None;
    let mut fallback_drop_id = 0i32;
    for cid in candidate_ids {
        if cid <= 0 {
            continue;
        }
        if let Some(ex) = inst_exchange_cfg(&state.assets, cid) {
            matched_ex = Some(ex);
            break;
        }
        if fallback_drop_id == 0 {
            fallback_drop_id = cid;
        }
    }

    if inst_id <= 0 || matched_ex.is_none() {
        return Ok(GetInstExchangeRewardResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
        });
    }

    let unit_wp_cost = matched_ex.as_ref().map_or(60, |ex| ex.waveplate_cost);
    let Some(waveplate_cost) = cnt.checked_mul(unit_wp_cost) else {
        return Ok(GetInstExchangeRewardResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
        });
    };
    if waveplate_cost > 0 {
        let ok = {
            let State {
                conn,
                dirty_saves,
                player_components,
                ..
            } = state;
            energy::consume_waveplate(conn, dirty_saves, &mut player_components.basic, waveplate_cost)
                .map_err(|e| e.to_string())?
        };
        if !ok {
            return Ok(GetInstExchangeRewardResponse {
                ErrorCode: Some(ErrorCode::ErrItemNotEnough),
            });
        }
    }
    let _ = state
        .player_components
        .progress
        .info
        .add_key_int("inst_exchange_count", i64::from(cnt));
    state.dirty_saves.mark_progress_dirty();

    let world_level = state.player_components.basic.info.attributes.cur_world_level;
    let resolved_drop_id = matched_ex
        .as_ref()
        .and_then(|ex| {
            ex.drops_by_world_level
                .get(&world_level)
                .or_else(|| ex.drops_by_world_level.range(..=world_level).next_back().map(|(_, v)| v))
                .or_else(|| ex.drops_by_world_level.values().next())
                .copied()
        })
        .unwrap_or(fallback_drop_id);

    if resolved_drop_id > 0 {
        for _ in 0..cnt {
            let mut rctx = state.reward_context();
            let _ = reward::grant_drop_package_popup(&mut rctx, resolved_drop_id, 1)
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(GetInstExchangeRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_hand_in_item_request(
    state: &mut State,
    events: &mut EventQueue,
    req: HandInItemRequest,
) -> Result<HandInItemResponse, String> {
    #[derive(Clone, Copy)]
    enum HandInTarget {
        Quest,
        LevelPlay,
    }

    let mut costs = Vec::new();
    for hand_in in &req.HandInItem {
        for info in &hand_in.HandItemInfo {
            if info.ItemId > 0 && info.Num > 0 {
                costs.push(consume::CostItem {
                    id: info.ItemId,
                    count: info.Num,
                });
            }
        }
    }
    let target = if req.NodeId > 0 {
        let (is_lp, _) = decode_tree_inc_id(req.TreeIncId);
        let resolved = {
            let mut qctx = state.quest_context(events);
            if is_lp {
                LevelPlayContext::from_quest_ctx(&mut qctx)
                    .and_then(|lp_ctx| {
                        level_play::active_hand_in_items_level_play_requirements(
                            &lp_ctx,
                            req.TreeOwnerId,
                            req.TreeIncId,
                            req.NodeId,
                        )
                    })
                    .map(|(needs, reqs)| (HandInTarget::LevelPlay, needs, reqs))
            } else if let Some((needs, reqs)) =
                quest_engine::events::active_hand_in_items_node_requirements(
                    &qctx,
                    req.TreeOwnerId.max(0),
                    req.TreeIncId,
                    req.NodeId,
                )
            {
                Some((HandInTarget::Quest, needs, reqs))
            } else if req.TreeIncId <= 0 {
                LevelPlayContext::from_quest_ctx(&mut qctx)
                    .and_then(|lp_ctx| {
                        level_play::active_hand_in_items_level_play_requirements(
                            &lp_ctx,
                            req.TreeOwnerId,
                            req.TreeIncId,
                            req.NodeId,
                        )
                    })
                    .map(|(needs, reqs)| (HandInTarget::LevelPlay, needs, reqs))
            } else {
                None
            }
        };
        let Some((tgt, needs_items, reqs)) = resolved else {
            return Ok(HandInItemResponse {
                ErrorId: Some(ErrorCode::ErrTreeNodeNotActive),
            });
        };
        if !reqs.is_empty() {
            let mut pool_counts: HashMap<i32, i32> = HashMap::new();
            for c in &costs {
                let Some(next) = pool_counts.get(&c.id).copied().unwrap_or(0).checked_add(c.count)
                else {
                    return Ok(HandInItemResponse {
                        ErrorId: Some(ErrorCode::RequestParamError),
                    });
                };
                pool_counts.insert(c.id, next);
            }
            for (allowed_ids, need_cnt) in &reqs {
                let mut left = *need_cnt;
                for &aid in allowed_ids {
                    if let Some(avail) = pool_counts.get_mut(&aid)
                        && *avail > 0
                        && left > 0
                    {
                        let take = (*avail).min(left);
                        *avail -= take;
                        left -= take;
                    }
                }
                if left > 0 {
                    return Ok(HandInItemResponse {
                        ErrorId: Some(ErrorCode::ErrItemNotEnough),
                    });
                }
            }
            if pool_counts.values().any(|&rem| rem > 0) {
                return Ok(HandInItemResponse {
                    ErrorId: Some(ErrorCode::RequestParamError),
                });
            }
        } else if needs_items && costs.is_empty() {
            return Ok(HandInItemResponse {
                ErrorId: Some(ErrorCode::ErrItemNotEnough),
            });
        }
        Some(tgt)
    } else {
        None
    };

    if !costs.is_empty() {
        let ok = {
            let State {
                conn,
                dirty_saves,
                fs,
                player_components,
                ..
            } = state;
            consume::consume_costs(
                conn,
                Some(dirty_saves),
                fs,
                &mut player_components.basic,
                &mut player_components.inventory,
                &costs,
            )
            .map_err(|e| e.to_string())?
        };
        if !ok {
            return Ok(HandInItemResponse {
                ErrorId: Some(ErrorCode::ErrItemNotEnough),
            });
        }
    }
    if let Some(tgt) = target {
        let mut qctx = state.quest_context(events);
        match tgt {
            HandInTarget::Quest => {
                let _ = quest_engine::events::on_hand_in_items_node(
                    &mut qctx,
                    req.TreeOwnerId.max(0),
                    req.TreeIncId,
                    req.NodeId,
                )
                .map_err(|e| e.to_string())?;
            }
            HandInTarget::LevelPlay => {
                if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(&mut qctx) {
                    let _ = level_play::on_hand_in_items_level_play_node(
                        &mut lp_ctx,
                        req.TreeOwnerId.max(0),
                        req.TreeIncId,
                        req.NodeId,
                    )
                    .map_err(|e| e.to_string())?;
                }
            }
        }
    }
    Ok(HandInItemResponse {
        ErrorId: Some(ErrorCode::Success),
    })
}

pub fn handle_new_hand_in_item_request(
    state: &mut State,
    events: &mut EventQueue,
    req: NewHandInItemRequest,
) -> Result<NewHandInItemResponse, String> {
    if let Some(pm) = req.ProjectionMachine
        && pm.ItemId > 0
    {
        let cost = [consume::CostItem {
            id: pm.ItemId,
            count: 1,
        }];
        let ok = {
            let State {
                conn,
                dirty_saves,
                fs,
                player_components,
                ..
            } = state;
            consume::consume_costs(
                conn,
                Some(dirty_saves),
                fs,
                &mut player_components.basic,
                &mut player_components.inventory,
                &cost,
            )
            .map_err(|e| e.to_string())?
        };
        if !ok {
            return Ok(NewHandInItemResponse {
                ErrorCode: Some(ErrorCode::ErrItemNotEnough),
            });
        }
        state
            .player_components
            .progress
            .info
            .set_key_int(&format!("handin_pm:{}", pm.EntityCfgId), i64::from(pm.ItemId));
        let _ = state
            .player_components
            .progress
            .info
            .add_key_int("handin_pm:cnt", 1);
        state.dirty_saves.mark_progress_dirty();

        let mut qctx = state.quest_context(events);
        quest_engine::events::on_condition_event(
            &mut qctx,
            quest_engine::events::QuestEventKind::NewHandInItems,
            pm.EntityCfgId,
            pm.ItemId,
        )
        .map_err(|e| e.to_string())?;
        quest_engine::on_condition_state_changed(&mut qctx).map_err(|e| e.to_string())?;
    }
    Ok(NewHandInItemResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_hand_in_ming_su_request(
    state: &mut State,
    events: &mut EventQueue,
    req: HandInMingSuRequest,
) -> Result<HandInMingSuResponse, String> {
    let Some(pool) = state
        .assets
        .tables
        .dragon_pool
        .get_data_by_id(&req.DragonPoolId)
        .map(|r| r.into_owned())
    else {
        return Ok(HandInMingSuResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
            ..Default::default()
        });
    };
    let lvl_k = format!("mingsu:lvl:{}", req.DragonPoolId);
    let inj_k = format!("mingsu:inj:{}", req.DragonPoolId);
    let cur_lvl = state
        .player_components
        .progress
        .info
        .get_key_int(&lvl_k)
        .max(0) as usize;
    if cur_lvl >= pool.Goal.len() {
        return Ok(HandInMingSuResponse {
            ErrorCode: Some(ErrorCode::Success),
            DragonPoolId: req.DragonPoolId,
            Level: cur_lvl as i32,
            InjectedCoreItemCount: state
                .player_components
                .progress
                .info
                .get_key_int(&inj_k)
                .max(0) as i32,
            LevelGains: state
                .player_components
                .progress
                .info
                .get_key_int(&format!("mingsu:claimed_lvl:{}", req.DragonPoolId))
                .max(0) as i32,
        });
    }

    let core_id = pool.CoreId;
    if core_id > 0 {
        let owned = state.player_components.inventory.info.normal_item_count(core_id);
        if owned <= 0 {
            return Ok(HandInMingSuResponse {
                ErrorCode: Some(ErrorCode::ErrItemNotEnough),
                ..Default::default()
            });
        }
        let cur_inj = state
            .player_components
            .progress
            .info
            .get_key_int(&inj_k)
            .max(0) as i32;
        let next_goal = pool.Goal[cur_lvl];
        let needed = (next_goal - cur_inj).max(1);
        let take = owned.min(needed);
        let cost = [consume::CostItem {
            id: core_id,
            count: take,
        }];
        let ok = {
            let State {
                conn,
                dirty_saves,
                fs,
                player_components,
                ..
            } = state;
            consume::consume_costs(
                conn,
                Some(dirty_saves),
                fs,
                &mut player_components.basic,
                &mut player_components.inventory,
                &cost,
            )
            .map_err(|e| e.to_string())?
        };
        if !ok {
            return Ok(HandInMingSuResponse {
                ErrorCode: Some(ErrorCode::ErrItemNotEnough),
                ..Default::default()
            });
        }
        let mut rem_inj = cur_inj.saturating_add(take);
        let mut new_lvl = cur_lvl;
        while new_lvl < pool.Goal.len() && rem_inj >= pool.Goal[new_lvl] {
            rem_inj -= pool.Goal[new_lvl];
            new_lvl += 1;
        }
        state
            .player_components
            .progress
            .info
            .set_key_int(&inj_k, i64::from(rem_inj));
        state
            .player_components
            .progress
            .info
            .set_key_int(&lvl_k, new_lvl as i64);
        state.dirty_saves.mark_progress_dirty();
        if pool.AutoTake && new_lvl > cur_lvl {
            claim_ming_su_levels(state, Some(&pool), req.DragonPoolId, new_lvl as i32)?;
        }
        let claimed_lvl = state
            .player_components
            .progress
            .info
            .get_key_int(&format!("mingsu:claimed_lvl:{}", req.DragonPoolId))
            .max(0) as i32;
        if new_lvl > cur_lvl {
            let mut qctx = state.quest_context(events);
            if let Err(err) = quest_engine::on_condition_state_changed(&mut qctx) {
                tracing::warn!("on_hand_in_ming_su hook error: {err}");
            }
        }
        return Ok(HandInMingSuResponse {
            ErrorCode: Some(ErrorCode::Success),
            DragonPoolId: req.DragonPoolId,
            Level: new_lvl as i32,
            InjectedCoreItemCount: rem_inj,
            LevelGains: claimed_lvl,
        });
    }

    let next_lvl = state
        .player_components
        .progress
        .info
        .add_key_int(&lvl_k, 1) as i32;
    state.dirty_saves.mark_progress_dirty();
    if pool.AutoTake {
        claim_ming_su_levels(state, Some(&pool), req.DragonPoolId, next_lvl)?;
    }
    let claimed_lvl = state
        .player_components
        .progress
        .info
        .get_key_int(&format!("mingsu:claimed_lvl:{}", req.DragonPoolId))
        .max(0) as i32;
    let mut qctx = state.quest_context(events);
    if let Err(err) = quest_engine::on_condition_state_changed(&mut qctx) {
        tracing::warn!("on_hand_in_ming_su hook error: {err}");
    }
    Ok(HandInMingSuResponse {
        ErrorCode: Some(ErrorCode::Success),
        DragonPoolId: req.DragonPoolId,
        Level: next_lvl,
        InjectedCoreItemCount: next_lvl,
        LevelGains: claimed_lvl,
    })
}

fn claim_ming_su_levels(
    state: &mut State,
    pool: Option<&sonoro_gamesv_data::inline_tables::DragonPool>,
    pool_id: i32,
    up_to_lvl: i32,
) -> Result<i32, String> {
    let claimed_lvl_k = format!("mingsu:claimed_lvl:{pool_id}");
    let mut highest_claimed = state
        .player_components
        .progress
        .info
        .get_key_int(&claimed_lvl_k)
        .max(0) as i32;
    for lv in 1..=up_to_lvl {
        let clm_k = format!("mingsu:clm:{pool_id}:{lv}");
        if state.player_components.progress.info.mark_claim(&clm_k) {
            state.dirty_saves.mark_progress_dirty();
            let drop_id = pool
                .and_then(|p| p.DropIds.get((lv - 1) as usize).copied())
                .unwrap_or(0);
            let mut rctx = state.reward_context();
            if drop_id > 0 {
                reward::grant_drop_package_popup(&mut rctx, drop_id, 19500)
                    .map_err(|e| e.to_string())?;
            } else {
                reward::grant_items(
                    &mut rctx,
                    0,
                    true,
                    &[
                        reward::RewardItem {
                            item_id: 3,
                            count: 50,
                        },
                        reward::RewardItem {
                            item_id: 2,
                            count: 15000,
                        },
                    ],
                    19500,
                )
                .map_err(|e| e.to_string())?;
            }
        }
        if lv > highest_claimed {
            highest_claimed = lv;
        }
    }
    if highest_claimed > 0 {
        state
            .player_components
            .progress
            .info
            .set_key_int(&claimed_lvl_k, i64::from(highest_claimed));
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(highest_claimed)
}

pub fn handle_ming_su_hand_reward_request(
    state: &mut State,
    req: MingSuHandRewardRequest,
) -> Result<MingSuHandRewardResponse, String> {
    let pool = state
        .assets
        .tables
        .dragon_pool
        .get_data_by_id(&req.DragonPoolId)
        .map(|r| r.into_owned());
    let lvl_k = format!("mingsu:lvl:{}", req.DragonPoolId);
    let cur_lvl = state
        .player_components
        .progress
        .info
        .get_key_int(&lvl_k)
        .max(0) as i32;
    if cur_lvl <= 0 {
        return Ok(MingSuHandRewardResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
            LevelGains: 0,
        });
    }
    let highest_claimed = claim_ming_su_levels(state, pool.as_ref(), req.DragonPoolId, cur_lvl)?;
    Ok(MingSuHandRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
        LevelGains: highest_claimed,
    })
}
