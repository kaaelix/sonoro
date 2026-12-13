use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use sonoro_gamesv_data::data_tables::TableRef;

use sonoro_gamesv_data::tables::entity_components::extra::{ExtraEntry, ExtraKind};
use sonoro_gamesv_fs::echo_info::ZigDefaultPrng;
use sonoro_gamesv_fs::progress_info::ProgressInfo;
use sonoro_gamesv_logic::event_queue::EventQueue;
use sonoro_gamesv_logic::helpers::consume::CostItem;
use sonoro_gamesv_logic::helpers::level_play::LevelPlayEventKind;
use sonoro_gamesv_logic::helpers::quest_actions;
use sonoro_gamesv_logic::helpers::quest_engine;
use sonoro_gamesv_logic::helpers::reward::RewardItem;
use sonoro_gamesv_logic::helpers::{condition, consume, energy, level_play, pb_kv, reward};
use sonoro_proto::enums::{
    BathCameraType, ConsumptiveTaskType, ErrorCode, GiantEcoNetStatus, GiantEcoNetType,
    LinkageCheckInType,
};
use sonoro_proto::pb::{
    ActiveDragonPoolRequest, ActiveDragonPoolResponse, ActivityFirstReadRequest,
    ActivityFirstReadResponse,
    ActivityPayShopBuyRequest, ActivityPayShopBuyResponse, ActivityPreOpenRequest,
    ActivityPreOpenResponse, ActivityResultRewardRequest, ActivityResultRewardResponse,
    AreaTerminalPinOperationRequest, AreaTerminalPinOperationResponse, ArtemisNodeUpdateRequest,
    ArtemisNodeUpdateResponse, AvignonRewardRequest, AvignonRewardResponse,
    BathChangeCameraRequest, BathChangeCameraResponse, BathPhotoRequest, BathPhotoResponse,
    BlackCoastThemeActiveRewardRequest, BlackCoastThemeActiveRewardResponse,
    BlackCoastThemeTaskRewardRequest, BlackCoastThemeTaskRewardResponse,
    BlackSwordChallengeInfo, BlackSwordChallengeInfoRequest, BlackSwordChallengeInfoResponse,
    BlackSwordChallengeMarkItemPanelInfoRequest, BlackSwordChallengeMarkItemPanelInfoResponse,
    BrochureRewardRequest, BrochureRewardResponse, BuildingInfo, BuildingLevelUpRequest,
    BuildingLevelUpResponse, BuildingUnLockRequest, BuildingUnLockResponse,
    CertificateLevelRewardRequest, CertificateLevelRewardResponse, CommitBoardRequest,
    CommitBoardResponse, CommitBoardSuccessNotify, ConstructTrapRequest, ConstructTrapResponse,
    ConsumptiveActivityInfo, ConsumptiveActivityInfoRequest, ConsumptiveActivityInfoResponse,
    ConsumptiveActivityScoreRequest, ConsumptiveActivityScoreResponse, ConsumptiveRewardRequest,
    ConsumptiveRewardResponse, ConsumptiveTaskInfo, ConsumptiveTaskProcess, ConsumptiveTaskReward,
    CorniceChallengeTransRequest, CorniceChallengeTransResponse, CorniceMeetingRewardRequest,
    CorniceMeetingRewardResponse, DailyAdventurePtRewardRequest,
    DailyAdventurePtRewardResponse, DailyAdventureTaskRewardRequest,
    DailyAdventureTaskRewardResponse, DarkCoastInfoRequest, DarkCoastInfoResponse,
    DeconstructTrapRequest, DeconstructTrapResponse, DragonPoolConf, DragonPoolConfRequest,
    DragonPoolConfResponse, DropCatchInfoRequest, DropCatchInfoResponse, DropCatchLevelFinishRequest,
    DropCatchLevelFinishResponse, DropCatchLevelInfo, DropCatchLevelRewardRequest,
    DropCatchLevelRewardResponse, EdgeRunnerFunctionPreUnlockRequest,
    EdgeRunnerFunctionPreUnlockResponse, EdgeRunnerScoreRewardRequest,
    EdgeRunnerScoreRewardResponse, EdgeRunnerTaskRewardRequest, EdgeRunnerTaskRewardResponse,
    EncircleChallengeCompleteRequest, EncircleChallengeCompleteResponse,
    EncircleChallengeStartRequest, EncircleChallengeStartResponse,
    EntityFoundationCoreChangeNotify, ExhibitionItemSaveRequest, ExhibitionItemSaveResponse,
    FarmGoldLevelDiffRequest, FarmGoldLevelDiffResponse, FarmGoldLevelPlayRepeatedRequest,
    FarmGoldLevelPlayRepeatedResponse, FarmGoldLevelPlayRequest, FarmGoldLevelPlayResponse,
    FarmGoldPointRepeatedRequest, FarmGoldPointRepeatedResponse, FarmGoldPointRequest,
    FarmGoldPointResponse, FarmGoldResultRequest, FarmGoldResultResponse,
    FeiXuePreheatInfoRewardRequest, FeiXuePreheatInfoRewardResponse, FixToolRequest,
    FixToolResponse, FlagChallengeRewardRequest, FlagChallengeRewardResponse,
    FlowerPollutionRequest, FlowerPollutionResponse, FlowerPollutionSplinePush, FoundationCoreInfo,
    FoundationCoreOperateRequest, FoundationCoreOperateResponse, FoundationRequest,
    FoundationResponse, FunPlayChallengeAwardRequest, FunPlayChallengeAwardResponse,
    FuncShowRequest, FuncShowResponse, GatherActivityRewardRequest, GatherActivityRewardResponse,
    GiantDeliveryItemRequest, GiantDeliveryItemResponse, GiantEcoInfoPb,
    GiantMaxLevelDeliveryItemRequest, GiantMaxLevelDeliveryItemResponse,
    GiantStableValueActivityRequest, GiantStableValueActivityResponse, GivebackRewardRequest,
    GivebackRewardResponse, GolemCrackUpdateRequest, GolemCrackUpdateResponse,
    H5CircumFluenceActivityReadRequest, H5CircumFluenceActivityReadResponse,
    H5ViewActivityReadRequest, H5ViewActivityReadResponse, HarvestActivityLevelDiffRequest,
    HarvestActivityLevelDiffResponse, HarvestActivityLevelRequest, HarvestActivityLevelResponse,
    HarvestActivityPointRequest, HarvestActivityPointResponse, HarvestActivityResultRequest,
    HarvestActivityResultResponse, InspirationUnlockChoiceRequest, InspirationUnlockChoiceResponse,
    InvestRequest, InvestResponse, LifePointChallengeStartRequest, LifePointChallengeStartResponse,
    LineCrossChallengeStartRequest, LineCrossChallengeStartResponse, LinkageCheckInRewardRequest,
    LinkageCheckInRewardResponse, LinkageRewardRequest, LinkageRewardResponse,
    LongShanScoreRewardRequest, LongShanScoreRewardResponse, LongShanTaskRewardRequest,
    LongShanTaskRewardResponse, MapTravelSoarRewardRequest, MapTravelSoarRewardResponse,
    MapTravelTaskRewardRequest, MapTravelTaskRewardResponse, MatchThreeEndRequest,
    MatchThreeEndResponse,
    MatchThreeStarRequest, MatchThreeStarResponse, MiniWriteLetterSaveContentRequest,
    MiniWriteLetterSaveContentResponse, MixDrinkRoleInviteRequest, MixDrinkRoleInviteResponse,
    MixDrinkRoleRewardRequest, MixDrinkRoleRewardResponse, MixDrinkSettleRequest,
    MixDrinkSettleResponse, MoonPhaseRandomRequest, MoonPhaseRandomResponse,
    MoonPhaseRewardRequest, MoonPhaseRewardResponse, MoonPhaseSelect,
    MowTowerLevelsRewardRequest, MowTowerLevelsRewardResponse, MowTowerResultNotify,
    MowTowerSettlementRequest, MowTowerSettlementResponse, MulCorniceMeetingRewardRequest,
    MulCorniceMeetingRewardResponse, OccupyRewardRequest, OccupyRewardResponse,
    OpenSystemBoardResultRequest, OpenSystemBoardResultResponse, ParkourChallenge,
    ParkourChallengeRequest, ParkourChallengeResponse, ParkourChallengeTakeRequest,
    ParkourChallengeTakeResponse, ParkourChallengeTransRequest, ParkourChallengeTransResponse,
    PhotoFightSettleRequest, PhotoFightSettleResponse, PhotoFightTargetPb,
    PhotoFightTaskRewardRequest, PhotoFightTaskRewardResponse, PhotoMemoryRewardRequest,
    PhotoMemoryRewardResponse, PlaceItemOnBoardRequest, PlaceItemOnBoardResponse,
    PreheatSignRewardRequest, PreheatSignRewardResponse, PreheatSignSurveyInfo,
    PreheatSignSurveyInfoRequest, PreheatSignSurveyInfoResponse, PullingFoundationRequest,
    PullingFoundationResponse, QingXiaoTaskRewardRequest, QingXiaoTaskRewardResponse,
    RenjuExitMatchedActionRequest, RenjuExitMatchedActionResponse, RenjuResetRequest,
    RenjuResetResponse, RiskHarvestInstRewardRequest, RiskHarvestInstRewardResponse,
    RiskHarvestScoreRewardRequest, RiskHarvestScoreRewardResponse, RiskHarvestSettleRequest,
    RiskHarvestSettleResponse, RiskHarvestStarRewardRequest, RiskHarvestStarRewardResponse,
    RoleProperSettle, RunTurntableActivityRequest, RunTurntableActivityResponse,
    ScheduleRewardRequest, ScheduleRewardResponse, ScratchCardActivityInfo,
    ScratchCardActivityInfoRequest, ScratchCardActivityInfoResponse, ScratchCardRewardRequest,
    ScratchCardRewardResponse, SignActivityFreeDropRequest, SignActivityFreeDropResponse,
    SignActivityRequest, SignActivityResponse, SingleGachaAwardPb, SunSpiritActionOperationEndPush,
    TetrisFinishRequest, TetrisFinishResponse, TetrisUpdateRequest, TetrisUpdateResponse,
    ThemePersonalScoreRequest, ThemePersonalScoreResponse, ThemeWorldScoreRequest,
    ThemeWorldScoreResponse, TimePointActivityBatchRewardRequest,
    TimePointActivityBatchRewardResponse, TimePointActivityRewardRequest,
    TimePointActivityRewardResponse, TraceMoonPhaseRewardRequest, TraceMoonPhaseRewardResponse,
    TrialRoleRewardRequest, TrialRoleRewardResponse, TrialRoleSkinRewardRequest,
    TrialRoleSkinRewardResponse, TurntableCompleteRequest, TurntableCompleteResponse,
    VacuumCleanerRequest, VacuumCleanerResponse, WuWuKujiGachaRequest, WuWuKujiGachaResponse,
    WuWuPackageRewardRequest, WuWuPackageRewardResponse, WuWuTaskRewardRequest,
    WuWuTaskRewardResponse, ZitherPlayNotePush, ZitherPlayStateRequest, ZitherPlayStateResponse,
};
use sonoro_proto::enums::ActivityTaskState;

use super::super::connection::drain_event_queue_best_effort;

use super::State;

fn misc_resolve_raw_row(
    assets: &sonoro_gamesv_data::Assets,
    table: &str,
    id: i32,
) -> Option<serde_json::Map<String, serde_json::Value>> {
    let resolved = sonoro_gamesv_data::reward_index::resolve_table_name(table);
    let pk_col = match resolved {
        "TravelTask"
        | "RoadBookTask"
        | "RealmBetweenTask"
        | "BossRushTaskConfig"
        | "TurntableTask"
        | "FishingActivityLimitTask"
        | "PhantomBattleTask"
        | "DailyAdventureTask"
        | "AvignonTask"
        | "BlackCoastThemeTaskRe"
        | "LongShanTask" => "TaskId",
        "HonamiStoryItemCollection" => "ItemId",
        _ => "Id",
    };
    assets.raw_json_cached(resolved).iter().find_map(|v| {
        let obj = v.as_object()?;
        let row_id = obj.get(pk_col).and_then(|x| x.as_i64()).unwrap_or(0);
        if row_id == i64::from(id) {
            Some(obj.clone())
        } else {
            None
        }
    })
}

fn misc_json_i32(obj: &serde_json::Map<String, serde_json::Value>, key: &str) -> i32 {
    obj.get(key)
        .and_then(|v| v.as_i64())
        .and_then(|v| i32::try_from(v).ok())
        .unwrap_or(0)
}

fn misc_extract_embedded_cg(obj: &serde_json::Map<String, serde_json::Value>) -> i32 {
    for key in ["Title", "Desc", "TaskDes", "TargetName", "RewardName"] {
        if let Some(s) = obj.get(key).and_then(|v| v.as_str())
            && let Some(rest) = s.strip_prefix("ConditionGroup_")
        {
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(cg) = digits.parse::<i32>()
                && cg > 0
            {
                return cg;
            }
        }
    }
    0
}

fn misc_check_row_eligible(state: &State, table: &str, id: i32) -> bool {
    let cond_ctx = condition::EvalContext {
        assets: Some(&state.assets),
        basic_comp: &state.player_components.basic,
        echo_comp: &state.player_components.echo,
        inventory_comp: &state.player_components.inventory,
        map_comp: &state.player_components.map,
        progress_comp: Some(&state.player_components.progress),
        quest_comp: &state.player_components.quest,
        role_comp: Some(&state.player_components.role),
        weapon_comp: Some(&state.player_components.weapon),
        guide_comp: Some(&state.player_components.guide),
        scene: state.scene.as_ref(),
        owner_quest_id: 0,
        owner_is_level_play: false,
        target_role_id: 0,
        self_entity_config_id: 0,
    };
    let Some(obj) = misc_resolve_raw_row(&state.assets, table, id) else {
        return false;
    };
    let act_id = misc_json_i32(&obj, "ActivityId")
        .max(misc_json_i32(&obj, "Activity"))
        .max(misc_json_i32(&obj, "SeasonId"));
    if act_id > 0
        && state.assets.tables.activity.get_data_by_id(&act_id).is_some()
        && (!super::activity::is_activity_unlocked(Some(&cond_ctx), &state.assets, act_id)
            || !super::activity::resolve_activity_unlock_state(Some(&cond_ctx), &state.assets, act_id).0)
    {
        return false;
    }
    let cg = misc_json_i32(&obj, "ConditionGroup")
        .max(misc_json_i32(&obj, "ConditionGroupId"))
        .max(misc_json_i32(&obj, "CondGroupId"));
    if cg > 0 && !condition::eval_condition_group(&cond_ctx, cg) {
        return false;
    }
    let prog_cg = misc_json_i32(&obj, "ProgressCondition");
    if prog_cg > 0 && !condition::eval_condition_or_group(&cond_ctx, prog_cg) {
        return false;
    }
    let unlock_cond = misc_json_i32(&obj, "UnlockCondition")
        .max(misc_json_i32(&obj, "UnlockConditionId"));
    if unlock_cond > 0 && !condition::eval_condition_or_group(&cond_ctx, unlock_cond) {
        return false;
    }
    let emb_cg = misc_extract_embedded_cg(&obj);
    if emb_cg > 0 && !condition::eval_condition_group(&cond_ctx, emb_cg) {
        return false;
    }
    let qid = misc_json_i32(&obj, "QuestId");
    if qid > 0 && !state.player_components.quest.info.has_finished_quest(qid) {
        return false;
    }
    let pre_qid = misc_json_i32(&obj, "PreQuestId");
    if pre_qid > 0 && !state.player_components.quest.info.has_finished_quest(pre_qid) {
        return false;
    }
    let pre_sign = misc_json_i32(&obj, "PreSignId");
    if pre_sign > 0
        && !state
            .player_components
            .progress
            .info
            .has_claim(&format!("preheat:{pre_sign}"))
    {
        return false;
    }
    let pre_wrap = misc_json_i32(&obj, "PreWrap");
    if pre_wrap > 0
        && !state
            .player_components
            .progress
            .info
            .has_claim(&format!("wuwu:pkg:{pre_wrap}"))
    {
        return false;
    }
    true
}

