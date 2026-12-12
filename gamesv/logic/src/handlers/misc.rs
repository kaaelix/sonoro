use std::collections::{BTreeMap, HashSet};
use std::io;
use std::sync::OnceLock;

use serde_json::Value;
use sonoro_common::fs::FileSystem;
use sonoro_gamesv_data::Assets;
use sonoro_proto::pb::{
    AdviceSettingNotify, BuffItem, BuffItemNotify, CalabashLevelsRewardNotify,
    CommonUiSettingNotify, ControlInfoNotify, CountryExploreLevel, ExploreLevelNotify,
    ExploreProgressRewardIdsNotify, InstDataNotify, InstEnterInfoPb, ItemPkgOpenNotify,
    LevelPlayInfo, LevelPlayInfoNotify, MapMarkInfoNotify, MapMarkShowInfo, MapUnlockFieldNotify,
    MobileButtonSetting, MoonChasingTargetGetCountNotify,
    MoonChasingTrackMoonHandbookRewardNotify, MultiMapInfoNotify, PassiveSkillNotify,
    PlayerVarNotify, RoguelikeCurrencyNotify, RoleConfigInfo, RoleConfigInfoNotify,
    SettingNotify, SilenceNpcNotify, TemporaryTeleportAllInfoNotify, TreasureBoxSlotAllInfoNotify,
    TreasureBoxSlotInfo, VarDefinePb, VarDefinePbValueOneof,
};

use crate::component::player::{
    PlayerBasicComponent, PlayerCosmeticComponent, PlayerEchoComponent, PlayerInventoryComponent,
    PlayerMailComponent, PlayerMapComponent, PlayerProgressComponent, PlayerQuestComponent,
    PlayerRoleComponent,
};
use crate::helpers::quest_types::{ActivityNotifyFn, QuestContext};
use crate::helpers::{calabash, condition, energy, pb_kv, phantom_projector, quest_engine};
use crate::schedulers::DirtySaveQueue;
use crate::sink::PushSink;

fn build_player_var_notify(
    quest_comp: &PlayerQuestComponent,
    progress_comp: &PlayerProgressComponent,
) -> PlayerVarNotify {
    let mut entries = BTreeMap::new();
    for str_entry in &progress_comp.info.dynamic.strs {
        let Some(name) = str_entry.key.strip_prefix("var:") else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let has_int_shadow = progress_comp
            .info
            .dynamic
            .ints
            .iter()
            .any(|i| i.key == str_entry.key);
        let var_def = if has_int_shadow && let Ok(fv) = str_entry.val.parse::<f32>() {
            VarDefinePb {
                VarType: 3,
                Value: Some(VarDefinePbValueOneof::Float(fv)),
            }
        } else {
            VarDefinePb {
                VarType: 2,
                Value: Some(VarDefinePbValueOneof::String(str_entry.val.as_bytes().to_vec())),
            }
        };
        entries.insert(name.as_bytes().to_vec(), var_def);
    }
    for int_entry in &progress_comp.info.dynamic.ints {
        let Some(name) = int_entry.key.strip_prefix("var:") else {
            continue;
        };
        if name.is_empty() || entries.contains_key(name.as_bytes()) {
            continue;
        }
        let is_bool = quest_comp
            .info
            .vars
            .iter()
            .any(|v| v.key == name && v.bool_val);
        let var_def = if is_bool {
            VarDefinePb {
                VarType: 0,
                Value: Some(VarDefinePbValueOneof::Boolean(int_entry.val != 0)),
            }
        } else {
            VarDefinePb {
                VarType: 1,
                Value: Some(VarDefinePbValueOneof::Int(int_entry.val)),
            }
        };
        entries.insert(name.as_bytes().to_vec(), var_def);
    }
    PlayerVarNotify { VarInfos: entries }
}