fn claim_id_list(
    state: &mut State,
    prefix: &str,
    table: &str,
    ids: &[i32],
) -> Result<BTreeMap<i32, i32>, String> {
    let mut granted_map = BTreeMap::new();
    let mut dirty = false;
    for &id in ids {
        if id <= 0
            || state
                .assets
                .reward_index
                .get_row(table, i64::from(id))
                .is_none()
        {
            continue;
        }
        if !misc_check_row_eligible(state, table, id) {
            continue;
        }
        let key = format!("{prefix}:{id}");
        if state.player_components.progress.info.mark_claim(&key) {
            dirty = true;
            let mut tmp = Vec::new();
            let mut rctx = state.reward_context();
            reward::grant_table_reward(
                &mut rctx,
                table,
                i64::from(id),
                false,
                true,
                19500,
                &[],
                Some(&mut tmp),
            )
            .map_err(|e| e.to_string())?;
            for it in tmp {
                *granted_map.entry(it.item_id).or_insert(0) += it.count;
            }
        }
    }
    if dirty {
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(granted_map)
}

fn claim_one(
    state: &mut State,
    prefix: &str,
    table: &str,
    id: i32,
) -> Result<BTreeMap<i32, i32>, String> {
    claim_id_list(state, prefix, table, &[id])
}

// =========================================================================
// General Activity, PayShop, Sign, Daily, Scratch, Turntable, WuWu
// =========================================================================

pub fn handle_activity_first_read_request(
    state: &mut State,
    events: &mut EventQueue,
    req: ActivityFirstReadRequest,
) -> Result<ActivityFirstReadResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("act_read:{}", req.ActivityId),
    )
    .map_err(|e| e.to_string())?;
    let is_unlocked = super::activity::resolve_activity_unlock_state(
        Some(&state.eval_context()),
        &state.assets,
        req.ActivityId,
    )
    .0;
    if is_unlocked {
        super::activity::activate_activity_guide_quests(state, events, req.ActivityId)?;
    }
    Ok(ActivityFirstReadResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_activity_pre_open_request(
    state: &mut State,
    events: &mut EventQueue,
    req: ActivityPreOpenRequest,
) -> Result<ActivityPreOpenResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("act:preopen:{}", req.ActivityId),
    )
    .map_err(|e| e.to_string())?;
    super::activity::activate_activity_guide_quests(state, events, req.ActivityId)?;
    super::activity::push_activity_update_notify(
        &mut state.conn,
        &state.assets,
        &state.player_components.progress,
        &state.player_components.basic,
        &state.player_components.echo,
        &state.player_components.inventory,
        &state.player_components.map,
        &state.player_components.quest,
        Some(&state.player_components.role),
        state.player_id,
    );
    Ok(ActivityPreOpenResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

struct PayShopGoodsEntry {
    shop_id: i32,
    item_id: i32,
    item_count: i32,
    buy_limit: i32,
    once_buy_limit: i32,
    cond_id: i32,
    prices: Vec<(i32, i32)>,
}

fn resolve_pay_shop_goods(
    assets: &sonoro_gamesv_data::Assets,
    id: i32,
    now_s: i64,
) -> Option<PayShopGoodsEntry> {
    for table in ["PayShopGoods", "PayShopDirectGoods"] {
        for v in assets.raw_json_cached(table).iter() {
            let Some(obj) = v.as_object() else {
                continue;
            };
            let row_id = misc_json_i32(obj, "Id").max(misc_json_i32(obj, "GoodsId"));
            if row_id != id {
                continue;
            }
            let item_id = misc_json_i32(obj, "ItemId");
            if item_id <= 0 {
                return None;
            }
            let item_count = misc_json_i32(obj, "ItemCount")
                .max(misc_json_i32(obj, "ItemNum"))
                .max(1);
            let buy_limit = obj
                .get("BuyLimit")
                .or_else(|| obj.get("LimitNum"))
                .and_then(|x| x.as_i64())
                .and_then(|x| i32::try_from(x).ok())
                .unwrap_or(0);
            let once_buy_limit = misc_json_i32(obj, "OnceBuyLimit");
            let shop_id = misc_json_i32(obj, "ShopId");
            let cond_id = misc_json_i32(obj, "CondId")
                .max(misc_json_i32(obj, "ConditionId"))
                .max(misc_json_i32(obj, "ConditionGroup"))
                .max(misc_json_i32(obj, "CondGroupId"));
            let promo_begin = obj
                .get("BeginPromotionTime")
                .and_then(|x| x.as_i64())
                .unwrap_or(0);
            let promo_end = obj
                .get("EndPromotionTime")
                .and_then(|x| x.as_i64())
                .unwrap_or(0);
            let in_promo = promo_begin > 0
                && now_s >= promo_begin
                && (promo_end <= 0 || now_s <= promo_end);

            let mut prices = Vec::new();
            if let Some(price_obj) = obj.get("Price").and_then(|x| x.as_object()) {
                let pid = misc_json_i32(price_obj, "Id");
                if pid > 0 {
                    let base = misc_json_i32(price_obj, "Count");
                    let promo = misc_json_i32(price_obj, "PromotionCount");
                    let unit = if in_promo && promo > 0 { promo } else { base };
                    if unit <= 0 {
                        return None;
                    }
                    prices.push((pid, unit));
                } else {
                    for (k, val) in price_obj {
                        let Ok(cid) = k.parse::<i32>() else {
                            return None;
                        };
                        let Some(unit) = val.as_i64().and_then(|x| i32::try_from(x).ok()) else {
                            return None;
                        };
                        if cid <= 0 || unit <= 0 {
                            return None;
                        }
                        prices.push((cid, unit));
                    }
                }
            } else {
                let pid = misc_json_i32(obj, "PriceId").max(misc_json_i32(obj, "MoneyId"));
                let unit = misc_json_i32(obj, "PriceCount").max(misc_json_i32(obj, "MoneyCount"));
                if pid > 0 && unit > 0 {
                    prices.push((pid, unit));
                }
            }

            return Some(PayShopGoodsEntry {
                shop_id,
                item_id,
                item_count,
                buy_limit,
                once_buy_limit,
                cond_id,
                prices,
            });
        }
    }
    None
}

pub fn handle_activity_pay_shop_buy_request(
    state: &mut State,
    req: ActivityPayShopBuyRequest,
) -> Result<ActivityPayShopBuyResponse, String> {
    if req.BuyItems.is_empty()
        || req
            .BuyItems
            .iter()
            .any(|bi| bi.Id <= 0 || bi.Count <= 0)
    {
        return Ok(ActivityPayShopBuyResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
            BuyItems: Vec::new(),
        });
    }
    let now_s = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);

    let mut resolved_goods: BTreeMap<i32, PayShopGoodsEntry> = BTreeMap::new();
    let mut qty_by_id: BTreeMap<i32, i32> = BTreeMap::new();
    let mut cost_totals: BTreeMap<i32, i32> = BTreeMap::new();
    let mut rewards: Vec<RewardItem> = Vec::with_capacity(req.BuyItems.len());

    {
        let eval_ctx = state.eval_context();
        for bi in &req.BuyItems {
            if !resolved_goods.contains_key(&bi.Id) {
                let Some(entry) = resolve_pay_shop_goods(&state.assets, bi.Id, now_s) else {
                    return Ok(ActivityPayShopBuyResponse {
                        ErrorCode: Some(ErrorCode::ErrItemCfgNotFound),
                        BuyItems: Vec::new(),
                    });
                };
                if entry.shop_id > 0
                    && state
                        .assets
                        .tables
                        .pay_shop
                        .get_data_by_id(&entry.shop_id)
                        .is_none()
                {
                    return Ok(ActivityPayShopBuyResponse {
                        ErrorCode: Some(ErrorCode::ErrShopIdNotExit),
                        BuyItems: Vec::new(),
                    });
                }
                if entry.cond_id > 0
                    && !condition::eval_condition_or_group(&eval_ctx, entry.cond_id)
                {
                    return Ok(ActivityPayShopBuyResponse {
                        ErrorCode: Some(ErrorCode::ErrShopCondLimit),
                        BuyItems: Vec::new(),
                    });
                }
                resolved_goods.insert(bi.Id, entry);
            }
            let entry = &resolved_goods[&bi.Id];
            if entry.once_buy_limit > 0 && bi.Count > entry.once_buy_limit {
                return Ok(ActivityPayShopBuyResponse {
                    ErrorCode: Some(ErrorCode::ErrItemCount),
                    BuyItems: Vec::new(),
                });
            }
            let acc_qty = qty_by_id
                .get(&bi.Id)
                .copied()
                .unwrap_or(0)
                .checked_add(bi.Count);
            let Some(new_qty) = acc_qty else {
                return Ok(ActivityPayShopBuyResponse {
                    ErrorCode: Some(ErrorCode::RequestParamError),
                    BuyItems: Vec::new(),
                });
            };
            let prev = ProgressInfo::get_id_count(
                &state.player_components.progress.info.shop.payshop_bought,
                bi.Id,
            );
            if entry.buy_limit > 0
                && prev
                    .checked_add(new_qty)
                    .is_none_or(|total| total > entry.buy_limit)
            {
                return Ok(ActivityPayShopBuyResponse {
                    ErrorCode: Some(ErrorCode::ErrItemCount),
                    BuyItems: Vec::new(),
                });
            }
            qty_by_id.insert(bi.Id, new_qty);

            for &(cid, unit) in &entry.prices {
                let Some(line_cost) = unit.checked_mul(bi.Count) else {
                    return Ok(ActivityPayShopBuyResponse {
                        ErrorCode: Some(ErrorCode::RequestParamError),
                        BuyItems: Vec::new(),
                    });
                };
                let Some(next_cost) = cost_totals
                    .get(&cid)
                    .copied()
                    .unwrap_or(0)
                    .checked_add(line_cost)
                else {
                    return Ok(ActivityPayShopBuyResponse {
                        ErrorCode: Some(ErrorCode::RequestParamError),
                        BuyItems: Vec::new(),
                    });
                };
                cost_totals.insert(cid, next_cost);
            }
            let Some(total_reward) = entry.item_count.checked_mul(bi.Count) else {
                return Ok(ActivityPayShopBuyResponse {
                    ErrorCode: Some(ErrorCode::RequestParamError),
                    BuyItems: Vec::new(),
                });
            };
            rewards.push(RewardItem {
                item_id: entry.item_id,
                count: total_reward,
            });
        }
    }

    let costs: Vec<CostItem> = cost_totals
        .into_iter()
        .map(|(id, count)| CostItem { id, count })
        .collect();
    if !costs.is_empty() {
        let ok = consume::consume_costs(
            &mut state.conn,
            Some(&mut state.dirty_saves),
            &state.fs,
            &mut state.player_components.basic,
            &mut state.player_components.inventory,
            &costs,
        )
        .map_err(|e| e.to_string())?;
        if !ok {
            return Ok(ActivityPayShopBuyResponse {
                ErrorCode: Some(ErrorCode::ErrItemNotEnough),
                BuyItems: Vec::new(),
            });
        }
    }

    {
        let mut rctx = state.reward_context();
        reward::grant_items(&mut rctx, 0, true, &rewards, 2).map_err(|e| e.to_string())?;
    }
    for (goods_id, total_qty) in qty_by_id {
        ProgressInfo::add_id_count(
            &mut state.player_components.progress.info.shop.payshop_bought,
            goods_id,
            total_qty,
        );
    }
    state.dirty_saves.mark_progress_dirty();

    Ok(ActivityPayShopBuyResponse {
        ErrorCode: Some(ErrorCode::Success),
        BuyItems: req.BuyItems,
    })
}

pub fn handle_activity_result_reward_request(
    state: &mut State,
    req: ActivityResultRewardRequest,
) -> Result<ActivityResultRewardResponse, String> {
    let rid = req.ResultId;
    let mut take_ids = Vec::new();
    if rid > 0 {
        let gal_drop = state
            .assets
            .raw_json_cached("CiacconaGalEnding")
            .iter()
            .chain(state.assets.raw_json_cached("CiacconaGalSubEnding").iter())
            .filter_map(|v| v.as_object())
            .find(|o| misc_json_i32(o, "Id") == rid)
            .map(|o| misc_json_i32(o, "Reward"))
            .filter(|&d| d > 0);
        if let Some(drop_id) = gal_drop {
            let key = format!("act_res_rw:{rid}");
            if state.player_components.progress.info.mark_claim(&key) {
                state.dirty_saves.mark_progress_dirty();
                let mut rctx = state.reward_context();
                reward::grant_drop_package_popup(&mut rctx, drop_id, 19500)
                    .map_err(|e| e.to_string())?;
                take_ids.push(rid);
            } else if state.player_components.progress.info.has_claim(&key) {
                take_ids.push(rid);
            }
        } else {
            let _ = claim_one(state, "act_res_rw", "ActivityReward", rid)?;
            if state
                .player_components
                .progress
                .info
                .has_claim(&format!("act_res_rw:{rid}"))
            {
                take_ids.push(rid);
            }
        }
    }
    Ok(ActivityResultRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
        TakeRewardResultIds: take_ids,
    })
}

pub fn handle_sign_activity_request(
    state: &mut State,
    req: SignActivityRequest,
) -> Result<SignActivityResponse, String> {
    if req.Index < 0 || req.Index >= 7 {
        return Ok(SignActivityResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
            ItemMap: BTreeMap::new(),
        });
    }
    let today = (energy::now_seconds() - 4 * 3_600).div_euclid(86_400);
    let day_key = format!("sign_day:{}", req.ActivityId);
    if state.player_components.progress.info.get_key_int(&day_key) == today {
        return Ok(SignActivityResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
            ItemMap: BTreeMap::new(),
        });
    }
    if req.Index > 0
        && !state
            .player_components
            .progress
            .info
            .has_claim(&format!("sign_act:{}:{}", req.ActivityId, req.Index - 1))
    {
        return Ok(SignActivityResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
            ItemMap: BTreeMap::new(),
        });
    }
    let key = format!("sign_act:{}:{}", req.ActivityId, req.Index);
    let mut item_map = BTreeMap::new();
    if state.player_components.progress.info.mark_claim(&key) {
        state
            .player_components
            .progress
            .info
            .set_key_int(&day_key, today);
        let slot_item = if req.Index >= 0 {
            state
                .assets
                .reward_index
                .get_row("ActivitySign", i64::from(req.ActivityId))
                .and_then(|row| {
                    row.items
                        .get(req.Index as usize)
                        .filter(|p| p.item_id > 0 && p.count > 0)
                        .map(|p| RewardItem {
                            item_id: p.item_id,
                            count: p.count,
                        })
                })
        } else {
            None
        };
        let mut rctx = state.reward_context();
        if let Some(one) = slot_item {
            reward::grant_items(&mut rctx, 0, true, &[one], 19500).map_err(|e| e.to_string())?;
            item_map.insert(one.item_id, one.count);
        } else {
            let mut tmp = Vec::new();
            reward::grant_table_reward(
                &mut rctx,
                "ActivitySign",
                i64::from(req.Index),
                false,
                true,
                19500,
                &[],
                Some(&mut tmp),
            )
            .map_err(|e| e.to_string())?;
            for it in tmp {
                *item_map.entry(it.item_id).or_insert(0) += it.count;
            }
        }
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(SignActivityResponse {
        ErrorCode: Some(ErrorCode::Success),
        ItemMap: item_map,
    })
}