#[allow(clippy::too_many_arguments)]
pub fn push_data<S: PushSink + ?Sized>(
    sink: &mut S,
    fs: &FileSystem,
    assets: &Assets,
    role_comp: &PlayerRoleComponent,
    echo_comp: &PlayerEchoComponent,
    cosmetic_comp: &PlayerCosmeticComponent,
    map_comp: &PlayerMapComponent,
    basic_comp: &mut PlayerBasicComponent,
    inventory_comp: &PlayerInventoryComponent,
    quest_comp: &PlayerQuestComponent,
    mail_comp: &mut PlayerMailComponent,
    progress_comp: &PlayerProgressComponent,
    instance_id: i32,
    dirty_saves: &mut DirtySaveQueue,
    activity_notify: Option<ActivityNotifyFn<S>>,
) -> io::Result<()> {
    let role_configs: Vec<RoleConfigInfo> = role_comp
        .role_map
        .iter()
        .map(|(&role_id, r)| RoleConfigInfo {
            RoleId: role_id,
            SkillBranch: r.skill_branch,
        })
        .collect();
    sink.push(
        RoleConfigInfoNotify::MSG_ID,
        &RoleConfigInfoNotify {
            RoleConfigs: role_configs,
        },
    );

    condition::push_func_open_notify(
        sink,
        assets,
        basic_comp,
        echo_comp,
        inventory_comp,
        map_comp,
        quest_comp,
        Some(role_comp),
        Some(progress_comp),
        None,
    );

    if let Some(notify_fn) = activity_notify {
        notify_fn(
            sink,
            assets,
            progress_comp,
            basic_comp,
            echo_comp,
            inventory_comp,
            map_comp,
            quest_comp,
            Some(role_comp),
            basic_comp.player_id,
        );
    }

    sink.push(
        AdviceSettingNotify::MSG_ID,
        &AdviceSettingNotify {
            IsShow: progress_comp.info.get_key_int("advice:show") != 0,
        },
    );
    sink.push(
        ControlInfoNotify::MSG_ID,
        &ControlInfoNotify {
            ForbidList: Vec::new(),
        },
    );
    sink.push(
        InstDataNotify::MSG_ID,
        &build_inst_data_notify_with_progress(assets, quest_comp, Some(progress_comp)),
    );
    let calabash_notify = calabash::build_msg_notify(assets, basic_comp, echo_comp);
    sink.push(sonoro_proto::pb::CalabashMsgNotify::MSG_ID, &calabash_notify);
    let projector_notify = phantom_projector::build_unlock_notify_for_player(
        assets,
        basic_comp.player_id,
        &echo_comp.calabash_info,
        &cosmetic_comp.info,
    );
    sink.push(
        sonoro_proto::pb::PhantomInteractionUnlockNotify::MSG_ID,
        &projector_notify,
    );
    sink.push(
        CalabashLevelsRewardNotify::MSG_ID,
        &CalabashLevelsRewardNotify {
            RewardedLevels: echo_comp.calabash_info.rewarded_levels.clone(),
        },
    );

    sink.push(
        ItemPkgOpenNotify::MSG_ID,
        &ItemPkgOpenNotify {
            OpenPkg: (0..8).collect(),
        },
    );

    let now_sec = energy::now_seconds();
    let now_ms = now_sec * 1000;
    let buff_cds: Vec<BuffItem> = progress_comp
        .info
        .dynamic
        .ints
        .iter()
        .filter_map(|entry| {
            let rest = entry.key.strip_prefix("buff_cd:")?;
            if entry.val <= now_ms {
                return None;
            }
            let item_id = rest.parse::<i32>().ok()?;
            Some(BuffItem {
                ItemId: item_id,
                CdTime: entry.val,
            })
        })
        .collect();
    sink.push(
        BuffItemNotify::MSG_ID,
        &BuffItemNotify {
            ItemBuffList: buff_cds,
            EquipItemList: Vec::new(),
        },
    );

    let _ = fs;
    energy::sync_and_save(dirty_saves, basic_comp)?;
    energy::push_energy_notify(sink, basic_comp);

    if mail_comp.info.prune_expired(now_sec) {
        dirty_saves.mark_mail_dirty();
    }

    sink.push(
        LevelPlayInfoNotify::MSG_ID,
        &build_level_play_info_notify_with_progress(
            assets,
            basic_comp,
            quest_comp,
            Some(progress_comp),
        ),
    );
    sink.push(
        MapMarkInfoNotify::MSG_ID,
        &build_map_mark_info_notify_with_ctx(
            assets,
            map_comp,
            basic_comp,
            quest_comp,
            Some(inventory_comp),
            Some(progress_comp),
        ),
    );
    push_map_and_explore_sync(
        sink,
        assets,
        map_comp,
        progress_comp,
        quest_comp,
        instance_id,
    );
    sink.push(
        PlayerVarNotify::MSG_ID,
        &build_player_var_notify(quest_comp, progress_comp),
    );
    sink.push(
        RoguelikeCurrencyNotify::MSG_ID,
        &RoguelikeCurrencyNotify::default(),
    );
    sink.push(PassiveSkillNotify::MSG_ID, &PassiveSkillNotify::default());
    sink.push(
        sonoro_proto::pb::MailInfosNotify::MSG_ID,
        &mail_comp.info.to_proto_notify(),
    );
    let mobile_btn_settings =
        pb_kv::load_msgs_by_prefix::<MobileButtonSetting>(progress_comp, "ui:mobile_btn:");
    sink.push(
        SettingNotify::MSG_ID,
        &SettingNotify {
            MobileButtonSettings: mobile_btn_settings,
        },
    );
    let common_touch_settings =
        pb_kv::load_msgs_by_prefix::<MobileButtonSetting>(progress_comp, "ui:touch_btn:");
    if !common_touch_settings.is_empty() {
        sink.push(
            CommonUiSettingNotify::MSG_ID,
            &CommonUiSettingNotify {
                CommonUiButtonSetting: common_touch_settings,
            },
        );
    }
    sink.push(
        MoonChasingTrackMoonHandbookRewardNotify::MSG_ID,
        &MoonChasingTrackMoonHandbookRewardNotify::default(),
    );
    sink.push(
        MoonChasingTargetGetCountNotify::MSG_ID,
        &MoonChasingTargetGetCountNotify::default(),
    );
    sink.push(SilenceNpcNotify::MSG_ID, &SilenceNpcNotify::default());
    Ok(())
}

fn multi_map_rules(assets: &Assets) -> &'static [(i32, i32, Vec<i32>, i32)] {
    static RULES: OnceLock<Vec<(i32, i32, Vec<i32>, i32)>> = OnceLock::new();
    RULES.get_or_init(|| {
        assets
            .read_raw_json_array("MultiMap")
            .into_iter()
            .filter_map(|row| {
                let id = row.get("Id").and_then(Value::as_i64)? as i32;
                let map_id = row.get("MapId").and_then(Value::as_i64).unwrap_or(0) as i32;
                let cond_id = row
                    .get("ConditionId")
                    .and_then(Value::as_i64)
                    .unwrap_or(0) as i32;
                let areas = row
                    .get("Area")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_i64().map(|x| x as i32))
                            .collect()
                    })
                    .unwrap_or_default();
                Some((id, map_id, areas, cond_id))
            })
            .collect()
    })
}

fn map_block_rules(assets: &Assets) -> &'static [(i32, i32)] {
    static RULES: OnceLock<Vec<(i32, i32)>> = OnceLock::new();
    RULES.get_or_init(|| {
        assets
            .read_raw_json_array("MapBlockInfo")
            .into_iter()
            .filter_map(|row| {
                let block_id = row.get("BlockId").and_then(Value::as_i64)? as i32;
                let map_id = row.get("MapId").and_then(Value::as_i64).unwrap_or(0) as i32;
                Some((block_id, map_id))
            })
            .collect()
    })
}

pub fn build_multi_map_info_notify(
    assets: &Assets,
    map_comp: &PlayerMapComponent,
    progress_comp: &PlayerProgressComponent,
    quest_comp: &PlayerQuestComponent,
    instance_id: i32,
) -> MultiMapInfoNotify {
    let progress = &progress_comp.info;
    let map_info = &map_comp.info;
    let quest_info = &quest_comp.info;
    let cur_map_id = assets.resolve_map_config_id(instance_id);

    let multi_rules = multi_map_rules(assets);
    let multi_maps: Vec<i32> = if multi_rules.is_empty() {
        assets
            .tables
            .multi_map
            .items
            .iter()
            .filter(|m| {
                progress.has_claim(&format!("map_unlock:multi:{}", m.Id))
                    || progress.get_key_int(&format!("map_unlock:multi:{}", m.Id)) > 0
            })
            .map(|m| m.Id)
            .collect()
    } else {
        multi_rules
            .iter()
            .filter(|(id, map_id, areas, cond_id)| {
                progress.has_claim(&format!("map_unlock:multi:{id}"))
                    || progress.get_key_int(&format!("map_unlock:multi:{id}")) > 0
                    || (*cond_id == 0
                        && (*map_id == cur_map_id || *map_id == 8)
                        && (areas.is_empty()
                            || areas
                                .iter()
                                .any(|a| map_info.unlocked_areas.contains(a))))
            })
            .map(|(id, _, _, _)| *id)
            .collect()
    };

    let block_rules = map_block_rules(assets);
    let mut unlocked_map_ids = Vec::new();
    if cur_map_id > 0 {
        unlocked_map_ids.push(cur_map_id);
    }
    for &tid in &map_info.unlocked_teleporters {
        if let Some(tp) = assets.tables.teleporter.get_data_by_id(&tid)
            && !unlocked_map_ids.contains(&tp.MapId)
        {
            unlocked_map_ids.push(tp.MapId);
        }
    }
    let map_blocks: Vec<i32> = if block_rules.is_empty() {
        assets
            .tables
            .map_block_info
            .items
            .iter()
            .filter(|b| {
                b.BlockId == 1
                    || progress.has_claim(&format!("map_unlock:block:{}", b.BlockId))
                    || progress.get_key_int(&format!("map_unlock:block:{}", b.BlockId)) > 0
            })
            .map(|b| b.BlockId)
            .collect()
    } else {
        block_rules
            .iter()
            .filter(|(block_id, map_id)| {
                *block_id == 1
                    || progress.has_claim(&format!("map_unlock:block:{block_id}"))
                    || progress.get_key_int(&format!("map_unlock:block:{block_id}")) > 0
                    || (*map_id != 8
                        && (unlocked_map_ids.contains(map_id)
                            || quest_info.completed_dungeons.contains(map_id)))
            })
            .map(|(block_id, _)| *block_id)
            .collect()
    };

    MultiMapInfoNotify {
        UnlockMultiMapId: multi_maps,
        UnlockBlockId: map_blocks,
    }
}