pub fn handle_sign_activity_free_drop_request(
    state: &mut State,
    req: SignActivityFreeDropRequest,
) -> Result<SignActivityFreeDropResponse, String> {
    let free_drop_id = state
        .assets
        .raw_json_cached("ActivitySign")
        .iter()
        .filter_map(|v| v.as_object())
        .find(|o| misc_json_i32(o, "Id") == req.ActivityId)
        .map(|o| misc_json_i32(o, "FreeDropId"))
        .unwrap_or(0);
    if free_drop_id <= 0 || !misc_check_row_eligible(state, "ActivitySign", req.ActivityId) {
        return Ok(SignActivityFreeDropResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
        });
    }
    let key = format!("sign_free:{}", req.ActivityId);
    if state.player_components.progress.info.mark_claim(&key) {
        state.dirty_saves.mark_progress_dirty();
        let mut rctx = state.reward_context();
        reward::grant_drop_package_popup(&mut rctx, free_drop_id, 19500)
            .map_err(|e| e.to_string())?;
    }
    Ok(SignActivityFreeDropResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_daily_adventure_pt_reward_request(
    state: &mut State,
    req: DailyAdventurePtRewardRequest,
) -> Result<DailyAdventurePtRewardResponse, String> {
    let _ = claim_one(state, "daily_adv:pt", "DailyAdventurePoint", req.Id)?;
    Ok(DailyAdventurePtRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_daily_adventure_task_reward_request(
    state: &mut State,
    req: DailyAdventureTaskRewardRequest,
) -> Result<DailyAdventureTaskRewardResponse, String> {
    let _ = claim_one(state, "daily_adv:task", "DailyAdventureTask", req.Id)?;
    Ok(DailyAdventureTaskRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_run_turntable_activity_request(
    state: &mut State,
    req: RunTurntableActivityRequest,
) -> Result<RunTurntableActivityResponse, String> {
    let (cost_id, cost_cnt) = state
        .assets
        .raw_json_cached("TurntableInfo")
        .iter()
        .filter_map(|v| v.as_object())
        .find(|o| o.get("Id").and_then(|v| v.as_i64()) == Some(i64::from(req.ActivityId)))
        .map(|o| {
            let cid = o.get("CostItemId").and_then(|v| v.as_i64()).unwrap_or(19) as i32;
            let ccnt = o.get("CostItemCount").and_then(|v| v.as_i64()).unwrap_or(1).max(1) as i32;
            (cid, ccnt)
        })
        .unwrap_or((19, 1));
    let pool_ids: Vec<i32> = {
        let mut ids: Vec<i32> = state
            .assets
            .raw_json_cached("TurntableAwards")
            .iter()
            .filter_map(|v| v.as_object())
            .filter(|o| {
                o.get("ActivityId").and_then(|v| v.as_i64()) == Some(i64::from(req.ActivityId))
            })
            .filter_map(|o| o.get("Id").and_then(|v| v.as_i64()).and_then(|v| i32::try_from(v).ok()))
            .collect();
        if ids.is_empty() {
            ids = (1..=8).collect();
        }
        ids
    };
    let mut remaining: Vec<i32> = pool_ids
        .iter()
        .copied()
        .filter(|id| {
            !state
                .player_components
                .progress
                .info
                .has_claim(&format!("turntable:rw:{}:{id}", req.ActivityId))
        })
        .collect();
    if remaining.is_empty() {
        return Ok(RunTurntableActivityResponse {
            ErrorCode: Some(ErrorCode::ErrItemCount),
            IsFinishCurRound: true,
            RewardId: 0,
            ItemMap: BTreeMap::new(),
        });
    }
    if cost_id > 0 && cost_cnt > 0 {
        let costs = [CostItem {
            id: cost_id,
            count: cost_cnt,
        }];
        let paid = consume::consume_costs(
            &mut state.conn,
            Some(&mut state.dirty_saves),
            &state.fs,
            &mut state.player_components.basic,
            &mut state.player_components.inventory,
            &costs,
        )
        .map_err(|e| e.to_string())?;
        if !paid {
            return Ok(RunTurntableActivityResponse {
                ErrorCode: Some(ErrorCode::ErrItemNotEnough),
                IsFinishCurRound: false,
                RewardId: 0,
                ItemMap: BTreeMap::new(),
            });
        }
    }
    let mut seed_bytes = [0u8; 8];
    getrandom::fill(&mut seed_bytes).map_err(|e| format!("rng failed: {e}"))?;
    let mut rng = sonoro_gamesv_fs::echo_info::ZigDefaultPrng::init(u64::from_le_bytes(seed_bytes));
    let pick_idx = rng.less_than_usize(remaining.len());
    let rw_id = remaining.swap_remove(pick_idx);
    let spin_key = format!("turntable:spin:{}", req.ActivityId);
    let _roll = state
        .player_components
        .progress
        .info
        .add_key_int(&spin_key, 1);
    let rw_prefix = format!("turntable:rw:{}", req.ActivityId);
    let item_map = claim_one(state, &rw_prefix, "TurntableAwards", rw_id)?;
    let is_finish_cur = remaining.is_empty();
    Ok(RunTurntableActivityResponse {
        ErrorCode: Some(ErrorCode::Success),
        IsFinishCurRound: is_finish_cur,
        RewardId: rw_id,
        ItemMap: item_map,
    })
}

pub fn handle_turntable_complete_request(
    state: &mut State,
    req: TurntableCompleteRequest,
) -> Result<TurntableCompleteResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("turntable:done:{}", req.EntityId),
    )
    .map_err(|e| e.to_string())?;
    let cfg_id = state
        .scene
        .as_ref()
        .and_then(|s| s.find_config_id_by_net_id(req.EntityId))
        .or_else(|| i32::try_from(req.EntityId).ok())
        .unwrap_or(0);
    if cfg_id > 0 {
        let mut events = EventQueue::new();
        {
            let mut qctx = state.quest_context(&mut events);
            let cbs = quest_engine::action_callbacks();
            let _ = quest_actions::apply_entity_state_change(
                &mut qctx,
                &cbs,
                cfg_id,
                "关卡.Common.状态.完成",
            );
            let _ = quest_engine::on_condition_state_changed(&mut qctx);
        }
        drain_event_queue_best_effort(&mut events, state);
    }
    Ok(TurntableCompleteResponse {
        ErrCode: Some(ErrorCode::Success),
        EntityId: req.EntityId,
    })
}

pub fn handle_scratch_card_activity_info_request(
    state: &mut State,
    req: ScratchCardActivityInfoRequest,
) -> Result<ScratchCardActivityInfoResponse, String> {
    let key = format!("scratch:info:{}", req.ActivityId);
    let info = pb_kv::load_msg::<ScratchCardActivityInfo>(
        &state.player_components.progress,
        &key,
    )
    .unwrap_or_default();
    Ok(ScratchCardActivityInfoResponse {
        Error: Some(ErrorCode::Success),
        Info: Some(info),
    })
}

pub fn handle_scratch_card_reward_request(
    state: &mut State,
    req: ScratchCardRewardRequest,
) -> Result<ScratchCardRewardResponse, String> {
    let key = format!("scratch:{}:{}", req.RoundId, req.Index);
    let item_map = claim_one(state, &key, "ScratchCard", req.Index)?;
    Ok(ScratchCardRewardResponse {
        ItemMap: item_map,
        OpenType: 1,
        Error: Some(ErrorCode::Success),
        ..Default::default()
    })
}

pub fn handle_wu_wu_kuji_gacha_request(
    state: &mut State,
    _req: WuWuKujiGachaRequest,
) -> Result<WuWuKujiGachaResponse, String> {
    let (cost_id, cost_cnt) = state
        .assets
        .raw_json_cached("KujiActivity")
        .iter()
        .filter_map(|v| v.as_object())
        .next()
        .map(|o| (misc_json_i32(o, "CostItemId").max(1), misc_json_i32(o, "CostItemCount").max(1)))
        .unwrap_or((60, 1));
    let mut pool: Vec<(i32, i32, i32, i32)> = Vec::new();
    for v in state.assets.raw_json_cached("KujiAwardsGroup").iter() {
        let Some(obj) = v.as_object() else {
            continue;
        };
        let aid = misc_json_i32(obj, "Id");
        let gid = misc_json_i32(obj, "KujiId").max(1);
        let amount = misc_json_i32(obj, "Amount").max(1);
        let reward_id = misc_json_i32(obj, "RewardId");
        if aid <= 0 || reward_id <= 0 {
            continue;
        }
        let drawn = state
            .player_components
            .progress
            .info
            .get_key_int(&format!("wuwu:kuji_draw:{aid}"))
            .max(0) as i32;
        if drawn < amount {
            pool.push((aid, gid, amount - drawn, reward_id));
        }
    }
    if pool.is_empty() {
        return Ok(WuWuKujiGachaResponse {
            TrickType: 1,
            ErrorCode: Some(ErrorCode::RequestParamError),
            Awards: Vec::new(),
        });
    }
    let costs = [CostItem {
        id: cost_id,
        count: cost_cnt,
    }];
    let paid = consume::consume_costs(
        &mut state.conn,
        Some(&mut state.dirty_saves),
        &state.fs,
        &mut state.player_components.basic,
        &mut state.player_components.inventory,
        &costs,
    )
    .map_err(|e| e.to_string())?;
    if !paid {
        return Ok(WuWuKujiGachaResponse {
            TrickType: 1,
            ErrorCode: Some(ErrorCode::ErrItemNotEnough),
            Awards: Vec::new(),
        });
    }
    let total_weight: usize = pool.iter().map(|e| e.2 as usize).sum();
    let mut seed_bytes = [0u8; 8];
    getrandom::fill(&mut seed_bytes).map_err(|e| format!("rng failed: {e}"))?;
    let mut rng = ZigDefaultPrng::init(u64::from_le_bytes(seed_bytes));
    let mut pick = rng.less_than_usize(total_weight.max(1));
    let mut chosen = pool[0];
    for entry in pool {
        let w = entry.2 as usize;
        if pick < w {
            chosen = entry;
            break;
        }
        pick -= w;
    }
    let (award_id, group_id, _, reward_id) = chosen;
    state
        .player_components
        .progress
        .info
        .add_key_int(&format!("wuwu:kuji_draw:{award_id}"), 1);
    state
        .player_components
        .progress
        .info
        .add_key_int("wuwu:spin", 1);
    state.dirty_saves.mark_progress_dirty();
    let mut granted = Vec::new();
    reward::collect_drop_items(&state.assets, reward_id, &mut granted);
    let mut item_map = BTreeMap::new();
    for it in &granted {
        *item_map.entry(it.item_id).or_insert(0) += it.count;
    }
    let mut rctx = state.reward_context();
    reward::grant_items(&mut rctx, reward_id, true, &granted, 19500)
        .map_err(|e| e.to_string())?;
    Ok(WuWuKujiGachaResponse {
        TrickType: 1,
        ErrorCode: Some(ErrorCode::Success),
        Awards: vec![SingleGachaAwardPb {
            GroupId: group_id,
            Times: 1,
            ItemMap: item_map,
        }],
    })
}

pub fn handle_wu_wu_package_reward_request(
    state: &mut State,
    req: WuWuPackageRewardRequest,
) -> Result<WuWuPackageRewardResponse, String> {
    let _ = claim_one(state, "wuwu:pkg", "WuWuTaskPackage", req.WrapId)?;
    Ok(WuWuPackageRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_wu_wu_task_reward_request(
    state: &mut State,
    req: WuWuTaskRewardRequest,
) -> Result<WuWuTaskRewardResponse, String> {
    let _ = claim_id_list(state, "wuwu:task", "WuWuWeekTask", &req.Ids)?;
    Ok(WuWuTaskRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_consumptive_activity_info_request(
    state: &mut State,
    _req: ConsumptiveActivityInfoRequest,
) -> Result<ConsumptiveActivityInfoResponse, String> {
    Ok(ConsumptiveActivityInfoResponse {
        ConsumptiveActivityInfo: Some(ConsumptiveActivityInfo {
            TotalScore: state
                .player_components
                .progress
                .info
                .get_key_int("cons:score") as i32,
            ..Default::default()
        }),
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_consumptive_activity_score_request(
    state: &mut State,
    _req: ConsumptiveActivityScoreRequest,
) -> Result<ConsumptiveActivityScoreResponse, String> {
    Ok(ConsumptiveActivityScoreResponse {
        ErrorCode: Some(ErrorCode::Success),
        TotalScore: state
            .player_components
            .progress
            .info
            .get_key_int("cons:score") as i32,
    })
}

pub fn handle_consumptive_reward_request(
    state: &mut State,
    req: ConsumptiveRewardRequest,
) -> Result<ConsumptiveRewardResponse, String> {
    let mut dirty = false;
    let mut task_infos = Vec::with_capacity(req.TaskIds.len());
    for tid in req.TaskIds {
        let cfg = state.assets.tables.consumptive_task.get_data_by_id(&tid).map(|c| c.into_owned());
        let target = cfg.as_ref().map(|c| c.MaxFinishCount.max(1)).unwrap_or(1);
        let ttype = match cfg.as_ref().map(|c| c.TaskTab) {
            Some(2) => ConsumptiveTaskType::Cycle,
            _ => ConsumptiveTaskType::Single,
        };
        let reward_score = cfg.as_ref().map(|c| c.RewardScore.max(0)).unwrap_or(0);
        if cfg.is_some() && state.player_components.progress.info.mark_claim(&format!("cons_task:{tid}")) {
            if reward_score > 0 {
                state
                    .player_components
                    .progress
                    .info
                    .add_key_int("cons:score", i64::from(reward_score));
            }
            dirty = true;
        }
        task_infos.push(ConsumptiveTaskInfo {
            Id: tid,
            Type: Some(ttype),
            Process: Some(ConsumptiveTaskProcess {
                Current: target,
                Target: target,
            }),
            Reward: Some(ConsumptiveTaskReward {
                Rewarded: 1,
                WaitReward: 0,
                MaxReward: target,
            }),
        });
    }
    if dirty {
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(ConsumptiveRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
        TaskInfos: task_infos,
        ..Default::default()
    })
}

pub fn handle_preheat_sign_survey_info_request(
    state: &mut State,
    req: PreheatSignSurveyInfoRequest,
) -> Result<PreheatSignSurveyInfoResponse, String> {
    let answered = state
        .player_components
        .progress
        .info
        .has_claim(&format!("preheat:{}", req.PreheatNodeId));
    Ok(PreheatSignSurveyInfoResponse {
        Error: Some(ErrorCode::Success),
        PreheatSignSurveyInfo: Some(PreheatSignSurveyInfo {
            SupportNum: 100,
            OpposeNum: 10,
            AnswerStatus: answered,
        }),
    })
}

pub fn handle_preheat_sign_reward_request(
    state: &mut State,
    req: PreheatSignRewardRequest,
) -> Result<PreheatSignRewardResponse, String> {
    let _ = claim_one(state, "preheat", "PreheatSign", req.PreheatNodeId)?;
    Ok(PreheatSignRewardResponse {
        Error: Some(ErrorCode::Success),
        PreheatSignSurveyInfo: Some(PreheatSignSurveyInfo {
            SupportNum: 101,
            OpposeNum: 10,
            AnswerStatus: req.AnswerStatus,
        }),
    })
}

pub fn handle_h5_circum_fluence_activity_read_request(
    state: &mut State,
    _req: H5CircumFluenceActivityReadRequest,
) -> Result<H5CircumFluenceActivityReadResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        "h5:cf_read",
    )
    .map_err(|e| e.to_string())?;
    Ok(H5CircumFluenceActivityReadResponse::default())
}

pub fn handle_h5_view_activity_read_request(
    state: &mut State,
    req: H5ViewActivityReadRequest,
) -> Result<H5ViewActivityReadResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("h5:view_read:{}", req.ActivityId),
    )
    .map_err(|e| e.to_string())?;
    Ok(H5ViewActivityReadResponse::default())
}

// =========================================================================
// Theme, Linkage, Coast, Festival, Building & Collection Events
// =========================================================================

pub fn handle_artemis_node_update_request(
    state: &mut State,
    req: ArtemisNodeUpdateRequest,
) -> Result<ArtemisNodeUpdateResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("artemis:{}:{}", req.ActivityId, req.Index),
    )
    .map_err(|e| e.to_string())?;
    Ok(ArtemisNodeUpdateResponse {
        Error: Some(ErrorCode::Success),
    })
}

pub fn handle_avignon_reward_request(
    state: &mut State,
    req: AvignonRewardRequest,
) -> Result<AvignonRewardResponse, String> {
    let _ = claim_one(state, "avignon:task", "Avignon", req.TaskId)?;
    Ok(AvignonRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_black_coast_theme_active_reward_request(
    state: &mut State,
    req: BlackCoastThemeActiveRewardRequest,
) -> Result<BlackCoastThemeActiveRewardResponse, String> {
    let _ = claim_id_list(
        state,
        "blackcoast:rw",
        "BlackCoastThemeRewardRe",
        &req.ActiveRewardIds,
    )?;
    Ok(BlackCoastThemeActiveRewardResponse {
        Error: Some(ErrorCode::Success),
        ActiveRewardedIds: req.ActiveRewardIds,
    })
}

pub fn handle_black_coast_theme_task_reward_request(
    state: &mut State,
    req: BlackCoastThemeTaskRewardRequest,
) -> Result<BlackCoastThemeTaskRewardResponse, String> {
    let _ = claim_one(
        state,
        "blackcoast:task",
        "BlackCoastThemeTaskRe",
        req.TaskId,
    )?;
    Ok(BlackCoastThemeTaskRewardResponse {
        Error: Some(ErrorCode::Success),
    })
}

fn collect_black_sword_list(state: &State) -> Vec<BlackSwordChallengeInfo> {
    state
        .player_components
        .progress
        .info
        .dynamic
        .ints
        .iter()
        .filter_map(|entry| {
            let lp_id = entry.key.strip_prefix("bsword:lp:")?.parse::<i32>().ok()?;
            Some(BlackSwordChallengeInfo {
                LevelPlayId: lp_id,
                IsUnLocked: true,
                CompleteNumber: entry.val as i32,
            })
        })
        .collect()
}

pub fn handle_black_sword_challenge_info_request(
    state: &mut State,
    req: BlackSwordChallengeInfoRequest,
) -> Result<BlackSwordChallengeInfoResponse, String> {
    Ok(BlackSwordChallengeInfoResponse {
        LevelPlayUiInfoList: collect_black_sword_list(state),
        ErrorCode: Some(ErrorCode::Success),
        ChallengeId: req.ChallengeId,
    })
}

pub fn handle_black_sword_challenge_mark_item_panel_info_request(
    state: &mut State,
    req: BlackSwordChallengeMarkItemPanelInfoRequest,
) -> Result<BlackSwordChallengeMarkItemPanelInfoResponse, String> {
    Ok(BlackSwordChallengeMarkItemPanelInfoResponse {
        LevelPlayUiInfoList: collect_black_sword_list(state),
        ErrorCode: Some(ErrorCode::Success),
        ChallengeId: req.ChallengeId,
    })
}

pub fn handle_brochure_reward_request(
    state: &mut State,
    req: BrochureRewardRequest,
) -> Result<BrochureRewardResponse, String> {
    let mut dirty = false;
    for id in req.BookItems {
        if id <= 0 {
            continue;
        }
        let drop_id = state
            .assets
            .raw_json_cached("BookItem")
            .iter()
            .filter_map(|v| v.as_object())
            .find(|o| misc_json_i32(o, "Id") == id)
            .map(|o| misc_json_i32(o, "DroptId"))
            .unwrap_or(0);
        if drop_id <= 0 || !misc_check_row_eligible(state, "BookItem", id) {
            continue;
        }
        if state
            .player_components
            .progress
            .info
            .mark_claim(&format!("brochure:{id}"))
        {
            dirty = true;
            let mut rctx = state.reward_context();
            reward::grant_drop_package_popup(&mut rctx, drop_id, 19500)
                .map_err(|e| e.to_string())?;
        }
    }
    if dirty {
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(BrochureRewardResponse {
        ErrCode: Some(ErrorCode::Success),
    })
}

pub fn handle_building_un_lock_request(
    state: &mut State,
    req: BuildingUnLockRequest,
) -> Result<BuildingUnLockResponse, String> {
    let info = &mut state.player_components.progress.info;
    let key = format!("bld:lv:{}", req.BuildingId);
    let mut dirty = false;
    let like = if info.get_key_int(&key) == 0 {
        info.set_key_int(&key, 1);
        dirty = true;
        info.add_key_int("bld:like", 10) as i32
    } else {
        info.get_key_int("bld:like") as i32
    };
    if dirty {
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(BuildingUnLockResponse {
        ErrorCode: Some(ErrorCode::Success),
        PeopleLike: like,
    })
}

pub fn handle_building_level_up_request(
    state: &mut State,
    req: BuildingLevelUpRequest,
) -> Result<BuildingLevelUpResponse, String> {
    let info = &mut state.player_components.progress.info;
    let lv = info.add_key_int(&format!("bld:lv:{}", req.BuildingId), 1) as i32;
    let like = info.add_key_int("bld:like", 15) as i32;
    state.dirty_saves.mark_progress_dirty();
    Ok(BuildingLevelUpResponse {
        BuildingInfo: Some(BuildingInfo {
            BuildingId: req.BuildingId,
            Level: lv,
            IsUnlock: true,
        }),
        ErrorCode: Some(ErrorCode::Success),
        PeopleLike: like,
    })
}

pub fn handle_certificate_level_reward_request(
    state: &mut State,
    _req: CertificateLevelRewardRequest,
) -> Result<CertificateLevelRewardResponse, String> {
    let cook_level = state.player_components.progress.info.craft.cook_level.max(1);
    let mut drops = Vec::new();
    for v in state.assets.raw_json_cached("CookLevel").iter() {
        let Some(obj) = v.as_object() else {
            continue;
        };
        let lv_id = misc_json_i32(obj, "Id");
        let drop_id = misc_json_i32(obj, "DropIds");
        if lv_id > 0 && lv_id <= cook_level && drop_id > 0 {
            drops.push((lv_id, drop_id));
        }
    }
    let mut dirty = false;
    for (lv_id, drop_id) in drops {
        if state
            .player_components
            .progress
            .info
            .mark_claim(&format!("cert_lv_rw:{lv_id}"))
        {
            dirty = true;
            let mut rctx = state.reward_context();
            reward::grant_drop_package_popup(&mut rctx, drop_id, 19500)
                .map_err(|e| e.to_string())?;
        }
    }
    if dirty {
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(CertificateLevelRewardResponse {
        Code: Some(ErrorCode::Success),
    })
}

pub fn handle_cornice_challenge_trans_request(
    state: &mut State,
    req: CorniceChallengeTransRequest,
) -> Result<CorniceChallengeTransResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        "cornice:cur_lp",
        i64::from(req.LevelPlayId),
    )
    .map_err(|e| e.to_string())?;
    Ok(CorniceChallengeTransResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

fn claim_cornice_meeting_scores(
    state: &mut State,
    cid: i32,
    score_indexes: &[i32],
) -> Result<(), String> {
    let row_rewards: Vec<i32> = state
        .assets
        .raw_json_cached("CorniceChallenge")
        .iter()
        .filter_map(|v| v.as_object())
        .find(|o| o.get("Id").and_then(|v| v.as_i64()) == Some(i64::from(cid)))
        .and_then(|o| o.get("RewardList").and_then(|v| v.as_array()))
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    item.as_object()
                        .and_then(|m| m.get("Item2").and_then(|v| v.as_i64()))
                        .map(|v| v as i32)
                })
                .collect()
        })
        .unwrap_or_default();
    let rw_prefix = format!("cornice:{cid}");
    let mut new_indices = Vec::new();
    for &idx in score_indexes {
        if idx < 0 || row_rewards.get(idx as usize).is_none() {
            continue;
        }
        let key = format!("{rw_prefix}:{idx}");
        if state.player_components.progress.info.mark_claim(&key) {
            new_indices.push(idx);
        }
    }
    if !new_indices.is_empty() {
        let mut rctx = state.reward_context();
        for idx in new_indices {
            if let Some(&drop_id) = usize::try_from(idx)
                .ok()
                .and_then(|i| row_rewards.get(i))
                && drop_id > 0
            {
                let _ = reward::grant_drop_package_popup(&mut rctx, drop_id, 19500);
            }
        }
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(())
}

pub fn handle_cornice_meeting_reward_request(
    state: &mut State,
    req: CorniceMeetingRewardRequest,
) -> Result<CorniceMeetingRewardResponse, String> {
    claim_cornice_meeting_scores(state, req.LevelPlayId, &[req.ScoreIndex])?;
    Ok(CorniceMeetingRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_mul_cornice_meeting_reward_request(
    state: &mut State,
    req: MulCorniceMeetingRewardRequest,
) -> Result<MulCorniceMeetingRewardResponse, String> {
    for (&cid, entry) in &req.CorniceMeetingRewardScoreLists {
        claim_cornice_meeting_scores(state, cid, &entry.ScoreIndexes)?;
    }
    Ok(MulCorniceMeetingRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
        CorniceMeetingRewardScoreLists: req.CorniceMeetingRewardScoreLists,
        ..Default::default()
    })
}

pub fn handle_dark_coast_info_request(
    state: &mut State,
    req: DarkCoastInfoRequest,
) -> Result<DarkCoastInfoResponse, String> {
    let pool_id = if req.DragonPoolId > 0 {
        req.DragonPoolId
    } else {
        3
    };
    let pc = &state.player_components.progress.info;
    let mut drop_ids = Vec::new();
    let mut level_gains = pc.get_key_int(&format!("mingsu:lvl:{pool_id}")).max(0) as i32;
    if let Some(pool) = state.assets.tables.dragon_pool.get_data_by_id(&pool_id) {
        drop_ids.extend_from_slice(&pool.DropIds);
        for lvl in 1..=(pool.DropIds.len() as i32) {
            if pc.has_claim(&format!("mingsu:clm:{pool_id}:{lvl}")) && lvl > level_gains {
                level_gains = lvl;
            }
        }
    }
    let mut guard_ids = Vec::new();
    let mut box_done = Vec::new();
    for dc in &state.assets.tables.dark_coast_delivery.items {
        if pc.has_claim(&format!("darkcoast:guard:{}", dc.Id))
            || pc.get_key_int(&format!("lp_state:{}", dc.LevelPlayId)) >= 3
        {
            guard_ids.push(dc.Id);
        }
        if pc.has_claim(&format!("darkcoast:box:{}", dc.Id)) {
            box_done.push(dc.Id);
        }
    }
    Ok(DarkCoastInfoResponse {
        DragonPoolConf: Some(DragonPoolConf {
            DragonPoolId: pool_id,
            DropIds: drop_ids,
            ..Default::default()
        }),
        GuardIds: guard_ids,
        TreasureBoxDone: box_done,
        LevelGains: level_gains,
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_dragon_pool_conf_request(
    state: &mut State,
    req: DragonPoolConfRequest,
) -> Result<DragonPoolConfResponse, String> {
    let drop_ids = state
        .assets
        .tables
        .dragon_pool
        .get_data_by_id(&req.DragonPoolId)
        .map(|p| p.DropIds.clone())
        .unwrap_or_default();
    Ok(DragonPoolConfResponse {
        DragonPoolConf: Some(DragonPoolConf {
            DragonPoolId: req.DragonPoolId,
            DropIds: drop_ids,
            ..Default::default()
        }),
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_edge_runner_function_pre_unlock_request(
    state: &mut State,
    req: EdgeRunnerFunctionPreUnlockRequest,
) -> Result<EdgeRunnerFunctionPreUnlockResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("edgerunner:fn:{}", req.FuncId),
    )
    .map_err(|e| e.to_string())?;
    Ok(EdgeRunnerFunctionPreUnlockResponse {
        ErrCode: Some(ErrorCode::Success),
    })
}

pub fn handle_edge_runner_score_reward_request(
    state: &mut State,
    req: EdgeRunnerScoreRewardRequest,
) -> Result<EdgeRunnerScoreRewardResponse, String> {
    if req.ScoreId > 0 {
        let drop_id = state
            .assets
            .raw_json_cached("EdgeRunnerScoreReward")
            .iter()
            .filter_map(|v| v.as_object())
            .find(|o| misc_json_i32(o, "Id") == req.ScoreId)
            .map(|o| misc_json_i32(o, "DropId"))
            .unwrap_or(0);
        if drop_id > 0
            && state
                .player_components
                .progress
                .info
                .mark_claim(&format!("edge:score:{}", req.ScoreId))
        {
            state.dirty_saves.mark_progress_dirty();
            let mut rctx = state.reward_context();
            reward::grant_drop_package_popup(&mut rctx, drop_id, 19500)
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(EdgeRunnerScoreRewardResponse {
        ErrCode: Some(ErrorCode::Success),
    })
}

pub fn handle_edge_runner_task_reward_request(
    state: &mut State,
    req: EdgeRunnerTaskRewardRequest,
) -> Result<EdgeRunnerTaskRewardResponse, String> {
    let _ = claim_id_list(state, "edge:rw", "EdgeRunnerReward", &req.TaskIds)?;
    Ok(EdgeRunnerTaskRewardResponse {
        ErrCode: Some(ErrorCode::Success),
    })
}

pub fn handle_fei_xue_preheat_info_reward_request(
    state: &mut State,
    req: FeiXuePreheatInfoRewardRequest,
) -> Result<FeiXuePreheatInfoRewardResponse, String> {
    let _ = claim_id_list(
        state,
        "feixue",
        "FeiXuePreheat",
        &req.FeiXuePreheatInfoIds,
    )?;
    Ok(FeiXuePreheatInfoRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_flag_challenge_reward_request(
    state: &mut State,
    req: FlagChallengeRewardRequest,
) -> Result<FlagChallengeRewardResponse, String> {
    let _ = claim_id_list(
        state,
        "flag_rw",
        "FlagChallenge",
        &req.FlagChallengeTaskIds,
    )?;
    Ok(FlagChallengeRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_fun_play_challenge_award_request(
    state: &mut State,
    req: FunPlayChallengeAwardRequest,
) -> Result<FunPlayChallengeAwardResponse, String> {
    let _ = claim_one(state, "funplay_rw", "FunPlay", req.ChallengeId)?;
    Ok(FunPlayChallengeAwardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_func_show_request(
    state: &mut State,
    req: FuncShowRequest,
) -> Result<FuncShowResponse, String> {
    let mut dirty = false;
    for fid in req.FuncId {
        if state
            .player_components
            .progress
            .info
            .mark_claim(&format!("func:shown:{fid}"))
        {
            dirty = true;
        }
    }
    if dirty {
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(FuncShowResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_gather_activity_reward_request(
    state: &mut State,
    req: GatherActivityRewardRequest,
) -> Result<GatherActivityRewardResponse, String> {
    let _ = claim_one(state, "gather", "GatherActivity", req.GatherTaskId)?;
    Ok(GatherActivityRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

struct GiantDeliveryResult {
    err: Option<ErrorCode>,
    level: i32,
    stable_value: i32,
    status: GiantEcoNetStatus,
    top_quality: i32,
    has_reward: bool,
}

fn giant_level(goal: &[i32], stable_value: i32) -> i32 {
    for (i, &g) in goal.iter().enumerate() {
        if stable_value < g {
            return (i + 1) as i32;
        }
    }
    (goal.len() + 1) as i32
}

fn giant_status(max_stable: i32, goal_len: usize, level: i32, stable_value: i32) -> GiantEcoNetStatus {
    if stable_value >= max_stable {
        GiantEcoNetStatus::MaxStableValue
    } else if level as usize > goal_len {
        GiantEcoNetStatus::MaxLevel
    } else {
        GiantEcoNetStatus::Noraml
    }
}

fn deliver_giant_items(
    state: &mut State,
    eco_type: i32,
    items: &BTreeMap<i32, i32>,
    max_level_delivery: bool,
) -> Result<GiantDeliveryResult, String> {
    let Some(table) = state
        .assets
        .tables
        .giant_delivery_reward
        .get_data_by_id(&eco_type)
    else {
        return Ok(GiantDeliveryResult {
            err: Some(ErrorCode::ErrGiantItemInvaild),
            level: 1,
            stable_value: 0,
            status: GiantEcoNetStatus::Noraml,
            top_quality: 0,
            has_reward: false,
        });
    };
    let max_stable_value = table.MaxStableValue;
    let goals = table.Goal.clone();
    let item_ids = table.ItemIds.clone();
    let max_delivery_count = table.MaxDeliveryCount;
    let max_level_cost = table.MaxLevelCost;
    let max_level_drop_id = table.MaxLevelDropId;
    let drop_ids = table.DropIds.clone();
    drop(table);
    let key = format!("giant:stable:{eco_type}");
    let old_stable = state
        .player_components
        .progress
        .info
        .get_key_int(&key)
        .clamp(0, i64::from(max_stable_value)) as i32;
    let old_level = giant_level(&goals, old_stable);
    let err_res = |e: ErrorCode| GiantDeliveryResult {
        err: Some(e),
        level: 1,
        stable_value: 0,
        status: GiantEcoNetStatus::Noraml,
        top_quality: 0,
        has_reward: false,
    };
    if max_level_delivery && (old_level as usize) <= goals.len() {
        return Ok(err_res(ErrorCode::ErrGiantNotMaxLevel));
    }
    if !max_level_delivery && (old_level as usize) > goals.len() {
        return Ok(err_res(ErrorCode::ErrGiantMaxLevel));
    }

    let mut costs = Vec::new();
    let mut quality_counts = [0i32; 8];
    let mut total_add = 0i64;
    let mut top_quality = 0i32;
    for (&item_id, &count) in items {
        if item_id <= 0 || count <= 0 {
            return Ok(err_res(ErrorCode::ErrGiantItemInvaild));
        }
        if !item_ids.contains(&item_id) {
            return Ok(err_res(ErrorCode::ErrGiantItemNotMatch));
        }
        let Some(item) = state.assets.tables.giant_item.get_data_by_id(&item_id) else {
            return Ok(err_res(ErrorCode::ErrGiantItemInvaild));
        };
        if item.GiantEcoType != eco_type {
            return Ok(err_res(ErrorCode::ErrGiantItemNotMatch));
        }
        if state
            .player_components
            .inventory
            .info
            .normal_item_count(item_id)
            < count
        {
            return Ok(err_res(ErrorCode::ErrGiantItemNotEnough));
        }
        if !max_level_delivery {
            let Ok(q_idx) = usize::try_from(item.Quality) else {
                return Ok(err_res(ErrorCode::ErrGiantItemInvaild));
            };
            if q_idx >= quality_counts.len() {
                return Ok(err_res(ErrorCode::ErrGiantItemInvaild));
            }
            quality_counts[q_idx] += count;
            if quality_counts[q_idx] > max_delivery_count {
                return Ok(err_res(ErrorCode::ErrGiantItemInvaild));
            }
        }
        top_quality = top_quality.max(item.Quality);
        total_add += i64::from(item.AddStableValue) * i64::from(count);
        costs.push(CostItem { id: item_id, count });
    }
    if costs.is_empty() {
        return Ok(err_res(ErrorCode::ErrGiantItemInvaild));
    }

    let new_stable = (i64::from(old_stable) + total_add).min(i64::from(max_stable_value)) as i32;
    if new_stable <= old_stable {
        return Ok(err_res(ErrorCode::ErrGiantMaxLevel));
    }
    let consumed = consume::consume_costs(
        &mut state.conn,
        Some(&mut state.dirty_saves),
        &state.fs,
        &mut state.player_components.basic,
        &mut state.player_components.inventory,
        &costs,
    )
    .map_err(|e| e.to_string())?;
    if !consumed {
        return Ok(err_res(ErrorCode::ErrGiantItemNotEnough));
    }

    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &key,
        i64::from(new_stable),
    )
    .map_err(|e| e.to_string())?;

    let mut has_reward = false;
    let mut rctx = state.reward_context();
    if max_level_delivery {
        if max_level_drop_id > 0 {
            let delta = i64::from(new_stable - old_stable).max(0);
            let times = if max_level_cost > 0 {
                (delta / i64::from(max_level_cost)).max(1)
            } else {
                1
            };
            for _ in 0..times {
                let grant = reward::grant_drop_package_popup(&mut rctx, max_level_drop_id, 19500)
                    .map_err(|e| e.to_string())?;
                has_reward = has_reward || grant.granted_count > 0;
            }
        }
    } else {
        for (i, &goal) in goals.iter().enumerate() {
            if old_stable < goal
                && new_stable >= goal
                && let Some(&drop_id) = drop_ids.get(i)
                && drop_id > 0
            {
                let grant = reward::grant_drop_package_popup(&mut rctx, drop_id, 19500)
                    .map_err(|e| e.to_string())?;
                has_reward = has_reward || grant.granted_count > 0;
            }
        }
    }

    let level = giant_level(&goals, new_stable);
    Ok(GiantDeliveryResult {
        err: None,
        level,
        stable_value: new_stable,
        status: giant_status(max_stable_value, goals.len(), level, new_stable),
        top_quality,
        has_reward,
    })
}

pub fn handle_giant_delivery_item_request(
    state: &mut State,
    req: GiantDeliveryItemRequest,
) -> Result<GiantDeliveryItemResponse, String> {
    let eco_type = req.GiantEcoType.unwrap_or(GiantEcoNetType::Fire);
    let result = deliver_giant_items(state, eco_type as i32, &req.ItemInfos, false)?;
    if let Some(err) = result.err {
        return Ok(GiantDeliveryItemResponse {
            ErrorCode: Some(err),
            ..Default::default()
        });
    }
    let mut events = EventQueue::new();
    {
        let mut qctx = state.quest_context(&mut events);
        let _ = quest_engine::on_condition_state_changed(&mut qctx);
    }
    drain_event_queue_best_effort(&mut events, state);
    Ok(GiantDeliveryItemResponse {
        HasReward: result.has_reward,
        ErrorCode: Some(ErrorCode::Success),
        TopQuality: result.top_quality,
        GiantEcoInfo: Some(GiantEcoInfoPb {
            GiantEcoType: Some(eco_type),
            Level: result.level,
            StableValue: result.stable_value,
            Status: Some(result.status),
        }),
    })
}

pub fn handle_giant_max_level_delivery_item_request(
    state: &mut State,
    req: GiantMaxLevelDeliveryItemRequest,
) -> Result<GiantMaxLevelDeliveryItemResponse, String> {
    let eco_type = req.GiantEcoType.unwrap_or(GiantEcoNetType::Fire);
    let result = deliver_giant_items(state, eco_type as i32, &req.ItemInfos, true)?;
    if let Some(err) = result.err {
        return Ok(GiantMaxLevelDeliveryItemResponse {
            ErrorCode: Some(err),
            ..Default::default()
        });
    }
    let mut events = EventQueue::new();
    {
        let mut qctx = state.quest_context(&mut events);
        let _ = quest_engine::on_condition_state_changed(&mut qctx);
    }
    drain_event_queue_best_effort(&mut events, state);
    Ok(GiantMaxLevelDeliveryItemResponse {
        GiantEcoInfo: Some(GiantEcoInfoPb {
            GiantEcoType: Some(eco_type),
            Level: result.level,
            StableValue: result.stable_value,
            Status: Some(result.status),
        }),
        TopQuality: result.top_quality,
        ErrorCode: Some(ErrorCode::Success),
        HasReward: result.has_reward,
    })
}

pub fn handle_giant_stable_value_activity_request(
    state: &mut State,
    req: GiantStableValueActivityRequest,
) -> Result<GiantStableValueActivityResponse, String> {
    let mut total = 0i64;
    for eco_type in 0..3 {
        total += state
            .player_components
            .progress
            .info
            .get_key_int(&format!("giant:stable:{eco_type}"))
            .max(0);
    }
    let rows: Vec<(i32, i32, i32)> = state
        .assets
        .raw_json_cached("GiantTotalProgress")
        .iter()
        .filter_map(|v| v.as_object())
        .filter_map(|o| {
            let rid = misc_json_i32(o, "Id");
            (rid > 0).then(|| (rid, misc_json_i32(o, "Goal"), misc_json_i32(o, "DropId")))
        })
        .collect();
    let candidate_ids: Vec<i32> = if req.RewardIds.is_empty() {
        rows.iter().map(|&(rid, _, _)| rid).collect()
    } else {
        req.RewardIds
    };
    let mut dirty = false;
    for rid in candidate_ids {
        if rid <= 0 {
            continue;
        }
        let Some(&(_, goal, drop_id)) = rows.iter().find(|&&(id, _, _)| id == rid) else {
            continue;
        };
        if total < i64::from(goal) || drop_id <= 0 {
            continue;
        }
        let claim_key = format!("giant:rw:{rid}");
        if state.player_components.progress.info.mark_claim(&claim_key) {
            dirty = true;
            let mut rctx = state.reward_context();
            reward::grant_drop_package_popup(&mut rctx, drop_id, 19500)
                .map_err(|e| e.to_string())?;
        }
    }
    if dirty {
        state.dirty_saves.mark_progress_dirty();
    }
    let got: Vec<i32> = rows
        .iter()
        .filter_map(|&(rid, _, _)| {
            state
                .player_components
                .progress
                .info
                .has_claim(&format!("giant:rw:{rid}"))
                .then_some(rid)
        })
        .collect();
    Ok(GiantStableValueActivityResponse {
        ErrorCode: Some(ErrorCode::Success),
        GotRewardIds: got,
    })
}

pub fn handle_giveback_reward_request(
    state: &mut State,
    req: GivebackRewardRequest,
) -> Result<GivebackRewardResponse, String> {
    if req.RewardId != 0 {
        let _ = claim_one(state, "giveback_rw", "Giveback", req.RewardId)?;
    }
    let _ = claim_id_list(state, "giveback_rw", "Giveback", &req.RwdId)?;
    Ok(GivebackRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_linkage_check_in_reward_request(
    state: &mut State,
    req: LinkageCheckInRewardRequest,
) -> Result<LinkageCheckInRewardResponse, String> {
    let is_keep = req.Type == Some(LinkageCheckInType::KeepCheckIn);
    let rows: Vec<(i32, i32, i32)> = state
        .assets
        .raw_json_cached("LinkageReward")
        .iter()
        .filter_map(|v| v.as_object())
        .filter_map(|o| {
            let id = misc_json_i32(o, "Id");
            (id > 0).then(|| (id, misc_json_i32(o, "DropId"), misc_json_i32(o, "KeepDropId")))
        })
        .collect();
    let mut dirty = false;
    for &tid in &req.TaskIds {
        if tid <= 0 {
            continue;
        }
        let Some(&(_, drop_id, keep_drop_id)) = rows.iter().find(|&&(id, _, _)| id == tid) else {
            continue;
        };
        let target_drop = if is_keep { keep_drop_id } else { drop_id };
        if target_drop <= 0 {
            continue;
        }
        if !is_keep
            && state
                .player_components
                .progress
                .info
                .has_claim(&format!("link_ci:{tid}"))
        {
            continue;
        }
        let key = if is_keep {
            format!("link_ci:keep:{tid}")
        } else {
            format!("link_ci:norm:{tid}")
        };
        if state.player_components.progress.info.mark_claim(&key) {
            dirty = true;
            let mut rctx = state.reward_context();
            reward::grant_drop_package_popup(&mut rctx, target_drop, 19500)
                .map_err(|e| e.to_string())?;
        }
    }
    if dirty {
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(LinkageCheckInRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_linkage_reward_request(
    state: &mut State,
    req: LinkageRewardRequest,
) -> Result<LinkageRewardResponse, String> {
    let _ = claim_one(state, "linkage:norm", "ActivityLinkage", req.ActivityPageId)?;
    Ok(LinkageRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_long_shan_score_reward_request(
    state: &mut State,
    req: LongShanScoreRewardRequest,
) -> Result<LongShanScoreRewardResponse, String> {
    let _ = claim_id_list(state, "longshan:score", "LongShanScoreReward", &req.Ids)?;
    Ok(LongShanScoreRewardResponse {
        Error: Some(ErrorCode::Success),
        ScoreRewardedIds: req.Ids,
    })
}

pub fn handle_long_shan_task_reward_request(
    state: &mut State,
    req: LongShanTaskRewardRequest,
) -> Result<LongShanTaskRewardResponse, String> {
    let _ = claim_id_list(state, "longshan:task", "LongShanTask", &req.TaskIds)?;
    Ok(LongShanTaskRewardResponse {
        Error: Some(ErrorCode::Success),
    })
}

pub fn handle_moon_phase_random_request(
    _state: &mut State,
    _req: MoonPhaseRandomRequest,
) -> Result<MoonPhaseRandomResponse, String> {
    let now_s = energy::now_seconds().max(1);
    Ok(MoonPhaseRandomResponse {
        Result: Some(MoonPhaseSelect {
            MoonPhaseId: ((now_s % 6) + 1) as i32,
            Label1: 1,
            Label2: 2,
        }),
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_moon_phase_reward_request(
    state: &mut State,
    _req: MoonPhaseRewardRequest,
) -> Result<MoonPhaseRewardResponse, String> {
    let _ = claim_one(state, "moon_phase", "MoonPhase", 1)?;
    Ok(MoonPhaseRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_trace_moon_phase_reward_request(
    state: &mut State,
    req: TraceMoonPhaseRewardRequest,
) -> Result<TraceMoonPhaseRewardResponse, String> {
    let _ = claim_one(state, "trace_mp_rw", "TrackMoonPhase", req.ActivityId)?;
    Ok(TraceMoonPhaseRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_occupy_reward_request(
    state: &mut State,
    req: OccupyRewardRequest,
) -> Result<OccupyRewardResponse, String> {
    let _ = claim_id_list(state, "occupy_rw", "OccupyReward", &req.Ids)?;
    Ok(OccupyRewardResponse {
        Ids: req.Ids,
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_qing_xiao_task_reward_request(
    state: &mut State,
    req: QingXiaoTaskRewardRequest,
) -> Result<QingXiaoTaskRewardResponse, String> {
    let _ = claim_id_list(state, "qingxiao", "QingXiao", &req.TaskIds)?;
    Ok(QingXiaoTaskRewardResponse {
        ErrCode: Some(ErrorCode::Success),
    })
}

pub fn handle_schedule_reward_request(
    state: &mut State,
    req: ScheduleRewardRequest,
) -> Result<ScheduleRewardResponse, String> {
    let _ = claim_one(state, "sched_rw", "ActivityReward", req.RewardId)?;
    Ok(ScheduleRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_theme_personal_score_request(
    state: &mut State,
    req: ThemePersonalScoreRequest,
) -> Result<ThemePersonalScoreResponse, String> {
    let _ = claim_id_list(state, "theme:personal", "ThemeCelebration", &req.Ids)?;
    Ok(ThemePersonalScoreResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_theme_world_score_request(
    state: &mut State,
    req: ThemeWorldScoreRequest,
) -> Result<ThemeWorldScoreResponse, String> {
    let _ = claim_id_list(state, "theme:world", "ThemeCelebration", &req.Ids)?;
    Ok(ThemeWorldScoreResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_time_point_activity_reward_request(
    state: &mut State,
    req: TimePointActivityRewardRequest,
) -> Result<TimePointActivityRewardResponse, String> {
    let _ = claim_one(state, "time_pt", "TimePointReward", req.Id)?;
    Ok(TimePointActivityRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_time_point_activity_batch_reward_request(
    state: &mut State,
    req: TimePointActivityBatchRewardRequest,
) -> Result<TimePointActivityBatchRewardResponse, String> {
    let _ = claim_id_list(state, "time_pt", "TimePointReward", &req.Ids)?;
    Ok(TimePointActivityBatchRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_trial_role_reward_request(
    state: &mut State,
    req: TrialRoleRewardRequest,
) -> Result<TrialRoleRewardResponse, String> {
    if req.RoleId > 0 {
        let raw_rows = state.assets.raw_json_cached("RoleTrialInfo");
        let row_id = raw_rows
            .iter()
            .filter_map(|v| v.as_object())
            .find(|o| misc_json_i32(o, "RoleId") == req.RoleId)
            .or_else(|| {
                raw_rows
                    .iter()
                    .filter_map(|v| v.as_object())
                    .find(|o| misc_json_i32(o, "Id") == req.RoleId)
            })
            .map(|o| misc_json_i32(o, "Id"))
            .unwrap_or(req.RoleId);
        let key = format!("role_trial:{}", req.RoleId);
        if state.player_components.progress.info.mark_claim(&key) {
            state.dirty_saves.mark_progress_dirty();
            let mut rctx = state.reward_context();
            let _ = reward::grant_table_reward(
                &mut rctx,
                "RoleTrial",
                i64::from(row_id),
                false,
                true,
                19500,
                &[],
                None,
            )
            .map_err(|e| e.to_string())?;
        }
    }
    Ok(TrialRoleRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_trial_role_skin_reward_request(
    state: &mut State,
    req: TrialRoleSkinRewardRequest,
) -> Result<TrialRoleSkinRewardResponse, String> {
    let _ = claim_one(
        state,
        "skin_trial",
        "RoleSkinTrial",
        req.RoleSkinTrialInfoId,
    )?;
    Ok(TrialRoleSkinRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

// =========================================================================
// Mini-Games: Bath, Board, DropCatch, Encircle, FarmGold, Harvest, Match3,
// MixDrink, MowTower, Parkour, PhotoFight, Renju, RiskHarvest, Tetris, Zither
// =========================================================================

pub fn handle_area_terminal_pin_operation_request(
    state: &mut State,
    req: AreaTerminalPinOperationRequest,
) -> Result<AreaTerminalPinOperationResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("misc:area_pin:{}", req.Id),
        i64::from(req.OpType),
    )
    .map_err(|e| e.to_string())?;
    Ok(AreaTerminalPinOperationResponse {
        Code: Some(ErrorCode::Success),
    })
}

pub fn handle_bath_change_camera_request(
    state: &mut State,
    req: BathChangeCameraRequest,
) -> Result<BathChangeCameraResponse, String> {
    let cam = req.Camera.unwrap_or(BathCameraType::Third) as i64;
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        "misc:bath_cam",
        cam,
    )
    .map_err(|e| e.to_string())?;
    Ok(BathChangeCameraResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_bath_photo_request(
    state: &mut State,
    _req: BathPhotoRequest,
) -> Result<BathPhotoResponse, String> {
    state
        .player_components
        .progress
        .info
        .add_key_int("misc:bath_photos", 1);
    state.dirty_saves.mark_progress_dirty();
    Ok(BathPhotoResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_place_item_on_board_request(
    state: &mut State,
    req: PlaceItemOnBoardRequest,
) -> Result<PlaceItemOnBoardResponse, String> {
    let (board_net, board_cfg, item_cfg, map_id) = match state.scene.as_ref() {
        Some(sc) => {
            let b_cfg = sc
                .find_config_id_by_net_id(req.TargetBoardEntityId)
                .or_else(|| i32::try_from(req.TargetBoardEntityId).ok())
                .unwrap_or(0);
            let b_net = if sc.net_id_map.contains_key(&req.TargetBoardEntityId) {
                req.TargetBoardEntityId
            } else {
                sc.find_entity_net_id_by_config_id(b_cfg)
                    .unwrap_or(req.TargetBoardEntityId)
            };
            let i_cfg = sc
                .find_config_id_by_net_id(req.PlacementEntityId)
                .or_else(|| i32::try_from(req.PlacementEntityId).ok())
                .unwrap_or(0);
            (
                b_net,
                b_cfg,
                i_cfg,
                state.assets.resolve_map_config_id(sc.instance_id),
            )
        }
        None => (
            req.TargetBoardEntityId,
            i32::try_from(req.TargetBoardEntityId).unwrap_or(0),
            i32::try_from(req.PlacementEntityId).unwrap_or(0),
            8,
        ),
    };
    let pos_on_board = req.PosOnBoard.clone().unwrap_or_default();
    let key = format!(
        "misc:board_item:{}:{}",
        req.TargetBoardEntityId, req.PlacementEntityId
    );
    pb_kv::save_msg(&mut state.dirty_saves, &mut state.player_components.progress, &key, &req)
        .map_err(|e| e.to_string())?;
    if board_cfg > 0 && item_cfg > 0 {
        if req.ToPlace != 0 {
            state.player_components.progress.info.set_key_str(
                &format!("jigsaw:place:{board_cfg}:{item_cfg}"),
                &format!("{}:{}", pos_on_board.Row, pos_on_board.Column),
            );
        } else {
            state
                .player_components
                .progress
                .info
                .set_key_str(&format!("jigsaw:place:{board_cfg}:{item_cfg}"), "");
        }
        state.dirty_saves.mark_progress_dirty();
    }
    if let Some(sc) = state.scene.as_mut()
        && let Some(st) = sc.entity_mut(board_net)
    {
        st.world_item
            .board_occupied
            .retain(|e| e.OccupyingEntityConfigId != item_cfg);
        if req.ToPlace != 0 && item_cfg > 0 {
            st.world_item.board_occupied.push(
                sonoro_proto::pb::OccupiedBoardGridInfo {
                    Pos: Some(pos_on_board.clone()),
                    OccupyingEntityConfigId: item_cfg,
                    EntityConfigType: 0,
                },
            );
        }
    }
    let grid_info = sonoro_proto::pb::OccupiedBoardGridInfo {
        Pos: Some(pos_on_board.clone()),
        OccupyingEntityConfigId: item_cfg,
        EntityConfigType: 0,
    };
    if req.ToPlace != 0 {
        let _ = state.conn.push_msg(
            sonoro_proto::pb::AddPlacementNotify::MSG_ID,
            &sonoro_proto::pb::AddPlacementNotify {
                GridInfo: Some(grid_info),
                BoardEntityConfigId: board_cfg,
            },
        );
    } else {
        let _ = state.conn.push_msg(
            sonoro_proto::pb::RemovePlacementFromBoardNotify::MSG_ID,
            &sonoro_proto::pb::RemovePlacementFromBoardNotify {
                GridInfo: Some(grid_info),
                BoardEntityConfigId: board_cfg,
            },
        );
    }
    if board_cfg > 0
        && item_cfg > 0
        && let Some(resolved) =
            level_play::resolve_entity_config(&state.assets, map_id, i64::from(board_cfg))
        && let (ent_jf, tpl_jf) = resolved
            .components
            .find_extra_entry_pair(ExtraKind::JigsawFoundation)
        && let Some(matched_cfg) = ent_jf
            .and_then(|e| match e {
                ExtraEntry::JigsawFoundation(j) if !j.MatchedConfig.is_empty() => {
                    Some(&j.MatchedConfig)
                }
                _ => None,
            })
            .or_else(|| {
                tpl_jf.and_then(|e| match e {
                    ExtraEntry::JigsawFoundation(j) if !j.MatchedConfig.is_empty() => {
                        Some(&j.MatchedConfig)
                    }
                    _ => None,
                })
            })
    {
        let action_key = if req.ToPlace != 0 {
            "Actions"
        } else {
            "UnmatchedActions"
        };
        for mc in matched_cfg {
            let Some(mobj) = mc.as_object() else {
                continue;
            };
            let t_row = mobj
                .get("TargetIndex")
                .and_then(|v| v.get("RowIndex"))
                .and_then(|v| v.as_i64())
                .unwrap_or(-1) as i32;
            let t_col = mobj
                .get("TargetIndex")
                .and_then(|v| v.get("ColumnIndex"))
                .and_then(|v| v.as_i64())
                .unwrap_or(-1) as i32;
            let item_match = mobj
                .get("JigsawItemIds")
                .and_then(|v| v.as_array())
                .is_some_and(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_i64())
                        .any(|id| id == i64::from(item_cfg))
                });
            if t_row == pos_on_board.Row && t_col == pos_on_board.Column && item_match
                && let Some(acts) = mobj.get(action_key).and_then(|v| v.as_array())
                && !acts.is_empty()
            {
                let mut events = EventQueue::new();
                {
                    let mut qctx = state.quest_context(&mut events);
                    let _ = quest_engine::triggers::execute_entity_actions(
                        &mut qctx,
                        board_net,
                        board_cfg,
                        acts,
                    );
                }
                drain_event_queue_best_effort(&mut events, state);
            }
        }
    }
    let mut events = EventQueue::new();
    {
        let mut qctx = state.quest_context(&mut events);
        let _ = quest_engine::on_condition_state_changed(&mut qctx);
    }
    drain_event_queue_best_effort(&mut events, state);
    Ok(PlaceItemOnBoardResponse {
        ToPlace: req.ToPlace,
        ErrCode: Some(ErrorCode::Success),
    })
}

pub fn handle_commit_board_request(
    state: &mut State,
    req: CommitBoardRequest,
) -> Result<CommitBoardResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("misc:board_commit:{}", req.BoardEntityId),
    )
    .map_err(|e| e.to_string())?;
    let _ = state.conn.push_msg(
        CommitBoardSuccessNotify::MSG_ID,
        &CommitBoardSuccessNotify {
            BoardEntityId: req.BoardEntityId,
        },
    );
    let board_cfg = if let Some(scene) = state.scene.as_ref() {
        let nid_opt = if scene.net_id_map.contains_key(&req.BoardEntityId) {
            Some(req.BoardEntityId)
        } else {
            i32::try_from(req.BoardEntityId)
                .ok()
                .and_then(|cid32| scene.find_entity_net_id_by_config_id(cid32))
        };
        nid_opt
            .and_then(|nid| scene.find_config_id_by_net_id(nid))
            .or_else(|| i32::try_from(req.BoardEntityId).ok())
            .unwrap_or(0)
    } else {
        i32::try_from(req.BoardEntityId).unwrap_or(0)
    };
    let mut events = EventQueue::new();
    {
        let mut qctx = state.quest_context(&mut events);
        if board_cfg > 0 {
            let mut cbs = quest_engine::action_callbacks();
            cbs.self_entity_config_id = board_cfg;
            let _ = quest_actions::apply_entity_state_change(
                &mut qctx,
                &cbs,
                board_cfg,
                "关卡.Common.状态.激活",
            );
        }
        let _ = quest_engine::on_condition_state_changed(&mut qctx);
    }
    drain_event_queue_best_effort(&mut events, state);
    Ok(CommitBoardResponse {
        ErrCode: Some(ErrorCode::Success),
    })
}

pub fn handle_construct_trap_request(
    state: &mut State,
    _req: ConstructTrapRequest,
) -> Result<ConstructTrapResponse, String> {
    let nid = state
        .player_components
        .progress
        .info
        .add_key_int("trap_ent:next", 1);
    state.dirty_saves.mark_progress_dirty();
    Ok(ConstructTrapResponse {
        ErrorCode: Some(ErrorCode::Success),
        Id: nid,
    })
}

pub fn handle_deconstruct_trap_request(
    state: &mut State,
    req: DeconstructTrapRequest,
) -> Result<DeconstructTrapResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("misc:trap_decon:{}", req.Id),
    )
    .map_err(|e| e.to_string())?;
    Ok(DeconstructTrapResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_drop_catch_info_request(
    state: &mut State,
    _req: DropCatchInfoRequest,
) -> Result<DropCatchInfoResponse, String> {
    let pc = &state.player_components.progress.info;
    let mut infos = Vec::new();
    for entry in &pc.dynamic.ints {
        let Some(rest) = entry.key.strip_prefix("dc:score:") else {
            continue;
        };
        let Ok(dc_id) = rest.parse::<i32>() else {
            continue;
        };
        let pfx = format!("dc_rw:{dc_id}:");
        let states = pc
            .dynamic
            .claims
            .iter()
            .filter_map(|c| c.strip_prefix(&pfx)?.parse::<i32>().ok())
            .collect();
        infos.push(DropCatchLevelInfo {
            DropCatchId: dc_id,
            Score: entry.val as i32,
            RewardStates: states,
            ..Default::default()
        });
    }
    Ok(DropCatchInfoResponse {
        ErrorCode: Some(ErrorCode::Success),
        Infos: infos,
    })
}

pub fn handle_drop_catch_level_finish_request(
    state: &mut State,
    req: DropCatchLevelFinishRequest,
) -> Result<DropCatchLevelFinishResponse, String> {
    let key = format!("dc:score:{}", req.DropCatchId);
    let canonical_key = format!("dropcatch:score:{}", req.DropCatchId);
    if i64::from(req.Score) > state.player_components.progress.info.get_key_int(&key) {
        state
            .player_components
            .progress
            .info
            .set_key_int(&key, i64::from(req.Score));
        pb_kv::persist_int(&mut state.dirty_saves,
            &mut state.player_components.progress,
            &canonical_key,
            i64::from(req.Score),
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(DropCatchLevelFinishResponse {
        Error: Some(ErrorCode::Success),
    })
}

pub fn handle_drop_catch_level_reward_request(
    state: &mut State,
    req: DropCatchLevelRewardRequest,
) -> Result<DropCatchLevelRewardResponse, String> {
    let pfx = format!("dc_rw:{}", req.DropCatchId);
    let _ = claim_id_list(state, &pfx, "DropCatch", &req.RewardIdxs)?;
    Ok(DropCatchLevelRewardResponse {
        Error: Some(ErrorCode::Success),
    })
}

pub fn handle_encircle_challenge_start_request(
    state: &mut State,
    req: EncircleChallengeStartRequest,
) -> Result<EncircleChallengeStartResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        "encircle:cur",
        i64::from(req.ChallengeId),
    )
    .map_err(|e| e.to_string())?;
    Ok(EncircleChallengeStartResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_encircle_challenge_complete_request(
    state: &mut State,
    req: EncircleChallengeCompleteRequest,
) -> Result<EncircleChallengeCompleteResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("encircle:done:{}", req.ChallengeId),
    )
    .map_err(|e| e.to_string())?;
    Ok(EncircleChallengeCompleteResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_exhibition_item_save_request(
    state: &mut State,
    req: ExhibitionItemSaveRequest,
) -> Result<ExhibitionItemSaveResponse, String> {
    pb_kv::save_msg(&mut state.dirty_saves,
        &mut state.player_components.progress,
        "misc:exhibition",
        &req,
    )
    .map_err(|e| e.to_string())?;
    for bundle in &req.EntityItemBundleInfos {
        let mut resolved_cfg_id = 0i32;
        if let Some(scene) = state.scene.as_mut() {
            let target_nid = if scene.entity(bundle.EntityId).is_some() {
                Some(bundle.EntityId)
            } else {
                i32::try_from(bundle.EntityId)
                    .ok()
                    .and_then(|cid| scene.find_entity_net_id_by_config_id(cid))
            };
            if let Some(nid) = target_nid
                && let Some(ent) = scene.entity_mut(nid)
            {
                resolved_cfg_id = ent.config.config_id;
                ent.world_item.exhibition_item_id = Some(bundle.ItemId);
            }
        }
        state.player_components.progress.info.set_key_int(
            &format!("exhibit:{}", bundle.EntityId),
            i64::from(bundle.ItemId),
        );
        if resolved_cfg_id > 0 {
            state.player_components.progress.info.set_key_int(
                &format!("exhibit:{resolved_cfg_id}"),
                i64::from(bundle.ItemId),
            );
        }
    }
    state.dirty_saves.mark_progress_dirty();
    super::world_puzzle::flush_quest_condition_changed(state);
    Ok(ExhibitionItemSaveResponse {
        ErrCode: Some(ErrorCode::Success),
    })
}

pub fn handle_farm_gold_level_diff_request(
    state: &mut State,
    req: FarmGoldLevelDiffRequest,
) -> Result<FarmGoldLevelDiffResponse, String> {
    state
        .player_components
        .progress
        .info
        .set_key_int("fg:cur_inst", i64::from(req.InstId));
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("fg:diff:{}", req.InstId),
        i64::from(req.Diff),
    )
    .map_err(|e| e.to_string())?;
    Ok(FarmGoldLevelDiffResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_farm_gold_level_play_repeated_request(
    state: &mut State,
    req: FarmGoldLevelPlayRepeatedRequest,
) -> Result<FarmGoldLevelPlayRepeatedResponse, String> {
    let mut dirty = false;
    for inst_id in req.InstIdList {
        if inst_id <= 0 {
            continue;
        }
        let Some((row_id, reward_id)) = state
            .assets
            .raw_json_cached("FarmGoldActivity")
            .iter()
            .filter_map(|v| v.as_object())
            .find(|o| misc_json_i32(o, "InstId") == inst_id)
            .map(|o| (misc_json_i32(o, "Id"), misc_json_i32(o, "RewardId")))
        else {
            continue;
        };
        if row_id > 0
            && reward_id > 0
            && state
                .player_components
                .progress
                .info
                .mark_claim(&format!("farmgold:lv:{row_id}"))
        {
            dirty = true;
            let mut rctx = state.reward_context();
            reward::grant_drop_package_popup(&mut rctx, reward_id, 19500)
                .map_err(|e| e.to_string())?;
        }
    }
    if dirty {
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(FarmGoldLevelPlayRepeatedResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_farm_gold_point_repeated_request(
    state: &mut State,
    req: FarmGoldPointRepeatedRequest,
) -> Result<FarmGoldPointRepeatedResponse, String> {
    let _ = claim_id_list(state, "farmgold:pt", "FarmGold", &req.Ids)?;
    Ok(FarmGoldPointRepeatedResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_farm_gold_result_request(
    state: &mut State,
    _req: FarmGoldResultRequest,
) -> Result<FarmGoldResultResponse, String> {
    let info = &mut state.player_components.progress.info;
    info.add_key_int("fg:runs", 1);
    let iid = info.get_key_int("fg:cur_inst");
    if iid > 0 {
        info.add_key_int(&format!("farmgold:score:{iid}"), 100);
    }
    state.dirty_saves.mark_progress_dirty();
    Ok(FarmGoldResultResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_fix_tool_request(
    state: &mut State,
    req: FixToolRequest,
) -> Result<FixToolResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("misc:fix_tool:{}", req.EntityId),
        i64::from(req.FixTool),
    )
    .map_err(|e| e.to_string())?;
    Ok(FixToolResponse {
        Code: Some(ErrorCode::Success),
        EntityId: req.EntityId,
    })
}

pub fn handle_flower_pollution_request(
    state: &mut State,
    req: FlowerPollutionRequest,
) -> Result<FlowerPollutionResponse, String> {
    let key = format!("misc:flower:{}", req.TargetEntityId);
    pb_kv::save_msg(&mut state.dirty_saves, &mut state.player_components.progress, &key, &req)
        .map_err(|e| e.to_string())?;
    let target_state = std::str::from_utf8(&req.SwitchToTargetState)
        .unwrap_or("")
        .trim();
    let target_cfg = state
        .scene
        .as_ref()
        .and_then(|s| s.find_config_id_by_net_id(req.TargetEntityId))
        .or_else(|| i32::try_from(req.TargetEntityId).ok())
        .unwrap_or(0);
    if !target_state.is_empty() && target_cfg > 0 {
        let mut events = EventQueue::new();
        {
            let mut qctx = state.quest_context(&mut events);
            let mut cbs = quest_engine::action_callbacks();
            cbs.self_entity_config_id = target_cfg;
            let _ = quest_actions::apply_entity_state_change(
                &mut qctx,
                &cbs,
                target_cfg,
                target_state,
            );
            let _ = quest_engine::on_condition_state_changed(&mut qctx);
        }
        drain_event_queue_best_effort(&mut events, state);
    }
    Ok(FlowerPollutionResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_flower_pollution_spline_push(
    state: &mut State,
    push: FlowerPollutionSplinePush,
) -> Result<(), String> {
    let key = format!("flower_poll:{}", push.ManagerEntityId);
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &key,
        if push.IsRemovePollution {
            0
        } else {
            i64::from(push.SplineConfigId)
        },
    )
    .map_err(|e| e.to_string())?;
    let mgr_cfg_id = state
        .scene
        .as_ref()
        .and_then(|s| s.find_config_id_by_net_id(push.ManagerEntityId))
        .map(i64::from)
        .unwrap_or(push.ManagerEntityId);
    let sp_key = format!("flower_unpolluted:{mgr_cfg_id}");
    let mut splines: Vec<i32> = state
        .player_components
        .progress
        .info
        .get_key_str(&sp_key)
        .split(',')
        .filter_map(|tok| tok.trim().parse::<i32>().ok())
        .filter(|&id| id > 0)
        .collect();
    if push.SplineConfigId > 0 {
        if push.IsRemovePollution {
            if !splines.contains(&push.SplineConfigId) {
                splines.push(push.SplineConfigId);
            }
        } else {
            splines.retain(|&id| id != push.SplineConfigId);
        }
        let csv = splines
            .iter()
            .map(i32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        state
            .player_components
            .progress
            .info
            .set_key_str(&sp_key, &csv);
        state.dirty_saves.mark_progress_dirty();
    }
    if let Some(scene) = state.scene.as_mut()
        && let Some(&idx) = scene.net_id_map.get(&push.ManagerEntityId)
    {
        scene.entities[idx].world_item.flower_pollution = !push.IsRemovePollution;
        scene.entities[idx].world_item.flower_unpolluted_splines = splines;
    }
    let mut events = EventQueue::new();
    {
        let mut qctx = state.quest_context(&mut events);
        let _ = quest_engine::on_condition_state_changed(&mut qctx);
    }
    drain_event_queue_best_effort(&mut events, state);
    Ok(())
}

pub(crate) struct FoundationMatchResult {
    pub match_index: i32,
    pub self_state: Option<String>,
    pub item_state: Option<String>,
    pub is_destroy: bool,
}

pub(crate) fn resolve_entity_current_state(state: &State, map_id: i32, cfg_id: i32) -> String {
    if cfg_id <= 0 {
        return "关卡.Common.状态.常态".to_string();
    }
    let cid64 = i64::from(cfg_id);
    let multi_map = quest_actions::is_multi_map_entity(&state.assets, cid64);
    state
        .player_components
        .quest
        .info
        .get_entity_state_in_map(map_id, cid64, multi_map)
        .map(str::to_string)
        .or_else(|| {
            level_play::resolve_entity_config(&state.assets, map_id, cid64)
                .and_then(|r| r.components.EntityStateComponent)
                .and_then(|esc| esc.State)
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "关卡.Common.状态.常态".to_string())
}

pub(crate) fn info_category_matches_json(
    cat: &sonoro_gamesv_data::tables::entity_components::base_info::InfoCategory,
    matcher: &serde_json::Value,
) -> bool {
    let Some(obj) = matcher.as_object() else {
        return true;
    };
    if let Some(v) = obj.get("ControlMatchType").and_then(|v| v.as_str())
        && cat.ControlMatchType.as_deref() != Some(v)
    {
        return false;
    }
    if let Some(v) = obj.get("PullStatueMatchType").and_then(|v| v.as_str())
        && cat.PullStatueMatchType.as_deref() != Some(v)
    {
        return false;
    }
    if let Some(v) = obj.get("ItemFoundation").and_then(|v| v.as_str())
        && cat.ItemFoundation.as_deref() != Some(v)
    {
        return false;
    }
    if let Some(v) = obj.get("MainType").and_then(|v| v.as_str())
        && cat.MainType.as_deref() != Some(v)
    {
        return false;
    }
    if let Some(v) = obj.get("CollectType").and_then(|v| v.as_str())
        && cat.CollectType.as_deref() != Some(v)
    {
        return false;
    }
    if let Some(v) = obj.get("DestructibleType").and_then(|v| v.as_str())
        && cat.DestructibleType.as_deref() != Some(v)
    {
        return false;
    }
    if let Some(v) = obj.get("EntityPlotBindingType").and_then(|v| v.as_str())
        && cat.EntityPlotBindingType.as_deref() != Some(v)
    {
        return false;
    }
    if let Some(v) = obj.get("VehicleType").and_then(|v| v.as_str())
        && cat.VehicleType.as_deref() != Some(v)
    {
        return false;
    }
    if let Some(v) = obj.get("MonsterMatchType").and_then(|v| v.as_i64())
        && cat.MonsterMatchType.map(i64::from) != Some(v)
    {
        return false;
    }
    if let Some(v) = obj.get("TraceMatchType").and_then(|v| v.as_i64())
        && cat.TraceMatchType.map(i64::from) != Some(v)
    {
        return false;
    }
    if let Some(v) = obj.get("NpcType").and_then(|v| v.as_i64())
        && cat.NpcType.map(i64::from) != Some(v)
    {
        return false;
    }
    if let Some(v) = obj.get("AnimalType").and_then(|v| v.as_i64())
        && cat.AnimalType.map(i64::from) != Some(v)
    {
        return false;
    }
    if let Some(v) = obj.get("ExploratoryDegree").and_then(|v| v.as_i64())
        && cat.ExploratoryDegree.map(i64::from) != Some(v)
    {
        return false;
    }
    if let Some(v) = obj.get("HideInFlowType").and_then(|v| v.as_i64())
        && cat.HideInFlowType.map(i64::from) != Some(v)
    {
        return false;
    }
    true
}

fn foundation_entity_match_satisfied(
    state: &State,
    map_id: i32,
    item_cfg: i32,
    cond: &serde_json::Value,
) -> bool {
    let Some(em) = cond.get("EntityMatch").and_then(|v| v.as_object()) else {
        return true;
    };
    if let Some(arr) = em.get("EntityIds").and_then(|v| v.as_array())
        && !arr.is_empty()
        && !arr.iter().filter_map(|v| v.as_i64()).any(|id| id == i64::from(item_cfg))
    {
        return false;
    }
    if let Some(cat_matcher) = em.get("Category").filter(|v| v.is_object()) {
        let item_cat = level_play::resolve_entity_config(&state.assets, map_id, i64::from(item_cfg))
            .and_then(|r| r.components.BaseInfoComponent)
            .and_then(|b| b.Category);
        let Some(ref cat) = item_cat else {
            return false;
        };
        if !info_category_matches_json(cat, cat_matcher) {
            return false;
        }
    }
    if let Some(st_val) = em.get("State")
        && let Some(want_state) = st_val
            .as_str()
            .or_else(|| st_val.get("State").and_then(|s| s.as_str()))
            .filter(|s| !s.is_empty())
    {
        let cur_state = resolve_entity_current_state(state, map_id, item_cfg);
        if cur_state != want_state {
            return false;
        }
    }
    true
}

fn extract_cb_state(
    cb: &serde_json::Map<String, serde_json::Value>,
    keys: &[&str],
) -> Option<String> {
    keys.iter().find_map(|k| {
        let v = cb.get(*k)?;
        v.as_str()
            .or_else(|| v.get("State").and_then(|s| s.as_str()))
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    })
}

fn foundation_condition_satisfied(
    state: &State,
    map_id: i32,
    found_cfg: i32,
    item_cfg: i32,
    active: bool,
    cond: &serde_json::Value,
) -> bool {
    let self_ok = if active {
        cond.get("SelfState")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .is_none_or(|want| resolve_entity_current_state(state, map_id, found_cfg) == want)
    } else {
        true
    };
    self_ok && (item_cfg <= 0 || foundation_entity_match_satisfied(state, map_id, item_cfg, cond))
}

fn extract_foundation_callback(
    cb: &serde_json::Map<String, serde_json::Value>,
    active: bool,
) -> (Option<String>, Option<String>, bool) {
    if active {
        let self_st = extract_cb_state(cb, &["ChangeSelfState"]);
        let item_st = extract_cb_state(cb, &["ChangeItemState", "ChangeAdsorbateState"]);
        let is_destroy = cb.get("IsDestroy").and_then(|v| v.as_bool()).unwrap_or(false);
        (self_st, item_st, is_destroy)
    } else {
        let self_st = extract_cb_state(cb, &["ChangeSelfStateAfterDischarged"]);
        let item_st = extract_cb_state(cb, &["ChangeItemStateAfterDischarged"]);
        (self_st, item_st, false)
    }
}

pub(crate) fn resolve_foundation_match(
    state: &State,
    map_id: i32,
    found_cfg: i32,
    item_cfg: i32,
    kind: ExtraKind,
    active: bool,
) -> FoundationMatchResult {
    let mut result = FoundationMatchResult {
        match_index: 1,
        self_state: None,
        item_state: None,
        is_destroy: false,
    };
    if found_cfg <= 0 {
        return result;
    }
    let Some(resolved) =
        level_play::resolve_entity_config(&state.assets, map_id, i64::from(found_cfg))
    else {
        return result;
    };
    let (ent_e, tpl_e) = resolved.components.find_extra_entry_pair(kind);
    let (ent_disabled, tpl_disabled, ent_cfg, tpl_cfg) = match (ent_e, tpl_e) {
        (Some(ExtraEntry::ItemFoundation2(e)), Some(ExtraEntry::ItemFoundation2(t))) => {
            (e.Disabled, t.Disabled, e.Config.as_ref(), t.Config.as_ref())
        }
        (Some(ExtraEntry::ItemFoundation2(e)), None) => (e.Disabled, None, e.Config.as_ref(), None),
        (None, Some(ExtraEntry::ItemFoundation2(t))) => (None, t.Disabled, None, t.Config.as_ref()),
        (
            Some(ExtraEntry::PullingObjectFoundation(e)),
            Some(ExtraEntry::PullingObjectFoundation(t)),
        ) => (None, None, e.Config.as_ref(), t.Config.as_ref()),
        (Some(ExtraEntry::PullingObjectFoundation(e)), None) => (None, None, e.Config.as_ref(), None),
        (None, Some(ExtraEntry::PullingObjectFoundation(t))) => (None, None, None, t.Config.as_ref()),
        _ => return result,
    };
    if ent_disabled.or(tpl_disabled) == Some(true) {
        return result;
    }
    let cfg_type = ent_cfg
        .and_then(|c| c.get("Type"))
        .and_then(|v| v.as_str())
        .or_else(|| tpl_cfg.and_then(|c| c.get("Type")).and_then(|v| v.as_str()))
        .unwrap_or("");
    let matching_configs = ent_cfg
        .and_then(|c| c.get("MatchingConfigs"))
        .and_then(|v| v.as_array())
        .filter(|a| !a.is_empty())
        .or_else(|| {
            tpl_cfg
                .and_then(|c| c.get("MatchingConfigs"))
                .and_then(|v| v.as_array())
                .filter(|a| !a.is_empty())
        });
    if let Some(mcs) = matching_configs {
        let saved_idx = if !active && item_cfg > 0 {
            usize::try_from(
                state
                    .player_components
                    .progress
                    .info
                    .get_key_int(&format!("controlled_foundation_match_idx:{item_cfg}")),
            )
            .ok()
            .filter(|&i| i > 0 && i <= mcs.len())
            .map(|i| i - 1)
        } else {
            None
        };
        let picked = if let Some(sidx) = saved_idx {
            Some((sidx, &mcs[sidx]))
        } else if item_cfg > 0 {
            let found = mcs.iter().enumerate().find(|(_, mc)| {
                mc.get("Condition")
                    .is_none_or(|c| foundation_condition_satisfied(state, map_id, found_cfg, item_cfg, active, c))
            });
            if active {
                found
            } else {
                found.or_else(|| mcs.first().map(|mc| (0usize, mc)))
            }
        } else {
            mcs.first().map(|mc| (0usize, mc))
        };
        if let Some((idx, mc)) = picked {
            result.match_index = (idx + 1) as i32;
            if let Some(cb) = mc.get("Callback").and_then(|v| v.as_object()) {
                let (s_st, i_st, is_destroy) = extract_foundation_callback(cb, active);
                result.self_state = s_st;
                result.item_state = i_st;
                result.is_destroy = is_destroy;
            }
        } else if active && item_cfg > 0 {
            result.match_index = -1;
        }
        return result;
    }
    if cfg_type == "RangeAdsorption" {
        let cond_opt = ent_cfg
            .and_then(|c| c.get("Condition"))
            .or_else(|| tpl_cfg.and_then(|c| c.get("Condition")));
        let cond_ok = cond_opt.is_none_or(|c| {
            foundation_condition_satisfied(state, map_id, found_cfg, item_cfg, active, c)
        });
        if cond_ok
            && let Some(cb) = ent_cfg
                .and_then(|c| c.get("Callback"))
                .and_then(|v| v.as_object())
                .or_else(|| {
                    tpl_cfg
                        .and_then(|c| c.get("Callback"))
                        .and_then(|v| v.as_object())
                })
        {
            let (s_st, i_st, is_destroy) = extract_foundation_callback(cb, active);
            result.self_state = s_st;
            result.item_state = i_st;
            result.is_destroy = is_destroy;
        } else if !cond_ok && active && item_cfg > 0 {
            result.match_index = -1;
        }
    }
    result
}

pub(crate) fn apply_foundation_match_callbacks(
    state: &mut State,
    found_cfg: i32,
    item_cfg: i32,
    matched: &FoundationMatchResult,
) {
    let mut events = EventQueue::new();
    {
        let mut qctx = state.quest_context(&mut events);
        let mut cbs = quest_engine::action_callbacks();
        if let Some(s) = &matched.self_state
            && found_cfg > 0
        {
            cbs.self_entity_config_id = found_cfg;
            let _ = quest_actions::apply_entity_state_change(&mut qctx, &cbs, found_cfg, s);
        }
        if let Some(s) = &matched.item_state
            && item_cfg > 0
            && !matched.is_destroy
        {
            cbs.self_entity_config_id = item_cfg;
            let _ = quest_actions::apply_entity_state_change(&mut qctx, &cbs, item_cfg, s);
        }
        if matched.is_destroy && item_cfg > 0 {
            let act = serde_json::json!({
                "Name": "DestroyEntity",
                "Params": { "EntityIds": [item_cfg] }
            });
            cbs.self_entity_config_id = found_cfg.max(0);
            let _ = quest_actions::execute_action(&mut qctx, &mut cbs, 0, 0, &act);
        }
        let _ = quest_engine::on_condition_state_changed(&mut qctx);
    }
    drain_event_queue_best_effort(&mut events, state);
}

pub fn handle_foundation_request(
    state: &mut State,
    req: FoundationRequest,
) -> Result<FoundationResponse, String> {
    let (found_cfg, item_cfg, item_net, inst_id, map_id) = match state.scene.as_ref() {
        Some(sc) => {
            let f_cfg = sc
                .find_config_id_by_net_id(req.EntityId)
                .or_else(|| i32::try_from(req.EntityId).ok())
                .unwrap_or(0);
            let i_cfg = sc
                .find_config_id_by_net_id(req.AccusedEntityId)
                .or_else(|| i32::try_from(req.AccusedEntityId).ok())
                .unwrap_or(0);
            let i_net = if sc.net_id_map.contains_key(&req.AccusedEntityId) {
                Some(req.AccusedEntityId)
            } else {
                sc.find_entity_net_id_by_config_id(i_cfg)
            };
            (
                f_cfg,
                i_cfg,
                i_net,
                sc.instance_id,
                state.assets.resolve_map_config_id(sc.instance_id),
            )
        }
        None => (
            i32::try_from(req.EntityId).unwrap_or(0),
            i32::try_from(req.AccusedEntityId).unwrap_or(0),
            None,
            8,
            8,
        ),
    };
    let active = req.ActiveOperate != 0;
    let matched = resolve_foundation_match(
        state,
        map_id,
        found_cfg,
        item_cfg,
        ExtraKind::ItemFoundation2,
        active,
    );
    if active && matched.match_index < 0 {
        return Ok(FoundationResponse {
            ErrorCode: Some(ErrorCode::Success),
            ActiveOperate: req.ActiveOperate,
        });
    }
    let match_index = matched.match_index;
    let keep_link = active && found_cfg > 0 && item_cfg > 0 && !matched.is_destroy;
    {
        let info = &mut state.player_components.progress.info;
        info.set_key_int(
            &format!("misc:foundation:{}", req.EntityId),
            i64::from(req.ActiveOperate),
        );
        if found_cfg > 0 && item_cfg > 0 {
            if keep_link {
                info.set_key_int(&format!("foundation_match:{found_cfg}"), i64::from(item_cfg));
                info.set_key_int(
                    &format!("controlled_foundation:{item_cfg}"),
                    i64::from(found_cfg),
                );
                info.set_key_int(
                    &format!("controlled_foundation_match_idx:{item_cfg}"),
                    i64::from(match_index),
                );
            } else {
                info.set_key_int(&format!("foundation_match:{found_cfg}"), 0);
                info.set_key_int(&format!("controlled_foundation:{item_cfg}"), 0);
                info.set_key_int(&format!("controlled_foundation_match_idx:{item_cfg}"), 0);
            }
        }
        state.dirty_saves.mark_progress_dirty();
    }
    if let (Some(sc), Some(inet)) = (state.scene.as_mut(), item_net)
        && let Some(st) = sc.entity_mut(inet)
    {
        if keep_link {
            st.world_item.be_controlled_relation_id = found_cfg;
            st.world_item.be_controlled_match_index = match_index;
        } else {
            st.world_item.be_controlled_relation_id = 0;
            st.world_item.be_controlled_match_index = 0;
        }
    }
    if found_cfg > 0 && item_cfg > 0 && !matched.is_destroy {
        let _ = state.conn.push_msg(
            sonoro_proto::pb::BeControlledPosInFoundationNotify::MSG_ID,
            &sonoro_proto::pb::BeControlledPosInFoundationNotify {
                FoundationEntityId: if active {
                    i64::from(found_cfg)
                } else {
                    0
                },
                BeControlledEntityId: i64::from(item_cfg),
                InstId: inst_id,
                MatchIndex: if active { match_index } else { -1 },
            },
        );
    }
    apply_foundation_match_callbacks(state, found_cfg, item_cfg, &matched);
    Ok(FoundationResponse {
        ErrorCode: Some(ErrorCode::Success),
        ActiveOperate: req.ActiveOperate,
    })
}

pub fn handle_foundation_core_operate_request(
    state: &mut State,
    req: FoundationCoreOperateRequest,
) -> Result<FoundationCoreOperateResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("misc:foundation_core:{}", req.FoundationEntityIncId),
        if req.IsTakeOut { 0 } else { 1 },
    )
    .map_err(|e| e.to_string())?;

    let instance_id = state.scene.as_ref().map(|s| s.instance_id).unwrap_or(8);
    let cfg_id: i32 = if let Some(scene) = state.scene.as_ref() {
        if let Some(&idx) = scene.net_id_map.get(&req.FoundationEntityIncId) {
            scene.entities[idx].config.config_id
        } else if let Some(cid) = scene.find_config_id_by_net_id(req.FoundationEntityIncId) {
            cid.max(1)
        } else {
            req.FoundationEntityIncId.clamp(1, i64::from(i32::MAX)) as i32
        }
    } else {
        req.FoundationEntityIncId.clamp(1, i64::from(i32::MAX)) as i32
    };

    let mut box_id = 850001i32;
    let mut elem_type_opt: Option<String> = None;
    let mut on_obtain_actions: Vec<serde_json::Value> = Vec::new();
    let mut on_return_actions: Vec<serde_json::Value> = Vec::new();
    if let Some(resolved) =
        level_play::resolve_entity_config(&state.assets, instance_id, i64::from(cfg_id))
    {
        let (ent_e, tpl_e) = resolved
            .components
            .find_extra_entry_pair(ExtraKind::ElementalBoxFoundationComponent);
        let ent_ef = ent_e.and_then(|e| match e {
            ExtraEntry::ElementalBoxFoundationComponent(ef) => Some(ef),
            _ => None,
        });
        let tpl_ef = tpl_e.and_then(|e| match e {
            ExtraEntry::ElementalBoxFoundationComponent(ef) => Some(ef),
            _ => None,
        });
        if let Some(eid) = ent_ef
            .and_then(|ef| ef.InitialActiveElementalBoxId)
            .or_else(|| tpl_ef.and_then(|ef| ef.InitialActiveElementalBoxId))
            .filter(|&id| id > 0)
        {
            box_id = eid as i32;
        }
        if let Some(et) = ent_ef
            .and_then(|ef| ef.ElementalType.as_ref())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                tpl_ef
                    .and_then(|ef| ef.ElementalType.as_ref())
                    .filter(|s| !s.is_empty())
            })
        {
            elem_type_opt = Some(et.clone());
        }
        if let Some(acts) = ent_ef
            .map(|ef| &ef.OnObtainNucleusActions)
            .filter(|a| !a.is_empty())
            .or_else(|| {
                tpl_ef
                    .map(|ef| &ef.OnObtainNucleusActions)
                    .filter(|a| !a.is_empty())
            })
        {
            on_obtain_actions = acts.clone();
        }
        if let Some(acts) = ent_ef
            .map(|ef| &ef.OnReturnNucleusActions)
            .filter(|a| !a.is_empty())
            .or_else(|| {
                tpl_ef
                    .map(|ef| &ef.OnReturnNucleusActions)
                    .filter(|a| !a.is_empty())
            })
        {
            on_return_actions = acts.clone();
        }
    }

    if !req.IsTakeOut {
        let info = &state.player_components.progress.info;
        let hand_box = info
            .get_key_int("misc:hand_core_box")
            .clamp(0, i64::from(i32::MAX)) as i32;
        let hand_src = info
            .get_key_int("misc:hand_core_src")
            .clamp(0, i64::from(i32::MAX)) as i32;
        let resolved_box = if hand_box > 0 { hand_box } else { box_id };
        let resolved_src = if hand_src > 0 { hand_src } else { cfg_id };
        if let Some(scene) = state.scene.as_mut()
            && let Some(&idx) = scene.net_id_map.get(&req.FoundationEntityIncId)
        {
            scene.entities[idx].world_item.foundation_source_entity_id = resolved_src;
        }
        let info = &mut state.player_components.progress.info;
        info.set_key_int("misc:hand_core_box", 0);
        info.set_key_int("misc:hand_core_src", 0);
        state.dirty_saves.mark_progress_dirty();
        let _ = state.conn.push_msg(
            EntityFoundationCoreChangeNotify::MSG_ID,
            &EntityFoundationCoreChangeNotify {
                FoundationEntityId: cfg_id,
                HasFoundationCore: true,
                FoundationCoreInfo: Some(FoundationCoreInfo {
                    SourceEntityId: resolved_src,
                    ElementalBoxId: resolved_box,
                    State: "关卡.Common.状态.激活".as_bytes().to_vec(),
                    Priority: 1,
                    EntityId: cfg_id,
                    ..Default::default()
                }),
            },
        );
        let _ = state.conn.push_msg(
            sonoro_proto::pb::PlayerHandFoundationCoreChangeNotify::MSG_ID,
            &sonoro_proto::pb::PlayerHandFoundationCoreChangeNotify {
                FromFoundationEntityId: 0,
                FoundationCoreInfo: None,
            },
        );
        let mut events = EventQueue::new();
        {
            let mut qctx = state.quest_context(&mut events);
            if !on_return_actions.is_empty() {
                let mut cbs = quest_engine::action_callbacks();
                cbs.self_entity_config_id = cfg_id;
                let _ = quest_actions::execute_state_actions_with_wait(
                    &mut qctx,
                    &mut cbs,
                    0,
                    0,
                    cfg_id,
                    &on_return_actions,
                );
            }
            let _ = quest_engine::on_condition_state_changed(&mut qctx);
        }
        drain_event_queue_best_effort(&mut events, state);
        return Ok(FoundationCoreOperateResponse {
            ErrorCode: Some(ErrorCode::Success),
            FromFoundationEntityId: resolved_src,
            ..Default::default()
        });
    }

    let box_cfg = state
        .assets
        .tables
        .elemental_box_define
        .get_data_by_id(&box_id)
        .or_else(|| {
            state
                .assets
                .tables
                .elemental_box_define
                .get_data_by_id(&850001)
        })
        .or_else(|| {
            state
                .assets
                .tables
                .elemental_box_define
                .items
                .first()
                .map(TableRef::Borrowed)
        });
    let resolved_box_id = box_cfg.as_ref().map(|bc| bc.Id).unwrap_or(box_id);
    let elem_type = elem_type_opt.unwrap_or_else(|| {
        box_cfg
            .as_ref()
            .filter(|bc| !bc.ElementalType.is_empty())
            .map(|bc| bc.ElementalType.clone())
            .unwrap_or_else(|| "关卡.Common.匣子元素.火".to_string())
    });
    let state_str = box_cfg
        .as_ref()
        .filter(|bc| !bc.InitState.is_empty())
        .map(|bc| bc.InitState.clone())
        .unwrap_or_else(|| "关卡.Common.状态.激活".to_string());
    let priority = box_cfg.as_ref().map(|bc| bc.Priority).unwrap_or(1);

    if let Some(scene) = state.scene.as_mut()
        && let Some(&idx) = scene.net_id_map.get(&req.FoundationEntityIncId)
    {
        scene.entities[idx].world_item.foundation_source_entity_id = 0;
    }
    let info = &mut state.player_components.progress.info;
    info.set_key_int("misc:hand_core_box", i64::from(resolved_box_id));
    info.set_key_int("misc:hand_core_src", i64::from(cfg_id));
    state.dirty_saves.mark_progress_dirty();
    let _ = state.conn.push_msg(
        EntityFoundationCoreChangeNotify::MSG_ID,
        &EntityFoundationCoreChangeNotify {
            FoundationEntityId: cfg_id,
            HasFoundationCore: false,
            FoundationCoreInfo: None,
        },
    );
    let core_info = FoundationCoreInfo {
        SourceEntityId: cfg_id,
        ElementalBoxId: resolved_box_id,
        State: state_str.into_bytes(),
        ElementalType: elem_type.into_bytes(),
        Priority: priority,
        EntityId: cfg_id,
    };
    let _ = state.conn.push_msg(
        sonoro_proto::pb::PlayerHandFoundationCoreChangeNotify::MSG_ID,
        &sonoro_proto::pb::PlayerHandFoundationCoreChangeNotify {
            FromFoundationEntityId: cfg_id,
            FoundationCoreInfo: Some(core_info.clone()),
        },
    );
    let mut events = EventQueue::new();
    {
        let mut qctx = state.quest_context(&mut events);
        if !on_obtain_actions.is_empty() {
            let mut cbs = quest_engine::action_callbacks();
            cbs.self_entity_config_id = cfg_id;
            let _ = quest_actions::execute_state_actions_with_wait(
                &mut qctx,
                &mut cbs,
                0,
                0,
                cfg_id,
                &on_obtain_actions,
            );
        }
        let _ = quest_engine::on_condition_state_changed(&mut qctx);
    }
    drain_event_queue_best_effort(&mut events, state);
    Ok(FoundationCoreOperateResponse {
        ErrorCode: Some(ErrorCode::Success),
        FromFoundationEntityId: cfg_id,
        FoundationCoreInfo: Some(core_info),
    })
}

pub fn handle_pulling_foundation_request(
    state: &mut State,
    req: PullingFoundationRequest,
) -> Result<PullingFoundationResponse, String> {
    let key = format!("misc:pull_foundation:{}", req.EntityId);
    pb_kv::save_msg(&mut state.dirty_saves, &mut state.player_components.progress, &key, &req)
        .map_err(|e| e.to_string())?;
    let (found_cfg, found_net, item_cfg, inst_id, map_id) = match state.scene.as_ref() {
        Some(sc) => {
            let f_cfg = sc
                .find_config_id_by_net_id(req.EntityId)
                .or_else(|| i32::try_from(req.EntityId).ok())
                .unwrap_or(0);
            let f_net = if sc.net_id_map.contains_key(&req.EntityId) {
                req.EntityId
            } else {
                sc.find_entity_net_id_by_config_id(f_cfg)
                    .unwrap_or(req.EntityId)
            };
            let i_cfg = sc
                .find_config_id_by_net_id(req.AccusedEntityId)
                .or_else(|| i32::try_from(req.AccusedEntityId).ok())
                .unwrap_or(0);
            (
                f_cfg,
                f_net,
                i_cfg,
                sc.instance_id,
                state.assets.resolve_map_config_id(sc.instance_id),
            )
        }
        None => (
            i32::try_from(req.EntityId).unwrap_or(0),
            req.EntityId,
            i32::try_from(req.AccusedEntityId).unwrap_or(0),
            8,
            8,
        ),
    };
    let matched = resolve_foundation_match(
        state,
        map_id,
        found_cfg,
        item_cfg,
        ExtraKind::PullingObjectFoundation,
        true,
    );
    let match_index = matched.match_index;
    if found_cfg > 0 {
        let info = &mut state.player_components.progress.info;
        let _ = info.mark_claim(&format!("pull_foundation_set:{found_cfg}"));
        info.set_key_int(
            &format!("pull_foundation_rel:{found_cfg}"),
            i64::from(item_cfg.max(0)),
        );
        info.set_key_int(
            &format!("pull_foundation_idx:{found_cfg}"),
            if item_cfg > 0 { i64::from(match_index) } else { 0 },
        );
        state.dirty_saves.mark_progress_dirty();
    }
    if let Some(sc) = state.scene.as_mut()
        && let Some(st) = sc.entity_mut(found_net)
    {
        st.world_item.pulling_foundation_present = true;
        st.world_item.pulling_relation_id = item_cfg;
        st.world_item.pulling_match_index = match_index;
    }
    if found_cfg > 0 && item_cfg > 0 {
        let _ = state.conn.push_msg(
            sonoro_proto::pb::ItemRelateFoundationNotify::MSG_ID,
            &sonoro_proto::pb::ItemRelateFoundationNotify {
                FoundationEntityId: i64::from(found_cfg),
                InstId: inst_id,
                Reason: Some(sonoro_proto::enums::ItemRelateFoundationReason::Normal),
                MatchIndex: match_index,
                ItemEntityId: i64::from(item_cfg),
            },
        );
    }
    apply_foundation_match_callbacks(state, found_cfg, item_cfg, &matched);
    Ok(PullingFoundationResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_golem_crack_update_request(
    state: &mut State,
    req: GolemCrackUpdateRequest,
) -> Result<GolemCrackUpdateResponse, String> {
    if let Some(info) = &req.GolemCrackLevelInfo {
        let key = format!("misc:golem:{}:{}", req.ActivityId, info.id);
        pb_kv::save_msg(&mut state.dirty_saves, &mut state.player_components.progress, &key, info)
            .map_err(|e| e.to_string())?;
    }
    Ok(GolemCrackUpdateResponse {
        ErrCode: Some(ErrorCode::Success),
    })
}

pub fn handle_harvest_activity_level_diff_request(
    state: &mut State,
    req: HarvestActivityLevelDiffRequest,
) -> Result<HarvestActivityLevelDiffResponse, String> {
    state
        .player_components
        .progress
        .info
        .set_key_int("harv:cur_inst", i64::from(req.InstId));
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("harv:diff:{}", req.InstId),
        i64::from(req.Diff),
    )
    .map_err(|e| e.to_string())?;
    Ok(HarvestActivityLevelDiffResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_harvest_activity_level_request(
    state: &mut State,
    req: HarvestActivityLevelRequest,
) -> Result<HarvestActivityLevelResponse, String> {
    let item_map = claim_one(state, "risk:inst", "RiskHarvestInst", req.InstId)?;
    Ok(HarvestActivityLevelResponse {
        ErrorCode: Some(ErrorCode::Success),
        ItemMap: item_map,
    })
}

pub fn handle_harvest_activity_point_request(
    state: &mut State,
    req: HarvestActivityPointRequest,
) -> Result<HarvestActivityPointResponse, String> {
    let item_map = claim_one(state, "risk:score", "RiskHarvestScoreReward", req.Id)?;
    Ok(HarvestActivityPointResponse {
        ErrorCode: Some(ErrorCode::Success),
        ItemMap: item_map,
    })
}

pub fn handle_harvest_activity_result_request(
    state: &mut State,
    _req: HarvestActivityResultRequest,
) -> Result<HarvestActivityResultResponse, String> {
    let info = &mut state.player_components.progress.info;
    info.add_key_int("harv:runs", 1);
    let iid = info.get_key_int("harv:cur_inst");
    if iid > 0 {
        info.add_key_int(&format!("harvest:score:{iid}"), 100);
    }
    state.dirty_saves.mark_progress_dirty();
    Ok(HarvestActivityResultResponse::default())
}

pub fn handle_inspiration_unlock_choice_request(
    state: &mut State,
    req: InspirationUnlockChoiceRequest,
) -> Result<InspirationUnlockChoiceResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("insp:{}:{}", req.ChapterId, req.ChoiceId),
    )
    .map_err(|e| e.to_string())?;
    Ok(InspirationUnlockChoiceResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_invest_request(
    state: &mut State,
    req: InvestRequest,
) -> Result<InvestResponse, String> {
    if req.Amount <= 0 {
        return Ok(InvestResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
            Success: false,
            ..Default::default()
        });
    }
    let Some(gain) = req.Amount.checked_mul(2) else {
        return Ok(InvestResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
            Success: false,
            ..Default::default()
        });
    };
    let costs = [CostItem {
        id: 15,
        count: req.Amount,
    }];
    let ok = consume::consume_costs(
        &mut state.conn,
        Some(&mut state.dirty_saves),
        &state.fs,
        &mut state.player_components.basic,
        &mut state.player_components.inventory,
        &costs,
    )
    .map_err(|e| e.to_string())?;
    if !ok {
        return Ok(InvestResponse {
            ErrorCode: Some(ErrorCode::ErrItemNotEnough),
            Success: false,
            ..Default::default()
        });
    }
    let delta = (req.Amount / 10).max(10);
    let mut role_settle = Vec::with_capacity(3);
    let mut total_lvl = 0i32;
    {
        let info = &mut state.player_components.progress.info;
        info.add_key_int(&format!("invest:{}", req.EntrustId), i64::from(gain));
        info.add_key_int("trackmoon:gold", i64::from(gain));
        for rid in 1..=3 {
            let lvl = info
                .get_key_int(&format!("trackmoon:role_lvl:{rid}"))
                .max(1) as i32;
            total_lvl += lvl;
            let a_prev = info.get_key_int(&format!("trackmoon:role_a:{rid}")).max(0) as i32;
            let b_prev = info.get_key_int(&format!("trackmoon:role_b:{rid}")).max(0) as i32;
            let c_prev = info.get_key_int(&format!("trackmoon:role_c:{rid}")).max(0) as i32;
            info.set_key_int(&format!("trackmoon:role_a:{rid}"), i64::from(a_prev.saturating_add(delta)));
            info.set_key_int(&format!("trackmoon:role_b:{rid}"), i64::from(b_prev.saturating_add(delta)));
            info.set_key_int(&format!("trackmoon:role_c:{rid}"), i64::from(c_prev.saturating_add(delta)));
            role_settle.push(RoleProperSettle {
                RoleId: rid,
                PropertyA: delta,
                PropertyB: delta,
                PropertyC: delta,
                Level: lvl,
            });
        }
    }
    state.dirty_saves.mark_progress_dirty();
    let eval_level = ((req.Amount / 25) + (total_lvl / 3)).clamp(1, 5);
    let heat = (req.Amount / 5).max(10);
    Ok(InvestResponse {
        Heat: heat,
        RoleProperSettle: role_settle,
        Gold: gain,
        BaseGold: req.Amount,
        EvaluationLevel: eval_level,
        ErrorCode: Some(ErrorCode::Success),
        Success: true,
    })
}

pub fn handle_life_point_challenge_start_request(
    state: &mut State,
    req: LifePointChallengeStartRequest,
) -> Result<LifePointChallengeStartResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        "misc:lifepoint_cur",
        i64::from(req.Id),
    )
    .map_err(|e| e.to_string())?;
    Ok(LifePointChallengeStartResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_line_cross_challenge_start_request(
    state: &mut State,
    req: LineCrossChallengeStartRequest,
) -> Result<LineCrossChallengeStartResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        "misc:linecross_cur",
        i64::from(req.Id),
    )
    .map_err(|e| e.to_string())?;
    Ok(LineCrossChallengeStartResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_match_three_star_request(
    state: &mut State,
    req: MatchThreeStarRequest,
) -> Result<MatchThreeStarResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("misc:m3_role:{}", req.LevelId),
        i64::from(req.JoinRole),
    )
    .map_err(|e| e.to_string())?;
    Ok(MatchThreeStarResponse {
        TraceId: b"m3-1".to_vec(),
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_match_three_end_request(
    state: &mut State,
    req: MatchThreeEndRequest,
) -> Result<MatchThreeEndResponse, String> {
    let key = format!("misc:m3_end:{}", req.LevelId);
    state
        .player_components
        .progress
        .info
        .set_key_int(&format!("match3:pass:{}", req.LevelId), 1);
    pb_kv::save_msg(&mut state.dirty_saves, &mut state.player_components.progress, &key, &req)
        .map_err(|e| e.to_string())?;
    Ok(MatchThreeEndResponse {
        ErrorCode: Some(ErrorCode::Success),
        Success: true,
    })
}

pub fn handle_mini_write_letter_save_content_request(
    state: &mut State,
    req: MiniWriteLetterSaveContentRequest,
) -> Result<MiniWriteLetterSaveContentResponse, String> {
    pb_kv::save_msg(&mut state.dirty_saves,
        &mut state.player_components.progress,
        "misc:letter",
        &req,
    )
    .map_err(|e| e.to_string())?;
    Ok(MiniWriteLetterSaveContentResponse {
        ErrorId: Some(ErrorCode::Success),
    })
}

pub fn handle_mix_drink_role_invite_request(
    state: &mut State,
    req: MixDrinkRoleInviteRequest,
) -> Result<MixDrinkRoleInviteResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("mix_inv:{}", req.RoleId),
    )
    .map_err(|e| e.to_string())?;
    Ok(MixDrinkRoleInviteResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_mix_drink_role_reward_request(
    state: &mut State,
    req: MixDrinkRoleRewardRequest,
) -> Result<MixDrinkRoleRewardResponse, String> {
    let _ = claim_one(state, "mix_role_rw", "MixDrink", req.RoleInviteId)?;
    Ok(MixDrinkRoleRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_mix_drink_settle_request(
    state: &mut State,
    req: MixDrinkSettleRequest,
) -> Result<MixDrinkSettleResponse, String> {
    let key = format!("misc:mix_settle:{}", req.RequireId);
    pb_kv::save_msg(&mut state.dirty_saves, &mut state.player_components.progress, &key, &req)
        .map_err(|e| e.to_string())?;
    Ok(MixDrinkSettleResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_mow_tower_levels_reward_request(
    state: &mut State,
    req: MowTowerLevelsRewardRequest,
) -> Result<MowTowerLevelsRewardResponse, String> {
    let _ = claim_one(state, "mow:clm", "MowTower", req.RewardId)?;
    Ok(MowTowerLevelsRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_mow_tower_settlement_request(
    state: &mut State,
    _req: MowTowerSettlementRequest,
) -> Result<MowTowerSettlementResponse, String> {
    let info = &mut state.player_components.progress.info;
    info.add_key_int("mow:settle_cnt", 1);
    let level_id = info.get_key_int("mow:cur_level").max(1) as i32;
    let first_kill = info
        .get_key_int(&format!("mow:s1:{level_id}"))
        .max(0) as i32;
    let first_timer = info
        .get_key_int(&format!("mow:t1:{level_id}"))
        .max(0) as i32;
    let second_kill = info
        .get_key_int(&format!("mow:s2:{level_id}"))
        .max(0) as i32;
    let second_timer = info
        .get_key_int(&format!("mow:t2:{level_id}"))
        .max(0) as i32;
    let total = first_kill + first_timer + second_kill + second_timer;
    let high_key = format!("mow:high:{level_id}");
    let high_score = (info.get_key_int(&high_key).max(0) as i32).max(total);
    info.set_key_int(&high_key, i64::from(high_score));
    state.dirty_saves.mark_progress_dirty();
    let _ = state.conn.push_msg(
        MowTowerResultNotify::MSG_ID,
        &MowTowerResultNotify {
            LevelsId: level_id,
            FirstKilMonsterScore: first_kill,
            FirstTimerScore: first_timer,
            SecondKilMonsterScore: second_kill,
            SecondTimerScore: second_timer,
            HighScore: high_score,
        },
    );
    Ok(MowTowerSettlementResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_open_system_board_result_request(
    state: &mut State,
    req: OpenSystemBoardResultRequest,
) -> Result<OpenSystemBoardResultResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("misc:sys_board:{}", req.IncId),
        i64::from(req.Result),
    )
    .map_err(|e| e.to_string())?;
    Ok(OpenSystemBoardResultResponse {
        Code: Some(ErrorCode::Success),
    })
}

fn parkour_lp_id_for_challenge(challenge_id: i32) -> i32 {
    match challenge_id {
        1 => 124_000_078,
        2 => 124_000_079,
        3 => 124_000_080,
        4 => 124_000_081,
        5 => 135_000_011,
        6 => 135_000_010,
        _ => 0,
    }
}

pub fn handle_parkour_challenge_request(
    state: &mut State,
    _req: ParkourChallengeRequest,
) -> Result<ParkourChallengeResponse, String> {
    if !condition::is_parkour_unlocked(&state.eval_context()) {
        return Ok(ParkourChallengeResponse::default());
    }
    let pc = &state.player_components.progress.info;
    let open_ids: Vec<i32> = (1..=6).collect();
    let challenges = (1..=6)
        .map(|cid| ParkourChallenge {
            ChallengeId: cid,
            MaxScore: pc.get_key_int(&format!("parkour:best:{cid}")) as i32,
            ..Default::default()
        })
        .collect();
    Ok(ParkourChallengeResponse {
        OpenIds: open_ids,
        Challenges: challenges,
    })
}

pub fn handle_parkour_challenge_take_request(
    state: &mut State,
    req: ParkourChallengeTakeRequest,
) -> Result<ParkourChallengeTakeResponse, String> {
    let Some(entry) = usize::try_from(req.ScoreIndex).ok().and_then(|idx| {
        state
            .assets
            .raw_json_cached("ParkourChallenge")
            .iter()
            .filter_map(|v| v.as_object())
            .find(|o| misc_json_i32(o, "Id") == req.ChallengeId)
            .and_then(|o| o.get("RewardList").and_then(|v| v.as_array()))
            .and_then(|arr| arr.get(idx))
            .and_then(|el| el.as_object())
            .map(|m| (misc_json_i32(m, "Item1"), misc_json_i32(m, "Item2")))
    }) else {
        return Ok(ParkourChallengeTakeResponse {
            Rewards: BTreeMap::new(),
            ErrorCode: Some(ErrorCode::RequestParamError),
        });
    };
    let (need_score, drop_id) = entry;
    let best_score = state
        .player_components
        .progress
        .info
        .get_key_int(&format!("parkour:best:{}", req.ChallengeId));
    if drop_id <= 0 || best_score < i64::from(need_score) {
        return Ok(ParkourChallengeTakeResponse {
            Rewards: BTreeMap::new(),
            ErrorCode: Some(ErrorCode::RequestParamError),
        });
    }
    let claim_key = format!("parkour:{}:{}", req.ChallengeId, req.ScoreIndex);
    let mut rws = BTreeMap::new();
    if state.player_components.progress.info.mark_claim(&claim_key) {
        state.dirty_saves.mark_progress_dirty();
        let mut grants = Vec::new();
        reward::collect_drop_items(&state.assets, drop_id, &mut grants);
        for it in &grants {
            *rws.entry(it.item_id).or_insert(0) += it.count;
        }
        let mut rctx = state.reward_context();
        reward::grant_items(&mut rctx, drop_id, true, &grants, 19500)
            .map_err(|e| e.to_string())?;
    }
    Ok(ParkourChallengeTakeResponse {
        Rewards: rws,
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_parkour_challenge_trans_request(
    state: &mut State,
    req: ParkourChallengeTransRequest,
) -> Result<ParkourChallengeTransResponse, String> {
    if !condition::is_parkour_unlocked(&state.eval_context()) {
        return Ok(ParkourChallengeTransResponse {
            ErrorCode: Some(ErrorCode::ErrActivityNotOpenTip),
        });
    }
    let lp_id = parkour_lp_id_for_challenge(req.ChallengeId);
    if lp_id > 0 {
        if let Some(scene) = state.scene.as_mut() {
            scene.suppressed_auto_enter_lps.remove(&lp_id);
        }
        state
            .player_components
            .progress
            .info
            .set_key_int(&format!("lp_state:{lp_id}"), 2);
    }
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        "parkour:cur",
        i64::from(req.ChallengeId),
    )
    .map_err(|e| e.to_string())?;
    Ok(ParkourChallengeTransResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_photo_fight_settle_request(
    state: &mut State,
    _req: PhotoFightSettleRequest,
) -> Result<PhotoFightSettleResponse, String> {
    state
        .player_components
        .progress
        .info
        .add_key_int("pf:settle_cnt", 1);
    state.dirty_saves.mark_progress_dirty();
    Ok(PhotoFightSettleResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_photo_fight_task_reward_request(
    state: &mut State,
    req: PhotoFightTaskRewardRequest,
) -> Result<PhotoFightTaskRewardResponse, String> {
    let _ = claim_id_list(state, "photofight", "PhotoFight", &req.TargetIds)?;
    let targets = req
        .TargetIds
        .into_iter()
        .map(|tid| PhotoFightTargetPb {
            Id: tid,
            Status: Some(ActivityTaskState::ActivityTaskTaken),
            ..Default::default()
        })
        .collect();
    Ok(PhotoFightTaskRewardResponse {
        Targets: targets,
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_photo_memory_reward_request(
    state: &mut State,
    req: PhotoMemoryRewardRequest,
) -> Result<PhotoMemoryRewardResponse, String> {
    let _ = claim_id_list(state, "pmem_rw", "PhotoMemory", &req.CollectIds)?;
    Ok(PhotoMemoryRewardResponse {
        Error: Some(ErrorCode::Success),
    })
}

pub fn handle_renju_exit_matched_action_request(
    state: &mut State,
    req: RenjuExitMatchedActionRequest,
) -> Result<RenjuExitMatchedActionResponse, String> {
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("misc:renju_exit:{}", req.EntityId),
    )
    .map_err(|e| e.to_string())?;
    let (board_net, board_cfg, map_id) = match state.scene.as_ref() {
        Some(sc) => {
            let cfg = sc
                .find_config_id_by_net_id(req.EntityId)
                .or_else(|| i32::try_from(req.EntityId).ok())
                .unwrap_or(0);
            let net = if sc.net_id_map.contains_key(&req.EntityId) {
                req.EntityId
            } else {
                sc.find_entity_net_id_by_config_id(cfg).unwrap_or(req.EntityId)
            };
            (net, cfg, state.assets.resolve_map_config_id(sc.instance_id))
        }
        None => (req.EntityId, i32::try_from(req.EntityId).unwrap_or(0), 8),
    };
    if board_cfg > 0
        && let Some(resolved) =
            level_play::resolve_entity_config(&state.assets, map_id, i64::from(board_cfg))
        && let (ent_jf, tpl_jf) = resolved
            .components
            .find_extra_entry_pair(ExtraKind::JigsawFoundation)
        && let Some(exits) = ent_jf
            .and_then(|e| match e {
                ExtraEntry::JigsawFoundation(j) => j.CompleteCondition.as_ref(),
                _ => None,
            })
            .or_else(|| {
                tpl_jf.and_then(|e| match e {
                    ExtraEntry::JigsawFoundation(j) => j.CompleteCondition.as_ref(),
                    _ => None,
                })
            })
            .and_then(|c| c.get("ExitMatchedConfig"))
            .and_then(|v| v.as_array())
    {
        for ex in exits {
            if let Some(acts) = ex.get("Actions").and_then(|v| v.as_array())
                && !acts.is_empty()
            {
                let mut events = EventQueue::new();
                {
                    let mut qctx = state.quest_context(&mut events);
                    let _ = quest_engine::triggers::execute_entity_actions(
                        &mut qctx,
                        board_net,
                        board_cfg,
                        acts,
                    );
                }
                drain_event_queue_best_effort(&mut events, state);
            }
        }
    }
    let mut events = EventQueue::new();
    {
        let mut qctx = state.quest_context(&mut events);
        let _ = quest_engine::on_condition_state_changed(&mut qctx);
    }
    drain_event_queue_best_effort(&mut events, state);
    Ok(RenjuExitMatchedActionResponse {
        ErrCode: Some(ErrorCode::Success),
    })
}

pub fn handle_renju_reset_request(
    state: &mut State,
    req: RenjuResetRequest,
) -> Result<RenjuResetResponse, String> {
    let board_cfg = state
        .scene
        .as_ref()
        .and_then(|s| s.find_config_id_by_net_id(req.EntityId))
        .or_else(|| i32::try_from(req.EntityId).ok())
        .unwrap_or(0);
    {
        let info = &mut state.player_components.progress.info;
        info.add_key_int(&format!("misc:renju_reset:{}", req.EntityId), 1);
        if board_cfg > 0 {
            let pfx = format!("jigsaw:place:{board_cfg}:");
            for kv in &mut info.dynamic.strs {
                if kv.key.starts_with(&pfx) {
                    kv.val.clear();
                }
            }
        }
        state.dirty_saves.mark_progress_dirty();
    }
    if let Some(sc) = state.scene.as_mut() {
        let board_net = if sc.net_id_map.contains_key(&req.EntityId) {
            req.EntityId
        } else {
            sc.find_entity_net_id_by_config_id(board_cfg)
                .unwrap_or(req.EntityId)
        };
        if let Some(st) = sc.entity_mut(board_net) {
            st.world_item.board_occupied.clear();
        }
    }
    if board_cfg > 0 {
        let mut events = EventQueue::new();
        {
            let mut qctx = state.quest_context(&mut events);
            let cbs = quest_engine::action_callbacks();
            let _ = quest_actions::apply_entity_state_change(
                &mut qctx,
                &cbs,
                board_cfg,
                "关卡.Common.状态.常态",
            );
            let _ = quest_engine::on_condition_state_changed(&mut qctx);
        }
        drain_event_queue_best_effort(&mut events, state);
    }
    Ok(RenjuResetResponse {
        ErrCode: Some(ErrorCode::Success),
    })
}

pub fn handle_risk_harvest_inst_reward_request(
    state: &mut State,
    req: RiskHarvestInstRewardRequest,
) -> Result<RiskHarvestInstRewardResponse, String> {
    let _ = claim_one(state, "risk:inst", "RiskHarvestInst", req.Id)?;
    Ok(RiskHarvestInstRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_risk_harvest_score_reward_request(
    state: &mut State,
    req: RiskHarvestScoreRewardRequest,
) -> Result<RiskHarvestScoreRewardResponse, String> {
    let _ = claim_one(state, "risk:score", "RiskHarvestScoreReward", req.Id)?;
    Ok(RiskHarvestScoreRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_risk_harvest_star_reward_request(
    state: &mut State,
    req: RiskHarvestStarRewardRequest,
) -> Result<RiskHarvestStarRewardResponse, String> {
    let drop_id = usize::try_from(req.Index).ok().and_then(|idx| {
        state
            .assets
            .raw_json_cached("RiskHarvestInst")
            .iter()
            .filter_map(|v| v.as_object())
            .find(|o| misc_json_i32(o, "Id") == req.Id)
            .and_then(|o| o.get("StarRewardList").and_then(|v| v.as_array()))
            .and_then(|arr| arr.get(idx))
            .and_then(|el| el.as_object())
            .map(|m| misc_json_i32(m, "Item2"))
    });
    if let Some(drop_id) = drop_id
        && drop_id > 0
        && state
            .player_components
            .progress
            .info
            .mark_claim(&format!("rh_star:{}:{}", req.Id, req.Index))
    {
        state.dirty_saves.mark_progress_dirty();
        let mut rctx = state.reward_context();
        reward::grant_drop_package_popup(&mut rctx, drop_id, 19500)
            .map_err(|e| e.to_string())?;
    }
    Ok(RiskHarvestStarRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_risk_harvest_settle_request(
    state: &mut State,
    _req: RiskHarvestSettleRequest,
) -> Result<RiskHarvestSettleResponse, String> {
    state
        .player_components
        .progress
        .info
        .add_key_int("harv:settle_cnt", 1);
    state.dirty_saves.mark_progress_dirty();
    Ok(RiskHarvestSettleResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_sun_spirit_action_operation_end_push(
    state: &mut State,
    push: SunSpiritActionOperationEndPush,
) -> Result<(), String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("sun_spirit:op:{}", push.IncId),
        i64::from(push.Index),
    )
    .map_err(|e| e.to_string())?;
    let mut events = EventQueue::new();
    {
        let mut qctx = state.quest_context(&mut events);
        let _ = quest_engine::on_condition_state_changed(&mut qctx);
    }
    drain_event_queue_best_effort(&mut events, state);
    Ok(())
}

pub fn handle_tetris_finish_request(
    state: &mut State,
    req: TetrisFinishRequest,
) -> Result<TetrisFinishResponse, String> {
    let info = &mut state.player_components.progress.info;
    if i64::from(req.Score) > info.get_key_int("tetris:best") {
        info.set_key_int("tetris:best", i64::from(req.Score));
        state.dirty_saves.mark_progress_dirty();
    }
    let mut events = EventQueue::new();
    {
        let mut qctx = state.quest_context(&mut events);
        if let Some(mut lp_ctx) = level_play::LevelPlayContext::from_quest_ctx(&mut qctx) {
            let cfg_id = lp_ctx
                .scene
                .find_config_id_by_net_id(req.EntityId)
                .unwrap_or(req.EntityId as i32);
            level_play::on_condition_event(
                &mut lp_ctx,
                LevelPlayEventKind::FinishTetris,
                cfg_id,
                req.Score,
            )
            .map_err(|e| e.to_string())?;
        }
        quest_engine::on_condition_state_changed(&mut qctx).map_err(|e| e.to_string())?;
    }
    drain_event_queue_best_effort(&mut events, state);
    Ok(TetrisFinishResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_tetris_update_request(
    state: &mut State,
    req: TetrisUpdateRequest,
) -> Result<TetrisUpdateResponse, String> {
    if let Some(info) = &req.TetrisLevelInfo {
        let key = format!("misc:tetris:{}", req.ActivityId);
        pb_kv::save_msg(&mut state.dirty_saves, &mut state.player_components.progress, &key, info)
            .map_err(|e| e.to_string())?;
        if info.Id > 0 {
            let pinfo = &mut state.player_components.progress.info;
            pinfo.set_key_int("tetris:cur_level", i64::from(info.Id));
            pinfo.mark_claim(&format!("tetris:level:{}", info.Id));
            state.dirty_saves.mark_progress_dirty();
        }
    }
    Ok(TetrisUpdateResponse {
        ErrCode: Some(ErrorCode::Success),
        ..Default::default()
    })
}

pub fn handle_vacuum_cleaner_request(
    state: &mut State,
    req: VacuumCleanerRequest,
) -> Result<VacuumCleanerResponse, String> {
    state
        .player_components
        .progress
        .info
        .add_key_int(&format!("misc:vacuum:{}", req.AdsorbEntityIncId), 1);
    state.dirty_saves.mark_progress_dirty();
    super::world_puzzle::apply_inhaled_item_results(state, &req.EntityIncIds);
    Ok(VacuumCleanerResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_zither_play_note_push(
    state: &mut State,
    _push: ZitherPlayNotePush,
) -> Result<(), String> {
    state
        .player_components
        .progress
        .info
        .add_key_int("misc:zither_notes", 1);
    state.dirty_saves.mark_progress_dirty();
    let mut events = EventQueue::new();
    {
        let mut qctx = state.quest_context(&mut events);
        let _ = quest_engine::on_condition_state_changed(&mut qctx);
    }
    drain_event_queue_best_effort(&mut events, state);
    Ok(())
}

pub fn handle_zither_play_state_request(
    state: &mut State,
    req: ZitherPlayStateRequest,
) -> Result<ZitherPlayStateResponse, String> {
    let st = req.State.map(|s| s as i64).unwrap_or(0);
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        "misc:zither_state",
        st,
    )
    .map_err(|e| e.to_string())?;
    Ok(ZitherPlayStateResponse {
        ErrCode: Some(ErrorCode::Success),
    })
}

pub fn handle_active_dragon_pool_request(
    state: &mut State,
    req: ActiveDragonPoolRequest,
) -> Result<ActiveDragonPoolResponse, String> {
    state
        .player_components
        .progress
        .info
        .set_key_int(&format!("dragon_pool:active:{}", req.DragonPoolId), 1);
    pb_kv::persist_claim(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("dragon_pool:active:{}", req.DragonPoolId),
    )
    .map_err(|e| e.to_string())?;
    super::world_puzzle::flush_quest_condition_changed(state);
    Ok(ActiveDragonPoolResponse {
        DragonPoolId: req.DragonPoolId,
        ErrorCode: Some(ErrorCode::Success),
        ActiveStatus: 1,
    })
}

pub fn handle_map_travel_soar_reward_request(
    state: &mut State,
    req: MapTravelSoarRewardRequest,
) -> Result<MapTravelSoarRewardResponse, String> {
    if state
        .player_components
        .progress
        .info
        .mark_claim(&format!("map_travel:task:{}", req.TaskId))
    {
        if state
            .assets
            .reward_index
            .get_row("MapTravelTask", i64::from(req.TaskId))
            .is_some()
        {
            let mut rctx = state.reward_context();
            let _ = reward::grant_table_reward(
                &mut rctx,
                "MapTravelTask",
                i64::from(req.TaskId),
                false,
                true,
                1,
                &[],
                None,
            )
            .map_err(|e| e.to_string())?;
        }
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(MapTravelSoarRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_map_travel_task_reward_request(
    state: &mut State,
    req: MapTravelTaskRewardRequest,
) -> Result<MapTravelTaskRewardResponse, String> {
    if state
        .player_components
        .progress
        .info
        .mark_claim(&format!("map_travel:task:{}", req.TaskId))
    {
        if state
            .assets
            .reward_index
            .get_row("MapTravelTask", i64::from(req.TaskId))
            .is_some()
        {
            let mut rctx = state.reward_context();
            let _ = reward::grant_table_reward(
                &mut rctx,
                "MapTravelTask",
                i64::from(req.TaskId),
                false,
                true,
                1,
                &[],
                None,
            )
            .map_err(|e| e.to_string())?;
        }
        state.dirty_saves.mark_progress_dirty();
    }
    Ok(MapTravelTaskRewardResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_farm_gold_level_play_request(
    state: &mut State,
    req: FarmGoldLevelPlayRequest,
) -> Result<FarmGoldLevelPlayResponse, String> {
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        &format!("farm_gold:lp:{}:{}", req.ActivityId, req.InstId),
        1,
    )
    .map_err(|e| e.to_string())?;
    super::world_puzzle::flush_quest_condition_changed(state);
    Ok(FarmGoldLevelPlayResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub fn handle_farm_gold_point_request(
    state: &mut State,
    req: FarmGoldPointRequest,
) -> Result<FarmGoldPointResponse, String> {
    let _ = claim_one(state, "farmgold:pt", "FarmGold", req.Id)?;
    super::world_puzzle::flush_quest_condition_changed(state);
    Ok(FarmGoldPointResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}