pub fn compute_area_explore_percent(
    assets: &Assets,
    map_comp: &PlayerMapComponent,
    progress_comp: &PlayerProgressComponent,
    area_id: i32,
) -> i32 {
    let mut pct = 0i32;

    for &rid in &map_comp.info.claimed_area_rewards {
        if let Some(cfg) = assets.tables.explore_progress_reward.get_data_by_id(&rid)
            && cfg.Area == area_id
            && cfg.NeedExploreProgress > pct
        {
            pct = cfg.NeedExploreProgress;
        }
    }

    if let Some(es) = assets.tables.explore_score.get_data_by_id(&area_id) {
        for &step in es.Score.keys() {
            let key = format!("explore_score:{area_id}:{step}");
            if progress_comp.info.has_claim(&key) && step > pct {
                pct = step;
            }
        }
    }

    let mut total_tp = 0i32;
    let mut unlocked_tp = 0i32;
    for &tp_idx in assets.indexes.teleporter_indices_for_area(area_id) {
        let tp = &assets.tables.teleporter.items[tp_idx as usize];
        total_tp += 1;
        if map_comp.info.unlocked_teleporters.contains(&tp.Id) {
            unlocked_tp += 1;
        }
    }
    if total_tp > 0 {
        let tp_pct = (unlocked_tp * 100) / total_tp;
        if tp_pct > pct {
            pct = tp_pct;
        }
    }

    if pct == 0 && map_comp.info.unlocked_areas.contains(&area_id) {
        pct = 10;
    }
    pct.clamp(0, 100)
}

pub fn compute_country_explore_score(
    assets: &Assets,
    progress_comp: &PlayerProgressComponent,
    country_id: i32,
) -> i32 {
    let mut total_score = 0i32;
    for area in &assets.tables.area.items {
        if area.CountryId != country_id {
            continue;
        }
        let Some(es) = assets.tables.explore_score.get_data_by_id(&area.AreaId) else {
            continue;
        };
        for (&step, &pts) in es.Score.iter() {
            let key = format!("explore_score:{}:{step}", area.AreaId);
            if progress_comp.info.has_claim(&key) {
                total_score += pts;
            }
        }
    }
    total_score
}

pub fn build_country_explore_level_entries(
    assets: &Assets,
    progress_comp: &PlayerProgressComponent,
    country_filter: Option<i32>,
) -> Vec<CountryExploreLevel> {
    let mut levels: Vec<CountryExploreLevel> = Vec::new();
    for rw in &assets.tables.explore_reward.items {
        if let Some(cid) = country_filter
            && rw.Country != cid
        {
            continue;
        }
        if levels.iter().any(|entry| entry.CountryId == rw.Country) {
            continue;
        }
        let score = compute_country_explore_score(assets, progress_comp, rw.Country);
        let mut lvl = 0i32;
        let mut max_lvl = 0i32;
        for r in &assets.tables.explore_reward.items {
            if r.Country != rw.Country {
                continue;
            }
            if r.ExploreLevel > max_lvl {
                max_lvl = r.ExploreLevel;
            }
            if r.NeedScore > 0 && score >= r.NeedScore && r.ExploreLevel + 1 > lvl {
                lvl = r.ExploreLevel + 1;
            }
        }
        levels.push(CountryExploreLevel {
            CountryId: rw.Country,
            ExploreLevel: lvl.min(max_lvl),
        });
    }
    levels
}

pub fn build_temporary_teleport_all_info_notify(
    map_comp: &PlayerMapComponent,
) -> Option<TemporaryTeleportAllInfoNotify> {
    if map_comp.info.temp_teleports.is_empty() {
        return None;
    }
    Some(TemporaryTeleportAllInfoNotify {
        AllTemporaryTeleportInfo: map_comp
            .info
            .temp_teleports
            .iter()
            .map(|tp| tp.to_pb())
            .collect(),
    })
}

pub fn build_treasure_box_slot_all_info_notify(
    progress_comp: &PlayerProgressComponent,
) -> Option<TreasureBoxSlotAllInfoNotify> {
    let raw_slots = progress_comp.info.get_key_str("treasure_slots");
    if raw_slots.is_empty() {
        return None;
    }
    let mut slot_ids: Vec<i64> = raw_slots
        .split(',')
        .filter_map(|tok| tok.parse::<i64>().ok())
        .filter(|&id| id > 0)
        .collect();
    if slot_ids.is_empty() {
        return None;
    }
    if slot_ids.len() > 3 {
        slot_ids.drain(0..(slot_ids.len() - 3));
    }
    Some(TreasureBoxSlotAllInfoNotify {
        AllTreasureBoxSlotInfo: slot_ids
            .into_iter()
            .map(|id| TreasureBoxSlotInfo {
                DetectionSlotId: id,
                MarkId: 1,
            })
            .collect(),
    })
}

pub fn push_map_and_explore_sync<S: PushSink + ?Sized>(
    sink: &mut S,
    assets: &Assets,
    map_comp: &PlayerMapComponent,
    progress_comp: &PlayerProgressComponent,
    quest_comp: &PlayerQuestComponent,
    instance_id: i32,
) {
    sink.push(
        MultiMapInfoNotify::MSG_ID,
        &build_multi_map_info_notify(assets, map_comp, progress_comp, quest_comp, instance_id),
    );
    let mut seen_fogs = HashSet::new();
    for &fog_id in &map_comp.info.unlocked_fogs {
        if fog_id > 0 && seen_fogs.insert(fog_id) {
            sink.push(
                MapUnlockFieldNotify::MSG_ID,
                &MapUnlockFieldNotify { FieldId: fog_id },
            );
        }
    }
    if let Some(temp_tps) = build_temporary_teleport_all_info_notify(map_comp) {
        sink.push(TemporaryTeleportAllInfoNotify::MSG_ID, &temp_tps);
    }
    sink.push(
        ExploreLevelNotify::MSG_ID,
        &ExploreLevelNotify {
            CountryExploreLevel: build_country_explore_level_entries(assets, progress_comp, None),
        },
    );
    sink.push(
        ExploreProgressRewardIdsNotify::MSG_ID,
        &ExploreProgressRewardIdsNotify {
            AreaStageRewardDataList: map_comp.info.claimed_area_rewards.clone(),
        },
    );
    if let Some(tb) = build_treasure_box_slot_all_info_notify(progress_comp) {
        sink.push(TreasureBoxSlotAllInfoNotify::MSG_ID, &tb);
    }
}

fn build_unlock_eval_context<'a>(
    assets: &'a Assets,
    basic_comp: &'a PlayerBasicComponent,
    quest_comp: &'a PlayerQuestComponent,
    map_comp: &'a PlayerMapComponent,
) -> condition::EvalContext<'a> {
    build_unlock_eval_context_with_ctx(assets, basic_comp, quest_comp, map_comp, None, None)
}

fn build_unlock_eval_context_with_ctx<'a>(
    assets: &'a Assets,
    basic_comp: &'a PlayerBasicComponent,
    quest_comp: &'a PlayerQuestComponent,
    map_comp: &'a PlayerMapComponent,
    inventory_comp: Option<&'a PlayerInventoryComponent>,
    progress_comp: Option<&'a PlayerProgressComponent>,
) -> condition::EvalContext<'a> {
    static EMPTY_ECHO: std::sync::OnceLock<PlayerEchoComponent> = std::sync::OnceLock::new();
    static EMPTY_INV: std::sync::OnceLock<PlayerInventoryComponent> = std::sync::OnceLock::new();
    let echo = EMPTY_ECHO.get_or_init(|| PlayerEchoComponent {
        player_id: basic_comp.player_id,
        echo_map: Default::default(),
        preset_info: Default::default(),
        calabash_info: Default::default(),
    });
    let inv = inventory_comp.unwrap_or_else(|| {
        EMPTY_INV.get_or_init(|| PlayerInventoryComponent {
            player_id: basic_comp.player_id,
            info: Default::default(),
        })
    });
    let mut eval_ctx = condition::EvalContext::new(basic_comp, echo, inv, map_comp, quest_comp);
    eval_ctx.assets = Some(assets);
    eval_ctx.progress_comp = progress_comp;
    eval_ctx
}

fn eval_non_spatial_provide_block(
    eval_ctx: &condition::EvalContext<'_>,
    cond_val_opt: Option<&serde_json::Value>,
) -> bool {
    let Some(cond_val) = cond_val_opt else {
        return true;
    };
    let Some(obj) = cond_val.as_object() else {
        return true;
    };
    let Some(conds) = obj
        .get("Conditions")
        .and_then(serde_json::Value::as_array)
    else {
        return true;
    };
    let non_spatial: Vec<&serde_json::Value> = conds
        .iter()
        .filter(|c| c.get("Type").and_then(|v| v.as_str()) != Some("ReachArea"))
        .collect();
    if non_spatial.is_empty() {
        return true;
    }
    let count_type = obj
        .get("Type")
        .and_then(|v| v.as_i64())
        .map_or(0, |v| v as i32);
    let req_count = condition::required_condition_count(count_type, conds.len())
        .min(non_spatial.len());
    let mut passed_count = 0usize;
    for (idx, cond) in non_spatial.iter().enumerate() {
        if condition::eval_single_provide_condition(eval_ctx, cond) {
            passed_count += 1;
            if passed_count >= req_count {
                return true;
            }
        } else if passed_count + (non_spatial.len() - idx - 1) < req_count {
            return false;
        }
    }
    passed_count >= req_count
}

pub fn is_level_play_open_globally(
    eval_ctx: &condition::EvalContext<'_>,
    lp: &sonoro_gamesv_data::tables::level_play_data::LevelPlayData,
) -> bool {
    let lp_id = lp.LevelPlayId;
    if lp_id <= 0 {
        return false;
    }
    if eval_ctx.quest_comp.info.completed_level_plays.contains(&lp_id)
        || eval_ctx
            .quest_comp
            .info
            .progress
            .entered_level_plays
            .contains(&lp_id)
    {
        return true;
    }
    if lp.Data.Type == "Quest" {
        return true;
    }
    if lp.Data.Key.starts_with("玩法样例") {
        return false;
    }
    if crate::helpers::level_play::is_parkour_challenge_lp(lp_id)
        && !condition::is_parkour_unlocked(eval_ctx)
    {
        return false;
    }
    let lp_inst_or_level = if lp.Data.InstanceId != 0 {
        lp.Data.InstanceId
    } else {
        lp.Data.LevelId
    };
    let lp_map = eval_ctx
        .assets
        .map_or(lp_inst_or_level, |a| a.resolve_map_config_id(lp_inst_or_level));
    if (lp.Data.Type == "RebornBoss" || lp_map == 8)
        && !eval_ctx
            .quest_comp
            .info
            .has_finished_quest(quest_engine::PROLOGUE_QUEST_ID)
    {
        return false;
    }
    if let Some(act) = lp.Data.LevelPlayActive.as_ref()
        && act.ActiveType == 3
        && !eval_non_spatial_provide_block(eval_ctx, act.ActiveCondition.as_ref())
    {
        return false;
    }
    eval_non_spatial_provide_block(eval_ctx, lp.Data.LevelPlayOpenCondition.as_ref())
}

pub fn is_entity_blocked_by_locked_level_play(
    eval_ctx: &condition::EvalContext<'_>,
    instance_id: i32,
    cfg_id32: i32,
) -> bool {
    let Some(assets) = eval_ctx.assets else {
        return false;
    };
    if cfg_id32 <= 0 {
        return false;
    }
    let scene_map = assets.resolve_map_config_id(instance_id);
    let check_indices = [
        assets.indexes.level_play_indices_for_reward_entity(cfg_id32),
        assets.indexes.level_play_indices_for_ref_entity(cfg_id32),
    ];
    for indices in check_indices {
        let mut has_locked = false;
        let mut has_open = false;
        for &lp_idx in indices {
            let lp = &assets.tables.level_play_data.items[lp_idx as usize];
            if lp.Data.Type == "Quest" || lp.Data.Key.contains("回顾_") {
                continue;
            }
            let lp_map = assets.resolve_map_config_id(if lp.Data.InstanceId != 0 {
                lp.Data.InstanceId
            } else {
                lp.Data.LevelId
            });
            if lp.Data.InstanceId != instance_id && lp.Data.LevelId != instance_id && lp_map != scene_map
            {
                continue;
            }
            if is_level_play_open_globally(eval_ctx, lp) {
                has_open = true;
            } else {
                has_locked = true;
            }
        }
        if has_locked && !has_open {
            return true;
        }
    }
    false
}

pub fn push_level_play_and_map_mark_sync<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) {
    let lp_notify = build_level_play_info_notify_with_progress(
        ctx.assets,
        ctx.basic_comp,
        ctx.quest_comp,
        ctx.progress_comp.as_deref(),
    );
    let mm_notify = build_map_mark_info_notify_with_ctx(
        ctx.assets,
        ctx.map_comp,
        ctx.basic_comp,
        ctx.quest_comp,
        Some(ctx.inventory_comp),
        ctx.progress_comp.as_deref(),
    );
    ctx.sink.push(LevelPlayInfoNotify::MSG_ID, &lp_notify);
    ctx.sink.push(MapMarkInfoNotify::MSG_ID, &mm_notify);
}

pub fn build_level_play_info_notify(
    assets: &Assets,
    basic_comp: &PlayerBasicComponent,
    quest_comp: &PlayerQuestComponent,
) -> LevelPlayInfoNotify {
    build_level_play_info_notify_with_progress(assets, basic_comp, quest_comp, None)
}

pub fn build_level_play_info_notify_with_progress(
    assets: &Assets,
    basic_comp: &PlayerBasicComponent,
    quest_comp: &PlayerQuestComponent,
    progress_comp: Option<&PlayerProgressComponent>,
) -> LevelPlayInfoNotify {
    let empty_map = PlayerMapComponent {
        player_id: basic_comp.player_id,
        info: Default::default(),
    };
    let mut eval_ctx = build_unlock_eval_context(assets, basic_comp, quest_comp, &empty_map);
    eval_ctx.progress_comp = progress_comp;
    let mut seen = HashSet::new();
    let mut infos = Vec::new();
    let pre_4_0 = crate::helpers::client_compat::is_player_pre_4_0(basic_comp.player_id);
    for mark in &assets.tables.map_mark.items {
        if mark.RelativeType != 1 || mark.RelativeId <= 0 {
            continue;
        }
        if pre_4_0 && crate::helpers::client_compat::is_v4_only_level_play(mark.RelativeId) {
            continue;
        }
        if mark.ObjectType != 19 && mark.ObjectType != 28 && mark.ObjectType != 29 {
            continue;
        }
        let Some(lp) = assets
            .tables
            .level_play_data
            .get_data_by_id(&mark.RelativeId)
        else {
            continue;
        };
        if !is_level_play_open_globally(&eval_ctx, &lp) {
            continue;
        }
        if !seen.insert(mark.RelativeId) {
            continue;
        }
        let lp_state_key = format!("lp_state:{}", mark.RelativeId);
        let explicit_lp_state = progress_comp.and_then(|pc| {
            pc.info
                .dynamic
                .ints
                .iter()
                .find(|e| e.key == lp_state_key)
                .map(|e| e.val)
        });
        let reward_cnt = progress_comp
            .and_then(|pc| {
                lp.Data
                    .LevelPlayRewardConfig
                    .as_ref()
                    .filter(|rc| rc.RewardEntityId > 0)
                    .map(|rc| {
                        pc.info
                            .get_key_int(&format!("lp:reward_cnt:{}", rc.RewardEntityId))
                            .clamp(0, i64::from(i32::MAX)) as i32
                    })
            })
            .unwrap_or(0);
        let done = quest_comp
            .info
            .completed_level_plays
            .contains(&mark.RelativeId)
            || explicit_lp_state.is_some_and(|v| v >= 3);
        let is_running = quest_comp
            .info
            .progress
            .entered_level_plays
            .contains(&mark.RelativeId)
            || explicit_lp_state == Some(2);
        let state_val = if done {
            3
        } else if is_running {
            2
        } else {
            1
        };
        let first_reward_claimed = progress_comp
            .is_some_and(|pc| pc.info.has_claim(&format!("lp:first_reward:{}", mark.RelativeId)));
        infos.push(LevelPlayInfo {
            Id: mark.RelativeId,
            IsFirst: !done && !first_reward_claimed,
            State: state_val,
            UpdateTime: 0,
            GetRewardCount: reward_cnt,
        });
    }
    LevelPlayInfoNotify {
        LevelPlayInfo: infos,
    }
}

pub fn build_map_mark_info_notify(
    assets: &Assets,
    map_comp: &PlayerMapComponent,
    basic_comp: &PlayerBasicComponent,
    quest_comp: &PlayerQuestComponent,
) -> MapMarkInfoNotify {
    build_map_mark_info_notify_with_ctx(assets, map_comp, basic_comp, quest_comp, None, None)
}

pub fn build_map_mark_info_notify_with_ctx(
    assets: &Assets,
    map_comp: &PlayerMapComponent,
    basic_comp: &PlayerBasicComponent,
    quest_comp: &PlayerQuestComponent,
    inventory_comp: Option<&PlayerInventoryComponent>,
    progress_comp: Option<&PlayerProgressComponent>,
) -> MapMarkInfoNotify {
    let eval_ctx = build_unlock_eval_context_with_ctx(
        assets,
        basic_comp,
        quest_comp,
        map_comp,
        inventory_comp,
        progress_comp,
    );
    let mut show_marks = Vec::new();
    let mut unlock_marks = Vec::new();
    let mut seen_show = HashSet::new();
    let mut seen_unlock = HashSet::new();

    for &tp_id in &map_comp.info.unlocked_teleporters {
        if seen_unlock.insert(tp_id) {
            unlock_marks.push(tp_id);
        }
        if seen_show.insert(tp_id) {
            show_marks.push(MapMarkShowInfo {
                MarkId: tp_id,
                ShowFlag: 1,
            });
        }
    }

    for mark in &assets.tables.map_mark.items {
        let is_boss_or_challenge =
            mark.ObjectType == 19 || mark.ObjectType == 28 || mark.ObjectType == 29;
        let is_teleporter = mark.ObjectType == 5 || mark.ObjectType == 6;

        if !is_teleporter {
            if mark.ShowCondition > 0 && !condition::eval_condition_group(&eval_ctx, mark.ShowCondition) {
                continue;
            }
            if mark.RelativeType == 1
                && mark.RelativeId > 0
                && let Some(lp) = assets
                    .tables
                    .level_play_data
                    .get_data_by_id(&mark.RelativeId)
                && !is_level_play_open_globally(&eval_ctx, &lp)
            {
                continue;
            }
        }

        if is_boss_or_challenge {
            if seen_show.insert(mark.MarkId) {
                show_marks.push(MapMarkShowInfo {
                    MarkId: mark.MarkId,
                    ShowFlag: 1,
                });
            }
            if seen_unlock.insert(mark.MarkId) {
                unlock_marks.push(mark.MarkId);
            }
        } else if (!is_teleporter
            && mark.CreateOnStart == 1
            && (mark.FogHide == 0 || map_comp.info.unlocked_fogs.contains(&mark.FogHide)))
            || (is_teleporter
                && !map_comp.info.unlocked_teleporters.contains(&mark.MarkId)
                && mark.FogHide != 0
                && map_comp.info.unlocked_fogs.contains(&mark.FogHide))
        {
            if seen_show.insert(mark.MarkId) {
                show_marks.push(MapMarkShowInfo {
                    MarkId: mark.MarkId,
                    ShowFlag: 1,
                });
            }
        }
    }

    MapMarkInfoNotify {
        ShowMarkIds: show_marks,
        UnlockMarkIds: unlock_marks,
        ..Default::default()
    }
}

pub fn build_inst_data_notify_with_progress(
    assets: &Assets,
    quest_comp: &PlayerQuestComponent,
    progress_comp: Option<&PlayerProgressComponent>,
) -> InstDataNotify {
    let mut counts_by_share: std::collections::BTreeMap<i32, i32> = std::collections::BTreeMap::new();
    for &inst_id in &quest_comp.info.completed_dungeons {
        if inst_id <= 0 {
            continue;
        }
        // InstDataNotify expects InstanceEnterControl ShareId; skip dungeons without enter-count config.
        let Some(dg) = assets.tables.instance_dungeon.get_data_by_id(&inst_id) else {
            continue;
        };
        if dg.EnterControlId <= 0 {
            continue;
        }
        let stored_inst_clears = progress_comp
            .map(|p| {
                p.info
                    .get_key_int(&format!("inst:clear:{inst_id}"))
                    .max(p.info.get_key_int(&format!("inst:finish:{inst_id}")))
            })
            .unwrap_or(0);
        let inc = if stored_inst_clears > 0 {
            stored_inst_clears.clamp(1, i64::from(i32::MAX)) as i32
        } else {
            1
        };
        let entry = counts_by_share.entry(dg.EnterControlId).or_insert(0);
        *entry = entry.saturating_add(inc);
    }
    if let Some(progress) = progress_comp {
        for ec in assets.tables.instance_enter_control.as_slice() {
            if ec.Id > 0
                && !counts_by_share.contains_key(&ec.Id)
                && progress.info.get_key_int(&format!("inst:challenged:{}", ec.Id)) > 0
            {
                counts_by_share.insert(ec.Id, 0);
            }
        }
    }
    let enter_infos = counts_by_share
        .into_iter()
        .map(|(share_id, done_count)| {
            let explicit_share = progress_comp
                .map(|p| p.info.get_key_int(&format!("inst:challenged:{share_id}")))
                .unwrap_or(0);
            let challenged_times = if explicit_share > 0 {
                (explicit_share.clamp(1, i64::from(i32::MAX)) as i32).max(done_count)
            } else {
                done_count
            };
            InstEnterInfoPb {
                Id: share_id,
                ChallengedTimes: challenged_times,
            }
        })
        .collect();
    InstDataNotify {
        EnterInfos: enter_infos,
    }
}

pub fn build_inst_data_notify(
    assets: &Assets,
    quest_comp: &PlayerQuestComponent,
) -> InstDataNotify {
    build_inst_data_notify_with_progress(assets, quest_comp, None)
}

pub fn handle_reconnect_resync<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<()> {
    quest_engine::resync_on_reconnect(ctx)
}

pub fn handle_condition_state_refresh<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<()> {
    quest_engine::on_progression_unlock_changed(ctx)
}
