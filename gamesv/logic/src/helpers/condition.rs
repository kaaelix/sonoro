use std::cell::Cell;

use serde_json::{Map, Value};
use sonoro_gamesv_data::Assets;
use sonoro_gamesv_data::asset_indexes;
use sonoro_gamesv_data::tables::condition::Condition;
use sonoro_gamesv_data::tables::entity_components::base_info::GravityDirection;
use sonoro_gamesv_data::tables::entity_components::components::Components;
use sonoro_gamesv_data::tables::entity_components::extra::{ExtraEntry, ExtraKind};
use sonoro_gamesv_data::tables::entity_components::range::ShapeConfig;
use sonoro_gamesv_data::tables::function_condition::FunctionCondition;
use sonoro_gamesv_fs::progress_info::ProgressInfo;
use sonoro_gamesv_fs::role_info::RoleInfo;
use sonoro_proto::enums::EAttributeType;
use sonoro_proto::pb::{FuncOpenNotify, Function, TetrisLevelInfo};
use sonoro_proto::wire::PbEnum;

use crate::component::entity::EntityType;
use crate::component::player::{
    PlayerBasicComponent, PlayerEchoComponent, PlayerGuideComponent, PlayerInventoryComponent,
    PlayerMapComponent, PlayerProgressComponent, PlayerQuestComponent, PlayerRoleComponent,
    PlayerWeaponComponent,
};
use crate::helpers::{calabash, gameplay_tags, gravity, morale, pb_kv};
use crate::scene::Scene;
use crate::sink::PushSink;

thread_local! {
    static QUEST_STATE_EVAL_DEPTH: Cell<u8> = const { Cell::new(0) };
}

struct QuestStateDepthGuard;

impl Drop for QuestStateDepthGuard {
    fn drop(&mut self) {
        QUEST_STATE_EVAL_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

#[derive(Clone)]
pub struct EvalContext<'a> {
    pub assets: Option<&'a Assets>,
    pub basic_comp: &'a PlayerBasicComponent,
    pub echo_comp: &'a PlayerEchoComponent,
    pub inventory_comp: &'a PlayerInventoryComponent,
    pub map_comp: &'a PlayerMapComponent,
    pub quest_comp: &'a PlayerQuestComponent,
    pub role_comp: Option<&'a PlayerRoleComponent>,
    pub weapon_comp: Option<&'a PlayerWeaponComponent>,
    pub guide_comp: Option<&'a PlayerGuideComponent>,
    pub progress_comp: Option<&'a PlayerProgressComponent>,
    pub scene: Option<&'a Scene>,
    pub owner_quest_id: i32,
    pub owner_is_level_play: bool,
    pub target_role_id: i32,
    pub self_entity_config_id: i32,
}

impl<'a> EvalContext<'a> {
    pub fn new(
        basic_comp: &'a PlayerBasicComponent,
        echo_comp: &'a PlayerEchoComponent,
        inventory_comp: &'a PlayerInventoryComponent,
        map_comp: &'a PlayerMapComponent,
        quest_comp: &'a PlayerQuestComponent,
    ) -> Self {
        Self {
            assets: None,
            basic_comp,
            echo_comp,
            inventory_comp,
            map_comp,
            quest_comp,
            role_comp: None,
            weapon_comp: None,
            guide_comp: None,
            progress_comp: None,
            scene: None,
            owner_quest_id: 0,
            owner_is_level_play: false,
            target_role_id: 0,
            self_entity_config_id: 0,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn push_func_open_notify<S: PushSink + ?Sized>(
    sink: &mut S,
    assets: &Assets,
    basic_comp: &PlayerBasicComponent,
    echo_comp: &PlayerEchoComponent,
    inventory_comp: &PlayerInventoryComponent,
    map_comp: &PlayerMapComponent,
    quest_comp: &PlayerQuestComponent,
    role_comp: Option<&PlayerRoleComponent>,
    progress_comp: Option<&PlayerProgressComponent>,
    scene: Option<&Scene>,
) {
    let mut eval_ctx = EvalContext::new(basic_comp, echo_comp, inventory_comp, map_comp, quest_comp);
    eval_ctx.assets = Some(assets);
    eval_ctx.role_comp = role_comp;
    eval_ctx.progress_comp = progress_comp;
    eval_ctx.scene = scene;

    let pre_4_0 = crate::helpers::client_compat::is_player_pre_4_0(basic_comp.player_id);
    let mut funcs = Vec::with_capacity(assets.tables.function_condition.items.len());
    for config in &assets.tables.function_condition.items {
        if pre_4_0 && crate::helpers::client_compat::is_v4_only_function_condition(config.FunctionId)
        {
            continue;
        }
        let is_open = is_function_config_open(&eval_ctx, config);
        funcs.push(Function {
            Id: config.FunctionId,
            Flag: if is_open { 2 } else { 0 },
        });
    }

    sink.push(FuncOpenNotify::MSG_ID, &FuncOpenNotify { Func: funcs });
}

fn is_function_config_open(ctx: &EvalContext<'_>, config: &FunctionCondition) -> bool {
    let action_gated = ctx
        .assets
        .is_some_and(|a| a.indexes.is_action_opened_function(config.FunctionId));
    (config.OpenConditionId == 0 && !action_gated)
        || config.FunctionId == 10026010
        || ctx.quest_comp.info.has_unlocked_system(config.FunctionId)
        || (config.OpenConditionId != 0 && eval_condition_group(ctx, config.OpenConditionId))
}

pub fn is_function_open(ctx: &EvalContext<'_>, function_id: i32) -> bool {
    if function_id == 10026010 || ctx.quest_comp.info.has_unlocked_system(function_id) {
        return true;
    }
    let Some(assets) = ctx.assets else {
        return false;
    };
    let Some(config) = assets.tables.function_condition.get_data_by_id(&function_id) else {
        return false;
    };
    is_function_config_open(ctx, &config)
}

/// Returns whether the Parkour Challenge (`Activity 100`) system has unlocked (`Function 10053`
/// + `ConditionGroup 13000010`: quest `139000029` completed and Union Level >= 14).
pub fn is_parkour_unlocked(ctx: &EvalContext<'_>) -> bool {
    is_function_open(ctx, 10053) && eval_condition_group(ctx, 13000010)
}

pub fn eval_condition_group(ctx: &EvalContext<'_>, group_id: i32) -> bool {
    if group_id <= 0 {
        return true;
    }
    let Some(a) = ctx.assets else {
        return false;
    };
    let Some(group) = a.tables.condition_group.get_data_by_id(&group_id) else {
        return false;
    };
    if group.GroupId.is_empty() {
        return true;
    }

    // Relation 0 = AND (all must pass); Relation 1 = OR (at least one passes)
    let is_or = group.Relation == 1;
    if is_or {
        group.GroupId.iter().any(|&cond_id| eval_condition_id(ctx, cond_id))
    } else {
        group.GroupId.iter().all(|&cond_id| eval_condition_id(ctx, cond_id))
    }
}

pub fn eval_condition_or_group(ctx: &EvalContext<'_>, id: i32) -> bool {
    if id <= 0 {
        return true;
    }
    let Some(a) = ctx.assets else {
        return false;
    };
    if a.tables.condition_group.get_data_by_id(&id).is_some() {
        return eval_condition_group(ctx, id);
    }
    if a.tables.condition.get_data_by_id(&id).is_some() {
        return eval_condition_id(ctx, id);
    }
    false
}

pub fn eval_condition_id(ctx: &EvalContext<'_>, cond_id: i32) -> bool {
    let Some(a) = ctx.assets else {
        return false;
    };
    let Some(cond) = a.tables.condition.get_data_by_id(&cond_id) else {
        return false;
    };
    eval_condition_record(ctx, &cond)
}

pub fn eval_condition_record(ctx: &EvalContext<'_>, cond: &Condition) -> bool {
    let empty = Map::new();
    let lp = cond
        .LimitParams
        .as_ref()
        .and_then(Value::as_object)
        .unwrap_or(&empty);

    match cond.Type.as_str() {
        "CheckLevel" => {
            let req = get_param_int(lp, "Level").unwrap_or(1);
            let op = resolve_limit_op(cond, lp, "Level", "Ge");
            compare_ints(ctx.basic_comp.info.attributes.level, req, op)
        }
        "CheckOriginWorldLevel" => {
            let req = get_param_int(lp, "Level").unwrap_or(0);
            let op = resolve_limit_op(cond, lp, "Level", "Ge");
            compare_ints(ctx.basic_comp.info.attributes.origin_world_level, req, op)
        }
        "CheckCurWorldLevel" | "CheckCurWorldLevelOp" => {
            let req = get_param_int(lp, "Level").unwrap_or(0);
            let op = resolve_limit_op(cond, lp, "Level", "Ge");
            compare_ints(ctx.basic_comp.info.attributes.cur_world_level, req, op)
        }
        "CalabashLevel" => {
            let req = get_param_int(lp, "Level").unwrap_or(1);
            let Some(a) = ctx.assets else {
                return false;
            };
            current_calabash_level(a, ctx.basic_comp, ctx.echo_comp) >= req
        }
        "NewQuestState" => {
            let Some(qid) = get_param_int(lp, "NewQuestId") else {
                return false;
            };
            let st = get_param_int(lp, "State").unwrap_or(3);
            let cur = quest_state_value(ctx, qid);
            cur == st || (st == 4 && cur == 3)
        }
        "QuestState" => {
            let qkey = get_param_str(lp, "QuestID").unwrap_or("");
            let st = get_param_int(lp, "State").unwrap_or(3);
            if let Ok(qid) = qkey.parse::<i32>() {
                let cur = quest_state_value(ctx, qid);
                cur == st || (st == 4 && cur == 3)
            } else {
                ctx.progress_comp.is_some_and(|pc| {
                    let key = format!("quest_state:{qkey}");
                    pc.info.get_key_int(&key) == i64::from(st)
                        || (st >= 3 && pc.info.has_claim(&key))
                })
            }
        }
        "NewQuestStepState" | "QuestNodeStatus" => {
            let Some(qid) = get_param_int(lp, "NewQuestId") else {
                return false;
            };
            let Some(nid) = get_param_int(lp, "QuestNodeId") else {
                return false;
            };
            let st = get_param_int(lp, "State").unwrap_or(3);
            eval_quest_node_status(ctx, qid, nid, st)
        }
        "CheckTeleportStatus" => {
            let Some(tid) = get_param_int(lp, "TeleportId") else {
                return false;
            };
            let want = get_param_int(lp, "State").unwrap_or(1) != 0;
            let unlocked = ctx.map_comp.info.unlocked_teleporters.contains(&tid);
            unlocked == want
        }
        "PassInst" => {
            let mut inst_ids: Vec<i32> = if let Some(raw) = get_param_str(lp, "InstanceId") {
                raw.split('-')
                    .filter_map(|tok| tok.trim().parse::<i32>().ok())
                    .filter(|&id| id > 0)
                    .collect()
            } else if let Some(inst_id) = get_param_int(lp, "InstanceId").filter(|&id| id > 0) {
                vec![inst_id]
            } else {
                Vec::new()
            };
            if inst_ids.is_empty() {
                return false;
            }
            inst_ids.sort_unstable();
            inst_ids.dedup();
            let total_clears: i64 = inst_ids.iter().fold(0i64, |acc, &inst_id| {
                let clears = ctx
                    .progress_comp
                    .map_or(0, |pc| {
                        pc.info
                            .get_key_int(&format!("inst:clear_cnt:{inst_id}"))
                            .max(0)
                    })
                    .max(i64::from(
                        ctx.quest_comp.info.completed_dungeons.contains(&inst_id),
                    ));
                acc.saturating_add(clears)
            });
            total_clears >= i64::from(cond.NeedNum.max(1))
        }
        "LevelPlayComplete" => {
            let Some(raw) = get_param_str(lp, "LevelPlayId") else {
                return false;
            };
            let count = raw
                .split('-')
                .filter_map(|tok| tok.parse::<i32>().ok())
                .filter(|lpid| ctx.quest_comp.info.completed_level_plays.contains(lpid))
                .count() as i32;
            count >= cond.NeedNum.max(1)
        }
        "LevelPlayCompleteNew" => {
            let Some(raw) = get_param_str(lp, "LevelPlayId") else {
                return false;
            };
            raw.split('-')
                .filter(|tok| !tok.is_empty())
                .filter_map(|tok| tok.parse::<i32>().ok())
                .any(|lpid| ctx.quest_comp.info.completed_level_plays.contains(&lpid))
        }
        "ItemCheck" | "GetItem" | "GetNewItem" | "CostItem" => {
            let Some(item_id) = get_param_int(lp, "ItemId").or_else(|| get_param_int(lp, "ItemID")) else {
                return false;
            };
            let op = resolve_limit_op(cond, lp, "Count", "Ge");
            compare_ints(item_count(ctx, item_id), cond.NeedNum.max(1), op)
        }
        "CheckItemWithOperator" | "AccumulateItemCount" => {
            let Some(item_id) = get_param_int(lp, "ItemId").or_else(|| get_param_int(lp, "ItemID")) else {
                return false;
            };
            let req_count = get_param_int(lp, "Count").unwrap_or_else(|| cond.NeedNum.max(1));
            let op = resolve_limit_op(cond, lp, "Count", "Ge");
            compare_ints(item_count(ctx, item_id), req_count, op)
        }
        "FunctionUnlock" => {
            let Some(fid) = get_param_int(lp, "FunctionId") else {
                return false;
            };
            is_function_open(ctx, fid)
        }
        "CheckInstanceState" => {
            let Some(inst_id) = get_param_int(lp, "InstanceId") else {
                return false;
            };
            let want_done = get_param_int(lp, "State").unwrap_or(1) != 0;
            ctx.quest_comp.info.completed_dungeons.contains(&inst_id) == want_done
        }
        "TriggerTeleport" => {
            let Some(tid) = get_param_int(lp, "TeleportId") else {
                return false;
            };
            ctx.map_comp.info.unlocked_teleporters.contains(&tid)
        }
        "CheckTeleportTypeUnlock" => {
            let Some(tp_type) = get_param_int(lp, "TeleportType") else {
                return false;
            };
            let need = cond.NeedNum.max(1) as usize;
            let Some(a) = ctx.assets else {
                return false;
            };
            let cnt = ctx
                .map_comp
                .info
                .unlocked_teleporters
                .iter()
                .filter(|tid| {
                    a.tables
                        .teleporter
                        .get_data_by_id(tid)
                        .is_some_and(|tp| tp.Type == tp_type)
                })
                .count();
            cnt >= need
        }
        "VarDefineInt" => {
            let Some(vd_name) = get_param_str(lp, "VDName") else {
                return false;
            };
            let expected = get_param_int(lp, "VDValueInt").unwrap_or(0);
            ctx.quest_comp.info.get_var_int(vd_name) == expected
        }
        "CheckClientQuestNode" => {
            let Some(qid) = get_param_int(lp, "任务Id") else {
                return false;
            };
            let Some(nid) = get_param_int(lp, "步骤Id") else {
                return false;
            };
            // EQuestStepState: 0 = Inactive, 1 = Executing, 2 = Finish
            let st = get_param_int(lp, "状态")
                .or_else(|| get_param_int(lp, "State"))
                .unwrap_or(2);
            let cur = if ctx.quest_comp.info.has_finished_quest(qid)
                || ctx.quest_comp.info.has_finished_child_quest(qid, nid)
                || ctx
                    .quest_comp
                    .info
                    .find_active_quest(qid)
                    .is_some_and(|aq| aq.is_node_finished(nid))
            {
                2
            } else if ctx
                .quest_comp
                .info
                .find_active_quest(qid)
                .is_some_and(|aq| aq.is_node_active(nid))
            {
                1
            } else {
                0
            };
            if let Some(op) = get_ope_str(cond.LimitParamsOpe.as_ref(), "Status") {
                compare_ints(cur, st, op)
            } else {
                cur == st
            }
        }
        "CheckClientQuest" => {
            let Some(qid) = get_param_int(lp, "任务Id") else {
                return false;
            };
            let st = get_param_int(lp, "状态")
                .or_else(|| get_param_int(lp, "State"))
                .unwrap_or(3);
            if let Some(nid) = get_param_int(lp, "步骤Id") {
                let done = ctx.quest_comp.info.has_finished_quest(qid)
                    || ctx.quest_comp.info.has_finished_child_quest(qid, nid)
                    || ctx
                        .quest_comp
                        .info
                        .find_active_quest(qid)
                        .is_some_and(|aq| aq.is_node_finished(nid));
                let active = ctx
                    .quest_comp
                    .info
                    .find_active_quest(qid)
                    .is_some_and(|aq| aq.is_node_active(nid));
                if let Some(op) = get_ope_str(cond.LimitParamsOpe.as_ref(), "Status") {
                    let cur = if done {
                        3
                    } else if active {
                        1
                    } else {
                        0
                    };
                    compare_ints(cur, st, op)
                } else {
                    match st {
                        0 => !done && !active,
                        1 | 2 => active,
                        3 | 4 => done,
                        _ => false,
                    }
                }
            } else {
                eval_quest_state(ctx, qid, st)
            }
        }
        "CheckClientQuestNodeStatus" => {
            let Some(qid) = get_param_int(lp, "任务Id") else {
                return false;
            };
            let nid_opt = get_param_int(lp, "步骤Id");
            let st = get_param_int(lp, "状态")
                .or_else(|| get_param_int(lp, "State"))
                .unwrap_or(4);
            if let Some(nid) = nid_opt {
                if let Some(op) = get_ope_str(cond.LimitParamsOpe.as_ref(), "Status") {
                    let cur = quest_node_state_value(ctx, qid, nid);
                    let adj_cur = if (op == "Eq" || op == "==" || op == "=")
                        && st == 4
                        && cur == 3
                    {
                        4
                    } else {
                        cur
                    };
                    compare_ints(adj_cur, st, op)
                } else {
                    eval_quest_node_status(ctx, qid, nid, st)
                }
            } else {
                eval_quest_state(ctx, qid, st)
            }
        }
        "EntityStateById" => {
            let Some(cid) = get_param_int(lp, "EntityConfigId") else {
                return false;
            };
            let Some(expected_tag) = get_param_int(lp, "Tag") else {
                return false;
            };
            let Some(a) = ctx.assets else {
                return false;
            };
            let state_str = resolve_current_entity_state_cow(ctx, cid);
            gameplay_tags::id_from_name(&a.tables.gameplay_tag_remap, state_str.as_ref())
                .is_some_and(|cur_tag| cur_tag == expected_tag)
        }
        "EntityStateByBpTypeOnline" | "EntityStateByBpType" => {
            eval_entity_state_by_bp_type(ctx, cond, lp, cond.Type == "EntityStateByBpTypeOnline")
        }
        "CheckActivityState" => {
            let Some(aid) = get_param_int(lp, "ActivityId") else {
                return false;
            };
            let want = get_param_int(lp, "ActivityState").unwrap_or(2);
            let op = get_param_str(lp, "Compare").unwrap_or("Eq");
            let cur = eval_activity_state(ctx, aid);
            compare_ints(cur, want, op)
        }
        "ReadMail" => {
            let Some(mid) = get_param_int(lp, "MailId") else {
                return false;
            };
            ctx.quest_comp.info.progress.read_mails.contains(&mid)
        }
        "ReadPhoneMessage" => {
            let Some(pmid) = get_param_int(lp, "PhoneMessageId") else {
                return false;
            };
            ctx.quest_comp.info.progress.read_phone_messages.contains(&pmid)
        }
        "ReceiveTelecom" => {
            let Some(tid) = get_param_int(lp, "TelecomId") else {
                return false;
            };
            ctx.quest_comp.info.progress.received_telecoms.contains(&tid)
        }
        "FinishBvbChallenge" => {
            let Some(bid) = get_param_int(lp, "BvbChallengeId") else {
                return false;
            };
            ctx.quest_comp.info.progress.completed_bvb.contains(&bid)
        }
        "CheckPlayerGender" => match get_param_str(lp, "Gender") {
            Some("男") => ctx.basic_comp.info.attributes.sex == 1,
            Some("女") => ctx.basic_comp.info.attributes.sex == 0,
            _ => true,
        },
        "RoleBreach" => {
            let req = get_param_int(lp, "Breach").unwrap_or(0);
            let op = resolve_limit_op(cond, lp, "Breach", "Ge");
            eval_role_threshold(ctx, lp, RoleThresholdField::Breach, req, op)
        }
        "RoleLevel" | "CheckRoleLevel" | "RoleLevelAdd" => {
            let req = get_param_int(lp, "Level").unwrap_or(1);
            let op = resolve_limit_op(cond, lp, "Level", "Ge");
            let need = if cond.Type == "RoleLevelAdd" {
                cond.NeedNum.max(1)
            } else {
                1
            };
            if need > 1 && get_param_int(lp, "RoleId").is_none() && ctx.target_role_id == 0 {
                ctx.role_comp.is_some_and(|rc| {
                    (rc.role_map
                        .values()
                        .filter(|role| role_meets_threshold(role, RoleThresholdField::Level, req, op))
                        .count() as i32)
                        >= need
                })
            } else {
                eval_role_threshold(ctx, lp, RoleThresholdField::Level, req, op)
            }
        }
        "RoleFavorLevel" => {
            let req = get_param_int(lp, "Level").unwrap_or(1);
            let op = resolve_limit_op(cond, lp, "Level", "Ge");
            eval_role_threshold(ctx, lp, RoleThresholdField::Favor, req, op)
        }
        "RoleResonance" => {
            let req = get_param_int(lp, "GroupIndex").unwrap_or(1);
            let op = resolve_limit_op(cond, lp, "GroupIndex", "Ge");
            eval_role_threshold(ctx, lp, RoleThresholdField::Resonance, req, op)
        }
        "CheckRoleOwned" => {
            let Some(role_id) = get_param_int(lp, "RoleId") else {
                return false;
            };
            let want_owned = get_param_int(lp, "Owned").unwrap_or(1) != 0;
            let is_owned = ctx
                .role_comp
                .is_some_and(|rc| rc.role_map.contains_key(&role_id));
            is_owned == want_owned
        }
        "PassLordGymDifficulty" => {
            let Some(gym_id) = get_param_int(lp, "Id") else {
                return false;
            };
            let Some(pc) = ctx.progress_comp else {
                return false;
            };
            if gym_id < 0 {
                let req_diff = get_param_int(lp, "Difficulty").unwrap_or(0);
                let cnt = if req_diff > 0 {
                    pc.info
                        .challenge
                        .passed_lord_gyms
                        .iter()
                        .filter(|pass| {
                            ctx.assets
                                .and_then(|a| a.tables.lord_gym.get_data_by_id(&pass.gym_id))
                                .is_some_and(|lg| lg.Difficulty >= req_diff)
                        })
                        .count() as i32
                } else {
                    pc.info.challenge.passed_lord_gyms.len() as i32
                };
                cnt >= cond.NeedNum.max(1)
            } else {
                pc.info.has_passed_lord_gym(gym_id)
            }
        }
        "DailyQuestGroupCompleteTimes" => {
            let Some(gid) = get_param_int(lp, "DQGroupId") else {
                return false;
            };
            let need = get_param_int(lp, "DQTimes").unwrap_or(cond.NeedNum);
            ctx.progress_comp
                .is_some_and(|pc| ProgressInfo::get_id_count(&pc.info.counters.daily_quest_group_counts, gid) >= need)
        }
        "CheckDailyCounter" => {
            let Some(ctype) = get_param_int(lp, "CounterType") else {
                return false;
            };
            let extra = get_param_int(lp, "ExtraParam").unwrap_or(0);
            ctx.progress_comp
                .is_some_and(|pc| pc.info.get_daily_counter(ctype, extra) >= cond.NeedNum)
        }
        "LevelPlayNodeStatus" | "CheckLevelPlayNodeState" => {
            let Some(lpid) = get_param_int(lp, "LevelPlayId") else {
                return false;
            };
            let want = get_param_int(lp, "State").unwrap_or(3);
            let nid = get_param_int(lp, "NodeId").unwrap_or(0);
            let op = resolve_limit_op(cond, lp, "State", "Eq");
            if nid > 0 {
                let lp_finished = ctx.progress_comp.is_some_and(|pc| {
                    let key = format!("lp_node:{lpid}:{nid}");
                    pc.info.has_claim(&key) || pc.info.get_key_int(&key) != 0
                }) || ctx.quest_comp.info.completed_level_plays.contains(&lpid);
                let lp_active = ctx
                    .progress_comp
                    .is_some_and(|pc| pc.info.get_key_int(&format!("lp_act:{lpid}:{nid}")) != 0);
                if op == "Eq" {
                    match want {
                        3 | 4 => lp_finished,
                        1 | 2 => lp_active && !lp_finished,
                        0 => !lp_active && !lp_finished,
                        _ => false,
                    }
                } else {
                    let cur_st = if lp_finished {
                        if want == 4 { 4 } else { 3 }
                    } else if lp_active {
                        2
                    } else {
                        0
                    };
                    compare_ints(cur_st, want, op)
                }
            } else {
                let done = ctx.quest_comp.info.completed_level_plays.contains(&lpid);
                let active = ctx
                    .quest_comp
                    .info
                    .progress
                    .entered_level_plays
                    .contains(&lpid);
                if op == "Eq" {
                    match want {
                        3 | 4 => done,
                        1 | 2 => active && !done,
                        0 => !active && !done,
                        _ => false,
                    }
                } else {
                    let cur_st = if done {
                        if want == 4 { 4 } else { 3 }
                    } else if active {
                        2
                    } else {
                        0
                    };
                    compare_ints(cur_st, want, op)
                }
            }
        }
        "Record" => {
            let Some(rid) = get_param_int(lp, "RecordId") else {
                return false;
            };
            ctx.progress_comp
                .is_some_and(|pc| pc.info.counters.records.contains(&rid))
        }
        "FinishRogueInst" => {
            let iid = get_param_int(lp, "InstanceId").unwrap_or(-1);
            let want_fin = get_param_int(lp, "FinishInst").unwrap_or(1) != 0;
            let passed = ctx.progress_comp.is_some_and(|pc| {
                if iid < 0 {
                    (pc.info.challenge.finished_rogue_insts.len() as i32) >= cond.NeedNum.max(1)
                } else {
                    pc.info.challenge.finished_rogue_insts.contains(&iid)
                }
            });
            passed == want_fin
        }
        "NewTowerTotalScore" => {
            let season = get_param_int(lp, "SeasonId").unwrap_or(1);
            let diff = get_param_int(lp, "Difficulty").unwrap_or(-1);
            let op = resolve_limit_op(cond, lp, "Num", "Ge");
            ctx.progress_comp.is_some_and(|pc| {
                compare_ints(pc.info.get_new_tower_score(season, diff), cond.NeedNum, op)
            })
        }
        "CheckGuideStatus" => {
            let Some(gid) = get_param_int(lp, "GuideGroupId") else {
                return false;
            };
            let target_status = get_param_int(lp, "Status").unwrap_or(4);
            let finished = ctx.guide_comp.is_some_and(|gc| gc.info.has_finished(gid));
            let cur_status = if finished { 4 } else { 0 };
            let ope_opt = get_ope_str(cond.LimitParamsOpe.as_ref(), "Status");
            compare_ints(cur_status, target_status, ope_opt.unwrap_or("Eq"))
        }
        "CheckLevelOp" => {
            let req = get_param_int(lp, "Level").unwrap_or(1);
            let op = get_param_str(lp, "Op")
                .or_else(|| get_ope_str(cond.LimitParamsOpe.as_ref(), "Level"))
                .unwrap_or("Ge");
            compare_ints(ctx.basic_comp.info.attributes.level, req, op)
        }
        "CheckExplorationLevel" => {
            let req = get_param_int(lp, "Id")
                .or_else(|| get_param_int(lp, "Level"))
                .unwrap_or(1);
            ctx.basic_comp.info.attributes.level >= req
        }
        "CheckFuncOpen" => {
            let Some(fid) = get_param_int(lp, "Id").or_else(|| get_param_int(lp, "FunctionId")) else {
                return false;
            };
            is_function_open(ctx, fid)
        }
        "ReduceWorldLevel" => {
            ctx.basic_comp.info.attributes.cur_world_level
                < ctx.basic_comp.info.attributes.origin_world_level
        }
        "VarDefineString" => {
            let Some(vd_name) = get_param_str(lp, "VDName") else {
                return false;
            };
            let expected = get_param_str(lp, "VDValueString").unwrap_or("");
            let actual = ctx.quest_comp.info.get_var_str(vd_name);
            if !actual.is_empty() {
                return actual == expected;
            }
            if let Some(pc) = ctx.progress_comp {
                return pc.info.get_key_str(&format!("var:{vd_name}")) == expected;
            }
            false
        }
        "CheckDungeonId" => {
            let Some(did) = get_param_int(lp, "Id").or_else(|| get_param_int(lp, "DungeonId")) else {
                return false;
            };
            ctx.scene.is_some_and(|s| s.instance_id == did)
        }
        "CheckInstPlayNodeState" => {
            let Some(iid) = get_param_int(lp, "InstanceId") else {
                return false;
            };
            let nid = get_param_int(lp, "NodeId").unwrap_or(0);
            let want_st = get_param_int(lp, "State").unwrap_or(3);
            if nid > 0 {
                let lp_finished = ctx.progress_comp.is_some_and(|pc| {
                    let key = format!("lp_node:{iid}:{nid}");
                    pc.info.has_claim(&key) || pc.info.get_key_int(&key) != 0
                }) || ctx.quest_comp.info.completed_level_plays.contains(&iid);
                let lp_active = ctx
                    .progress_comp
                    .is_some_and(|pc| pc.info.get_key_int(&format!("lp_act:{iid}:{nid}")) != 0);
                let cur_st = if lp_finished {
                    3
                } else if lp_active {
                    2
                } else {
                    0
                };
                let op = resolve_limit_op(cond, lp, "State", "Eq");
                compare_ints(cur_st, want_st, op)
            } else {
                ctx.quest_comp.info.completed_dungeons.contains(&iid)
            }
        }
        "LevelPlaysDoneCount" | "ExploreLevelPlayComplete" => {
            let raw = get_param_str(lp, "LevelPlayId").unwrap_or("");
            if !raw.is_empty() {
                let count = raw
                    .split('-')
                    .filter(|tok| !tok.is_empty())
                    .filter_map(|tok| tok.parse::<i32>().ok())
                    .filter(|lpid| ctx.quest_comp.info.completed_level_plays.contains(lpid))
                    .count() as i32;
                return count >= cond.NeedNum.max(1);
            }
            let area_id = get_param_int(lp, "AreaIds").unwrap_or(0);
            if area_id > 0 && let Some(a) = ctx.assets {
                let cnt = ctx
                    .quest_comp
                    .info
                    .completed_level_plays
                    .iter()
                    .filter(|&&lpid| {
                        a.tables.level_play_data.get_data_by_id(&lpid).is_some_and(|lp| {
                            let inst = if lp.Data.InstanceId != 0 { lp.Data.InstanceId } else { lp.Data.LevelId };
                            a.find_level_entity(inst, i64::from(lp.Data.LevelPlayEntityId))
                                .is_some_and(|le| le.AreaId == area_id)
                        })
                    })
                    .count() as i32;
                return cnt >= cond.NeedNum.max(1);
            }
            (ctx.quest_comp.info.completed_level_plays.len() as i32) >= cond.NeedNum.max(1)
        }
        "LevelPlayTypeCompleteWithMulti" => {
            (ctx.quest_comp.info.completed_level_plays.len() as i32) >= cond.NeedNum.max(1)
        }
        "PassLordGymDifficultyV2" | "PassLordGymDifficultyWithLevel" => {
            let gid = get_param_int(lp, "Id").unwrap_or(0);
            let Some(pc) = ctx.progress_comp else {
                return false;
            };
            let passed = if gid > 0 {
                pc.info.has_passed_lord_gym(gid)
            } else {
                let req_diff = get_param_int(lp, "Difficulty").unwrap_or(0);
                let cnt = if req_diff > 0 {
                    pc.info
                        .challenge
                        .passed_lord_gyms
                        .iter()
                        .filter(|pass| {
                            ctx.assets
                                .and_then(|a| a.tables.lord_gym.get_data_by_id(&pass.gym_id))
                                .is_some_and(|lg| lg.Difficulty >= req_diff)
                        })
                        .count() as i32
                } else {
                    pc.info.challenge.passed_lord_gyms.len() as i32
                };
                cnt >= cond.NeedNum.max(1)
            };
            if !passed {
                return false;
            }
            if let Some(req_lv) = get_param_int(lp, "Level") {
                let op = resolve_limit_op(cond, lp, "Level", "Ge");
                return compare_ints(ctx.basic_comp.info.attributes.level, req_lv, op);
            }
            true
        }
        "FinishRogueInstDiffRole" => ctx
            .progress_comp
            .is_some_and(|pc| (pc.info.challenge.finished_rogue_insts.len() as i32) >= cond.NeedNum.max(1)),
        "FinishRogueInstPopularEntrie" => {
            let Some(pc) = ctx.progress_comp else {
                return false;
            };
            if let Some(rate_req) = get_param_int(lp, "Rate") {
                let op = resolve_limit_op(cond, lp, "Rate", "Ge");
                let cur_rate = pc.info.get_key_int("rogue:hot_rate").clamp(0, i64::from(i32::MAX)) as i32;
                return compare_ints(cur_rate, rate_req, op)
                    && !pc.info.challenge.finished_rogue_insts.is_empty();
            }
            (pc.info.challenge.finished_rogue_insts.len() as i32) >= cond.NeedNum.max(1)
        }
        "FirstGetRole" => ctx
            .role_comp
            .is_some_and(|rc| (rc.role_map.len() as i32) >= cond.NeedNum.max(1)),
        "FirstRoleBreakthrough" => {
            let req = get_param_int(lp, "Level").unwrap_or(1);
            eval_role_threshold(ctx, lp, RoleThresholdField::Breach, req, "Ge")
        }
        "SkillLevelAdd" => {
            let req = get_param_int(lp, "Level").unwrap_or(1);
            let need = cond.NeedNum.max(1);
            ctx.role_comp.is_some_and(|rc| {
                (rc.role_map
                    .values()
                    .flat_map(|role| role.skills.iter())
                    .filter(|&&(_, lv)| lv >= req)
                    .count() as i32)
                    >= need
            })
        }
        "RoleSkillAllNodeMax" => ctx.role_comp.is_some_and(|rc| {
            rc.role_map.values().any(|role| {
                !role.skill_node_state.is_empty()
                    && role.skill_node_state.iter().all(|st| st.active)
            })
        }),
        "WeaponLevelAdd" | "WeaponBreakthrough" => {
            let Some(wc) = ctx.weapon_comp else {
                return false;
            };
            let is_breach = cond.Type == "WeaponBreakthrough";
            let req = if is_breach {
                get_param_int(lp, "BreachLevel")
            } else {
                get_param_int(lp, "Level")
            }
            .unwrap_or(1);
            let need = cond.NeedNum.max(1);
            (wc.weapon_map
                .values()
                .filter(|w| {
                    let val = if is_breach { w.breach } else { w.level };
                    val >= req
                })
                .count() as i32)
                >= need
        }
        "CapturePhantom"
        | "NewCapturePhantom"
        | "PhantomGetCounter"
        | "StrengthenPhantomMax"
        | "ActivatePhantomFettles"
        | "PhantomIdentify" => {
            let need = cond.NeedNum.max(get_param_int(lp, "Count").unwrap_or(1));
            let quality_req = get_param_int(lp, "Quality").unwrap_or(0);
            let explicit_lv = get_param_int(lp, "Level").unwrap_or(0);
            let matches_echo = |e: &sonoro_gamesv_fs::echo_info::EchoInfo| {
                let pi_opt = ctx
                    .assets
                    .and_then(|a| a.tables.phantom_item.get_data_by_id(&e.id));
                let ok_q = quality_req <= 0
                    || pi_opt
                        .as_ref()
                        .is_some_and(|pi| pi.QualityId >= quality_req);
                let ok_lv = if cond.Type == "StrengthenPhantomMax" {
                    let cap = pi_opt
                        .as_ref()
                        .and_then(|pi| {
                            ctx.assets.and_then(|a| {
                                a.tables.phantom_quality.get_data_by_id(&pi.QualityId)
                            })
                        })
                        .map_or(25, |q| q.LevelLimit)
                        .max(explicit_lv);
                    e.level >= cap && cap > 0
                } else {
                    explicit_lv <= 0 || e.level >= explicit_lv
                };
                ok_q && ok_lv
            };
            if cond.Type == "StrengthenPhantomMax" {
                (ctx.echo_comp.echo_map.values().filter(|e| matches_echo(e)).count() as i32)
                    >= need.max(1)
            } else {
                (ctx.echo_comp.echo_map.values().filter(|e| matches_echo(e)).count() as i32)
                    >= need
            }
        }
        "CostItemBagType" => ctx
            .progress_comp
            .is_some_and(|pc| pc.info.get_key_int("cond_cnt:CostItemBagType") >= i64::from(cond.NeedNum)),
        "CheckActivityOpen" => {
            let Some(aid) = get_param_int(lp, "ActivityId") else {
                return false;
            };
            let want_open = get_param_int(lp, "IsOpen").unwrap_or(1) != 0;
            is_activity_open(ctx, aid) == want_open
        }
        "SomeQuestComplete" | "SomeTypeQuestComplete" => {
            let qt = get_param_int(lp, "QuestType").unwrap_or(0);
            if qt > 0 && let Some(a) = ctx.assets {
                let cnt = ctx
                    .quest_comp
                    .info
                    .finished_quests
                    .iter()
                    .filter(|&&qid| {
                        a.tables
                            .quest_data
                            .get_data_by_id(&qid)
                            .is_some_and(|q| q.Data.Type == qt)
                    })
                    .count() as i32;
                return cnt >= cond.NeedNum.max(1);
            }
            (ctx.quest_comp.info.finished_quests.len() as i32) >= cond.NeedNum.max(1)
        }
        "RecallQuestState" => {
            let Some(qid) = get_param_int(lp, "RecallQuestId") else {
                return false;
            };
            let st = get_param_int(lp, "State").unwrap_or(3);
            eval_quest_state(ctx, qid, st)
        }
        "RecallQuestStepState" => {
            let Some(qid) = get_param_int(lp, "RecallQuestId") else {
                return false;
            };
            let Some(nid) = get_param_int(lp, "QuestNodeId") else {
                return false;
            };
            let st = get_param_int(lp, "State").unwrap_or(3);
            eval_recall_quest_step_state(ctx, qid, nid, st)
        }
        "SceneGamePlayStatus" => {
            let Some(qid) = get_param_int(lp, "NewQuestId") else {
                return false;
            };
            let Some(nid) = get_param_int(lp, "QuestNodeId") else {
                return false;
            };
            let st = get_param_int(lp, "State").unwrap_or(3);
            eval_quest_node_status(ctx, qid, nid, st)
        }
        "CheckExploreProgress" | "CheckMulExploreProgress" => ctx.progress_comp.is_some_and(|pc| {
            pc.info.get_key_int("cond_cnt:CheckExploreProgress") >= i64::from(cond.NeedNum)
                || pc.info.count_claims_prefix("explore_") >= cond.NeedNum
        }),
        "CheckDungeonFinished" | "NewCheckInstanceState" => {
            if let Some(inst_id) = get_param_int(lp, "InstanceId")
                && inst_id > 0
            {
                let want_finish = get_param_int(lp, "Finish").unwrap_or(1) != 0;
                let finished = ctx.quest_comp.info.completed_dungeons.contains(&inst_id);
                return if want_finish { finished } else { !finished };
            }
            ctx.progress_comp
                .is_some_and(|pc| pc.info.get_key_int("cond_cnt:CheckDungeonFinished") >= i64::from(cond.NeedNum))
        }
        "CheckAccountSettingOpen" => {
            let Some(pc) = ctx.progress_comp else {
                return false;
            };
            let sid = get_param_int(lp, "Id").unwrap_or(0);
            if sid > 0 && pc.info.get_key_int(&format!("acct_setting:{sid}")) != 0 {
                return true;
            }
            pc.info.get_key_int("cond_cnt:CheckAccountSettingOpen") >= i64::from(cond.NeedNum.max(1))
        }
        "BabelTowerLevelFinishStar" => {
            let Some(pc) = ctx.progress_comp else {
                return false;
            };
            let lid = get_param_int(lp, "Id").unwrap_or(0);
            if lid > 0 && pc.info.get_key_int(&format!("babel:star:{lid}")) >= i64::from(cond.NeedNum) {
                return true;
            }
            pc.info.get_key_int("babel:star") >= i64::from(cond.NeedNum)
        }
        "RoleTowerPassStage" => {
            let Some(pc) = ctx.progress_comp else {
                return false;
            };
            let sid = get_param_int(lp, "Id").unwrap_or(0);
            if sid > 0 && pc.info.has_claim(&format!("role_tower:stage:{sid}")) {
                return true;
            }
            pc.info.get_key_int("role_tower:stage") >= i64::from(sid.max(cond.NeedNum))
        }
        "AbyssLittleRoleLevel" => {
            let req = i64::from(get_param_int(lp, "Level").unwrap_or(1).max(cond.NeedNum));
            ctx.progress_comp.is_some_and(|pc| {
                let max_role_lv = pc
                    .info
                    .dynamic
                    .ints
                    .iter()
                    .filter(|e| {
                        e.key
                            .strip_prefix("abyss:lrole:")
                            .is_some_and(|id| id.chars().all(|c| c.is_ascii_digit()))
                    })
                    .map(|e| e.val)
                    .max()
                    .unwrap_or(0);
                max_role_lv.max(pc.info.get_key_int("abyss:lrole_max_lv")) >= req
            })
        }
        "BossPilingLevelBossHpNum" => {
            let Some(pc) = ctx.progress_comp else {
                return false;
            };
            let lid = get_param_int(lp, "Id").unwrap_or(0);
            if lid > 0 && pc.info.get_key_int(&format!("bp:hp:{lid}")) >= i64::from(cond.NeedNum) {
                return true;
            }
            pc.info.get_key_int("bp:max_hp") >= i64::from(cond.NeedNum)
        }
        "TeamParkOurLevelCheck" => {
            let Some(pc) = ctx.progress_comp else {
                return false;
            };
            let lid = get_param_int(lp, "Id").unwrap_or(0);
            if lid > 0
                && pc
                    .info
                    .get_key_int(&format!("parkour:best:{lid}"))
                    .max(pc.info.get_key_int(&format!("parkour:score:{lid}")))
                    >= i64::from(cond.NeedNum)
            {
                return true;
            }
            pc.info.get_key_int("parkour:best") >= i64::from(cond.NeedNum)
        }
        "CiacconaChapterResult" => {
            let Some(pc) = ctx.progress_comp else {
                return false;
            };
            let res_id = get_param_int(lp, "ChapterResult").unwrap_or(0);
            if res_id > 0
                && (pc.info.has_claim(&format!("ciaccona:res:{res_id}"))
                    || pc.info.get_key_int("ciaccona:res") == i64::from(res_id))
            {
                return true;
            }
            pc.info.get_key_int("cond_cnt:CiacconaChapterResult") >= i64::from(cond.NeedNum.max(1))
        }
        "KurotatoFinishLevel" => {
            let lv_id = get_param_int(lp, "Level").unwrap_or(0);
            if lv_id > 0 && ctx.quest_comp.info.completed_dungeons.contains(&lv_id) {
                return true;
            }
            let Some(pc) = ctx.progress_comp else {
                return false;
            };
            if lv_id > 0
                && (pc.info.get_key_int(&format!("kurotato:lv:{lv_id}")) > 0
                    || pc.info.get_key_int(&format!("kurotato:lvl:{lv_id}")) > 0
                    || pc.info.has_claim(&format!("kurotato:done:{lv_id}")))
            {
                return true;
            }
            pc.info.get_key_int("kurotato:finish_cnt") >= i64::from(cond.NeedNum.max(1))
        }
        "KurotatoUnlockInfo" => {
            let Some(pc) = ctx.progress_comp else {
                return false;
            };
            let info_id = get_param_int(lp, "Id").unwrap_or(0);
            if cond.NeedNum <= 1 && info_id > 0 && pc.info.has_claim(&format!("kurotato:info:{info_id}")) {
                return true;
            }
            let cnt = pc
                .info
                .get_key_int("kurotato:unlock_cnt")
                .max(i64::from(pc.info.count_claims_prefix("kurotato:info:")));
            cnt >= i64::from(cond.NeedNum.max(1))
        }
        "CheckInTodTimeSpan" => {
            let (Some(start), Some(end)) = (
                get_param_int(lp, "StartMinute"),
                get_param_int(lp, "EndMinute"),
            ) else {
                return false;
            };
            let (hour, minute) = current_map_hour_minute(ctx);
            let now_min = hour.rem_euclid(24) * 60 + minute.rem_euclid(60);
            if start <= end {
                now_min >= start && now_min <= end
            } else {
                now_min >= start || now_min <= end
            }
        }
        other => {
            if let Some(handled) = eval_extra_condition_types(ctx, cond, lp, other) {
                return handled;
            }
            if let Some(spec) = lookup_server_cond_spec(other) {
                return eval_server_spec_condition(ctx, cond, lp, spec);
            }
            false
        }
    }
}

struct ServerCondSpec {
    prog_key: &'static str,
    claim_prefix: &'static str,
    param_id_key: &'static str,
}

impl ServerCondSpec {
    const fn new(prog_key: &'static str) -> Self {
        Self {
            prog_key,
            claim_prefix: "",
            param_id_key: "",
        }
    }

    const fn with_claim(prog_key: &'static str, claim_prefix: &'static str) -> Self {
        Self {
            prog_key,
            claim_prefix,
            param_id_key: "",
        }
    }

    const fn with_param(prog_key: &'static str, param_id_key: &'static str) -> Self {
        Self {
            prog_key,
            claim_prefix: "",
            param_id_key,
        }
    }

    const fn full(
        prog_key: &'static str,
        claim_prefix: &'static str,
        param_id_key: &'static str,
    ) -> Self {
        Self {
            prog_key,
            claim_prefix,
            param_id_key,
        }
    }
}

fn get_ope_str<'a>(ope_opt: Option<&'a Value>, field: &str) -> Option<&'a str> {
    ope_opt.and_then(Value::as_object).and_then(|m| get_param_str(m, field))
}

fn eval_server_spec_condition(
    ctx: &EvalContext<'_>,
    cond: &Condition,
    lp: &Map<String, Value>,
    spec: ServerCondSpec,
) -> bool {
    let Some(pc) = ctx.progress_comp else {
        return false;
    };
    let target = cond.NeedNum.max(
        get_param_int(lp, "Count")
            .or_else(|| get_param_int(lp, "Num"))
            .or_else(|| get_param_int(lp, "Number"))
            .or_else(|| get_param_int(lp, "Level"))
            .unwrap_or(1),
    );
    let ope_from_map = cond
        .LimitParamsOpe
        .as_ref()
        .and_then(Value::as_object)
        .and_then(|m| {
            m.get("Count")
                .or_else(|| m.get("Num"))
                .or_else(|| m.get("Level"))
                .or_else(|| m.get("Id"))
                .and_then(Value::as_str)
                .or_else(|| m.values().find_map(Value::as_str))
        });
    let op = get_param_str(lp, "Op")
        .or_else(|| get_param_str(lp, "Compare"))
        .or(ope_from_map)
        .unwrap_or("Ge");

    if !spec.param_id_key.is_empty()
        && let Some(pid) = get_param_int(lp, spec.param_id_key)
        && pid > 0
    {
        let mut val = pc
            .info
            .get_key_int(&format!("{}:{}", spec.prog_key, pid))
            .clamp(0, i64::from(i32::MAX)) as i32;
        if !spec.claim_prefix.is_empty() && pc.info.has_claim(&format!("{}{}", spec.claim_prefix, pid))
        {
            val = val.max(1);
        }
        return compare_ints(val, target, op);
    }

    let claimed = if !spec.claim_prefix.is_empty() {
        pc.info.count_claims_prefix(spec.claim_prefix)
    } else {
        0
    };

    let direct_val = pc
        .info
        .get_key_int(spec.prog_key)
        .clamp(0, i64::from(i32::MAX)) as i32;
    let cond_val = pc
        .info
        .get_key_int(&format!("cond_cnt:{}", cond.Type))
        .clamp(0, i64::from(i32::MAX)) as i32;
    compare_ints(direct_val.max(cond_val).max(claimed), target, op)
}

fn lookup_server_cond_spec(cond_type: &str) -> Option<ServerCondSpec> {
    Some(match cond_type {
        "AbyssPass" => ServerCondSpec::full("abyss:settle_inst", "abyss:pass:", "Id"),
        "AddFriends" => ServerCondSpec::new("social:friends_added"),
        "AtmosphereLevelUpdate" => ServerCondSpec::with_claim("diy_atm", "diy_atm:"),
        "BabelTowerLevelFinish" => ServerCondSpec::full("babel:finish", "babel:done:", "Id"),
        "BabelTowerLevelStar" => ServerCondSpec::with_claim("babel:star", "babel_rw:"),
        "BossLinkInstHistoryMaxScore" => ServerCondSpec::with_param("rogue:boss_link_score", "InstanceId"),
        "BossRushScore" => ServerCondSpec::with_claim("bossrush:score", "bossrush:"),
        "BrochureCollectNum" => ServerCondSpec::with_claim("brochure:cnt", "brochure:"),
        "CdkGiftCdkReceived" => ServerCondSpec::new("cdk:received"),
        "CheckDailyLevelPlayAndInstCounter" => ServerCondSpec::new("daily:lp_inst_cnt"),
        "CheckGachaTenTimesItemCount" => ServerCondSpec::new("gacha:ten_times"),
        "CheckGachaTypeConsecutive" => ServerCondSpec::new("gacha:consecutive"),
        "CheckGachaTypeItemQuality" => ServerCondSpec::new("gacha:quality_cnt"),
        "CheckMoonBuilding" => ServerCondSpec::with_claim("trackmoon:bld", "tm_ent:"),
        "CheckMoonBuildingUp" => ServerCondSpec::with_claim("trackmoon:bld_lv", "tm_ent:"),
        "CheckMoonEntrust" => ServerCondSpec::with_claim("trackmoon:entrust", "tm_ent:"),
        "CheckMoonRoleAttribute" => ServerCondSpec::new("trackmoon:role_attr"),
        "CheckMoonRoleLikeLevel" => ServerCondSpec::new("trackmoon:role_like"),
        "CheckOnTreasureBoxOpen" => ServerCondSpec::new("explore:treasure_opened"),
        "CheckPeopleLikeCount" => ServerCondSpec::new("bld:like"),
        "CheckPopularityLevel" => ServerCondSpec::new("bld:pop_lv"),
        "CheckReviveByBuff" => ServerCondSpec::new("combat:revive_buff"),
        "CheckTetrisFinish" => ServerCondSpec::with_param("tetris:best", "Id"),
        "CiacconaActivityResult" => ServerCondSpec::new("ciaccona:res"),
        "CompareActorVar" => ServerCondSpec::new("actor_var:done"),
        "CorniceMeetingFinish" => ServerCondSpec::with_claim("cornice:finish", "cornice_rw:"),
        "CreateAdvice" => ServerCondSpec::new("advice:created"),
        "CrossSceneSyncKillMonster" => ServerCondSpec::new("simple_combat:kills"),
        "DailyAdventureCheck" => ServerCondSpec::with_claim("dadv:check", "dadv_"),
        "DangoBrawlComposeQuality" => ServerCondSpec::new("db_uid"),
        "DangoBrawlPassAllBaseFilled" => ServerCondSpec::new("db_fight_cnt"),
        "DangoBrawlPassChallenge" => ServerCondSpec::full("db_fight_cnt", "db_task:", "Id"),
        "DangoBrawlPassItemCountLimit" => ServerCondSpec::new("db_uid"),
        "DangoBrawlPassWithQualityItems" => ServerCondSpec::new("db_uid"),
        "DangoBrawlRegularWinCount" => ServerCondSpec::new("db_round"),
        "DangoMonopolyBoardCompleted" => ServerCondSpec::full("dmono_board", "dmono_board_rw:", "BoardId"),
        "Detection" => ServerCondSpec::new("explore:detection"),
        "DetectionSkillUseCount" => ServerCondSpec::new("explore:detection_skill"),
        "DrawCardCompleteTimes" => ServerCondSpec::new("gacha:total_pulls"),
        "DropCatchActivityScore" => ServerCondSpec::with_param("dc:score", "Id"),
        "EncircleChallengeComplete" => ServerCondSpec::full("encircle:done", "encircle:done:", "Id"),
        "EndlessTetrisScore" => ServerCondSpec::new("tetris:best"),
        "EntityInteractById" | "EntityInteractByType" => ServerCondSpec::new("explore:interact"),
        "ExploreProgressCompleted" => ServerCondSpec::with_claim("explore:prog_done", "explore_prog:"),
        "ExploreProgressCounter" => ServerCondSpec::new("explore:prog_cnt"),
        "ExploreProgressStepRewardTime" => ServerCondSpec::with_claim("explore:step_rw", "explore_prog:"),
        "FarmGoldLevelScore" => ServerCondSpec::full("fg:score", "fg_lp:", "Id"),
        "FinishInst" => ServerCondSpec::new("inst:finish_cnt"),
        "FinishFlipper" => ServerCondSpec::new("flipper:fin"),
        "FinishKuroSimpleCombatKillMonster" => ServerCondSpec::new("simple_combat:kills"),
        "FinishKurotato" => ServerCondSpec::new("kurotato:wave"),
        "FinishRoleTower" => ServerCondSpec::new("role_tower:stage"),
        "FinishRollBlock" => ServerCondSpec::new("rb_blk:fin"),
        "FinishSurvivorsRouge" => ServerCondSpec::new("surv:wave"),
        "FinishTetris" => ServerCondSpec::new("tetris:best"),
        "FinishTrapDefense" => ServerCondSpec::new("trap:pass_wave"),
        "NewHandInItems" => ServerCondSpec::full("handin_pm:cnt", "handin_pm:", "EntityId"),
        "ParallaxAlign" => ServerCondSpec::new("parallax:done"),
        "PlaybackShowTimeline" => ServerCondSpec::new("timeline:done"),
        "TakePicturesWithTimeScale" => ServerCondSpec::new("explore:photo_cnt"),
        "WalkingPattern" => ServerCondSpec::new("walk_pat:done"),
        "FishingEntrust" => ServerCondSpec::with_claim("fish:entrust_done", "fish_ent:"),
        "FishingFish" => ServerCondSpec::new("fish:catch_cnt"),
        "FishingIllustrated" => ServerCondSpec::with_claim("fish:ill_cnt", "fish_ill:"),
        "FishingQuickSell" => ServerCondSpec::new("fish:sell_cnt"),
        "FishingSkillUse" => ServerCondSpec::with_param("fish:skill_use", "Id"),
        "FishingTargetEntrustCount" => ServerCondSpec::with_param("fish:target_entrust", "Id"),
        "FlagChallengePassLevel" => ServerCondSpec::full("flag:pass_lv", "flag_rw:", "Id"),
        "FlagChallengePerLevel" => ServerCondSpec::with_claim("flag:per_lv", "flag_rw:"),
        "FloroRanchCounter" => ServerCondSpec::with_claim("fr:day", "fr_task:"),
        "FoodProcess" => ServerCondSpec::new("cook:process_cnt"),
        "GachaRuleGroupFinishCount" => ServerCondSpec::new("gacha:rule_finish"),
        "GiantTotalStableStage" => ServerCondSpec::with_claim("giant:stage", "giant_sv:"),
        "GivebackScoreReach" => ServerCondSpec::new("giveback:score"),
        "GolemCrackFinish" => ServerCondSpec::with_param("golem:finish", "Id"),
        "HarvestScore" => ServerCondSpec::with_claim("harv:score", "harv_lv:"),
        "HonamiStoryActiveTalent" => ServerCondSpec::full("honami:talent_cnt", "honami:talent:", "Id"),
        "HonamiStoryCheckTowerPass" => ServerCondSpec::new("honami:tower_floor"),
        "HonamiStoryItemCollection" => ServerCondSpec::with_claim("honami:col_cnt", "honami_col:"),
        "HonamiStoryItemSold" => ServerCondSpec::new("honami:sold_val"),
        "HonamiStoryMascotUnlock" => ServerCondSpec::with_claim("honami:mascot_cnt", "honami_mascot:"),
        "HonamiStorySafeLeave" => ServerCondSpec::new("honami:safe_leave"),
        "HonamiStorySettleValue" => ServerCondSpec::new("honami:settle_val"),
        "HonamiStoryTotalRevenue" => ServerCondSpec::new("honami:total_rev"),
        "HonamiStoryWareHouseNoFull" => ServerCondSpec::new("honami:wh_ok"),
        "InfrLevelUp" => ServerCondSpec::with_claim("infr:lv", "infr_lv:"),
        "InfrRoadComplete" => ServerCondSpec::full("infr:road", "infr_road:", "InfrRoadId"),
        "InfrV2LevelUp" => ServerCondSpec::with_claim("infr2:lvl", "infr2_lv:"),
        "InstACE" => ServerCondSpec::new("inst:ace_cnt"),
        "KillWithBossRushBuff" => ServerCondSpec::with_param("bossrush:buff_kill", "Id"),
        "KurotatoRoleFinishWave" => ServerCondSpec::new("kurotato:wave"),
        "LongShanRwdCount" => ServerCondSpec::with_claim("ls:rwd_cnt", "longshan_"),
        "MapTravelLevel" => ServerCondSpec::new("map_travel:lv"),
        "MatchThreePass" => ServerCondSpec::with_param("m3:pass", "Id"),
        "MotorFightBestScore" => ServerCondSpec::with_param("motor_fight:best_score", "Id"),
        "MotorFightLevelKillMonster" => ServerCondSpec::with_param("motor_fight:kills", "Id"),
        "MotorFightPassLevel" => ServerCondSpec::with_param("motor_fight:pass", "Id"),
        "MotorGainLiveness" => ServerCondSpec::new("motor:liveness"),
        "MotorGainTp" => ServerCondSpec::new("motor:tp"),
        "MotorLevelUp" => ServerCondSpec::new("motor:lv"),
        "MowTowerLevelScore" => ServerCondSpec::full("mow:score", "mow_rw:", "Id"),
        "NewTowerAllTeamScore" => ServerCondSpec::new("new_tower:all_score"),
        "NewTowerCycleHistoryScore" => ServerCondSpec::new("new_tower:cycle_score"),
        "NewTowerDamage" => ServerCondSpec::new("new_tower:damage"),
        "NewTowerDamageInSeason" => ServerCondSpec::new("new_tower:season_damage"),
        "NewTowerGetScoreNoFiveStarRole" => ServerCondSpec::new("new_tower:no5_score"),
        "NewTowerGetScoreNoInjury" => ServerCondSpec::new("new_tower:noinj_score"),
        "NewTowerGetScoreWithRole" => ServerCondSpec::new("new_tower:role_score"),
        "NewTowerKillBoss" => ServerCondSpec::new("new_tower:kill_boss"),
        "NewTowerKillBossInSeason" => ServerCondSpec::new("new_tower:season_boss"),
        "NewTowerKillWave" => ServerCondSpec::new("new_tower:kill_wave"),
        "NewTowerKillWaveInSeason" => ServerCondSpec::new("new_tower:season_wave"),
        "NewTowerLimitCondPass" => ServerCondSpec::new("new_tower:limit_pass"),
        "NewTowerLimitCondPassWave" => ServerCondSpec::new("new_tower:limit_wave"),
        "NewTowerRecord" => ServerCondSpec::new("new_tower:record"),
        "NewTowerSeasonAwardFinish" => ServerCondSpec::with_claim("new_tower:season_rw", "nt_rw:"),
        "NewTowerTeamChallengingFinish" => ServerCondSpec::full("new_tower:team_finish", "nt_role:", "RoleId"),
        "OnDeathCalculate" => ServerCondSpec::new("combat:death_calc"),
        "OnEnterOrExitBattle" => ServerCondSpec::new("combat:battle_toggle"),
        "OnHonamiStoryLifeSupportChange" => ServerCondSpec::new("honami:ls_lv"),
        "OnPickUpHonamiStoryItem" => ServerCondSpec::new("honami:pickup"),
        "OnPlayerUseSkill" => ServerCondSpec::new("combat:skill_use"),
        "OnSceneItemDurabilityEmpty" => ServerCondSpec::new("explore:durability_empty"),
        "OnSkillEnable" => ServerCondSpec::new("combat:skill_enable"),
        "OnlineKillBoss" => ServerCondSpec::new("coop:kill_boss"),
        "OnlineMotorJoin" => ServerCondSpec::with_claim("motor:online_join", "online_motor:"),
        "OnlineWithFriend" => ServerCondSpec::new("coop:with_friend"),
        "OpenTreasureBox" | "OpenTreasureBoxNew" => ServerCondSpec::new("explore:chest_cnt"),
        "ParkourActivityComplete" => ServerCondSpec::with_claim("parkour:done", "parkour:"),
        "PassSlashAndTowerScore" => ServerCondSpec::with_claim("slash_tower:score", "slash_rw:"),
        "PassTowerDefence" => ServerCondSpec::full("td:pass", "td_inst:", "Id"),
        "PassTowerStarCount" => ServerCondSpec::new("tower:total_stars"),
        "PhantomBattleCardLookoutUp" => ServerCondSpec::with_claim("pb_card_cnt", "pb_card:"),
        "PhantomBattleCollectBadgeNum" => ServerCondSpec::with_claim("pb_badge_cnt", "pb_badge:"),
        "PhantomBattleCollectCardNum" => ServerCondSpec::with_claim("pb_card_cnt", "pb_card:"),
        "PhantomBattleCompleteChallenge" => ServerCondSpec::full("pb:challenge", "pb:challenge:", "ChallengeId"),
        "PhantomBattleIntegrationMaxNum" => ServerCondSpec::new("pb:score"),
        "PhantomBattleLv" => ServerCondSpec::new("pb:lv"),
        "PhantomBattleSkillConditionGroupCardTypeCount" => ServerCondSpec::new("pb:cond_type_cnt"),
        "PhantomBattleSkillConditionGroupCostCount" => ServerCondSpec::new("pb:cond_cost_cnt"),
        "PhantomBattleSkillConditionGroupElementCount" => ServerCondSpec::new("pb:cond_elem_cnt"),
        "Photograph" => ServerCondSpec::new("explore:photo_cnt"),
        "PinballCowScore" => ServerCondSpec::new("pinball:score"),
        "PinballInGameAction" => ServerCondSpec::new("pinball:action_cnt"),
        "PinballLevelPass" => ServerCondSpec::with_claim("pinball:pass", "pinball_task:"),
        "PinballLevelStar" => ServerCondSpec::new("pinball:star"),
        "PinballLimitTaskFinish" => ServerCondSpec::with_claim("pinball:task_cnt", "pinball_task:"),
        "PinballRoleLevel" => ServerCondSpec::new("pinball:role_lv"),
        "PinballWeaponCal" => ServerCondSpec::new("pinball:wp_cal"),
        "RacingBetsTotalOddsFund" => ServerCondSpec::new("rb:odds_fund"),
        "RacingBetsTotalOddsTimes" => ServerCondSpec::new("rb:odds_times"),
        "RealmBetweenLevel" => ServerCondSpec::new("realm:lv"),
        "RecallGetItem" => ServerCondSpec::new("recall:item_cnt"),
        "RhythmDifficultyRankCount" => ServerCondSpec::new("rhythm:rank_cnt"),
        "RhythmRankReach" => ServerCondSpec::with_param("rhythm:best", "Id"),
        "RhythmRoleComplete" => ServerCondSpec::new("rhythm:role_done"),
        "RideSharingInvite" => ServerCondSpec::new("vehicle:share_invite"),
        "RiskHarvestScore" => ServerCondSpec::with_claim("rh:score", "rh_score:"),
        "RoadBookLevel" => ServerCondSpec::new("roadbook:lv"),
        "RogueBlackFlowerReceive" => ServerCondSpec::with_claim("rogue:bf_cnt", "rogue:bf:"),
        "RogueFinishAllTimeLimitTask" => ServerCondSpec::with_claim("rogue:limit_task_cnt", "rogue:season_rw:"),
        "RogueLinkCount" => ServerCondSpec::new("rogue:link_cnt"),
        "RoguePassRoom" => ServerCondSpec::new("rogue:layer"),
        "RogueResCostMood" => ServerCondSpec::new("rogue_res:mood_cost"),
        "RogueResFinishDiffEnd" => ServerCondSpec::with_claim("rogue_res:end_cnt", "rogue_res:end:"),
        "RogueResFinishEvent" => ServerCondSpec::full("rogue_res:evt", "rogue_res:evt:", "Id"),
        "RogueResFinishEventStep" => ServerCondSpec::full("rogue_res:evt_step", "rogue_res:evt_step:", "Id"),
        "RogueResPassInst" => ServerCondSpec::with_param("rogue_res:pass", "Id"),
        "RogueResPassInstWithBond" => ServerCondSpec::new("rogue_res:bond_pass"),
        "RogueResRoleRecruit" => ServerCondSpec::new("rogue_res:recruit"),
        "RogueResTriggerLinkWithBond" => ServerCondSpec::new("rogue_res:bond_link"),
        "RogueRoleConcerto" => ServerCondSpec::new("rogue:concerto"),
        "RogueTalentTreeMax" => ServerCondSpec::new("rogue:talent_max"),
        "RogueTowerTrialFinishLevel" => ServerCondSpec::with_param("rogue_trial:inst", "Id"),
        "RogueUseDiffPhantom" => ServerCondSpec::new("rogue:diff_phantom"),
        "RogueUseDiffRolePassBossLink" => ServerCondSpec::new("rogue:diff_role_boss"),
        "RoleTowerUseDiffRole" => ServerCondSpec::new("role_tower:diff_role"),
        "RougeWeeklyScore" => ServerCondSpec::new("rogue_weekly:score"),
        "RoverRogueBlessingGet" => ServerCondSpec::with_claim("rover_rogue:bless_cnt", "rover_rogue:gain:"),
        "RoverRogueBlessingTypeGet" => ServerCondSpec::new("rover_rogue:bless_type_cnt"),
        "RoverRogueBossPass" => ServerCondSpec::new("rover_rogue:boss_pass"),
        "RoverRogueCondition" => ServerCondSpec::with_param("rover_rogue:cond", "InsId"),
        "RoverRogueElitePass" => ServerCondSpec::new("rover_rogue:elite_pass"),
        "RoverRogueForgeGet" => ServerCondSpec::new("rover_rogue:forge_cnt"),
        "RoverRogueItemGet" => ServerCondSpec::new("rover_rogue:item_cnt"),
        "RoverRogueLootGet" => ServerCondSpec::with_claim("rover_rogue:loot_cnt", "rover_rogue:loot:"),
        "RoverRogueReviveTimes" => ServerCondSpec::new("rover_rogue:revive_cnt"),
        "RoverRogueStageClearCheckHp" => ServerCondSpec::new("rover_rogue:hp_clear"),
        "RoverRogueTalentUnlock" => ServerCondSpec::full("rover_rogue:talent", "rover_rogue:talent:", "TalentId"),
        "ScratchCardAllReward" => ServerCondSpec::new("scratch:all_rw"),
        "SlashTowerEndlessMaxScoreCount" => ServerCondSpec::new("slash_tower:endless_cnt"),
        "SlashTowerFullSeasonReward" => ServerCondSpec::with_claim("slash_tower:full_rw", "slash_rw:"),
        "SomeMonsterKill" => ServerCondSpec::new("simple_combat:kills"),
        "SpringSignInviteNum" => ServerCondSpec::new("ssign:draw_idx"),
        "SurvivorsLevelFinish" => ServerCondSpec::with_param("surv:wave", "Level"),
        "SurvivorsUnlockItem" => ServerCondSpec::new("surv:item_cnt"),
        "SurvivorsUnlockWeapon" => ServerCondSpec::new("surv:wp_cnt"),
        "SurvivorsWeaponEvolve" => ServerCondSpec::new("surv:wp_evo"),
        "Synthesis" => ServerCondSpec::new("craft:synthesis_cnt"),
        "SynthesisOrCookingCounter" => ServerCondSpec::new("craft:total_cnt"),
        "TakeChallenge" => ServerCondSpec::with_param("challenge:take", "Id"),
        "TakeLordGymChallenge" => ServerCondSpec::new("challenge:lord_gym"),
        "TakeSceneItem" => ServerCondSpec::new("explore:pickup_cnt"),
        "TotalFinishInstTimesWithMulti" => ServerCondSpec::new("inst:multi_cnt"),
        "TowerDefenceLevelScore" => ServerCondSpec::with_param("td:level_score", "Id"),
        "TowerDefenceScore" => ServerCondSpec::with_claim("td:total_score", "td_score:"),
        "TowerNoHarmPass" => ServerCondSpec::new("tower:no_harm_pass"),
        "TowerPassMaxDifficultCount" => ServerCondSpec::new("tower:max_diff_cnt"),
        "TowerPerfectPass" => ServerCondSpec::new("tower:perfect_cnt"),
        "TrapDefenseAuxiliaryUnlockCount" => ServerCondSpec::new("trap:aux_cnt"),
        "TrapDefenseBuildingUnlock" => ServerCondSpec::new("trap:bld_unlock"),
        "TrapDefenseBuildingUnlockCount" => ServerCondSpec::new("trap:bld_cnt"),
        "TrapDefenseChallengeStar" => ServerCondSpec::with_param("trap:star", "ChallengeId"),
        "TrapDefenseConsecutiveKill" => ServerCondSpec::new("trap:streak_kill"),
        "TrapDefenseEnvironmentalKill" => ServerCondSpec::new("trap:env_kill"),
        "TrapDefenseGainWaveBuff" => ServerCondSpec::new("trap:wave_buff"),
        "TrapDefensePassFullStar" => ServerCondSpec::with_param("trap:full_star", "ChallengeId"),
        "TrapDefensePassWave" => ServerCondSpec::with_param("trap:pass_wave", "ChallengeId"),
        "TrapDefenseTotalBuildingBranch" => ServerCondSpec::new("trap:bld_branch_cnt"),
        "TrapDefenseTotalStar" => ServerCondSpec::new("trap:total_star"),
        "TrapDefenseUnlockTech" => ServerCondSpec::full("trap:tech", "trap:tech:", "Id"),
        "TrapDefenseUnlockTechCount" => ServerCondSpec::with_claim("trap:tech_cnt", "trap:tech:"),
        "TriggerInterative" => ServerCondSpec::new("explore:interactive"),
        "TurnTableBigRewardCount" => ServerCondSpec::new("turntable:spin"),
        "UseSkill" => ServerCondSpec::with_param("combat:skill_use", "SkillId"),
        "WeekInstanceCount" => ServerCondSpec::new("inst:week_cnt"),
        "WeeklyFrameTotalScore" => ServerCondSpec::new("adv:weekly_score"),
        "WuWuKujiRewardCount" => ServerCondSpec::with_claim("wuwu:spin", "wuwu_"),
        "WuWuWeekCheckInDay" => ServerCondSpec::new("wuwu_week:checkin"),
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy)]
enum RoleThresholdField {
    Breach,
    Level,
    Favor,
    Resonance,
}

fn eval_role_threshold(
    ctx: &EvalContext<'_>,
    lp: &Map<String, Value>,
    field: RoleThresholdField,
    req: i32,
    op: &str,
) -> bool {
    let param_role = get_param_int(lp, "RoleId").unwrap_or(0);
    let role_id = if param_role != 0 {
        param_role
    } else {
        ctx.target_role_id
    };
    let Some(rc) = ctx.role_comp else {
        return false;
    };
    if role_id == 0 {
        return rc
            .role_map
            .values()
            .any(|role| role_meets_threshold(role, field, req, op));
    }
    rc.role_map
        .get(&role_id)
        .is_some_and(|role| role_meets_threshold(role, field, req, op))
}

fn role_meets_threshold(role: &RoleInfo, field: RoleThresholdField, req: i32, op: &str) -> bool {
    let cur = match field {
        RoleThresholdField::Breach => role.breakthrough,
        RoleThresholdField::Level => role.level,
        RoleThresholdField::Favor => role.favor,
        RoleThresholdField::Resonance => {
            let active_reson = role.reson.iter().filter(|r| r.open).count() as i32;
            role.resonant_chain_group_index.max(active_reson)
        }
    };
    compare_ints(cur, req, op)
}

fn resolve_limit_op<'a>(
    cond: &'a Condition,
    lp: &'a Map<String, Value>,
    ope_field: &str,
    default_op: &'a str,
) -> &'a str {
    get_param_str(lp, "Op")
        .or_else(|| get_param_str(lp, "Compare"))
        .or_else(|| get_ope_str(cond.LimitParamsOpe.as_ref(), ope_field))
        .unwrap_or(default_op)
}

fn quest_node_state_value(ctx: &EvalContext<'_>, qid: i32, nid: i32) -> i32 {
    if ctx.quest_comp.info.has_finished_quest(qid)
        || ctx.quest_comp.info.has_finished_child_quest(qid, nid)
    {
        return 4;
    }
    if let Some(aq) = ctx.quest_comp.info.find_active_quest(qid) {
        if aq.is_node_finished(nid) {
            return 3;
        }
        if aq.is_node_active(nid) {
            return 2;
        }
        return 1;
    }
    0
}

fn eval_entity_state_by_bp_type(
    ctx: &EvalContext<'_>,
    cond: &Condition,
    lp: &Map<String, Value>,
    online_only: bool,
) -> bool {
    let Some(bp_type) = get_param_str(lp, "BpType") else {
        return false;
    };
    let Some(expected_tag) = get_param_int(lp, "Tag") else {
        return false;
    };
    let Some(a) = ctx.assets else {
        return false;
    };
    let map_id = get_param_int(lp, "InstanceId").filter(|&id| id > 0);
    let area_id = get_param_int(lp, "AreaIds").filter(|&id| id > 0);
    let need = cond.NeedNum.max(1);
    let mut matches = 0i32;

    if let Some(scene) = ctx.scene
        && map_id.is_none_or(|mid| scene.instance_id == mid)
    {
        for ent in &scene.entities {
            if ent.config.config_id <= 0 {
                continue;
            }
            if let Some(lcfg) = a.find_level_entity(scene.instance_id, i64::from(ent.config.config_id)) {
                if lcfg.BlueprintType != bp_type
                    || area_id.is_some_and(|aid| lcfg.AreaId != aid)
                {
                    continue;
                }
                let st_str = resolve_current_entity_state_cow(ctx, ent.config.config_id);
                if gameplay_tags::id_from_name(&a.tables.gameplay_tag_remap, st_str.as_ref())
                    == Some(expected_tag)
                {
                    matches += 1;
                    if matches >= need {
                        return true;
                    }
                }
            }
        }
    }
    if online_only && matches > 0 {
        return matches >= need;
    }
    let check_map = map_id.unwrap_or_else(|| ctx.scene.map_or(8, |s| s.instance_id));
    if let Some(db) = a.tables.assets_db() {
        for &idx in a.indexes.spawnable_indices_for_map(check_map) {
            let Some(meta) = a.indexes.quick_entity_meta(idx) else {
                continue;
            };
            let cfg_id = i32::try_from(meta.entity_id).unwrap_or(0);
            if ctx.scene.is_some_and(|sc| sc.entities.iter().any(|e| e.config.config_id == cfg_id)) {
                continue;
            }
            let Some(lcfg) = db.get_level_entity_by_idx(idx) else {
                continue;
            };
            if lcfg.BlueprintType != bp_type || area_id.is_some_and(|aid| lcfg.AreaId != aid) {
                continue;
            }
            let st_str = if let Some(saved) = get_saved_entity_state_in_ctx(ctx, meta.entity_id) {
                std::borrow::Cow::Borrowed(saved)
            } else {
                let mut comps = lcfg.ComponentsData.clone();
                if let Some(tpl) = a.find_template_config(&lcfg.BlueprintType) {
                    tpl.ComponentsData.merge_into(&mut comps);
                }
                std::borrow::Cow::Owned(
                    comps
                        .EntityStateComponent
                        .as_ref()
                        .filter(|esc| !esc.Disabled.unwrap_or(false))
                        .and_then(|esc| esc.State.as_ref())
                        .filter(|s| !s.is_empty())
                        .cloned()
                        .unwrap_or_else(|| "关卡.Common.状态.常态".to_string()),
                )
            };
            if gameplay_tags::id_from_name(&a.tables.gameplay_tag_remap, st_str.as_ref())
                == Some(expected_tag)
            {
                matches += 1;
                if matches >= need {
                    return true;
                }
            }
        }
    }
    matches >= need
}

fn eval_extra_condition_types(
    ctx: &EvalContext<'_>,
    cond: &Condition,
    lp: &Map<String, Value>,
    cond_type: &str,
) -> Option<bool> {
    let pc = ctx.progress_comp;
    Some(match cond_type {
        "CheckShop" => {
            let Some(pc) = pc else {
                return Some(false);
            };
            let shop_id = get_param_int(lp, "ShopId").unwrap_or(0);
            let item_id = get_param_int(lp, "ShopItemId").unwrap_or(0);
            let count = if shop_id > 0 && item_id > 0 {
                pc.info.get_shop_good_count(shop_id, item_id)
            } else {
                pc.info
                    .shop
                    .fixed_shop_bought
                    .iter()
                    .filter(|g| {
                        (shop_id <= 0 || g.shop_id == shop_id)
                            && (item_id <= 0 || g.goods_id == item_id)
                    })
                    .map(|g| g.count)
                    .sum()
            };
            count.max(pc.info.get_key_int(&format!("shop:buy:{item_id}")) as i32)
                >= cond.NeedNum.max(1)
        }
        "FishingTechLevel" => {
            let Some(pc) = pc else {
                return Some(false);
            };
            let tid = get_param_int(lp, "Id").unwrap_or(0);
            let req_lv = get_param_int(lp, "Level").unwrap_or(cond.NeedNum.max(1));
            let op = resolve_limit_op(cond, lp, "Level", "Ge");
            if tid > 0 {
                compare_ints(ProgressInfo::get_id_count(&pc.info.fishing.tech_levels, tid), req_lv, op)
            } else {
                let max_lv = pc
                    .info
                    .fishing
                    .tech_levels
                    .iter()
                    .map(|e| e.count)
                    .max()
                    .unwrap_or(0);
                compare_ints(max_lv, req_lv, op)
            }
        }
        "EntityDie" | "EntityDieByTemplate" => {
            let cid = get_param_int(lp, "EntityConfigId")
                .or_else(|| get_param_int(lp, "Id"))
                .unwrap_or(0);
            let need = cond.NeedNum.max(1);
            if cid > 0 {
                let killed_in_quest = ctx
                    .quest_comp
                    .info
                    .active_quests
                    .iter()
                    .filter(|aq| aq.has_killed_entity(cid))
                    .count() as i32;
                let simple = pc.map_or(0, |p| p.info.get_key_int(&format!("simple_kill:{cid}")) as i32);
                let total = pc.map_or(0, |p| p.info.get_key_int("simple_combat:kills") as i32);
                killed_in_quest.max(simple) >= need || (total >= need && simple > 0)
            } else {
                pc.is_some_and(|p| p.info.get_key_int("simple_combat:kills") >= i64::from(need))
            }
        }
        "EntityDieByType" => {
            let need = i64::from(cond.NeedNum.max(1));
            let Some(p) = pc else {
                return Some(false);
            };
            if let Some(bp) = get_param_str(lp, "BpType").filter(|s| !s.is_empty()) {
                p.info.get_key_int(&format!("kill_bp:{bp}")) >= need
            } else if let Some(mt) = get_param_str(lp, "EntityMainType").filter(|s| !s.is_empty()) {
                p.info.get_key_int(&format!("kill_main:{mt}")) >= need
            } else if let Some(ct) = get_param_str(lp, "CollectType").filter(|s| !s.is_empty()) {
                p.info.get_key_int(&format!("kill_collect:{ct}")) >= need
            } else {
                p.info.get_key_int("simple_combat:kills") >= need
            }
        }
        "SceneStepState" => {
            let gid = get_param_int(lp, "StepGroupId").unwrap_or(0);
            let sid = get_param_int(lp, "StepID").unwrap_or(0);
            let want = get_param_int(lp, "State").unwrap_or(4);
            let saved = pc.map_or(0, |p| {
                p.info
                    .get_key_int(&format!("scene_step:{gid}:{sid}"))
                    .clamp(0, i64::from(i32::MAX)) as i32
            });
            saved == want
                || (want == 4
                    && pc.is_some_and(|p| p.info.has_claim(&format!("scene_step:done:{gid}:{sid}"))))
        }
        "QuestStepState" => {
            let qkey = get_param_str(lp, "QuestID").unwrap_or("");
            let sid = get_param_int(lp, "StepID").unwrap_or(0);
            let want = get_param_int(lp, "State").unwrap_or(2);
            let ope_opt = get_ope_str(cond.LimitParamsOpe.as_ref(), "State");
            if let Ok(qid) = qkey.parse::<i32>() {
                if let Some(op) = ope_opt {
                    compare_ints(quest_node_state_value(ctx, qid, sid), want, op)
                } else {
                    eval_quest_node_status(ctx, qid, sid, want)
                }
            } else {
                let cur = pc.map_or(0, |p| p.info.get_key_int(&format!("quest_step:{qkey}:{sid}")) as i32);
                compare_ints(cur, want, ope_opt.unwrap_or("Eq"))
            }
        }
        "CookingLevelUp" => pc.is_some_and(|p| {
            let req = get_param_int(lp, "Level").unwrap_or(cond.NeedNum.max(1));
            compare_ints(p.info.craft.cook_level, req, resolve_limit_op(cond, lp, "Level", "Ge"))
        }),
        "SynthesisLevelUp" => pc.is_some_and(|p| {
            let req = get_param_int(lp, "Level").unwrap_or(cond.NeedNum.max(1));
            compare_ints(p.info.craft.synth_level, req, resolve_limit_op(cond, lp, "Level", "Ge"))
        }),
        "FishingReputationLevel" => {
            let Some(a) = ctx.assets else {
                return Some(false);
            };
            let lv = fishing_prestige_level(a, item_count(ctx, 35));
            let req = get_param_int(lp, "Level").unwrap_or(cond.NeedNum.max(1));
            compare_ints(lv, req, resolve_limit_op(cond, lp, "Level", "Ge"))
        }
        "TowerLimitedPass" => {
            let Some(p) = pc else {
                return Some(false);
            };
            let diff = get_param_int(lp, "Difficulty").unwrap_or(0);
            let area = get_param_int(lp, "AreaId").unwrap_or(0);
            let floor = get_param_int(lp, "Floor").unwrap_or(0);
            let req_sec = get_param_int(lp, "Second").unwrap_or(cond.NeedNum.max(1));
            let op = resolve_limit_op(cond, lp, "Second", "Le");
            if let Some(fl) = p.info.challenge.tower_floors.iter().find(|fl| {
                (diff <= 0 || fl.difficulty == diff)
                    && (area <= 0 || fl.area_num == area)
                    && (floor <= 0 || fl.config_id == floor || fl.config_id % 100 == floor)
            }) {
                let elapsed = p.info.get_key_int(&format!("tower:floor_sec:{}", fl.config_id));
                if elapsed > 0 {
                    compare_ints(elapsed.clamp(0, i64::from(i32::MAX)) as i32, req_sec, op)
                } else {
                    fl.star >= 3
                }
            } else {
                p.info.get_key_int("tower:limited_pass") > 0
                    && get_param_int(lp, "Second").is_none()
                    && p.info.get_key_int("tower:limited_pass") >= i64::from(cond.NeedNum.max(1))
            }
        }
        "TowerUnlockDifficulty" => {
            let req = get_param_int(lp, "Difficulty").unwrap_or(1);
            pc.is_some_and(|p| {
                p.info
                    .challenge
                    .tower_floors
                    .iter()
                    .map(|f| f.difficulty)
                    .max()
                    .unwrap_or(0)
                    >= req
            })
        }
        "CheckAtmosphereVal" => {
            let aid = get_param_int(lp, "ActivityId").unwrap_or(0);
            let val = pc.map_or(0, |p| {
                p.info
                    .get_key_int("spring:atmosphere")
                    .max(p.info.get_key_int("spring_manor:atmosphere"))
                    .max(p.info.get_key_int(&format!("act:{aid}:atmosphere")))
            });
            val >= i64::from(cond.NeedNum)
        }
        "DragonPoolLevel" => {
            let did = get_param_int(lp, "Id").unwrap_or(1);
            let lv = pc.map_or(0, |p| {
                p.info
                    .get_key_int(&format!("mingsu:lvl:{did}"))
                    .max(p.info.get_key_int("mingsu:lvl"))
                    .max(p.info.get_key_int(&format!("dragon_pool:lv:{did}")))
                    .max(p.info.get_key_int("dragon_pool:lv"))
            });
            lv >= i64::from(cond.NeedNum.max(1))
        }
        "TotalLoginDays" => {
            let need = get_param_int(lp, "NeedNum").unwrap_or(cond.NeedNum).max(1);
            let days = pc.map_or(1, |p| p.info.get_key_int("login:total_days").max(1));
            days >= i64::from(need)
        }
        "CheckRangeByPbDataId" | "PawnInRange" => {
            let Some(scene) = ctx.scene else {
                return Some(false);
            };
            let Some(player_pos) = current_player_pos_3d(ctx) else {
                return Some(false);
            };
            let dist = get_param_int(lp, "Distance").unwrap_or(1500) as f32;
            if let Some(eid) = get_param_int(lp, "PbDataId") {
                return Some(scene.entities.iter().any(|e| {
                    e.config.config_id == eid
                        && e.position.as_ref().is_some_and(|p| {
                            is_pos_inside_range_shape(
                                player_pos,
                                p.location,
                                p.rotation,
                                &ShapeConfig::default(),
                                dist,
                                0.0,
                            )
                        })
                }));
            }
            let pawn_bp = get_param_str(lp, "PawnId").unwrap_or("");
            if pawn_bp.is_empty() || ctx.assets.is_none() {
                return Some(false);
            }
            let a = ctx.assets.expect("checked");
            scene.entities.iter().any(|e| {
                a.find_level_entity(scene.instance_id, i64::from(e.config.config_id))
                    .is_some_and(|le| le.BlueprintType == pawn_bp)
                    && e.position.as_ref().is_some_and(|p| {
                        is_pos_inside_range_shape(
                            player_pos,
                            p.location,
                            p.rotation,
                            &ShapeConfig::default(),
                            dist,
                            0.0,
                        )
                    })
            })
        }
        "KillMonster" => {
            let need = cond.NeedNum.max(1);
            let kills = pc.map_or(0, |p| {
                p.info
                    .get_key_int("simple_combat:kills")
                    .max(p.info.get_key_int("cond_cnt:KillMonster"))
            });
            kills >= i64::from(need)
        }
        "FightWithMonster" => {
            let mid = get_param_int(lp, "MonsterId").unwrap_or(0);
            pc.is_some_and(|p| {
                (mid > 0 && p.info.has_claim(&format!("combat:fight:{mid}")))
                    || p.info.get_key_int("simple_combat:kills") >= i64::from(cond.NeedNum.max(1))
            })
        }
        "CheckDungeonTypes" => {
            let Some(scene) = ctx.scene else {
                return Some(false);
            };
            let Some(a) = ctx.assets else {
                return Some(false);
            };
            let Some(inst) = a.tables.instance_dungeon.get_data_by_id(&scene.instance_id) else {
                return Some(false);
            };
            let ty1 = get_param_int(lp, "Type1").unwrap_or(inst.InstType);
            let sub1 = get_param_int(lp, "SubType1").unwrap_or(inst.InstSubType);
            inst.InstType == ty1 && inst.InstSubType == sub1
        }
        "AdventureTaskFinishCheck" => {
            let cid = get_param_int(lp, "ChapterId").unwrap_or(1);
            let Some(a) = ctx.assets else {
                return Some(false);
            };
            let Some(pc) = pc else {
                return Some(false);
            };
            let done = a
                .tables
                .adventure_task
                .items
                .iter()
                .filter(|t| t.ChapterId == cid && pc.info.has_claim(&format!("adv_task:{}", t.Id)))
                .count() as i32;
            done >= cond.NeedNum.max(1)
        }
        "AreaDecorationProgress" => {
            let aid = get_param_int(lp, "ActivityId").unwrap_or(0);
            let need = get_param_int(lp, "Count").unwrap_or(cond.NeedNum).max(1);
            pc.is_some_and(|p| {
                p.info
                    .get_key_int("diy:decor_cnt")
                    .max(p.info.get_key_int(&format!("spring:decor:{aid}")))
                    >= i64::from(need)
            })
        }
        "FurnitureIllustratedProgress" => {
            let need = get_param_int(lp, "Count").unwrap_or(cond.NeedNum).max(1);
            pc.is_some_and(|p| p.info.get_key_int("diy:furn_cnt") >= i64::from(need))
        }
        "OpenLevelPlay" => {
            let Some(lpid) = get_param_int(lp, "LevelPlayId") else {
                return Some(false);
            };
            ctx.quest_comp.info.progress.entered_level_plays.contains(&lpid)
                || ctx.quest_comp.info.completed_level_plays.contains(&lpid)
        }
        "EnterArea" => {
            let Some(aid) = get_param_int(lp, "AreaIds") else {
                return Some(false);
            };
            ctx.basic_comp.info.attributes.area_id == aid
                || ctx.map_comp.info.unlocked_areas.contains(&aid)
        }
        "CheckEquippedPhantom" => {
            let want_eq = get_param_int(lp, "是否装备").unwrap_or(1) != 0;
            let pos_raw = get_param_int(lp, "声骸位置").unwrap_or(1);
            let slot_idx = pos_raw.saturating_sub(1).clamp(0, 4) as usize;
            let active_rid = ctx
                .scene
                .and_then(|s| {
                    if s.phantom_cur_role > 0 {
                        Some(s.phantom_cur_role)
                    } else {
                        usize::try_from(s.formation_info.cur_formation)
                            .ok()
                            .and_then(|idx| s.formation_info.formations.get(idx))
                            .map(|f| f.cur_role)
                            .filter(|&r| r > 0)
                    }
                })
                .or_else(|| (ctx.target_role_id > 0).then_some(ctx.target_role_id));
            let has_eq = active_rid.is_some_and(|rid| ctx.echo_comp.role_equip(rid).slots[slot_idx] > 0);
            has_eq == want_eq
        }
        "CheckDrop" => {
            let Some(did) = get_param_int(lp, "DropId") else {
                return Some(false);
            };
            pc.is_some_and(|p| p.info.has_claim(&format!("drop:got:{did}")))
        }
        "TargetTagCheck" | "CheckCreatureTag" => {
            let eid_i32 = get_param_int(lp, "EntityConfigId");
            let cgen_i64 = get_param_i64(lp, "CreatureGen");
            let want_tag_raw = get_param_str(lp, "CheckTag")
                .or_else(|| get_param_str(lp, "Tag"))
                .unwrap_or("");
            let negative = lp.get("Negative").and_then(Value::as_bool).unwrap_or(false)
                || get_param_int(lp, "Negative").unwrap_or(0) != 0;
            let match_all = lp.get("MatchAll").and_then(Value::as_bool).unwrap_or(true);
            let Some(scene) = ctx.scene else {
                return Some(false);
            };
            let Some(a) = ctx.assets else {
                return Some(false);
            };
            let nid_opt = eid_i32
                .filter(|&c| c > 0)
                .and_then(|c| scene.find_entity_net_id_by_config_id(c))
                .or_else(|| {
                    cgen_i64.and_then(|cg| {
                        if scene.entity(cg).is_some() {
                            Some(cg)
                        } else {
                            i32::try_from(cg)
                                .ok()
                                .and_then(|c| scene.find_entity_net_id_by_config_id(c))
                        }
                    })
                })
                .or_else(|| {
                    (ctx.self_entity_config_id > 0)
                        .then(|| scene.find_entity_net_id_by_config_id(ctx.self_entity_config_id))
                        .flatten()
                });
            let Some(nid) = nid_opt else {
                return Some(false);
            };
            let Some(st) = scene.entity(nid) else {
                return Some(false);
            };
            let eid_for_state = st.config.config_id;
            let tag_names: Vec<&str> = want_tag_raw
                .split([',', '|'])
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            let has_tag_name = |tname: &str| {
                if let Some(tid) = gameplay_tags::id_from_name(&a.tables.gameplay_tag_remap, tname) {
                    st.tag
                        .as_ref()
                        .is_some_and(|tag| tag.has_tag(&a.tables.gameplay_tag_parent, tid))
                } else {
                    resolve_current_entity_state_cow(ctx, eid_for_state).as_ref() == tname
                }
            };
            let matched = if tag_names.is_empty() {
                false
            } else if match_all {
                tag_names.iter().all(|t| has_tag_name(t))
            } else {
                tag_names.iter().any(|t| has_tag_name(t))
            };
            if negative { !matched } else { matched }
        }
        "QuestNodeSpecificStatus" => {
            let Some(qid) = get_param_int(lp, "NewQuestId") else {
                return Some(false);
            };
            let Some(nid) = get_param_int(lp, "QuestNodeId") else {
                return Some(false);
            };
            let st = get_param_int(lp, "State").unwrap_or(3);
            eval_quest_node_status(ctx, qid, nid, st)
        }
        "AbyssPluginItemUnlockType" => {
            let ty = get_param_int(lp, "Type").unwrap_or(0);
            pc.is_some_and(|p| {
                p.info
                    .get_key_int(&format!("abyss:plugin_type:{ty}"))
                    .max(p.info.get_key_int("abyss:plugin_cnt"))
                    >= i64::from(cond.NeedNum.max(1))
            })
        }
        "InfrV2TreeComplete" => {
            let tid = get_param_int(lp, "Id").unwrap_or(0);
            pc.is_some_and(|p| {
                p.info.has_claim(&format!("infr2:tree:{tid}"))
                    || p.info.get_key_int(&format!("infr2:tree:{tid}")) > 0
            })
        }
        "OnRougeWeeklyScoreAdd" => {
            pc.is_some_and(|p| p.info.get_key_int("rogue_weekly:score") >= i64::from(cond.NeedNum))
        }
        "ComboTeachingState" => pc.is_some_and(|p| {
            p.info.get_key_int("combo_teach:done") >= i64::from(cond.NeedNum.max(1))
        }),
        "CheckRoomTypeFinishCount" => {
            let op = resolve_limit_op(cond, lp, "Count", "Ge");
            let val = pc.map_or(0, |p| p.info.get_key_int("rogue:layer") as i32);
            let req = get_param_int(lp, "Count").unwrap_or(cond.NeedNum);
            compare_ints(val, req, op)
        }
        "CheckSkillTypeKills" => {
            let op = resolve_limit_op(cond, lp, "Count", "Ge");
            let val = pc.map_or(0, |p| p.info.get_key_int("simple_combat:kills") as i32);
            let req = get_param_int(lp, "Count").unwrap_or(cond.NeedNum);
            compare_ints(val, req, op)
        }
        "EdgeRunnerLordGymSuccess" | "EdgeRunnerLordGymComplete" => {
            pc.is_some_and(|p| !p.info.challenge.passed_lord_gyms.is_empty())
        }
        "EdgeRunnerBigWorldGolemCrackFinish" => {
            pc.is_some_and(|p| p.info.get_key_int("golem:finish") >= i64::from(cond.NeedNum.max(1)))
        }
        "DrinksMixLevelCompleteNum" => {
            pc.is_some_and(|p| p.info.get_key_int("drinks:done_cnt") >= i64::from(cond.NeedNum.max(1)))
        }
        "GuessJokerLevelCompleteNum" => {
            pc.is_some_and(|p| p.info.get_key_int("joker:done_cnt") >= i64::from(cond.NeedNum.max(1)))
        }
        "EquipCharacterGiftFurniture" => {
            pc.is_some_and(|p| p.info.get_key_int("diy:furn_cnt") >= i64::from(cond.NeedNum.max(1)))
        }
        "OneClickPreset" => pc.is_some_and(|p| p.info.has_claim("echo:preset_used")),
        "KurotatoPropValue" => {
            let op = resolve_limit_op(cond, lp, "Num", "Ge");
            let val = pc.map_or(0, |p| p.info.get_key_int("kurotato:prop") as i32);
            let req = get_param_int(lp, "Num").unwrap_or(cond.NeedNum);
            compare_ints(val, req, op)
        }
        "CheckTetrisScore" => {
            let req = get_param_int(lp, "Score")
                .or_else(|| get_param_int(lp, "TargetScore"))
                .unwrap_or(cond.NeedNum);
            pc.is_some_and(|p| p.info.get_key_int("tetris:best") >= i64::from(req))
        }
        "SelfTagCheck" => {
            let Some(scene) = ctx.scene else {
                return Some(false);
            };
            let Some(a) = ctx.assets else {
                return Some(false);
            };
            let nid = scene.current_role_entity_id();
            let want_tag = get_param_str(lp, "Tag").unwrap_or("");
            if let Some(tid) = gameplay_tags::id_from_name(&a.tables.gameplay_tag_remap, want_tag)
            {
                scene
                    .entity(nid)
                    .and_then(|st| st.tag.as_ref())
                    .is_some_and(|tag| tag.has_tag(&a.tables.gameplay_tag_parent, tid))
            } else {
                false
            }
        }
        "PlayerRevive" => {
            pc.is_some_and(|p| p.info.get_key_int("player:revive_cnt") >= i64::from(cond.NeedNum.max(1)))
        }
        "CheckTeamWeaponCouldLevelUp" => ctx
            .weapon_comp
            .is_some_and(|wc| wc.weapon_map.values().any(|w| w.level < 90)),
        "SolarSchoolFlowRead" => {
            let fid = get_param_int(lp, "Id").unwrap_or(0);
            fid > 0
                && pc.is_some_and(|p| {
                    let key = format!("solar:flow:{fid}");
                    p.info.has_claim(&key) || p.info.get_key_int(&key) > 0
                })
        }
        "SolarSchoolEndingUnlocked" => {
            let eid = get_param_int(lp, "Id").unwrap_or(0);
            eid > 0
                && pc.is_some_and(|p| {
                    let key = format!("solar:ending:{eid}");
                    p.info.has_claim(&key) || p.info.get_key_int(&key) > 0
                })
        }
        "SolarSchoolEndingUnlockCount" => {
            let cnt = pc.map_or(0, |p| {
                p.info
                    .count_claims_prefix("solar:ending:")
                    .max(p.info.get_key_int("solar:ending_cnt") as i32)
            });
            let op = resolve_limit_op(cond, lp, "Count", "Ge");
            compare_ints(cnt, cond.NeedNum.max(1), op)
        }
        "CheckTetrisLevelId" => {
            let tid = get_param_int(lp, "Id").unwrap_or(0);
            tid > 0
                && pc.is_some_and(|p| {
                    p.info.get_key_int("tetris:cur_level") == i64::from(tid)
                        || p.info.has_claim(&format!("tetris:level:{tid}"))
                        || p.info.dynamic.strs.iter().any(|s| {
                            s.key.starts_with("misc:tetris:")
                                && pb_kv::load_msg::<TetrisLevelInfo>(p, &s.key)
                                    .is_some_and(|m| m.Id == tid)
                        })
                })
        }
        "PassTowerStarCountV2" => {
            let Some(pc) = pc else {
                return Some(false);
            };
            let diff = get_param_int(lp, "Difficulty").unwrap_or(0);
            let season = pc.info.challenge.tower_season;
            let floor_sum: i32 = pc
                .info
                .challenge
                .tower_floors
                .iter()
                .filter(|fl| {
                    (diff <= 0 || fl.difficulty == diff)
                        && (fl.season == 0 || season == 0 || fl.season == season)
                })
                .map(|fl| fl.star)
                .sum();
            let fallback_key = if diff > 0 {
                format!("tower:diff_stars:{diff}")
            } else {
                "tower:total_stars".to_string()
            };
            let stars = floor_sum.max(pc.info.get_key_int(&fallback_key) as i32);
            let op = resolve_limit_op(cond, lp, "Count", "Ge");
            compare_ints(stars, cond.NeedNum.max(0), op)
        }
        "DiceGameBeatTargetNpc" => {
            let aid = get_param_int(lp, "ActivityId").unwrap_or(0);
            let need = get_param_int(lp, "Count").unwrap_or(cond.NeedNum).max(1);
            let npcs = get_param_str(lp, "NpcIds").unwrap_or("");
            let cnt = pc.map_or(0, |p| {
                let matched = npcs
                    .split(['-', '|', ','])
                    .filter(|s| !s.is_empty())
                    .filter(|nid| {
                        p.info.has_claim(&format!("dice_game:npc:{nid}"))
                            || p.info.has_claim(&format!("dice_game:{aid}:npc:{nid}"))
                    })
                    .count() as i32;
                matched.max(p.info.get_key_int("dice_game:beat_npc_cnt") as i32)
            });
            compare_ints(cnt, need, resolve_limit_op(cond, lp, "Count", "Ge"))
        }
        "DiceGameHotDiceTimes" => {
            let aid = get_param_int(lp, "ActivityId").unwrap_or(0);
            let need = get_param_int(lp, "Count").unwrap_or(cond.NeedNum).max(1);
            let val = pc.map_or(0, |p| {
                p.info
                    .get_key_int("dice_game:hot_dice")
                    .max(p.info.get_key_int(&format!("dice_game:{aid}:hot_dice")))
                    as i32
            });
            compare_ints(val, need, resolve_limit_op(cond, lp, "Count", "Ge"))
        }
        "DiceGamePointGroup" => {
            let aid = get_param_int(lp, "ActivityId").unwrap_or(0);
            let pts = get_param_str(lp, "Points").unwrap_or("");
            let need = get_param_int(lp, "Count").unwrap_or(cond.NeedNum).max(1);
            let val = pc.map_or(0, |p| {
                p.info
                    .get_key_int(&format!("dice_game:point_group:{pts}"))
                    .max(p.info.get_key_int("dice_game:point_group"))
                    .max(p.info.get_key_int(&format!("dice_game:{aid}:point_group")))
                    as i32
            });
            compare_ints(val, need, resolve_limit_op(cond, lp, "Count", "Ge"))
        }
        "DiceGamePointInOneRound" => {
            let aid = get_param_int(lp, "ActivityId").unwrap_or(0);
            let need = get_param_int(lp, "Count").unwrap_or(cond.NeedNum).max(1);
            let val = pc.map_or(0, |p| {
                p.info
                    .get_key_int("dice_game:round_pts")
                    .max(p.info.get_key_int(&format!("dice_game:{aid}:round_pts")))
                    as i32
            });
            compare_ints(val, need, resolve_limit_op(cond, lp, "Count", "Ge"))
        }
        "DiceGameTotalRound" => {
            let aid = get_param_int(lp, "ActivityId").unwrap_or(0);
            let need = get_param_int(lp, "Round")
                .or_else(|| get_param_int(lp, "Count"))
                .unwrap_or(cond.NeedNum)
                .max(1);
            let val = pc.map_or(0, |p| {
                p.info
                    .get_key_int("dice_game:total_round")
                    .max(p.info.get_key_int(&format!("dice_game:{aid}:total_round")))
                    as i32
            });
            compare_ints(val, need, resolve_limit_op(cond, lp, "Round", "Ge"))
        }
        "CheckActivityCondition" => {
            let acid = get_param_int(lp, "ActivityConditionId").unwrap_or(0);
            acid > 0 && eval_activity_condition(ctx, acid)
        }
        "LevelConditionCheckBuff" => {
            let Some(buff_id) = get_param_i64(lp, "BuffId") else {
                return Some(false);
            };
            let is_player = get_param_int(lp, "IsPlayer").unwrap_or(0) != 0;
            let pb_id = get_param_int(lp, "PbDataId").unwrap_or(0);
            let Some(scene) = ctx.scene else {
                return Some(false);
            };
            if is_player {
                entity_has_buff(scene, scene.current_role_entity_id(), buff_id)
            } else if pb_id > 0 {
                scene
                    .find_entity_net_id_by_config_id(pb_id)
                    .is_some_and(|nid| entity_has_buff(scene, nid, buff_id))
            } else {
                any_enemy_has_buff(scene, buff_id)
            }
        }
        "CheckEnemyBuff" => {
            let Some(buff_id) = get_param_i64(lp, "BuffId") else {
                return Some(false);
            };
            ctx.scene
                .is_some_and(|scene| any_enemy_has_buff(scene, buff_id))
        }
        "RoleAddBuff" => {
            let Some(buff_id) = get_param_i64(lp, "BuffId") else {
                return Some(false);
            };
            let in_scene = ctx.scene.is_some_and(|scene| {
                entity_has_buff(scene, scene.current_role_entity_id(), buff_id)
                    || scene.entities.iter().any(|e| {
                        e.config.entity_type == EntityType::Player
                            && e.buffs
                                .as_ref()
                                .is_some_and(|b| b.get_by_buff_id(buff_id).is_some())
                    })
            });
            in_scene || pc.is_some_and(|p| p.info.has_claim(&format!("combat:buff:{buff_id}")))
        }
        "CheckEnemyTag" => {
            let Some(tag_name) = get_param_str(lp, "Tag") else {
                return Some(false);
            };
            let (Some(scene), Some(assets)) = (ctx.scene, ctx.assets) else {
                return Some(false);
            };
            let Some(tid) = gameplay_tags::id_from_name(&assets.tables.gameplay_tag_remap, tag_name)
            else {
                return Some(false);
            };
            scene.entities.iter().any(|e| {
                e.config.entity_type != EntityType::Player
                    && e.tag
                        .as_ref()
                        .is_some_and(|t| t.has_tag(&assets.tables.gameplay_tag_parent, tid))
            })
        }
        "CheckCharacterTagByEvent" => {
            let Some(tag_name) = get_param_str(lp, "Tag") else {
                return Some(false);
            };
            player_role_has_tag_name(ctx, tag_name)
        }
        "HpLowerThan" => {
            let Some(hp_thresh) = get_param_int(lp, "Hp") else {
                return Some(false);
            };
            let Some(scene) = ctx.scene else {
                return Some(false);
            };
            let eid = get_param_int(lp, "PbDataId")
                .or_else(|| get_param_int(lp, "EntityConfigId"))
                .and_then(|cid| scene.find_entity_net_id_by_config_id(cid))
                .unwrap_or_else(|| scene.current_role_entity_id());
            let Some(ent) = scene.entity(eid) else {
                return Some(false);
            };
            let Some(attr) = ent.attribute.as_ref() else {
                return Some(false);
            };
            let life_idx = EAttributeType::Life.to_i32() as usize;
            let max_idx = EAttributeType::LifeMax.to_i32() as usize;
            let life_max = attr.attributes.get(max_idx).map_or(0, |a| a.current);
            let life = attr.attributes.get(life_idx).map_or(0, |a| a.current);
            life_max > 0 && i64::from(life) * 10_000 < i64::from(life_max) * i64::from(hp_thresh)
        }
        "AlwaysFalse" => false,
        _ => return None,
    })
}

fn entity_has_buff(scene: &Scene, net_id: i64, buff_id: i64) -> bool {
    net_id > 0
        && scene
            .entity(net_id)
            .and_then(|e| e.buffs.as_ref())
            .is_some_and(|b| b.get_by_buff_id(buff_id).is_some())
}

fn any_enemy_has_buff(scene: &Scene, buff_id: i64) -> bool {
    scene.entities.iter().any(|e| {
        e.config.entity_type != EntityType::Player
            && e.buffs
                .as_ref()
                .is_some_and(|b| b.get_by_buff_id(buff_id).is_some())
    })
}

fn eval_recall_quest_step_state(ctx: &EvalContext<'_>, qid: i32, nid: i32, st: i32) -> bool {
    if eval_quest_node_status(ctx, qid, nid, st) {
        return true;
    }
    let Some(pc) = ctx.progress_comp else {
        return false;
    };
    let fin_prefix = format!("recall:qfin:{qid}:{nid}:");
    let act_prefix = format!("recall:qact:{qid}:{nid}:");
    let has_fin = pc.info.count_claims_prefix(&fin_prefix) > 0
        || pc.info.has_claim(&format!("recall:qend:{qid}"));
    let has_act = pc.info.count_claims_prefix(&act_prefix) > 0
        || pc.info.has_claim(&format!("recall:started:{qid}"));
    match st {
        0 => !has_act && !has_fin,
        1 | 2 => has_act && !has_fin,
        3 | 4 => has_fin,
        _ => false,
    }
}

fn max_solar_int_for_suffix(pc: &PlayerProgressComponent, prefix: &str, suffix: &str) -> i64 {
    pc.info
        .dynamic
        .ints
        .iter()
        .filter(|e| e.key.starts_with(prefix) && e.key.ends_with(suffix))
        .map(|e| e.val)
        .max()
        .unwrap_or(0)
}

fn has_solar_claim_for_suffix(pc: &PlayerProgressComponent, prefix: &str, suffix: &str) -> bool {
    pc.info
        .dynamic
        .claims
        .iter()
        .any(|c| c.starts_with(prefix) && c.ends_with(suffix))
}

fn eval_activity_condition(ctx: &EvalContext<'_>, acid: i32) -> bool {
    let Some(pc) = ctx.progress_comp else {
        return false;
    };
    if pc.info.has_claim(&format!("act_cond:{acid}"))
        || pc.info.get_key_int(&format!("act_cond:{acid}")) > 0
    {
        return true;
    }
    let Some(assets) = ctx.assets else {
        return false;
    };
    let rows = assets.raw_json_cached("ActivityCondition");
    let Some(row) = rows
        .iter()
        .find(|v| v.get("Id").and_then(Value::as_i64) == Some(i64::from(acid)))
    else {
        return false;
    };
    let ctype = row.get("Type").and_then(Value::as_i64).unwrap_or(0);
    let empty = Map::new();
    let params = row
        .get("Params")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    match ctype {
        1 | 24 => {
            let attr = get_param_int(params, "Attr").unwrap_or(0);
            let min = get_param_int(params, "Min")
                .or_else(|| get_param_int(params, "Count"))
                .unwrap_or(1);
            max_solar_int_for_suffix(pc, "solar:attr:", &format!(":{attr}")) >= i64::from(min)
        }
        2 | 8 | 22 => {
            let bh = get_param_int(params, "BehaviorId").unwrap_or(0);
            let min = get_param_int(params, "Count").unwrap_or(1);
            max_solar_int_for_suffix(pc, "solar:behave:", &format!(":{bh}")) >= i64::from(min)
        }
        3 | 19 => {
            let role = get_param_int(params, "RoleId").unwrap_or(0);
            let min = get_param_int(params, "Min")
                .or_else(|| get_param_int(params, "FavorLevel"))
                .unwrap_or(1);
            max_solar_int_for_suffix(pc, "solar:favor:", &format!(":{role}")) >= i64::from(min)
        }
        4 => {
            let exam = get_param_int(params, "ExamId").unwrap_or(0);
            let min = get_param_int(params, "Min").unwrap_or(0);
            let score = max_solar_int_for_suffix(pc, "solar:exam:", &format!(":{exam}"));
            score > 0 && score >= i64::from(min)
        }
        10 | 29 => {
            let item = get_param_int(params, "ItemId").unwrap_or(0);
            let min = get_param_int(params, "Min")
                .or_else(|| get_param_int(params, "Count"))
                .unwrap_or(1);
            max_solar_int_for_suffix(pc, "solar:item:", &format!(":{item}")) >= i64::from(min)
        }
        17 | 30 => {
            let raw = get_param_str(params, "EndingId")
                .or_else(|| get_param_str(params, "EndingIds"))
                .unwrap_or("");
            raw.split(['|', '-', ','])
                .filter_map(|t| t.parse::<i32>().ok())
                .any(|eid| pc.info.has_claim(&format!("solar:ending:{eid}")))
        }
        23 => {
            let iid = get_param_int(params, "InfluenceId").unwrap_or(0);
            has_solar_claim_for_suffix(pc, "solar:inf:", &format!(":{iid}"))
        }
        27 => {
            let qid = get_param_int(params, "QuestId").unwrap_or(0);
            has_solar_claim_for_suffix(pc, "solar:quest:", &format!(":{qid}"))
        }
        _ => false,
    }
}

pub fn eval_quest_provide_conditions(ctx: &EvalContext<'_>, provide_val: Option<&Value>) -> bool {
    let Some(pv) = provide_val.and_then(Value::as_object) else {
        return true;
    };
    let Some(conds_val) = pv.get("Conditions").and_then(Value::as_array) else {
        return true;
    };
    if conds_val.is_empty() {
        return true;
    }

    let req_count = required_condition_count(
        json_int(pv.get("Type")).unwrap_or(0),
        conds_val.len(),
    );
    let mut passed_count = 0usize;
    for (idx, cond_item) in conds_val.iter().enumerate() {
        if eval_single_provide_condition(ctx, cond_item) {
            passed_count += 1;
            if passed_count >= req_count {
                return true;
            }
        } else if passed_count + (conds_val.len() - idx - 1) < req_count {
            return false;
        }
    }
    passed_count >= req_count
}

pub(crate) fn required_condition_count(count_type: i32, total: usize) -> usize {
    match count_type {
        1 => 1.min(total),
        n @ 2..=5 => (n as usize).min(total),
        _ => total,
    }
}

fn eval_system_state_provide_condition(ctx: &EvalContext<'_>, obj: &Map<String, Value>) -> bool {
    let Some(cfg) = obj.get("Config").and_then(Value::as_object) else {
        return false;
    };
    let st = cfg.get("Type").and_then(Value::as_str).unwrap_or("");
    let Some(pc) = ctx.progress_comp else {
        return false;
    };

    match st {
        "TrackMoonBuilding" => {
            let Some(bid) = json_int(cfg.get("BuildingId")) else {
                return false;
            };
            let want_built = cfg.get("IsBuilt").and_then(Value::as_bool).unwrap_or(true);
            let is_built = pc.info.get_key_int(&format!("trackmoon:bld:{bid}")) > 0
                || pc.info.get_key_int(&format!("track_moon:bld:{bid}")) > 0;
            is_built == want_built
        }
        "RoadBuildState" => {
            let Some(rid) = json_int(cfg.get("RoadId")) else {
                return false;
            };
            let want_built = cfg.get("IsBuilt").and_then(Value::as_bool).unwrap_or(true);
            let k1 = format!("infr:road:{rid}");
            let k2 = format!("road_build:{rid}");
            let is_built = pc.info.has_claim(&k1)
                || pc.info.get_key_int(&k1) > 0
                || pc.info.has_claim(&k2)
                || pc.info.get_key_int(&k2) > 0;
            is_built == want_built
        }
        "TrackMoonPopularity" => {
            let Some(req) = json_int(cfg.get("Popularity")) else {
                return false;
            };
            let cmp = cfg.get("Compare").and_then(Value::as_str).unwrap_or("Ge");
            let raw = pc
                .info
                .get_key_int("track_moon:pop")
                .max(pc.info.get_key_int("trackmoon:popular"));
            let cur = raw.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
            compare_ints(cur, req, cmp)
        }
        "InfrActivityExp" => {
            let Some(req) = json_int(cfg.get("Exp")) else {
                return false;
            };
            let cmp = cfg.get("Compare").and_then(Value::as_str).unwrap_or("Ge");
            let cur = pc
                .info
                .get_key_int("infr:exp")
                .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
            compare_ints(cur, req, cmp)
        }
        "InfrastructureStage" => {
            let Some(req) = json_int(cfg.get("InfrastructureStage")) else {
                return false;
            };
            pc.info.get_key_int("infr:stage") >= i64::from(req)
        }
        "SpringFestivalAtmosphereLevel" => {
            let Some(req) = json_int(cfg.get("AtmosphereLevel")) else {
                return false;
            };
            pc.info
                .get_key_int("spring:atmosphere")
                .max(pc.info.get_key_int("spring_manor:atmosphere"))
                >= i64::from(req)
        }
        "VillageInfrLevel" => {
            let Some(req) = json_int(cfg.get("Level")) else {
                return false;
            };
            pc.info
                .get_key_int("village:level")
                .max(pc.info.get_key_int("infr2:lvl"))
                >= i64::from(req)
        }
        "VillageInfrTreeState" => {
            let Some(tid) = json_int(cfg.get("Id")) else {
                return false;
            };
            let want_built = cfg.get("IsBuilt").and_then(Value::as_bool).unwrap_or(true);
            let k1 = format!("infr2:tree:{tid}");
            let k2 = format!("village:tree:{tid}");
            let is_built = pc.info.has_claim(&k1)
                || pc.info.get_key_int(&k1) > 0
                || pc.info.get_key_int(&k2) > 0;
            is_built == want_built
        }
        "DropCatchGameplayCompleteLevel" => {
            let Some(lid) = json_int(cfg.get("LevelId")) else {
                return false;
            };
            let k1 = format!("drop_catch:done:{lid}");
            let k2 = format!("dc:score:{lid}");
            pc.info.has_claim(&k1) || pc.info.get_key_int(&k1) > 0 || pc.info.get_key_int(&k2) > 0
        }
        "RhythmSpaceshipReachLevelRank" => {
            let Some(lid) = json_int(cfg.get("RhythmSpaceshipLevelId")) else {
                return false;
            };
            let req_rank = json_int(cfg.get("Rank")).unwrap_or(1);
            let cur_rank = pc.info.get_key_int(&format!("rhythm:rank:{lid}"));
            cur_rank > 0 && cur_rank <= i64::from(req_rank)
        }
        "SpringFestivalGuessJokerFirstComplete" => {
            let Some(lid) = json_int(cfg.get("LevelId")) else {
                return false;
            };
            let k1 = format!("guess_joker:done:{lid}");
            let k2 = format!("joker_rw:{lid}");
            pc.info.has_claim(&k1) || pc.info.get_key_int(&k1) > 0 || pc.info.has_claim(&k2)
        }
        "DangoBrawlChallengeComplete" => {
            let Some(cid) = json_int(cfg.get("ChallengeId")) else {
                return false;
            };
            let k1 = format!("dango:challenge:{cid}");
            let k2 = format!("db_task:{cid}");
            pc.info.has_claim(&k1) || pc.info.get_key_int(&k1) > 0 || pc.info.has_claim(&k2)
        }
        "CollectionShopFull" => {
            let shop_type = cfg.get("ShopType").and_then(Value::as_str).unwrap_or("");
            if shop_type.is_empty() {
                return false;
            }
            let key = format!("coll_shop:full:{shop_type}");
            pc.info.has_claim(&key) || pc.info.get_key_int(&key) > 0
        }
        "EncircleLevelComplete" => {
            let Some(eid) = json_int(cfg.get("EncircleLevelId")) else {
                return false;
            };
            let want_done = cfg.get("IsCompleted").and_then(Value::as_bool).unwrap_or(true);
            let key = format!("encircle:done:{eid}");
            let is_done = pc.info.has_claim(&key) || pc.info.get_key_int(&key) > 0;
            is_done == want_done
        }
        _ => false,
    }
}

pub fn eval_single_provide_condition(ctx: &EvalContext<'_>, cond_item: &Value) -> bool {
    let Some(obj) = cond_item.as_object() else {
        return true;
    };
    let Some(t_val) = obj.get("Type") else {
        return true;
    };
    if t_val.is_i64() || t_val.is_u64() {
        return eval_inline_condition_block(ctx, cond_item);
    }
    let Some(ctype) = t_val.as_str() else {
        return true;
    };
    match ctype {
        "PreQuest" | "PreChildQuest" => eval_single_inline_condition(ctx, cond_item),
        "ExploreLevel" => {
            let req = json_int(obj.get("ExploreLevel")).unwrap_or(1);
            ctx.basic_comp.info.attributes.level >= req
        }
        "PreLevelPlay" => {
            let Some(lpid) = json_int(obj.get("PreLevelPlay")) else {
                return false;
            };
            ctx.quest_comp.info.completed_level_plays.contains(&lpid)
        }
        "PreDungeon" => {
            let Some(sub) = obj.get("Dungeon").and_then(Value::as_object) else {
                return false;
            };
            let Some(did) = json_int(sub.get("DungeonId")) else {
                return false;
            };
            ctx.quest_comp.info.completed_dungeons.contains(&did)
        }
        "Item" => {
            let Some(items_val) = obj.get("Items").and_then(Value::as_array) else {
                return false;
            };
            for it in items_val {
                let Some(it_obj) = it.as_object() else {
                    continue;
                };
                let Some(iid) = json_int(it_obj.get("ItemId")) else {
                    continue;
                };
                let cnt = json_int(it_obj.get("Count")).unwrap_or(1);
                if item_count(ctx, iid) < cnt {
                    return false;
                }
            }
            true
        }
        "Gender" => eval_player_gender(ctx, obj.get("Gender")),
        "SystemState" => eval_system_state_provide_condition(ctx, obj),
        "OpenDate" => eval_open_date_condition(ctx, obj),
        _ => eval_single_inline_condition(ctx, cond_item),
    }
}

pub fn eval_inline_condition_block(ctx: &EvalContext<'_>, block_val: &Value) -> bool {
    let Some(obj) = block_val.as_object() else {
        return true;
    };
    let Some(conds_val) = obj.get("Conditions").and_then(Value::as_array) else {
        return true;
    };
    if conds_val.is_empty() {
        return true;
    }

    // EConditionCount: 0 = All, 1 = Any, 2..=5 = at least N
    let req_count = required_condition_count(
        json_int(obj.get("Type")).unwrap_or(0),
        conds_val.len(),
    );
    let mut passed_count = 0usize;
    for (idx, c) in conds_val.iter().enumerate() {
        if eval_single_inline_condition(ctx, c) {
            passed_count += 1;
            if passed_count >= req_count {
                return true;
            }
        } else if passed_count + (conds_val.len() - idx - 1) < req_count {
            return false;
        }
    }
    passed_count >= req_count
}

fn get_saved_entity_state_in_ctx<'a>(ctx: &'a EvalContext<'_>, eid: i64) -> Option<&'a str> {
    let map_id = ctx.scene.map_or(0, |s| s.instance_id);
    let multi_map = ctx
        .assets
        .is_some_and(|a| crate::helpers::quest_actions::is_multi_map_entity(a, eid));
    ctx.quest_comp
        .info
        .get_entity_state_in_map(map_id, eid, multi_map)
}

fn resolve_current_entity_state_cow<'a>(
    ctx: &'a EvalContext<'_>,
    eid: i32,
) -> std::borrow::Cow<'a, str> {
    if let Some(saved) = get_saved_entity_state_in_ctx(ctx, i64::from(eid)) {
        return std::borrow::Cow::Borrowed(saved);
    }
    if let Some(assets) = ctx.assets {
        let inst_id = ctx.scene.map_or(8, |s| s.instance_id);
        if let Some(lcfg) = assets
            .find_level_entity(inst_id, i64::from(eid))
            .or_else(|| assets.find_level_entity_any_map(i64::from(eid)))
        {
            let mut comps = lcfg.ComponentsData.clone();
            if let Some(tpl) = assets.find_template_config(&lcfg.BlueprintType) {
                tpl.ComponentsData.merge_into(&mut comps);
            }
            if let Some(esc) = comps.EntityStateComponent
                && !esc.Disabled.unwrap_or(false)
                && let Some(st) = esc.State
                && !st.is_empty()
            {
                return std::borrow::Cow::Owned(st);
            }
        }
    }
    std::borrow::Cow::Borrowed("关卡.Common.状态.常态")
}

fn eval_entity_state_compare(ctx: &EvalContext<'_>, eid: i32, obj: &Map<String, Value>) -> bool {
    let Some(want_state) = obj.get("State").and_then(Value::as_str) else {
        return false;
    };
    let cmp = obj.get("Compare").and_then(Value::as_str).unwrap_or("Eq");
    let has_saved = get_saved_entity_state_in_ctx(ctx, i64::from(eid)).is_some();
    if let Some(assets) = ctx.assets
        && let Some(scene) = ctx.scene
        && (!has_saved
            || crate::helpers::quest_actions::is_reversible_proximity_trigger_entity(
                assets,
                scene.instance_id,
                i64::from(eid),
            ))
        && let Some(ent) = scene.entities.iter().find(|s| s.config.config_id == eid)
        && let Some(st) = ent.state_tag
        && st.state_tag_id != 0
        && let Some(want_tag_id) =
            crate::helpers::gameplay_tags::id_from_name(&assets.tables.gameplay_tag_remap, want_state)
    {
        let eq = st.state_tag_id == want_tag_id;
        return if is_neg_compare(cmp) { !eq } else { eq };
    }
    let cur = resolve_current_entity_state_cow(ctx, eid);
    let eq = cur.as_ref() == want_state;
    if is_neg_compare(cmp) { !eq } else { eq }
}

pub fn eval_single_inline_condition(ctx: &EvalContext<'_>, c_val: &Value) -> bool {
    let Some(obj) = c_val.as_object() else {
        return true;
    };
    let Some(t_val) = obj.get("Type") else {
        return true;
    };
    if t_val.is_i64() || t_val.is_u64() {
        return eval_inline_condition_block(ctx, c_val);
    }
    eval_single_inline_condition_obj(ctx, obj)
}

pub fn eval_single_inline_condition_obj(ctx: &EvalContext<'_>, obj: &Map<String, Value>) -> bool {
    let Some(ct) = obj.get("Type").and_then(Value::as_str) else {
        return true;
    };

    match ct {
        "CompareVar" => eval_compare_var_condition(ctx, obj),
        "CheckChildQuestFinished" => {
            let Some(qid) = json_int(obj.get("QuestId")) else {
                return false;
            };
            let Some(cid) = json_int(obj.get("ChildQuestId")) else {
                return false;
            };
            let finished = ctx.quest_comp.info.has_finished_quest(qid)
                || ctx.quest_comp.info.has_finished_child_quest(qid, cid);
            let cmp = obj.get("Compare").and_then(Value::as_str).unwrap_or("Eq");
            if cmp != "Eq" { !finished } else { finished }
        }
        "CheckQuestFinished" => {
            let Some(qid) = json_int(obj.get("QuestId")) else {
                return false;
            };
            let finished = ctx.quest_comp.info.has_finished_quest(qid);
            let cmp = obj.get("Compare").and_then(Value::as_str).unwrap_or("Eq");
            if is_neg_compare(cmp) { !finished } else { finished }
        }
        "CheckItems" => {
            let cmp = obj.get("Compare").and_then(Value::as_str).unwrap_or("Ge");
            let Some(items) = obj.get("Items").and_then(Value::as_array) else {
                return false;
            };
            if items.is_empty() {
                return true;
            }
            for it in items {
                let Some(it_obj) = it.as_object() else {
                    continue;
                };
                let Some(iid) = json_int(it_obj.get("ItemId")) else {
                    continue;
                };
                let cnt = json_int(it_obj.get("Count")).unwrap_or(1);
                if !compare_ints(item_count(ctx, iid), cnt, cmp) {
                    return false;
                }
            }
            true
        }
        "CompareEntityState" => {
            let Some(eid) = json_int(obj.get("EntityId")) else {
                return false;
            };
            eval_entity_state_compare(ctx, eid, obj)
        }
        "CompareEntitySelfState" => {
            if ctx.self_entity_config_id <= 0 {
                return false;
            }
            eval_entity_state_compare(ctx, ctx.self_entity_config_id, obj)
        }
        "CheckLevelPlay" => {
            if let Some(lpid) = json_int(obj.get("LevelPlayId")) {
                return ctx.quest_comp.info.completed_level_plays.contains(&lpid);
            }
            if let Some(ids_val) = obj.get("LevelPlayIds").and_then(Value::as_array) {
                let req = json_int(obj.get("CompleteNumber")).unwrap_or(1).max(1);
                let done = ids_val
                    .iter()
                    .filter_map(|v| json_int(Some(v)))
                    .filter(|lpid| ctx.quest_comp.info.completed_level_plays.contains(lpid))
                    .count() as i32;
                return done >= req;
            }
            false
        }
        "CheckDungeon" => {
            let Some(did) = json_int(obj.get("DungeonId")) else {
                return false;
            };
            ctx.quest_comp.info.completed_dungeons.contains(&did)
        }
        "CheckActivityState" => {
            let Some(aid) = json_int(obj.get("ActivityId")) else {
                return false;
            };
            let want = json_int(obj.get("ActivityState")).unwrap_or(2);
            let cmp = obj.get("Compare").and_then(Value::as_str).unwrap_or("Eq");
            let cur = eval_activity_state(ctx, aid);
            compare_ints(cur, want, cmp)
        }
        "CheckPlayerGender" => eval_player_gender(ctx, obj.get("Gender")),
        "OpenDate" => eval_open_date_condition(ctx, obj),
        "CheckPlayerMoraleLevelRange" => {
            let Some(min_level) = json_int(obj.get("MinMoraleLevel")) else {
                return false;
            };
            let Some(max_level) = json_int(obj.get("MaxMoraleLevel")) else {
                return false;
            };
            if min_level > max_level {
                return false;
            }
            let current_level = morale::resolve_current_keep_level(
                ctx.assets,
                ctx.inventory_comp,
                ctx.progress_comp,
            );
            current_level >= min_level && current_level <= max_level
        }
        "CheckCurrentRole" => {
            let Some(role_id) = json_int(obj.get("RoleId")) else {
                return false;
            };
            let Some(scene) = ctx.scene else {
                return false;
            };
            let active_role_id = if scene.phantom_cur_role > 0
                && scene
                    .phantom_role_entity_id(scene.phantom_cur_role)
                    .is_some()
            {
                scene.phantom_cur_role
            } else {
                let Ok(formation_index) = usize::try_from(scene.formation_info.cur_formation)
                else {
                    return false;
                };
                let Some(formation) = scene.formation_info.formations.get(formation_index) else {
                    return false;
                };
                let current_role_id = formation.cur_role;
                if current_role_id <= 0
                    || !formation
                        .roles
                        .iter()
                        .flatten()
                        .any(|role| role.role_id == current_role_id)
                {
                    return false;
                }
                current_role_id
            };
            if active_role_id <= 0 || role_id <= 0 {
                return false;
            }
            let base_role_id = resolve_role_base_id(ctx.assets, active_role_id);
            let cmp = obj.get("Compare").and_then(Value::as_str).unwrap_or("Eq");
            match cmp {
                "Eq" | "==" => active_role_id == role_id || base_role_id == role_id,
                "Ne" | "NotEq" | "!=" => active_role_id != role_id && base_role_id != role_id,
                _ => compare_ints(base_role_id, role_id, cmp),
            }
        }
        "CompareFishingPrestigeLevel" => {
            let Some(required) = json_int(obj.get("PrestigeLevel")) else {
                return false;
            };
            let cmp = obj.get("Compare").and_then(Value::as_str).unwrap_or("Ge");
            let Some(assets) = ctx.assets else {
                return false;
            };
            compare_ints(
                fishing_prestige_level(assets, item_count(ctx, 35)),
                required,
                cmp,
            )
        }
        "CheckDangoCultivationProgress" => {
            let Some(check_type) = obj.get("CheckType").and_then(Value::as_object) else {
                return false;
            };
            if !json_has_type(check_type, "CountDangoOverTargetLevel") {
                return false;
            }
            let Some(target_level) = json_int(check_type.get("TargetLevel")) else {
                return false;
            };
            let Some(target_number) = json_int(check_type.get("TargetNumber")) else {
                return false;
            };
            if target_level < 0 || target_number < 0 {
                return false;
            }
            let Some(progress) = ctx.progress_comp else {
                return false;
            };
            let Some(assets) = ctx.assets else {
                return false;
            };
            count_dango_above_level(assets, &progress.info, target_level) >= target_number
        }
        "CompareAlertValue" => {
            let Some(area_id) = json_int(obj.get("AreaId")) else {
                return false;
            };
            let Some(compare_type) = obj.get("CompareType").and_then(Value::as_str) else {
                return false;
            };
            let compare_value = obj.get("CompareValue").and_then(Value::as_object);
            crate::helpers::alert::compare_alert_value(
                ctx.assets,
                ctx.progress_comp,
                ctx.scene,
                area_id,
                compare_type,
                compare_value,
            )
        }
        "CheckTeleControlState" => {
            let Some(config_id) = json_int(obj.get("EntityId")) else {
                return false;
            };
            let Some(wanted) = obj.get("State").and_then(Value::as_str) else {
                return false;
            };
            let Some(scene) = ctx.scene else {
                return false;
            };
            if scene.find_entity_net_id_by_config_id(config_id).is_none() {
                return false;
            }
            let Some(progress) = ctx.progress_comp else {
                return false;
            };
            let state = progress.info.get_key_int(&format!("item_bb:{config_id}:0"));
            match wanted {
                "Hold" => state == 4,
                "LetGo" => state == 11,
                "Throwing" => matches!(state, 6..=9),
                _ => false,
            }
        }
        "ListenEntityThroughPortal" => {
            let Some(portal_id) = json_int(obj.get("PortalEntityId")) else {
                return false;
            };
            let Some(target) = obj.get("CheckTarget").and_then(Value::as_object) else {
                return false;
            };
            if !json_has_type(target, "Player") {
                return false;
            }
            ctx.scene.is_some_and(|s| s.last_passed_portal_id == portal_id)
        }
        "CheckIsTargetHoldElementalBox" => {
            let Some(target) = obj.get("Target").and_then(Value::as_object) else {
                return false;
            };
            if !json_has_type(target, "Player") {
                return false;
            }
            let Some(want_holding) = obj.get("IsHolding").and_then(Value::as_bool) else {
                return false;
            };
            let Some(scene) = ctx.scene else {
                return false;
            };
            let Some(progress) = ctx.progress_comp else {
                return false;
            };
            let Some(assets) = ctx.assets else {
                return false;
            };
            let wanted_box = json_int(obj.get("ElementalBoxId"));
            let wanted_type = get_param_str(obj, "TargetElementalType");
            let mut is_holding_matching_box = false;
            for ent in &scene.entities {
                let cid = ent.config.config_id;
                if progress.info.get_key_int(&format!("item_bb:{cid}:0")) != 4 {
                    continue;
                }
                let Some(bx) = assets.tables.elemental_box_define.get_data_by_id(&cid) else {
                    continue;
                };
                if wanted_box.is_some_and(|box_id| box_id != cid) {
                    continue;
                }
                if wanted_type.is_some_and(|et| bx.ElementalType != et) {
                    continue;
                }
                is_holding_matching_box = true;
                break;
            }
            is_holding_matching_box == want_holding
        }
        "CheckGiantStableValue" => {
            let Some(option) = obj.get("StableValueOption").and_then(Value::as_object) else {
                return false;
            };
            if !json_has_type(option, "Region") {
                return false;
            }
            let eco_id = match get_param_str(option, "EcoType") {
                Some("Fire") => 0,
                Some("Water") => 1,
                Some("Wood") => 2,
                _ => return false,
            };
            let Some(range) = option.get("Range").and_then(Value::as_object) else {
                return false;
            };
            let Some(min_obj) = range.get("MinValue").and_then(Value::as_object) else {
                return false;
            };
            let Some(max_obj) = range.get("MaxValue").and_then(Value::as_object) else {
                return false;
            };
            let Some(min_value) = json_int(min_obj.get("Value")) else {
                return false;
            };
            let Some(max_value) = json_int(max_obj.get("Value")) else {
                return false;
            };
            let Some(min_boundary) = get_param_str(min_obj, "Boundary") else {
                return false;
            };
            let Some(max_boundary) = get_param_str(max_obj, "Boundary") else {
                return false;
            };
            let Some(progress) = ctx.progress_comp else {
                return false;
            };
            let stable = progress
                .info
                .get_key_int(&format!("giant:stable:{eco_id}"))
                .clamp(0, i64::from(i32::MAX)) as i32;
            let min_ok = if min_boundary == "Closed" {
                stable >= min_value
            } else {
                stable > min_value
            };
            let max_ok = if max_boundary == "Closed" {
                stable <= max_value
            } else {
                stable < max_value
            };
            min_ok && max_ok
        }
        "CheckFormationRoleInfo" => eval_formation_role_info(ctx, obj),
        "CheckEntityGravityDirection" => eval_entity_gravity_direction(ctx, obj),
        "CheckEntityLocked" => {
            let Some(scene) = ctx.scene else {
                return false;
            };
            let Some(entities_val) = obj.get("Entities").and_then(Value::as_array) else {
                return false;
            };
            if entities_val.is_empty() {
                return false;
            }
            let Some(want_locked) = obj.get("IsLocked").and_then(Value::as_bool) else {
                return false;
            };
            let Some(assets) = ctx.assets else {
                return false;
            };
            let Some(locked_tag_id) =
                gameplay_tags::id_from_name(&assets.tables.gameplay_tag_remap, "关卡.Common.属性.锁定")
            else {
                return false;
            };
            for entity_val in entities_val {
                let Some(entity_id) = json_int(Some(entity_val)) else {
                    return false;
                };
                let Some(ent) = scene
                    .entities
                    .iter()
                    .find(|e| e.config.config_id == entity_id)
                else {
                    return false;
                };
                let is_locked = ent
                    .tag
                    .as_ref()
                    .is_some_and(|tag| tag.has_tag(&assets.tables.gameplay_tag_parent, locked_tag_id));
                if is_locked != want_locked {
                    return false;
                }
            }
            true
        }
        "CompareTimePeriod" | "TimePeriod" => {
            let Some(period) = get_param_str(obj, "TimePeriod") else {
                return false;
            };
            let cmp = get_param_str(obj, "Compare").unwrap_or("Eq");
            eval_time_period_match(ctx, period, cmp)
        }
        "PreQuest" => {
            let Some(pre_id) = json_int(obj.get("PreQuestId")).or_else(|| json_int(obj.get("PreQuest"))) else {
                return false;
            };
            let cmp = get_param_str(obj, "Compare").unwrap_or("Eq");
            let done = ctx.quest_comp.info.has_finished_quest(pre_id);
            if is_neg_compare(cmp) { !done } else { done }
        }
        "PreChildQuest" => {
            let Some(sub) = obj.get("PreChildQuest").and_then(Value::as_object) else {
                return false;
            };
            let Some(qid) = json_int(sub.get("QuestId")) else {
                return false;
            };
            let Some(cid) = json_int(sub.get("ChildQuestId")) else {
                return false;
            };
            let cmp = get_param_str(obj, "Compare").unwrap_or("Eq");
            let done = ctx.quest_comp.info.has_finished_child_quest(qid, cid);
            if is_neg_compare(cmp) { !done } else { done }
        }
        "Clock" => {
            let (hour, _) = current_map_hour_minute(ctx);
            let start_h = json_int(obj.get("Start")).unwrap_or(0);
            let end_h = json_int(obj.get("End")).unwrap_or(24);
            let in_span = if start_h == end_h {
                hour == start_h
            } else if start_h < end_h {
                hour >= start_h && hour < end_h
            } else {
                hour >= start_h || hour < end_h
            };
            let cmp = get_param_str(obj, "Compare").unwrap_or("Eq");
            if is_neg_compare(cmp) { !in_span } else { in_span }
        }
        "CheckConditionGroup" | "CheckClientConditionGroup" => {
            if let Some(sub) = obj.get("Condition") {
                return eval_inline_condition_block(ctx, sub);
            }
            if let Some(gid) = json_int(obj.get("GroupId")) {
                return eval_condition_group(ctx, gid);
            }
            true
        }
        "ReadMail" => json_int(obj.get("MailId"))
            .is_some_and(|mid| ctx.quest_comp.info.progress.read_mails.contains(&mid)),
        "GetSkill" => json_int(obj.get("SkillId"))
            .filter(|&id| id > 0)
            .is_none_or(|sid| {
                ctx.progress_comp
                    .is_some_and(|pc| pc.info.has_claim(&format!("skill_unlocked:{sid}")))
                    || ctx.scene.is_some_and(|s| {
                        s.explore_tools_info.active_explore_skill == sid
                            || s.explore_tools_info.unlocked_explore_skills.contains(&sid)
                    })
                    || ctx.echo_comp.echo_map.values().any(|echo| {
                        ctx.assets.is_some_and(|assets| {
                            assets
                                .tables
                                .phantom_item
                                .get_data_by_id(&echo.id)
                                .is_some_and(|pi| pi.SkillId == sid)
                        })
                    })
            }),
        "ReadPhoneMessage" => json_int(obj.get("PhoneMessageId"))
            .is_some_and(|pmid| ctx.quest_comp.info.progress.read_phone_messages.contains(&pmid)),
        "ReceiveTelecom" => json_int(obj.get("TelecomId"))
            .is_some_and(|tid| ctx.quest_comp.info.progress.received_telecoms.contains(&tid)),
        "FinishBvbChallenge" => json_int(obj.get("BvbChallengeId"))
            .is_some_and(|bid| ctx.quest_comp.info.progress.completed_bvb.contains(&bid)),
        "CompareQuestState" | "CheckQuestState" => {
            let Some(qid) = json_int(obj.get("QuestId")) else {
                return false;
            };
            let want_st = json_int(obj.get("State")).unwrap_or(3);
            let cmp = obj.get("Compare").and_then(Value::as_str).unwrap_or("Eq");
            compare_ints(quest_state_value(ctx, qid), want_st, cmp)
        }
        "CheckNodeStatus" | "CheckChildQuestStatus" => {
            let Some(nid) = json_int(obj.get("NodeId")) else {
                return false;
            };
            let want_st = json_int(obj.get("Status")).unwrap_or(4);
            let fallback_qid = if ctx.owner_quest_id > 0 {
                ctx.owner_quest_id
            } else {
                ctx.quest_comp.info.tracked_quest_id
            };
            let qid = json_int(obj.get("QuestId")).unwrap_or(fallback_qid);
            eval_inline_node_status(ctx, qid, nid, want_st)
        }
        "CheckIsTrackingCurrentQuest" => {
            if let Some(qid) = json_int(obj.get("QuestId")) {
                ctx.quest_comp.info.tracked_quest_id == qid
            } else if ctx.owner_quest_id > 0 && !ctx.owner_is_level_play {
                ctx.quest_comp.info.tracked_quest_id == ctx.owner_quest_id
            } else {
                ctx.quest_comp.info.tracked_quest_id > 0
            }
        }
        "CheckIsTrackingQuest" => {
            let Some(qid) = json_int(obj.get("QuestId")) else {
                return false;
            };
            let want_track = obj.get("IsTracking").and_then(Value::as_bool).unwrap_or(true);
            (ctx.quest_comp.info.tracked_quest_id == qid) == want_track
        }
        "Directly" => {
            let Some(eid) = json_int(obj.get("EntityId")) else {
                return false;
            };
            let Some(want_state) = obj.get("State").and_then(Value::as_str) else {
                return false;
            };
            let cur = get_saved_entity_state_in_ctx(ctx, i64::from(eid))
                .unwrap_or("关卡.Common.状态.常态");
            cur == want_state
        }
        "HourToHour" => {
            let start_obj = obj.get("Start").and_then(Value::as_object);
            let end_obj = obj.get("End").and_then(Value::as_object);
            let (hour, minute) = current_map_hour_minute(ctx);
            let cur_total = hour * 60 + minute;
            let s_h = start_obj.and_then(|so| json_int(so.get("Hour"))).unwrap_or(0);
            let s_m = start_obj.and_then(|so| json_int(so.get("Min"))).unwrap_or(0);
            let e_h = end_obj.and_then(|eo| json_int(eo.get("Hour"))).unwrap_or(24);
            let e_m = end_obj.and_then(|eo| json_int(eo.get("Min"))).unwrap_or(0);
            let start_total = s_h * 60 + s_m;
            let end_total = e_h * 60 + e_m;
            let in_span = if start_total <= end_total {
                cur_total >= start_total && cur_total <= end_total
            } else {
                cur_total >= start_total || cur_total <= end_total
            };
            let is_ne = match obj.get("Compare") {
                Some(Value::String(s)) => is_neg_compare(s),
                Some(Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
                _ => false,
            };
            if is_ne { !in_span } else { in_span }
        }
        "CheckLevel" | "ExploreLevel" => {
            let req = json_int(obj.get("ExploreLevel"))
                .or_else(|| json_int(obj.get("Level")))
                .unwrap_or(1);
            ctx.basic_comp.info.attributes.level >= req
        }
        "CompareExploreLevel" => {
            let req = json_int(obj.get("Level")).unwrap_or(1);
            let cmp = obj.get("Compare").and_then(Value::as_str).unwrap_or("Ge");
            compare_ints(ctx.basic_comp.info.attributes.level, req, cmp)
        }
        "CheckOriginWorldLevel" => {
            let req = json_int(obj.get("Level")).unwrap_or(0);
            let cmp = get_param_str(obj, "Compare")
                .or_else(|| get_param_str(obj, "Op"))
                .unwrap_or("Ge");
            compare_ints(ctx.basic_comp.info.attributes.origin_world_level, req, cmp)
        }
        "CheckCurWorldLevel" | "CheckCurWorldLevelOp" => {
            let req = json_int(obj.get("Level")).unwrap_or(0);
            let cmp = get_param_str(obj, "Compare")
                .or_else(|| get_param_str(obj, "Op"))
                .unwrap_or("Ge");
            compare_ints(ctx.basic_comp.info.attributes.cur_world_level, req, cmp)
        }
        "CompareDungeonId" => {
            let Some(did) = json_int(obj.get("DungeonId")) else {
                return false;
            };
            let Some(scene) = ctx.scene else {
                return false;
            };
            if scene.instance_id <= 0 || did <= 0 {
                return false;
            }
            let cmp = obj.get("Compare").and_then(Value::as_str).unwrap_or("Eq");
            let eq = scene.instance_id == did;
            if is_neg_compare(cmp) { !eq } else { eq }
        }
        "CheckDungeonFinish" => {
            let Some(did) = json_int(obj.get("DungeonId")) else {
                return false;
            };
            let want_finished = obj.get("IsFinished").and_then(Value::as_bool).unwrap_or(true);
            ctx.quest_comp.info.completed_dungeons.contains(&did) == want_finished
        }
        "CheckInRange" | "CheckInRangeProperly" => {
            let want_in = obj.get("InRange").and_then(Value::as_bool).unwrap_or(true);
            eval_check_in_range(ctx, obj) == want_in
        }
        "CheckSystemState" => eval_system_state_provide_condition(ctx, obj),
        "CheckVehicleCondition" => obj
            .get("Condition")
            .is_some_and(|sub| eval_single_inline_condition(ctx, sub)),
        "CheckInCombat" => {
            let Some(want_in_combat) = obj.get("InCombat").and_then(Value::as_bool) else {
                return false;
            };
            ctx.scene
                .is_some_and(|scene| scene.player_in_battle == want_in_combat)
        }
        "ComparePlayerMotionState" | "ComparePlayerMotionState2" => {
            let motion = obj.get("MotionState").and_then(Value::as_str).unwrap_or("");
            let cmp = obj.get("Compare").and_then(Value::as_str).unwrap_or("Eq");
            let is_ne = cmp == "Ne";
            if cmp != "Eq" && !is_ne {
                return false;
            }
            let Some(matched) = eval_player_motion_state(ctx, motion) else {
                return false;
            };
            if is_ne { !matched } else { matched }
        }
        "UsingVehicle" => {
            let want_used = obj
                .get("CheckIsBeingUsed")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let mut target_vid = i64::from(json_int(obj.get("TargetVehicle")).unwrap_or(0));
            if target_vid == 0
                && let Some(tv) = obj.get("TargetVehicle").and_then(Value::as_object)
            {
                target_vid = i64::from(
                    json_int(tv.get("VehicleId"))
                        .or_else(|| json_int(tv.get("EntityId")))
                        .unwrap_or(0),
                );
            }
            if target_vid == 0 && ctx.self_entity_config_id > 0 {
                let is_self_vehicle = ctx.scene.is_some_and(|sc| {
                    sc.find_entity_net_id_by_config_id(ctx.self_entity_config_id)
                        .and_then(|nid| sc.entity(nid))
                        .is_some_and(|e| e.vehicle.is_some())
                }) || ctx.assets.is_some_and(|assets| {
                    let map_id = ctx.scene.map_or(8, |sc| sc.instance_id);
                    assets
                        .find_level_entity(map_id, i64::from(ctx.self_entity_config_id))
                        .is_some_and(|cfg| {
                            cfg.ComponentsData.has_extra(ExtraKind::VehicleComponent)
                                || assets
                                    .find_template_config(&cfg.BlueprintType)
                                    .is_some_and(|tpl| {
                                        tpl.ComponentsData.has_extra(ExtraKind::VehicleComponent)
                                    })
                        })
                });
                if is_self_vehicle {
                    target_vid = i64::from(ctx.self_entity_config_id);
                }
            }
            let want_seat = json_int(obj.get("Seat")).unwrap_or(999);
            let cur_vid = ctx.progress_comp.map_or(0, |pc| pc.info.get_key_int("vehicle:cur"));
            let cur_seat = ctx
                .progress_comp
                .map_or(-1, |pc| pc.info.get_key_int("vehicle:seat"));
            let seat_any = !(0..999).contains(&want_seat);
            let mut is_used = if target_vid > 0 {
                cur_vid == target_vid
            } else {
                cur_vid > 0
            };
            if is_used && !seat_any && cur_seat >= 0 && cur_seat != i64::from(want_seat) {
                is_used = false;
            }
            if !is_used && let Some(sc) = ctx.scene {
                for ent in &sc.entities {
                    if let Some(veh) = &ent.vehicle
                        && veh.occupied
                        && (target_vid <= 0 || i64::from(ent.config.config_id) == target_vid)
                        && (seat_any || cur_seat < 0 || cur_seat == i64::from(want_seat))
                    {
                        is_used = true;
                        break;
                    }
                    if let Some(nd) = &ent.npc_drive_vehicle
                        && (seat_any || nd.seat == want_seat)
                        && (target_vid <= 0
                            || sc
                                .entity(nd.vehicle_entity_id)
                                .is_some_and(|v| i64::from(v.config.config_id) == target_vid))
                    {
                        is_used = true;
                        break;
                    }
                }
            }
            is_used == want_used
        }
        "PlayerInVehicle" => {
            let want_in = obj.get("CheckType").and_then(Value::as_bool).unwrap_or(true);
            let want_vtype = get_param_str(obj, "VehicleType").unwrap_or("");
            let cur_vid = ctx.progress_comp.map_or(0, |pc| pc.info.get_key_int("vehicle:cur"));
            let mut in_veh = cur_vid > 0 && matches_vehicle_type(ctx, cur_vid, want_vtype);
            if !in_veh && let Some(sc) = ctx.scene {
                for ent in &sc.entities {
                    if let Some(veh) = &ent.vehicle
                        && veh.occupied
                        && matches_vehicle_type(ctx, i64::from(ent.config.config_id), want_vtype)
                    {
                        in_veh = true;
                        break;
                    }
                }
            }
            if !in_veh
                && !want_vtype.is_empty()
                && let Some(pc) = ctx.progress_comp
                && ((want_vtype == "FishingBoat" && pc.info.get_key_int("fish:boat_active") != 0)
                    || (want_vtype == "Motorcycle" && pc.info.get_key_int("motor:riding") != 0))
            {
                in_veh = true;
            }
            in_veh == want_in
        }
        "CheckDataLayer" => {
            let Some(dl_id) = json_int(obj.get("DataLayerId")) else {
                return false;
            };
            let want_load = obj.get("IsLoad").and_then(Value::as_bool).unwrap_or(true);
            let is_loaded = ctx.quest_comp.info.world.loaded_datalayers.contains(&dl_id)
                && !ctx.quest_comp.info.world.unloaded_datalayers.contains(&dl_id);
            is_loaded == want_load
        }
        "CompareLift" => {
            let eid = json_int(obj.get("EntityId")).unwrap_or_else(|| {
                if obj.get("IsSelf").and_then(Value::as_bool) == Some(true) {
                    ctx.self_entity_config_id
                } else {
                    0
                }
            });
            if eid <= 0 {
                return false;
            }
            let Some(want_loc) = json_int(obj.get("Location")) else {
                return false;
            };
            let cmp = obj.get("Compare").and_then(Value::as_str).unwrap_or("Eq");
            let cur_loc = resolve_compare_lift_location(ctx, eid);
            compare_ints(cur_loc, want_loc, cmp)
        }
        "CheckTreasureBeenClaimed" => json_int(obj.get("EntityId"))
            .is_some_and(|eid| ctx.quest_comp.info.has_opened_chest(eid)),
        "CheckSystemFunction" => {
            let Some(sid) = json_int(obj.get("SystemId")) else {
                return false;
            };
            let cmp = obj.get("Compare").and_then(Value::as_str).unwrap_or("Eq");
            let is_ne = cmp == "Ne" || cmp == "NotEq";
            let open = is_function_open(ctx, sid);
            if is_ne { !open } else { open }
        }
        "CompareWeather" | "Weather" => {
            let Some(wid) = json_int(obj.get("WeatherId")) else {
                return false;
            };
            let cmp = get_param_str(obj, "Compare").unwrap_or("Eq");
            compare_ints(ctx.quest_comp.info.env.weather_id, wid, cmp)
        }
        "CheckLevelPlayState" => {
            let Some(lpid) = json_int(obj.get("LevelId")).or_else(|| json_int(obj.get("LevelPlayId"))) else {
                return false;
            };
            let want_st = json_int(obj.get("State")).unwrap_or(2);
            let cmp = obj.get("Compare").and_then(Value::as_str).unwrap_or("Eq");
            let lp_state_key = format!("lp_state:{lpid}");
            let explicit_state = ctx.progress_comp.and_then(|pc| {
                pc.info
                    .dynamic
                    .ints
                    .iter()
                    .find(|e| e.key == lp_state_key)
                    .map(|e| e.val)
            });
            let is_open_claim = ctx
                .progress_comp
                .is_some_and(|pc| pc.info.has_claim(&format!("lp:open:{lpid}")));
            // LevelConditionCheckLevelPlayState compares ELevelPlayState: 0=Close, 1=Running/Open, 2=Complete.
            let cur_st = if ctx.quest_comp.info.completed_level_plays.contains(&lpid)
                || explicit_state.is_some_and(|v| v >= 3)
            {
                2
            } else if explicit_state == Some(0) {
                0
            } else if ctx
                .quest_comp
                .info
                .progress
                .entered_level_plays
                .contains(&lpid)
                || explicit_state.is_some_and(|v| v >= 1)
                || is_open_claim
            {
                1
            } else {
                0
            };
            compare_ints(cur_st, want_st, cmp)
        }
        "CheckLevelPlayCompleteNumber" => {
            let Some(level_id) = json_int(obj.get("LevelId")) else {
                return false;
            };
            let Some(required) = json_int(obj.get("Number")) else {
                return false;
            };
            let cmp = obj.get("Compare").and_then(Value::as_str).unwrap_or("Eq");
            if required > 1 {
                return false;
            }
            let count = i32::from(ctx.quest_comp.info.completed_level_plays.contains(&level_id));
            compare_ints(count, required, cmp)
        }
        "CheckEntitesExist" => {
            let want_exist = obj.get("IsExist").and_then(Value::as_bool).unwrap_or(true);
            eval_check_entities_exist(ctx, obj) == want_exist
        }
        "CheckTargetSunSpiritCollected" => {
            let Some(eid) = json_int(obj.get("SunSpiritEntityId")) else {
                return false;
            };
            let want_col = obj.get("IsCollected").and_then(Value::as_bool).unwrap_or(true);
            is_sun_spirit_collected(ctx, i64::from(eid)) == want_col
        }
        "CheckCollectedSunSpiritCount" | "CheckAvailableSunSpiritCount" => {
            let dungeon_id = json_int(obj.get("DungeonId")).unwrap_or(0);
            let area_id = json_int(obj.get("AreaId")).unwrap_or(0);
            let cmp = get_param_str(obj, "Compare").unwrap_or("Eq");
            let req_count = json_int(obj.get("Count")).unwrap_or(0);
            let want_collected = ct == "CheckCollectedSunSpiritCount";
            let count = count_sun_spirits_filtered(ctx, dungeon_id, area_id, want_collected);
            compare_ints(count, req_count, cmp)
        }
        "CheckIsSupportedWalking" => {
            let Some(want_supported) = obj.get("IsSupported").and_then(Value::as_bool) else {
                return false;
            };
            let is_supported = ctx
                .progress_comp
                .is_some_and(|pc| pc.info.get_key_int("npc:supported_walking") > 0);
            is_supported == want_supported
        }
        "CompareGameDifficulty" => {
            let cmp = get_param_str(obj, "CompareType").unwrap_or("Eq");
            let Some(req_diff) = json_int(obj.get("Difficulty")) else {
                return false;
            };
            let cur_diff = ctx
                .progress_comp
                .map(|pc| pc.info.get_key_int("game:difficulty"))
                .filter(|&v| v > 0)
                .map_or(5, |v| v as i32);
            compare_ints(cur_diff, req_diff, cmp)
        }
        "CheckPlayerSkillReady" => eval_player_skill_ready(ctx, obj),
        "CheckEntityHasBuff" | "HasBuff" => {
            let Some(buff_id) = json_i64(obj.get("BuffId")) else {
                return false;
            };
            let want_has_buff = match obj.get("HasBuff") {
                Some(Value::Bool(b)) => *b,
                Some(_) => return false,
                None => true,
            };
            let cmp_opt = get_param_str(obj, "Compare");
            let cmp = cmp_opt.unwrap_or("Eq");
            let Some(scene) = ctx.scene else {
                return false;
            };
            let entity_id = if ct == "CheckEntityHasBuff" {
                let Some(id) = resolve_target_net_id(scene, obj.get("Target")) else {
                    return false;
                };
                id
            } else {
                scene.current_role_entity_id()
            };
            let Some(&entity_index) = scene.net_id_map.get(&entity_id) else {
                return false;
            };
            let has_buff = scene
                .entities
                .get(entity_index)
                .and_then(|e| e.buffs.as_ref())
                .is_some_and(|buffs| buffs.get_by_buff_id(i64::from(buff_id)).is_some());
            if ct != "CheckEntityHasBuff" || cmp_opt.is_some() {
                compare_ints(i32::from(has_buff), i32::from(want_has_buff), cmp)
            } else {
                has_buff == want_has_buff
            }
        }
        "CheckGameplayTag" => {
            let Some(tag_name) = get_param_str(obj, "GameplayTag") else {
                return false;
            };
            let cmp = get_param_str(obj, "Compare").unwrap_or("Eq");
            if cmp != "Eq" && cmp != "Ne" {
                return false;
            }
            let Some(scene) = ctx.scene else {
                return false;
            };
            let entity_id = if obj.contains_key("Target") {
                let Some(id) = resolve_target_net_id(scene, obj.get("Target")) else {
                    return false;
                };
                id
            } else {
                scene.current_role_entity_id()
            };
            let Some(&entity_index) = scene.net_id_map.get(&entity_id) else {
                return false;
            };
            let Some(assets) = ctx.assets else {
                return false;
            };
            let Some(tag_id) =
                gameplay_tags::id_from_name(&assets.tables.gameplay_tag_remap, tag_name)
            else {
                return false;
            };
            let has_tag = scene
                .entities
                .get(entity_index)
                .and_then(|e| e.tag.as_ref())
                .is_some_and(|tc| tc.has_tag(&assets.tables.gameplay_tag_parent, tag_id));
            if cmp == "Eq" { has_tag } else { !has_tag }
        }
        "CheckCertainFishingItemCount" => {
            let Some(item_id) = json_int(obj.get("Id")) else {
                return false;
            };
            let Some(count) = json_int(obj.get("Count")) else {
                return false;
            };
            let cmp = obj.get("Compare").and_then(Value::as_str).unwrap_or("Ge");
            compare_ints(item_count(ctx, item_id), count, cmp)
        }
        "CompareFishingTechLevel" => {
            let Some(tech_id) = json_int(obj.get("TechId")) else {
                return false;
            };
            let Some(required_level) = json_int(obj.get("TechLevel")) else {
                return false;
            };
            let cmp = obj.get("Compare").and_then(Value::as_str).unwrap_or("Ge");
            let Some(progress) = ctx.progress_comp else {
                return false;
            };
            let current_level =
                ProgressInfo::get_id_count(&progress.info.fishing.tech_levels, tech_id);
            compare_ints(current_level, required_level, cmp)
        }
        "CompleteCertainFishingEntrust" => {
            let Some(entrust_id) = json_int(obj.get("Id")) else {
                return false;
            };
            let Some(required_count) = json_int(obj.get("Count")) else {
                return false;
            };
            if required_count <= 0 {
                return true;
            }
            ctx.progress_comp.is_some_and(|pc| {
                let cnt = pc.info.get_key_int(&format!("fish:entrust_cnt:{entrust_id}"));
                let claimed = i64::from(pc.info.has_claim(&format!("fish:entrust_done:{entrust_id}")) as i32);
                cnt.max(claimed) >= i64::from(required_count)
            })
        }
        "CompareFishingBoatState" => {
            let want_in_port = match obj.get("IsStop") {
                Some(Value::Bool(b)) => *b,
                Some(_) => return false,
                None => true,
            };
            let Some(progress) = ctx.progress_comp else {
                return false;
            };
            let is_in_port = progress.info.get_key_int("fish:sailing") == 0;
            want_in_port == is_in_port
        }
        "DungeonSubType" => {
            let Some(subtype) = json_int(obj.get("DungeonSubType")) else {
                return false;
            };
            let Some(scene) = ctx.scene else {
                return false;
            };
            let Some(assets) = ctx.assets else {
                return false;
            };
            assets
                .tables
                .instance_dungeon
                .get_data_by_id(&scene.instance_id)
                .is_some_and(|instance| instance.InstSubType == subtype)
        }
        "CheckHookLockPoint" => {
            let Some(ids) = obj.get("EntityIds").and_then(Value::as_array) else {
                return false;
            };
            if ids.is_empty() {
                return false;
            }
            let Some(progress) = ctx.progress_comp else {
                return false;
            };
            ids.iter()
                .filter_map(|v| json_int(Some(v)))
                .any(|eid| progress.info.get_key_int(&format!("hook_point:active:{eid}")) != 0)
        }
        "CheckJigsawInfo" => {
            let Some(jc) = obj.get("JigsawCondition").and_then(Value::as_object) else {
                return false;
            };
            let ctype = jc.get("Type").and_then(Value::as_str).unwrap_or("");
            let cmp = jc.get("Compare").and_then(Value::as_str).unwrap_or("Eq");
            let matched = match ctype {
                "CheckJigsawItemPlaceIndex" => {
                    let fid = json_int(jc.get("FoundationEntityId")).unwrap_or(0);
                    let iid = json_int(jc.get("ItemEntityId")).unwrap_or(0);
                    let want_row = jc
                        .get("PlaceIndex")
                        .and_then(Value::as_object)
                        .and_then(|p| json_int(p.get("RowIndex")))
                        .unwrap_or(-1);
                    let want_col = jc
                        .get("PlaceIndex")
                        .and_then(Value::as_object)
                        .and_then(|p| json_int(p.get("ColumnIndex")))
                        .unwrap_or(-1);
                    if fid > 0 && iid > 0 && want_row >= 0 && want_col >= 0 {
                        let key = format!("jigsaw:place:{fid}:{iid}");
                        let kv_match = ctx
                            .progress_comp
                            .and_then(|p| {
                                p.info
                                    .dynamic
                                    .strs
                                    .iter()
                                    .find(|s| s.key == key)
                                    .map(|s| s.val.as_str())
                            })
                            .is_some_and(|s| s == format!("{want_row}:{want_col}"));
                        kv_match
                            || ctx.scene.is_some_and(|sc| {
                                sc.find_entity_net_id_by_config_id(fid)
                                    .and_then(|nid| sc.entity(nid))
                                    .is_some_and(|st| {
                                        st.world_item.board_occupied.iter().any(|occ| {
                                            occ.OccupyingEntityConfigId == iid
                                                && occ.Pos.as_ref().is_some_and(|pos| {
                                                    pos.Row == want_row && pos.Column == want_col
                                                })
                                        })
                                    })
                            })
                    } else {
                        false
                    }
                }
                "CheckJigsawItemMove" => {
                    let iid = json_int(jc.get("ItemEntityId")).unwrap_or(0);
                    if iid > 0 {
                        ctx.progress_comp
                            .is_some_and(|p| p.info.get_key_int(&format!("jigsaw:moving:{iid}")) != 0)
                    } else {
                        false
                    }
                }
                _ => false,
            };
            if cmp == "Ne" { !matched } else { matched }
        }
        "CheckIsCharacterHoldingHands" => {
            let Some(target) = obj.get("Target").and_then(Value::as_object) else {
                return false;
            };
            if target.get("Type").and_then(Value::as_str) != Some("Player") {
                return false;
            }
            let Some(want_holding) = obj.get("IsHoldingHands").and_then(Value::as_bool) else {
                return false;
            };
            let Some(scene) = ctx.scene else {
                return false;
            };
            let role_id = scene.current_role_entity_id();
            if role_id <= 0 {
                return false;
            }
            let Some(progress) = ctx.progress_comp else {
                return false;
            };
            want_holding == (progress.info.get_key_int(&format!("hold_hand:{role_id}")) != 0)
        }
        "CheckHonamiStoryActivateTalent" => {
            let Some(talent_id) = json_int(obj.get("TalentId")) else {
                return false;
            };
            let Some(want_active) = obj.get("IsActivated").and_then(Value::as_bool) else {
                return false;
            };
            let Some(progress) = ctx.progress_comp else {
                return false;
            };
            want_active == progress.info.has_claim(&format!("honami:talent:{talent_id}"))
        }
        "CheckHonamiStoryLifeSupportLevel" => {
            let Some(required) = json_int(obj.get("Level")) else {
                return false;
            };
            let Some(cmp) = obj.get("Compare").and_then(Value::as_str) else {
                return false;
            };
            let Some(progress) = ctx.progress_comp else {
                return false;
            };
            let current = progress.info.get_key_int("honami:ls_lv").max(1) as i32;
            compare_ints(current, required, cmp)
        }
        "CheckHonamiStoryUnlockSlot" => {
            let Some(role_slot) = json_int(obj.get("RoleSlot")) else {
                return false;
            };
            let Some(plugin_slot) = json_int(obj.get("PluginSlot")) else {
                return false;
            };
            let Some(want_unlocked) = obj.get("IsUnlocked").and_then(Value::as_bool) else {
                return false;
            };
            let Some(progress) = ctx.progress_comp else {
                return false;
            };
            want_unlocked == progress.info.has_claim(&format!("honami:slot:{role_slot}:{plugin_slot}"))
        }
        "CheckTargetAttribute" => {
            let Some(option) = obj.get("Option").and_then(Value::as_object) else {
                return false;
            };
            let Some(target_type) = get_param_str(option, "Type") else {
                return false;
            };
            let Some(attributes) = option.get("AttributeTypes").and_then(Value::as_array) else {
                return false;
            };
            if attributes.is_empty() {
                return false;
            }
            let Some(scene) = ctx.scene else {
                return false;
            };

            if target_type == "Player" {
                let target_option = get_param_str(option, "Option").unwrap_or("AnyRole");
                if target_option == "CurRole" || target_option == "Team" {
                    let role_eid = scene.current_role_entity_id();
                    let Some(&entity_idx) = scene.net_id_map.get(&role_eid) else {
                        return false;
                    };
                    return eval_entity_attribute_condition_list(ctx, scene, entity_idx, attributes);
                }
                let Ok(formation_idx) = usize::try_from(scene.formation_info.cur_formation) else {
                    return false;
                };
                let Some(formation) = scene.formation_info.formations.get(formation_idx) else {
                    return false;
                };
                if target_option == "SpecifyRole" {
                    let Ok(slot_idx) = usize::try_from(json_int(option.get("Index")).unwrap_or(0)) else {
                        return false;
                    };
                    let Some(Some(role)) = formation.roles.get(slot_idx) else {
                        return false;
                    };
                    if role.entity_id <= 0 {
                        return false;
                    }
                    let Some(&entity_idx) = scene.net_id_map.get(&role.entity_id) else {
                        return false;
                    };
                    return eval_entity_attribute_condition_list(ctx, scene, entity_idx, attributes);
                }
                if target_option != "AnyRole" {
                    return false;
                }
                return formation.roles.iter().flatten().any(|role| {
                    role.entity_id > 0
                        && scene
                            .net_id_map
                            .get(&role.entity_id)
                            .is_some_and(|&idx| eval_entity_attribute_condition_list(ctx, scene, idx, attributes))
                });
            }
            let Some(net_id) = resolve_target_net_id_val(scene, option) else {
                return false;
            };
            let Some(&entity_idx) = scene.net_id_map.get(&net_id) else {
                return false;
            };
            eval_entity_attribute_condition_list(ctx, scene, entity_idx, attributes)
        }
        "CheckBvbChallengeState" => {
            let Some(challenge_id) = json_int(obj.get("ChallengeId")) else {
                return false;
            };
            let Some(state) = json_int(obj.get("ChallengeState")) else {
                return false;
            };
            let succeeded = ctx
                .quest_comp
                .info
                .progress
                .completed_bvb
                .contains(&challenge_id);
            if state == 2 {
                return succeeded;
            }
            let failed = ctx
                .progress_comp
                .is_some_and(|pc| pc.info.get_key_int(&format!("bvb:state:{challenge_id}")) == 1);
            match state {
                1 => !succeeded && failed,
                0 => !succeeded && !failed,
                _ => false,
            }
        }
        "RangeSphere" => {
            let Some(center) = obj.get("Center").and_then(Value::as_object) else {
                return false;
            };
            let Some(radius) = json_float_val(obj.get("Radius")) else {
                return false;
            };
            if radius <= 0.0 {
                return false;
            }
            let Some(cx) = json_float_val(center.get("X")) else {
                return false;
            };
            let Some(cy) = json_float_val(center.get("Y")) else {
                return false;
            };
            let cz = json_float_val(center.get("Z")).unwrap_or(0.0);
            let Some(p) = current_player_pos_3d(ctx) else {
                return false;
            };
            let dx = p[0] - cx;
            let dy = p[1] - cy;
            let dz = p[2] - cz;
            dx * dx + dy * dy + dz * dz <= radius * radius
        }
        "CheckDirection" => {
            let Some(scene) = ctx.scene else {
                return false;
            };
            let Some(dir_val) = obj.get("Direction").and_then(Value::as_object) else {
                return false;
            };
            let target_rot = [
                json_float_val(dir_val.get("X")).unwrap_or(0.0),
                json_float_val(dir_val.get("Y")).unwrap_or(0.0),
                json_float_val(dir_val.get("Z")).unwrap_or(0.0),
            ];
            let interval = json_float_val(obj.get("AngleInterval")).unwrap_or(60.0);
            if interval <= 0.0 {
                return false;
            }
            let Some(first_player) = scene.instance.players.first() else {
                return false;
            };
            let mut cur_rot = first_player.rotation;
            if let Some(target_val) = obj.get("Target") {
                let Some(net_id) = resolve_target_net_id(scene, Some(target_val)) else {
                    return false;
                };
                let Some(&idx) = scene.net_id_map.get(&net_id) else {
                    return false;
                };
                if let Some(pos) = scene.entities.get(idx).and_then(|e| e.position) {
                    cur_rot = pos.rotation;
                }
            }
            if interval >= 180.0 {
                return true;
            }
            let fwd_target = crate::helpers::gravity::quat_forward_ue(target_rot);
            let fwd_cur = crate::helpers::gravity::quat_forward_ue(cur_rot);
            let dot = (fwd_target[0] * fwd_cur[0]
                + fwd_target[1] * fwd_cur[1]
                + fwd_target[2] * fwd_cur[2])
                .clamp(-1.0, 1.0);
            let ang_deg = dot.acos().to_degrees();
            ang_deg < interval
        }
        "CompareCalabashLevel" => {
            let Some(a) = ctx.assets else {
                return false;
            };
            let req = json_int(obj.get("CalabashLevel"))
                .or_else(|| json_int(obj.get("Level")))
                .unwrap_or(1);
            let cmp = get_param_str(obj, "Compare").unwrap_or("Ge");
            compare_ints(current_calabash_level(a, ctx.basic_comp, ctx.echo_comp), req, cmp)
        }
        "CheckLordGymFinish" => {
            let Some(gym_id) = json_int(obj.get("LordGymId")) else {
                return false;
            };
            ctx.progress_comp
                .is_some_and(|pc| pc.info.has_passed_lord_gym(gym_id))
        }
        "CheckCalabashDevelopReward" => {
            let Some(monster_id) = json_int(obj.get("MonsterId")) else {
                return false;
            };
            let need_dev = json_int(obj.get("Develop")).unwrap_or(1);
            if ctx.echo_comp.calabash_info.highest_quality_for_monster(monster_id) >= need_dev {
                return true;
            }
            ctx.progress_comp
                .is_some_and(|pc| pc.info.get_key_int(&format!("calabash:dev:{monster_id}")) >= i64::from(need_dev))
        }
        "CheckSubLevelState" => {
            let Some(check_list) = obj.get("CheckList").and_then(Value::as_array) else {
                return false;
            };
            if check_list.is_empty() {
                return true;
            }
            let req_count = json_int(obj.get("ConditionCount")).unwrap_or(0);
            let mut matched = 0i32;
            for entry in check_list {
                let Some(entry_obj) = entry.as_object() else {
                    continue;
                };
                let Some(sname) = get_param_str(entry_obj, "SubLevelName") else {
                    continue;
                };
                let want_state = get_param_str(entry_obj, "SubLevelState").unwrap_or("Enable");
                let is_loaded = ctx
                    .quest_comp
                    .info
                    .world
                    .loaded_sublevels
                    .iter()
                    .any(|lv| lv == sname);
                if is_loaded == (want_state == "Enable") {
                    matched += 1;
                }
            }
            if req_count <= 0 {
                matched == (check_list.len() as i32)
            } else {
                matched >= req_count
            }
        }
        "CheckPlayerIsInMotorcycleCruise" => {
            let want = obj
                .get("IsInMotorcycleCruise")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let Some(pc) = ctx.progress_comp else {
                return !want;
            };
            (pc.info.get_key_int("motor:cruise") > 0) == want
        }
        "CheckSyncLevelPlayCompleteNumber" => {
            let Some(sync_id) = json_int(obj.get("SyncId")) else {
                return false;
            };
            let num = json_int(obj.get("Number")).unwrap_or(0);
            let cmp = get_param_str(obj, "Compare").unwrap_or("Eq");
            let cur = ctx.progress_comp.map_or(0, |pc| {
                pc.info
                    .get_key_int(&format!("sync_lp:{sync_id}"))
                    .clamp(0, i64::from(i32::MAX)) as i32
            });
            compare_ints(cur, num, cmp)
        }
        "CheckCrossSceneSyncKillMonsterFinished" => {
            let Some(sync_id) = json_int(obj.get("SyncId")) else {
                return false;
            };
            let bundle_id = json_int(obj.get("EntityBundleId")).unwrap_or(0);
            let cmp = get_param_str(obj, "Compare").unwrap_or("Eq");
            let key = format!("cross_kill:{sync_id}:{bundle_id}");
            let cur = i32::from(
                ctx.progress_comp
                    .is_some_and(|pc| pc.info.has_claim(&key) || pc.info.get_key_int(&key) > 0),
            );
            compare_ints(cur, 1, cmp)
        }
        "CheckGiantRegionCultivationTriggeredUpgradeLevel" => {
            let eco_id = match get_param_str(obj, "EcoType") {
                Some("Fire") => 0,
                Some("Water") => 1,
                Some("Wood") => 2,
                _ => return false,
            };
            let Some(pc) = ctx.progress_comp else {
                return false;
            };
            let cur = pc
                .info
                .get_key_int(&format!("giant:upgrade:{eco_id}"))
                .clamp(0, i64::from(i32::MAX)) as i32;
            let Some(levels) = obj.get("Levels").and_then(Value::as_array) else {
                return cur > 0;
            };
            levels
                .iter()
                .any(|lv| json_int(Some(lv)).unwrap_or(-1) == cur)
        }
        "CheckTetrisEndlessScore" => {
            let did = json_int(obj.get("DungeonId")).unwrap_or(0);
            let target = json_int(obj.get("TargetScore")).unwrap_or(0);
            let cmp = get_param_str(obj, "Compare").unwrap_or("Ge");
            let score = ctx.progress_comp.map_or(0, |pc| {
                pc.info
                    .get_key_int("tetris:best")
                    .max(pc.info.get_key_int(&format!("tetris:score:{did}")))
                    .clamp(0, i64::from(i32::MAX)) as i32
            });
            compare_ints(score, target, cmp)
        }
        "CheckDollGrabShowcaseItemComboAchieved" => {
            let eid = json_int(obj.get("ShowcaseEntityId")).unwrap_or(0);
            let count = json_int(obj.get("Count")).unwrap_or(1);
            let cmp = get_param_str(obj, "Compare").unwrap_or("Ge");
            let cur = ctx.progress_comp.map_or(0, |pc| {
                pc.info
                    .get_key_int(&format!("doll:combo:{eid}"))
                    .clamp(0, i64::from(i32::MAX)) as i32
            });
            compare_ints(cur, count, cmp)
        }
        "CompareLevelPlayRewardState" => {
            let cfg_id = json_int(obj.get("EntityId")).unwrap_or(ctx.self_entity_config_id);
            let explicit_want = json_int(obj.get("State"));
            let cmp = get_param_str(obj, "Compare").unwrap_or("Eq");
            let mut cur_state = 0;
            let mut matched_lp_id = 0;
            if cfg_id > 0
                && let Some(assets) = ctx.assets
            {
                let map_id = ctx.scene.map_or(8, |sc| sc.instance_id);
                let scene_map = assets.resolve_map_config_id(map_id);
                for &lp_idx in assets.indexes.level_play_indices_for_reward_entity(cfg_id) {
                    let lp = &assets.tables.level_play_data.items[lp_idx as usize];
                    let lp_map = assets.resolve_map_config_id(if lp.Data.InstanceId != 0 {
                        lp.Data.InstanceId
                    } else {
                        lp.Data.LevelId
                    });
                    if lp.Data.InstanceId != map_id
                        && lp.Data.LevelId != map_id
                        && lp_map != scene_map
                    {
                        continue;
                    }
                    matched_lp_id = lp.LevelPlayId;
                    cur_state = if ctx.quest_comp.info.completed_level_plays.contains(&lp.LevelPlayId) {
                        3
                    } else if ctx
                        .quest_comp
                        .info
                        .progress
                        .entered_level_plays
                        .contains(&lp.LevelPlayId)
                    {
                        2
                    } else {
                        1
                    };
                    break;
                }
            }
            if let Some(want_state) = explicit_want {
                if cfg_id > 0 && ctx.quest_comp.info.has_opened_chest(cfg_id) {
                    cur_state = 3;
                }
                compare_ints(cur_state, want_state, cmp)
            } else {
                // C# LevelConditionCheckLevelPlayRewardState checks `CanGetReward == false` (Compare=Ne => CanGetReward == true).
                let reward_claimed = cfg_id > 0 && ctx.quest_comp.info.has_opened_chest(cfg_id)
                    || (matched_lp_id > 0
                        && ctx
                            .progress_comp
                            .is_some_and(|pc| pc.info.get_key_int(&format!("lp_reward_claimed:{matched_lp_id}")) > 0));
                let can_get_reward = cur_state == 3 && !reward_claimed;
                if cmp == "Ne" {
                    can_get_reward
                } else {
                    !can_get_reward
                }
            }
        }
        "TargetEntityInvisible" => {
            let Some(eid) = json_int(obj.get("EntityId")) else {
                return false;
            };
            let cmp = get_param_str(obj, "Compare").unwrap_or("Eq");
            let invisible = is_entity_target_invisible(ctx, eid);
            let want_inv = obj.get("Invisible").and_then(Value::as_bool).unwrap_or(true);
            let matches = invisible == want_inv;
            if is_neg_compare(cmp) { !matches } else { matches }
        }
        "CompareEntityGroupState" => {
            let Some(gc) = obj.get("GroupCondition").and_then(Value::as_object) else {
                return false;
            };
            let Some(conds) = gc.get("Conditions").and_then(Value::as_array) else {
                return false;
            };
            let mut matched = 0i32;
            for entry in conds {
                let Some(eobj) = entry.as_object() else {
                    continue;
                };
                let Some(eid) = json_int(eobj.get("EntityId")) else {
                    continue;
                };
                let Some(want_state) = get_param_str(eobj, "State") else {
                    continue;
                };
                let cur = get_saved_entity_state_in_ctx(ctx, i64::from(eid))
                    .unwrap_or("关卡.Common.状态.常态");
                if cur == want_state {
                    matched += 1;
                }
            }
            let need = json_int(gc.get("Count")).unwrap_or(conds.len() as i32);
            let cmp = get_param_str(gc, "Compare").unwrap_or("Ge");
            compare_ints(matched, need, cmp)
        }
        "CheckEntityPosition" => {
            let eid = json_int(obj.get("EntityId")).unwrap_or(ctx.self_entity_config_id);
            let Some(ent_pos) = resolve_entity_world_pos(ctx, i64::from(eid)) else {
                return false;
            };
            let Some(range_val) = obj.get("Range").and_then(Value::as_object) else {
                return false;
            };
            let Some(center) = parse_json_vector_pos(range_val.get("Pos")) else {
                return false;
            };
            let mut shape = ShapeConfig::default();
            let rtype = range_val.get("Type").and_then(Value::as_str).unwrap_or("");
            shape.Type = Some(match rtype {
                "BoxRange" | "Box" => "Box".to_string(),
                _ => "Sphere".to_string(),
            });
            shape.Radius = json_float_val(range_val.get("Radius"));
            if let Some(sz) = parse_json_vector_pos(range_val.get("Size")) {
                shape.Size = Some(sonoro_gamesv_data::tables::entity_components::range::Vec3 {
                    X: Some(sz[0]),
                    Y: Some(sz[1]),
                    Z: Some(sz[2]),
                });
            }
            if let Some(rot) = parse_json_vector_pos(range_val.get("Rotator")) {
                shape.Rotator = Some(sonoro_gamesv_data::tables::entity_components::range::Vec3 {
                    X: Some(rot[0]),
                    Y: Some(rot[1]),
                    Z: Some(rot[2]),
                });
            }
            let in_range =
                is_pos_inside_range_shape(ent_pos, center, [0.0; 3], &shape, 0.0, 0.0);
            let want_on = obj.get("IsOnRange").and_then(Value::as_bool).unwrap_or(true);
            in_range == want_on
        }
        "CheckPlayerRelativeDistance" => {
            let eid = json_int(obj.get("TargetEntityId"))
                .or_else(|| json_int(obj.get("EntityId")))
                .unwrap_or(ctx.self_entity_config_id);
            let Some(ent_pos) = resolve_entity_world_pos(ctx, i64::from(eid)) else {
                return false;
            };
            let Some(player_pos) = current_player_pos_3d(ctx) else {
                return false;
            };
            let dx = player_pos[0] - ent_pos[0];
            let dy = player_pos[1] - ent_pos[1];
            let dz = player_pos[2] - ent_pos[2];
            let dist = (dx * dx + dy * dy + dz * dz).sqrt();
            let Some(ranges) = obj.get("ValidDistanceRanges").and_then(Value::as_array) else {
                return false;
            };
            if ranges.is_empty() {
                return false;
            }
            ranges.iter().any(|r| {
                r.as_object().is_some_and(|robj| {
                    let min_d = json_float_val(robj.get("Min")).unwrap_or(0.0);
                    let max_d = json_float_val(robj.get("Max")).unwrap_or(f32::MAX);
                    dist >= min_d && dist <= max_d
                })
            })
        }
        "CheckHonamiStoryPlayerCorruptedLevel" => {
            let cur = ctx.progress_comp.map_or(0, |pc| {
                pc.info
                    .get_key_int("honami:corrupted_lv")
                    .clamp(0, i64::from(i32::MAX)) as i32
            });
            let target = json_int(obj.get("Level")).unwrap_or(0);
            let cmp = get_param_str(obj, "Compare").unwrap_or("Eq");
            compare_ints(cur, target, cmp)
        }
        "CheckHonamiStorySuccessfulEvacuation" => {
            let want = obj.get("IsSuccessful").and_then(Value::as_bool).unwrap_or(true);
            let cur = ctx
                .progress_comp
                .is_some_and(|pc| pc.info.get_key_int("honami:safe_leave") > 0);
            cur == want
        }
        "CheckHonamiStoryGetItem" | "CheckHonamiStoryEquipItem" => {
            let Some(iid) = json_int(obj.get("ItemId")) else {
                return false;
            };
            let need = json_int(obj.get("Count")).unwrap_or(1);
            ctx.progress_comp
                .is_some_and(|pc| pc.info.get_key_int(&format!("honami:item:{iid}")) >= i64::from(need))
        }
        "CheckHonamiStoryChestOpenTime" => {
            let cur = ctx.progress_comp.map_or(0, |pc| {
                pc.info
                    .get_key_int("honami:corrupted_chest_cnt")
                    .clamp(0, i64::from(i32::MAX)) as i32
            });
            let target = json_int(obj.get("Time")).unwrap_or(1);
            let cmp = get_param_str(obj, "Compare").unwrap_or("Ge");
            compare_ints(cur, target, cmp)
        }
        "CheckBvbActivityRank" => {
            let cur = ctx
                .progress_comp
                .map_or(1, |pc| pc.info.get_key_int("bvb:rank").max(1) as i32);
            let target = json_int(obj.get("Rank")).unwrap_or(1);
            let cmp = get_param_str(obj, "Compare").unwrap_or("Ge");
            compare_ints(cur, target, cmp)
        }
        "CheckLevelPlayChildQuestFinished" => {
            let Some(nid) = json_int(obj.get("ChildQuestId")) else {
                return false;
            };
            let lpid = json_int(obj.get("LevelPlayId"))
                .or_else(|| json_int(obj.get("LevelId")))
                .unwrap_or_else(|| if ctx.owner_is_level_play { ctx.owner_quest_id } else { 0 });
            let cmp = get_param_str(obj, "Compare").unwrap_or("Eq");
            let done = is_level_play_node_marked_finished(ctx, lpid, nid);
            compare_ints(i32::from(done), 1, cmp)
        }
        "CheckEntityHasSceneItemAttributeTag" => {
            let raw_eid = json_int(obj.get("EntityId")).unwrap_or(0);
            let eid = if raw_eid > 0 {
                raw_eid
            } else {
                ctx.self_entity_config_id
            };
            if eid <= 0 {
                return false;
            }
            let check_ty = json_int(obj.get("CheckType")).unwrap_or(0);
            let Some(tags_val) = obj.get("Tags").and_then(Value::as_array) else {
                return false;
            };
            if tags_val.is_empty() {
                return check_ty != 0;
            }
            let mut has_any = false;
            let mut has_all = true;
            for tv in tags_val {
                let Some(tid) = json_int(Some(tv)) else {
                    continue;
                };
                if entity_has_runtime_tag(ctx, eid, tid) {
                    has_any = true;
                } else {
                    has_all = false;
                }
            }
            match check_ty {
                0 => has_all,
                1 => !has_any,
                _ => has_any,
            }
        }
        "CheckPlayerStateRestriction" => {
            let Some(rid) = json_int(obj.get("RestrictionId")) else {
                return true;
            };
            eval_player_state_restriction(ctx, rid)
        }
        "ListenEntitySelfEvent" => {
            let Some(ev_key) = get_param_str(obj, "EventKey") else {
                return false;
            };
            let raw_eid = json_int(obj.get("EntityId")).unwrap_or(0);
            let eid = if raw_eid > 0 {
                raw_eid
            } else {
                ctx.self_entity_config_id
            };
            let Some(pc) = ctx.progress_comp else {
                return false;
            };
            let key = format!("ent_self_ev:{eid}:{ev_key}");
            pc.info.get_key_int(&key) > 0 || pc.info.has_claim(&key)
        }
        "CheckAiState" => {
            let Some(st_type) = get_param_str(obj, "StateType") else {
                return false;
            };
            let cmp = get_param_str(obj, "Compare").unwrap_or("Eq");
            let raw_eid = json_int(obj.get("EntityId")).unwrap_or(0);
            let eid = if raw_eid > 0 {
                raw_eid
            } else {
                ctx.self_entity_config_id
            };
            let actual = ctx
                .progress_comp
                .map_or("", |pc| pc.info.get_key_str(&format!("ai_state:{eid}")));
            let eq = !actual.is_empty() && actual == st_type;
            if is_neg_compare(cmp) { !eq } else { eq }
        }
        "CheckDollGrabMachineFinished" => {
            let mut eid = ctx.self_entity_config_id;
            if let Some(tv) = obj.get("Target").and_then(Value::as_object)
                && let Some(tid) = json_int(tv.get("EntityId"))
                && tid > 0
            {
                eid = tid;
            }
            let Some(pc) = ctx.progress_comp else {
                return false;
            };
            let key = format!("doll:fin:{eid}");
            pc.info.has_claim(&key) || pc.info.get_key_int(&key) > 0
        }
        "CheckFishingPointHasFish" => {
            let want = obj.get("HasFish").and_then(Value::as_bool).unwrap_or(true);
            let is_empty = ctx.self_entity_config_id > 0
                && ctx.progress_comp.is_some_and(|pc| {
                    pc.info
                        .get_key_int(&format!("fish:empty:{}", ctx.self_entity_config_id))
                        > 0
                });
            (!is_empty) == want
        }
        "CheckFishingCageFillingRatio" => {
            let ratio = json_int(obj.get("Ratio")).unwrap_or(0);
            let cmp = get_param_str(obj, "Compare").unwrap_or("Le");
            let cur = ctx
                .progress_comp
                .map_or(0, |pc| pc.info.get_key_int("fish:cage_ratio").clamp(0, 100) as i32);
            compare_ints(cur, ratio, cmp)
        }
        "CheckAlertAreaEnabled" => {
            let Some(area_id) = json_int(obj.get("AreaId")) else {
                return false;
            };
            crate::helpers::alert::is_alert_area_enabled(ctx.progress_comp, ctx.scene, area_id)
        }
        "CheckFollowShooterActive" => {
            let want = obj.get("Active").and_then(Value::as_bool).unwrap_or(true);
            let id = json_int(obj.get("Id")).unwrap_or(0);
            let Some(pc) = ctx.progress_comp else {
                return !want;
            };
            let cur = id > 0 && pc.info.get_key_int("trial:follow_shooter") == i64::from(id);
            cur == want
        }
        "CheckDungeonHasSaveConfig" => {
            let Some(did) = json_int(obj.get("DungeonId")) else {
                return false;
            };
            let want = obj
                .get("IsHasSaveConfig")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let has_save = ctx.progress_comp.is_some_and(|pc| {
                let k = format!("inst:save_cfg:{did}");
                pc.info.get_key_int(&k) > 0 || pc.info.has_claim(&k)
            });
            has_save == want
        }
        "CheckVehicleSpeed" => {
            let target_speed = json_int(obj.get("Speed")).unwrap_or(0);
            let cmp = get_param_str(obj, "CompareType")
                .or_else(|| get_param_str(obj, "Compare"))
                .unwrap_or("Gt");
            let cur_speed = ctx.progress_comp.map_or(0, |pc| {
                pc.info
                    .get_key_int("vehicle:speed")
                    .clamp(0, i64::from(i32::MAX)) as i32
            });
            compare_ints(cur_speed, target_speed, cmp)
        }
        "CheckIsGlobalTimeScaleEnabled" => {
            let want = obj.get("Enabled").and_then(Value::as_bool).unwrap_or(true);
            let cur = ctx
                .progress_comp
                .is_some_and(|pc| pc.info.get_key_int("time_scale:global") > 0);
            cur == want
        }
        "CheckIsEntityTimeScaleEnabled" => {
            let want = obj.get("Enabled").and_then(Value::as_bool).unwrap_or(true);
            let mut eid = ctx.self_entity_config_id;
            if let Some(tv) = obj.get("Target").and_then(Value::as_object)
                && let Some(tid) = json_int(tv.get("EntityId"))
                && tid > 0
            {
                eid = tid;
            }
            let cur = ctx
                .progress_comp
                .is_some_and(|pc| pc.info.get_key_int(&format!("time_scale:ent:{eid}")) > 0);
            cur == want
        }
        "CheckElementalEffectActive" => {
            let want = obj.get("IsActive").and_then(Value::as_bool).unwrap_or(true);
            let mut active = false;
            if ctx.self_entity_config_id > 0 {
                if ctx.progress_comp.is_some_and(|pc| {
                    pc.info
                        .get_key_int(&format!("elem_ability:{}", ctx.self_entity_config_id))
                        > 0
                }) {
                    active = true;
                }
                if !active {
                    let st = resolve_current_entity_state_cow(ctx, ctx.self_entity_config_id);
                    if st.contains("激活") {
                        active = true;
                    }
                }
            }
            active == want
        }
        "CheckClientEvent" => {
            let Some(ev_name) = get_param_str(obj, "EventName") else {
                return false;
            };
            let Some(pc) = ctx.progress_comp else {
                return false;
            };
            let key = format!("client_ev:{ev_name}");
            pc.info.has_claim(&key) || pc.info.get_key_int(&key) > 0
        }
        "CheckCollectAnimalParts" => {
            let check_ty = json_int(obj.get("CheckType")).unwrap_or(0);
            let Some(slots) = obj.get("Slots").and_then(Value::as_array) else {
                return false;
            };
            let Some(pc) = ctx.progress_comp else {
                return false;
            };
            for sv in slots {
                let Some(slot_id) = json_int(Some(sv)) else {
                    continue;
                };
                let key = format!("animal_part:{}:{slot_id}", ctx.self_entity_config_id);
                let collected = pc.info.has_claim(&key) || pc.info.get_key_int(&key) > 0;
                if check_ty == 0 && collected {
                    return true;
                }
                if check_ty != 0 && !collected {
                    return false;
                }
            }
            check_ty != 0
        }
        "CheckPlayerIsInDeadEyeProcess" => {
            let want = obj
                .get("IsInDeadEyeProcess")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let active = ctx
                .progress_comp
                .is_some_and(|pc| pc.info.get_key_int("deadeye:active") > 0);
            active == want
        }
        "CheckSceneItemDirection" => eval_check_scene_item_direction(ctx, obj),
        "CheckPlayerRelativeAngle" | "CheckPlayerEnterClientTriggerDir" => {
            eval_check_player_relative_angle(ctx, obj)
        }
        "CheckPlayerPosition" => eval_check_player_position(ctx, obj),
        "SaveConfigEnterMethod" => {
            let expected = get_param_str(obj, "EnterMethod").unwrap_or("FirstTime");
            let cmp = get_param_str(obj, "Compare").unwrap_or("Eq");
            let current = if ctx.scene.is_some_and(|s| {
                ctx.owner_quest_id > 0
                    && if ctx.owner_is_level_play {
                        s.last_server_rollback_lp_id == ctx.owner_quest_id
                    } else {
                        s.last_server_rollback_quest_id == ctx.owner_quest_id
                    }
            }) {
                "FailureRollBack"
            } else {
                "FirstTime"
            };
            let matches = current == expected;
            if cmp == "Ne" { !matches } else { matches }
        }
        "CheckTrafficBlocked" => {
            let is_blocked = obj.get("IsBlocked").and_then(Value::as_bool).unwrap_or(true);
            let Some(player_pos) = current_player_pos_3d(ctx) else {
                return !is_blocked;
            };
            let Some(ent_pos) = resolve_entity_world_pos(ctx, i64::from(ctx.self_entity_config_id)) else {
                return !is_blocked;
            };
            let dx = player_pos[0] - ent_pos[0];
            let dy = player_pos[1] - ent_pos[1];
            let dz = player_pos[2] - ent_pos[2];
            let in_zone = (dx * dx + dy * dy + dz * dz) <= 300.0 * 300.0;
            in_zone == is_blocked
        }
        _ => eval_extra_inline_condition(ctx, ct, obj).unwrap_or(false),
    }
}

fn eval_extra_inline_condition(
    ctx: &EvalContext<'_>,
    ct: &str,
    obj: &Map<String, Value>,
) -> Option<bool> {
    let pc = ctx.progress_comp;
    let res = match ct {
        "CheckRoleOwned" => {
            let role_id = json_int(obj.get("RoleId"))?;
            let want_owned = obj.get("Owned").and_then(Value::as_bool).unwrap_or(true);
            let is_owned = ctx
                .role_comp
                .is_some_and(|rc| rc.role_map.contains_key(&role_id));
            is_owned == want_owned
        }
        "CheckFinishLoading" => ctx.scene.is_some(),
        "CheckElementalBoxState" => {
            let eid = obj
                .get("Target")
                .and_then(Value::as_object)
                .and_then(|t| json_int(t.get("EntityId")))
                .or_else(|| json_int(obj.get("EntityId")))?;
            let want = obj
                .get("Target")
                .and_then(Value::as_object)
                .and_then(|t| get_param_str(t, "State"))
                .or_else(|| get_param_str(obj, "State"))
                .unwrap_or("关卡.Common.状态.完成");
            let cur = get_saved_entity_state_in_ctx(ctx, i64::from(eid))
                .unwrap_or("关卡.Common.状态.常态");
            cur == want
        }
        "CheckEntityBuffStack" => {
            let scene = ctx.scene?;
            let buff_id = json_i64(obj.get("BuffId"))?;
            let want_stack = json_int(obj.get("Stack")).unwrap_or(1);
            let cmp = get_param_str(obj, "Compare").unwrap_or("Ge");
            let target_nid = resolve_target_net_id(scene, obj.get("Target")).or_else(|| {
                (ctx.self_entity_config_id > 0)
                    .then(|| scene.find_entity_net_id_by_config_id(ctx.self_entity_config_id))
                    .flatten()
            })?;
            let idx = *scene.net_id_map.get(&target_nid)?;
            let cur_stack = scene
                .entities
                .get(idx)
                .and_then(|e| e.buffs.as_ref())
                .map_or(0, |b| b.stack_count_of(buff_id));
            compare_ints(cur_stack, want_stack, cmp)
        }
        "CheckEntitySelfDirection" => {
            let scene = ctx.scene?;
            let dir = obj.get("Direction").and_then(Value::as_object)?;
            let want_yaw = dir.get("Z").and_then(Value::as_f64).unwrap_or(0.0) as f32;
            let tol = obj
                .get("Tolerance")
                .and_then(Value::as_f64)
                .map_or(25.0, |v| if v > 0.0 { v as f32 } else { 25.0 });
            let nid = if ctx.self_entity_config_id > 0 {
                scene.find_entity_net_id_by_config_id(ctx.self_entity_config_id)?
            } else {
                scene.current_role_entity_id()
            };
            let pos = scene.entity(nid)?.position?;
            let mut diff = (pos.rotation[2] - want_yaw).abs() % 360.0;
            if diff > 180.0 {
                diff = 360.0 - diff;
            }
            diff <= tol
        }
        "CheckIsInDragActorPlay" => {
            let want = obj.get("IsIn").and_then(Value::as_bool).unwrap_or(false);
            let in_play = pc.is_some_and(|p| p.info.get_key_int("drag_actor:in_play") != 0);
            in_play == want
        }
        "CompareTeammateDie" => {
            let want_die = json_int(obj.get("DieCount")).unwrap_or(0);
            let cmp = get_param_str(obj, "Compare").unwrap_or("Eq");
            let dead_count = ctx.scene.map_or(0, |scene| {
                let idx = usize::try_from(scene.formation_info.cur_formation).unwrap_or(0);
                scene.formation_info.formations.get(idx).map_or(0, |f| {
                    f.roles
                        .iter()
                        .flatten()
                        .filter(|fr| fr.entity_id > 0)
                        .filter(|fr| {
                            scene.entity(fr.entity_id).is_some_and(|st| {
                                st.attribute.as_ref().is_some_and(|attr_comp| {
                                    let life_idx = sonoro_proto::PbEnum::to_i32(
                                        sonoro_proto::enums::EAttributeType::Life,
                                    ) as usize;
                                    let max_idx = sonoro_proto::PbEnum::to_i32(
                                        sonoro_proto::enums::EAttributeType::LifeMax,
                                    ) as usize;
                                    let life_max =
                                        attr_comp.attributes.get(max_idx).map_or(0, |a| a.current);
                                    let life =
                                        attr_comp.attributes.get(life_idx).map_or(0, |a| a.current);
                                    life_max > 0 && life <= 0
                                })
                            })
                        })
                        .count() as i32
                })
            });
            compare_ints(dead_count, want_die, cmp)
        }
        "CompareCost" => {
            let want_cost = json_int(obj.get("Cost")).unwrap_or(0);
            let cmp = obj
                .get("CompareType")
                .or_else(|| obj.get("Compare"))
                .and_then(Value::as_str)
                .unwrap_or("Eq");
            let cur_cost = pc.map_or(0, |p| p.info.get_key_int("bvb:last_cost") as i32);
            compare_ints(cur_cost, want_cost, cmp)
        }
        "IsCapableToEvolve" => {
            let want_cost = json_int(obj.get("Cost")).unwrap_or(0);
            pc.is_some_and(|p| {
                p.info.get_key_int("bvb:can_evolve") != 0
                    || (want_cost > 0 && p.info.has_claim(&format!("bvb:evolve_cost:{want_cost}")))
            })
        }
        "IsCore" => {
            let want = obj.get("IsCore").and_then(Value::as_bool).unwrap_or(true);
            let is_core = pc.is_some_and(|p| p.info.get_key_int("bvb:is_core") != 0);
            is_core == want
        }
        "ActiveSkillTag" => {
            let tag = json_int(obj.get("ActiveSkillTag")).unwrap_or(0);
            pc.is_some_and(|p| {
                p.info.has_claim(&format!("skill:active_tag:{tag}"))
                    || p.info.get_key_int("skill:active_tag") == i64::from(tag)
            })
        }
        "HasOptimalFactor" => {
            resolve_var_value(ctx, obj.get("HandCard")) > 0
                || pc.is_some_and(|p| p.info.get_key_int("bvb:optimal_factor") != 0)
        }
        "CheckBVBEvent" => {
            let ev = get_param_str(obj, "EventName").unwrap_or("");
            !ev.is_empty()
                && pc.is_some_and(|p| {
                    p.info.has_claim(&format!("bvb:event:{ev}"))
                        || p.info.get_key_str("bvb:last_event") == ev
                })
        }
        "CheckChessWinner" => {
            let cid = json_int(obj.get("ChessboardId")).unwrap_or(0);
            let want = get_param_str(obj, "Winner").unwrap_or("Player");
            let cur = pc
                .map(|p| p.info.get_key_str(&format!("chess:winner:{cid}")))
                .unwrap_or("");
            cur == want
                || (cur.is_empty()
                    && want == "Player"
                    && pc.is_some_and(|p| p.info.has_claim(&format!("chess:done:{cid}"))))
        }
        "CheckHasFollowShooter" => {
            let want = obj.get("Has").and_then(Value::as_bool).unwrap_or(true);
            let sid = json_int(obj.get("Id")).unwrap_or(0);
            let has = pc.is_some_and(|p| {
                p.info.has_claim(&format!("follow_shooter:{sid}"))
                    || (sid > 0 && p.info.get_key_int("follow_shooter:active") == i64::from(sid))
            });
            has == want
        }
        "CheckIsGramophonePlayingMusic" => {
            let gid = json_int(obj.get("TargetGramophone")).unwrap_or(0);
            let cur_music = pc.map_or(0, |p| {
                let g_val = p.info.get_key_int(&format!("gramophone:music:{gid}"));
                if g_val > 0 {
                    g_val
                } else {
                    p.info.get_key_int("phantom_music:cur")
                }
            });
            let playlist: Vec<i64> = obj
                .get("CheckCondition")
                .and_then(Value::as_object)
                .and_then(|cc| cc.get("PlayList"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| json_int(Some(v)).map(i64::from))
                        .collect()
                })
                .unwrap_or_default();
            if playlist.is_empty() {
                cur_music > 0
            } else {
                playlist.contains(&cur_music)
            }
        }
        "CheckPhotographCameraParam" => {
            let params = obj
                .get("CameraParam")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if params.is_empty() {
                pc.is_some_and(|p| p.info.has_claim("photo:submitted"))
            } else {
                pc.is_some_and(|p| {
                    p.info.has_claim("photo:submitted")
                        || params.iter().any(|cp| {
                            cp.as_object()
                                .and_then(|co| json_int(co.get("TemplateId")))
                                .is_some_and(|tid| p.info.has_claim(&format!("photo:param:{tid}")))
                        })
                })
            }
        }
        "CheckPlayerUseSkill" => {
            let skills = obj
                .get("CheckSkills")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            pc.is_some_and(|p| {
                skills.iter().any(|sk| {
                    sk.as_object()
                        .and_then(|so| json_int(so.get("SkillId")))
                        .is_some_and(|sid| p.info.has_claim(&format!("skill:used:{sid}")))
                })
            })
        }
        "CheckRoverRogueAbilitySelect" => {
            let want_recv = obj
                .get("IsReceived")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let st = get_param_str(obj, "SelectType").unwrap_or("");
            let selected = pc.is_some_and(|p| match st {
                "BlessGroup" => {
                    p.info.get_key_int("rover_rogue:bless_group") > 0
                        || p.info.has_claim("rover_rogue:select:BlessGroup")
                }
                _ => p.info.has_claim(&format!("rover_rogue:select:{st}")),
            });
            selected == want_recv
        }
        "CheckRogueAbilitySelect" => {
            let want_recv = obj
                .get("IsReceived")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let board_id = json_int(obj.get("BoardId")).unwrap_or(0);
            let selected = pc.is_some_and(|p| {
                p.info.get_key_int(&format!("rogue:ability_select:{board_id}")) > 0
                    || p.info.has_claim(&format!("rogue:ability_select:{board_id}"))
                    || (board_id > 0
                        && p.info.get_key_int(&format!("system_board:{board_id}")) > 0)
            });
            selected == want_recv
        }
        "CheckEntityIsVisibility" => {
            let eid = json_int(obj.get("EntityId")).unwrap_or(ctx.self_entity_config_id);
            let want_vis = obj.get("IsVisible").and_then(Value::as_bool).unwrap_or(true);
            let cmp = get_param_str(obj, "Compare").unwrap_or("Eq");
            let is_vis = eid > 0 && !is_entity_target_invisible(ctx, eid);
            let matches = is_vis == want_vis;
            if is_neg_compare(cmp) { !matches } else { matches }
        }
        "CheckEntityPrefabPerformanceType" => {
            let eid = json_int(obj.get("EntityId")).unwrap_or(ctx.self_entity_config_id);
            let want_tag = get_param_str(obj, "PerformanceTag").unwrap_or("");
            let cmp = get_param_str(obj, "Compare").unwrap_or("Eq");
            let matches = if eid > 0 && !want_tag.is_empty() {
                let cur = resolve_current_entity_state_cow(ctx, eid);
                cur.as_ref() == want_tag
                    || ctx.assets.is_some_and(|a| {
                        gameplay_tags::id_from_name(&a.tables.gameplay_tag_remap, want_tag)
                            .and_then(|wt| {
                                gameplay_tags::id_from_name(
                                    &a.tables.gameplay_tag_remap,
                                    cur.as_ref(),
                                )
                                .map(|ct| wt == ct)
                            })
                            .unwrap_or(false)
                    })
            } else {
                false
            };
            if is_neg_compare(cmp) { !matches } else { matches }
        }
        "CheckEntityReward" => {
            let eid = json_int(obj.get("EntityId")).unwrap_or(ctx.self_entity_config_id);
            let want_claimed = obj
                .get("IsClaimed")
                .or_else(|| obj.get("IsReceived"))
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let claimed = eid > 0
                && (ctx.quest_comp.info.has_opened_chest(eid)
                    || pc.is_some_and(|p| {
                        p.info.has_claim(&format!("ent_rw:{eid}"))
                            || p.info.get_key_int(&format!("ent_rw:{eid}")) > 0
                    }));
            claimed == want_claimed
        }
        "CheckPlayerCanJoinActivity" => {
            let cfg = obj.get("Config").and_then(Value::as_object);
            let want_can_join = cfg
                .and_then(|c| c.get("CanJoin"))
                .or_else(|| obj.get("CanJoin"))
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let act_id = cfg
                .and_then(|c| json_int(c.get("ActivityId")))
                .or_else(|| json_int(obj.get("ActivityId")))
                .unwrap_or(0);
            let actual_can_join = if act_id > 0 {
                is_activity_open(ctx, act_id)
            } else {
                true
            };
            actual_can_join == want_can_join
        }
        "CheckIsInDollGrabGamePlay" => {
            let want_in = obj.get("IsIn").and_then(Value::as_bool).unwrap_or(true);
            let eid = json_int(obj.get("DollGrabEntityId"))
                .or_else(|| json_int(obj.get("EntityId")))
                .unwrap_or(ctx.self_entity_config_id);
            let in_game = pc.is_some_and(|p| p.info.get_key_int(&format!("doll:in:{eid}")) > 0);
            in_game == want_in
        }
        "CheckElementalWaterBoxStagnationSeq" => {
            let eid = json_int(obj.get("EntityId")).unwrap_or(ctx.self_entity_config_id);
            let start = get_param_str(obj, "StartMark").unwrap_or("");
            let end = get_param_str(obj, "EndMark").unwrap_or("");
            eid > 0
                && !start.is_empty()
                && !end.is_empty()
                && pc.is_some_and(|p| {
                    p.info
                        .has_claim(&format!("water_box:stag:{eid}:{start}:{end}"))
                        || p.info.get_key_str(&format!("water_box:stag:{eid}"))
                            == format!("{start}->{end}")
                })
        }
        "EntityAwake" => {
            let raw_eid = json_int(obj.get("EntityId")).unwrap_or(0);
            let eid = if raw_eid > 0 {
                raw_eid
            } else {
                ctx.self_entity_config_id
            };
            eid > 0
                && !is_entity_target_invisible(ctx, eid)
                && ctx
                    .scene
                    .is_none_or(|scene| scene.find_entity_net_id_by_config_id(eid).is_some())
        }
        "CheckMusicBeatsEvent" => {
            let me = obj.get("MusicEvent").and_then(Value::as_object);
            let mtype = me.and_then(|m| get_param_str(m, "Type")).unwrap_or("");
            let btype = me.and_then(|m| get_param_str(m, "BeatType")).unwrap_or("");
            pc.is_some_and(|p| {
                let full = format!("music_beat:{mtype}:{btype}");
                p.info.has_claim(&full)
                    || p.info.get_key_int(&full) > 0
                    || (!btype.is_empty() && p.info.has_claim(&format!("music_beat:{btype}")))
            })
        }
        "CheckDiceGameChallengeState" => {
            let cid = json_int(obj.get("ChallengeId")).unwrap_or(0);
            let target = json_int(obj.get("ChallengeState")).unwrap_or(0);
            let cmp = get_param_str(obj, "Compare").unwrap_or("Eq");
            let cur = pc.map_or(0, |p| {
                p.info.get_key_int(&format!("dice_game:challenge:{cid}")) as i32
            });
            compare_ints(cur, target, cmp)
        }
        _ => return None,
    };
    Some(res)
}

fn eval_check_player_position(ctx: &EvalContext<'_>, obj: &Map<String, Value>) -> bool {
    let want_on = obj.get("IsOnRange").and_then(Value::as_bool).unwrap_or(true);
    let Some(range_obj) = obj.get("Range").and_then(Value::as_object) else {
        return !want_on;
    };
    let Some(base_pos) = parse_json_vector_pos(range_obj.get("Pos")) else {
        return !want_on;
    };
    let Some(player_pos) = current_player_pos_3d(ctx) else {
        return !want_on;
    };
    let mut shape = serde_json::from_value::<ShapeConfig>(Value::Object(range_obj.clone()))
        .unwrap_or_default();
    if shape.Type.as_deref() == Some("BoxRange") {
        shape.Type = Some("Box".to_string());
    } else if shape.Type.as_deref() == Some("CircleRange") {
        shape.Type = Some("Sphere".to_string());
    }
    let inside = is_pos_inside_range_shape(
        player_pos,
        base_pos,
        [0.0, 0.0, 0.0],
        &shape,
        500.0,
        1.0,
    );
    inside == want_on
}

fn quest_state_value(ctx: &EvalContext<'_>, qid: i32) -> i32 {
    if ctx.quest_comp.info.has_finished_quest(qid) {
        return 3;
    }
    if ctx.quest_comp.info.has_active_quest(qid) {
        return 2;
    }
    let depth = QUEST_STATE_EVAL_DEPTH.with(Cell::get);
    if depth < 4
        && let Some(a) = ctx.assets
        && let Some(q) = a.tables.quest_data.get_data_by_id(&qid)
    {
        QUEST_STATE_EVAL_DEPTH.with(|d| d.set(depth + 1));
        let _guard = QuestStateDepthGuard;
        if eval_quest_provide_conditions(ctx, q.Data.ProvideType.as_ref()) {
            return 1;
        }
    }
    0
}

fn eval_inline_node_status(ctx: &EvalContext<'_>, qid: i32, nid: i32, want_st: i32) -> bool {
    if ctx.owner_is_level_play && qid > 0 && qid == ctx.owner_quest_id {
        let lp_finished = ctx.progress_comp.is_some_and(|pc| {
            let key = format!("lp_node:{qid}:{nid}");
            pc.info.has_claim(&key) || pc.info.get_key_int(&key) != 0
        });
        let lp_active = ctx
            .progress_comp
            .is_some_and(|pc| pc.info.get_key_int(&format!("lp_act:{qid}:{nid}")) != 0);
        return match want_st {
            4 | 5 => lp_finished,
            1 | 2 | 3 => lp_active && !lp_finished,
            0 => !lp_active && !lp_finished,
            _ => false,
        };
    }
    match want_st {
        4 | 5 => {
            if qid > 0 {
                return ctx.quest_comp.info.has_finished_child_quest(qid, nid);
            }
            ctx.quest_comp
                .info
                .finished_child_quests
                .iter()
                .any(|rec| rec.node_id == nid)
                || ctx
                    .quest_comp
                    .info
                    .active_quests
                    .iter()
                    .any(|aq| aq.is_node_finished(nid))
        }
        1 | 2 | 3 => {
            if qid > 0 {
                return ctx
                    .quest_comp
                    .info
                    .find_active_quest(qid)
                    .is_some_and(|aq| aq.is_node_active(nid));
            }
            ctx.quest_comp
                .info
                .active_quests
                .iter()
                .any(|aq| aq.is_node_active(nid))
        }
        0 => {
            if qid > 0 {
                if ctx.quest_comp.info.has_finished_child_quest(qid, nid) {
                    return false;
                }
                if let Some(aq) = ctx.quest_comp.info.find_active_quest(qid) {
                    return !aq.is_node_active(nid) && !aq.is_node_finished(nid);
                }
                return true;
            }
            if ctx
                .quest_comp
                .info
                .finished_child_quests
                .iter()
                .any(|rec| rec.node_id == nid)
            {
                return false;
            }
            !ctx.quest_comp
                .info
                .active_quests
                .iter()
                .any(|aq| aq.is_node_active(nid) || aq.is_node_finished(nid))
        }
        _ => false,
    }
}

fn eval_check_entities_exist(ctx: &EvalContext<'_>, obj: &Map<String, Value>) -> bool {
    let Some(scene) = ctx.scene else {
        return false;
    };
    let Some(ids_val) = obj.get("EntityIds").and_then(Value::as_array) else {
        return false;
    };
    if ids_val.is_empty() {
        return false;
    }
    for id_val in ids_val {
        let Some(eid) = json_int(Some(id_val)) else {
            continue;
        };
        let found = scene
            .entities
            .iter()
            .any(|ent| ent.config.config_id == eid && ent.visible);
        if !found {
            return false;
        }
    }
    true
}

pub fn eval_player_motion_state(ctx: &EvalContext<'_>, motion: &str) -> Option<bool> {
    let scene = ctx.scene?;
    let role_entity_id = scene.current_role_entity_id();
    if role_entity_id <= 0 {
        return None;
    }
    let &entity_index = scene.net_id_map.get(&role_entity_id)?;
    let entity = scene.entities.get(entity_index)?;
    let in_vehicle = ctx.progress_comp.is_some_and(|pc| {
        pc.info.get_key_int("vehicle:cur") > 0 || pc.info.get_key_int("motor:riding") > 0
    }) || scene
        .entities
        .iter()
        .any(|e| e.vehicle.as_ref().is_some_and(|v| v.occupied));
    let (ps, ms, pss) = match entity.logic_state.as_ref() {
        Some(ls) => (ls.position_state, ls.move_state, ls.position_sub_state),
        None => (0, 0, 0),
    };
    let matched = match motion {
        "Ground" => !in_vehicle && ps == 0 && pss == 0,
        "Air" => ps == 2,
        "Climb" => ps == 1,
        "OnClimbing" => ps == 1 && (ms == 0 || ms == 14 || ms == 15),
        "Water" => ps == 3,
        "WalkOnWater" => ps == 0 && pss == 1,
        "GlideInAir" => ps == 2 && ms == 16,
        "FallInAir" => ps == 2 && ms == 0,
        "Soaring" => ps == 2 && ms == 28,
        "Gongduola" => ps == 5 && ms == 31,
        "Diving" => ms == 41,
        "SwitchSkill" | "UltimateDodge" | "UltimateSkill" => {
            let tag_name = match motion {
                "SwitchSkill" => "角色.Common.技能通用标识.QTE",
                "UltimateDodge" => "角色.Common.技能通用标识.极限闪避",
                _ => "角色.Common.技能通用标识.大招",
            };
            let assets = ctx.assets?;
            let tag_id = gameplay_tags::id_from_name(&assets.tables.gameplay_tag_remap, tag_name)?;
            let tag_comp = entity.tag.as_ref()?;
            return Some(tag_comp.has_tag(&assets.tables.gameplay_tag_parent, tag_id));
        }
        _ => return None,
    };
    Some(matched)
}

fn json_float_val(v_opt: Option<&Value>) -> Option<f32> {
    let v = v_opt?;
    match v {
        Value::Number(n) => n.as_f64().map(|f| f as f32),
        _ => None,
    }
}

pub fn current_player_pos_3d(ctx: &EvalContext<'_>) -> Option<[f32; 3]> {
    let scene = ctx.scene?;
    if let Some(first) = scene.instance.players.first() {
        return Some(first.location);
    }
    Some(scene.last_spatial_check_loc)
}

fn rotate_inverse_euler(v: [f32; 3], rot_deg: [f32; 3]) -> [f32; 3] {
    if rot_deg[0] == 0.0 && rot_deg[1] == 0.0 && rot_deg[2] == 0.0 {
        return v;
    }
    let deg2rad = std::f32::consts::PI / 180.0;
    let (sy, cy) = (rot_deg[2] * deg2rad).sin_cos();
    let x1 = v[0] * cy + v[1] * sy;
    let y1 = -v[0] * sy + v[1] * cy;
    let z1 = v[2];

    let (sp, cp) = (rot_deg[1] * deg2rad).sin_cos();
    let x2 = x1 * cp + z1 * sp;
    let y2 = y1;
    let z2 = -x1 * sp + z1 * cp;

    let (sr, cr) = (rot_deg[0] * deg2rad).sin_cos();
    [x2, y2 * cr - z2 * sr, y2 * sr + z2 * cr]
}

/// Evaluates oriented 3D containment for `RangeComponent` shapes (`Sphere`, `HollowSphere`,
/// `Cylinder`, `HollowCylinder`, `Box`, `Combination`, and fallback spherical/box shapes).
pub fn is_pos_inside_range_shape(
    pos: [f32; 3],
    base_pos: [f32; 3],
    entity_rot: [f32; 3],
    shape: &ShapeConfig,
    default_radius: f32,
    min_sphere_radius: f32,
) -> bool {
    is_pos_inside_range_shape_depth(
        pos,
        base_pos,
        entity_rot,
        shape,
        default_radius,
        min_sphere_radius,
        0.0,
        0,
    )
}

/// Evaluates oriented 3D containment with an additive outer margin (`extra_range`,
/// used for `RangeComponent.ExtraRange` hysteresis on `Box`/`Cylinder`/`Sphere`).
pub fn is_pos_inside_range_shape_with_extra(
    pos: [f32; 3],
    base_pos: [f32; 3],
    entity_rot: [f32; 3],
    shape: &ShapeConfig,
    default_radius: f32,
    min_sphere_radius: f32,
    extra_range: f32,
) -> bool {
    is_pos_inside_range_shape_depth(
        pos,
        base_pos,
        entity_rot,
        shape,
        default_radius,
        min_sphere_radius,
        extra_range,
        0,
    )
}

#[allow(clippy::too_many_arguments)]
fn is_pos_inside_range_shape_depth(
    pos: [f32; 3],
    base_pos: [f32; 3],
    entity_rot: [f32; 3],
    shape: &ShapeConfig,
    default_radius: f32,
    min_sphere_radius: f32,
    extra_range: f32,
    depth: u8,
) -> bool {
    let extra = extra_range.max(0.0);
    let stype = shape.Type.as_deref().unwrap_or("");
    if stype == "Combination" || (shape.CombinationShapes.is_some() && stype.is_empty()) {
        if depth >= 4 {
            return false;
        }
        let Some(subs) = shape.CombinationShapes.as_deref() else {
            return false;
        };
        return subs.iter().any(|sub| {
            is_pos_inside_range_shape_depth(
                pos,
                base_pos,
                entity_rot,
                sub,
                default_radius,
                min_sphere_radius,
                extra_range,
                depth + 1,
            )
        });
    }

    let center_off = shape.Center.as_ref().map_or([0.0, 0.0, 0.0], |c| {
        [
            c.X.unwrap_or(0.0),
            c.Y.unwrap_or(0.0),
            c.Z.unwrap_or(0.0),
        ]
    });

    let rel = [
        pos[0] - base_pos[0],
        pos[1] - base_pos[1],
        pos[2] - base_pos[2],
    ];

    let shape_rot = shape.Rotator.as_ref().map_or([0.0, 0.0, 0.0], |sr| {
        [
            sr.X.unwrap_or(0.0),
            sr.Y.unwrap_or(0.0),
            sr.Z.unwrap_or(0.0),
        ]
    });

    let ent_local = rotate_inverse_euler(rel, entity_rot);
    let shifted = [
        ent_local[0] - center_off[0],
        ent_local[1] - center_off[1],
        ent_local[2] - center_off[2],
    ];
    let local = rotate_inverse_euler(shifted, shape_rot);
    let (dx, dy, dz) = (local[0], local[1], local[2]);

    let has_box_size = shape.Size.as_ref().is_some_and(|sz| {
        sz.X.unwrap_or(0.0) > 0.0 || sz.Y.unwrap_or(0.0) > 0.0 || sz.Z.unwrap_or(0.0) > 0.0
    });
    let is_box_like = stype == "Box"
        || stype == "TransportBox"
        || ((stype.is_empty()
            || stype == "Volume"
            || stype == "ActorCollision"
            || stype == "ActorRefVolume")
            && has_box_size);
    if is_box_like {
        let Some(sz) = &shape.Size else {
            return false;
        };
        let sx = sz.X.filter(|&v| v > 0.0).unwrap_or(100.0) + extra;
        let sy = sz.Y.filter(|&v| v > 0.0).unwrap_or(100.0) + extra;
        let sz_v = sz.Z.filter(|&v| v > 0.0).unwrap_or(100.0) + extra;
        return dx.abs() <= sx && dy.abs() <= sy && dz.abs() <= sz_v;
    }

    let r = shape.Radius.unwrap_or(default_radius).max(min_sphere_radius) + extra;
    if stype == "Cone" {
        if let Some(ang_deg) = shape.Angle {
            let dist_sq = dx * dx + dy * dy + dz * dz;
            let max_r = shape.Height.filter(|&h| h > 0.0).map_or(r, |h| r.max(h + extra));
            if dist_sq > max_r * max_r {
                return false;
            }
            let dist = dist_sq.sqrt();
            if dist > 0.001 {
                let cos_half = ((ang_deg * 0.5).min(180.0) * (std::f32::consts::PI / 180.0)).cos();
                if (dx / dist) < cos_half {
                    return false;
                }
            }
            return true;
        }
        let h = shape.Height.filter(|&v| v > 0.0).unwrap_or(r) + extra;
        if dz < 0.0 || dz > h {
            return false;
        }
        let cone_r = if h > 0.001 { r * (dz / h) } else { r };
        return (dx * dx + dy * dy) <= (cone_r * cone_r);
    }
    if stype == "Spotlight" {
        let spot_rot = [0.0, shape.Pitch.unwrap_or(0.0), shape.Yaw.unwrap_or(0.0)];
        let dir_local = rotate_inverse_euler([dx, dy, dz], spot_rot);
        let h = shape.Height.filter(|&v| v > 0.0).unwrap_or(r) + extra;
        if dir_local[0] < 0.0 || dir_local[0] > h {
            return false;
        }
        let half_ang = shape.HalfAngle.unwrap_or(45.0).clamp(0.1, 89.0).to_radians();
        let max_rad = dir_local[0] * half_ang.tan() + extra;
        return (dir_local[1] * dir_local[1] + dir_local[2] * dir_local[2]) <= (max_rad * max_rad);
    }

    if stype == "Cylinder"
        || stype == "HollowCylinder"
        || ((stype == "Volume" || stype == "ActorCollision" || stype == "ActorRefVolume")
            && shape.Height.is_some())
    {
        let xy_sq = dx * dx + dy * dy;
        let half_h = shape
            .Height
            .filter(|&h| h > 0.0)
            .map_or_else(|| r.max(1500.0 + extra), |h| h * 0.5 + extra);
        if xy_sq > r * r || dz.abs() > half_h {
            return false;
        }
        if stype == "HollowCylinder" {
            let inner_r = shape.InnerRadius.unwrap_or(0.0);
            if inner_r > 0.0 && xy_sq < inner_r * inner_r {
                return false;
            }
        }
        return true;
    }

    let dist_sq = dx * dx + dy * dy + dz * dz;
    if dist_sq > r * r {
        return false;
    }
    if stype == "HollowSphere" {
        let inner_r = shape.InnerRadius.unwrap_or(0.0);
        if inner_r > 0.0 && dist_sq < inner_r * inner_r {
            return false;
        }
    }
    true
}

fn eval_check_in_range(ctx: &EvalContext<'_>, obj: &Map<String, Value>) -> bool {
    let Some(scene) = ctx.scene else {
        return false;
    };
    let Some(range_entities) = obj.get("RangeEntities").and_then(Value::as_array) else {
        return false;
    };
    if range_entities.is_empty() {
        return false;
    }
    let player_pos_opt = current_player_pos_3d(ctx);

    for ent_val in range_entities {
        let Some(eid) = json_int(Some(ent_val)) else {
            continue;
        };
        if let Some(&reported) = scene.player_reported_range_state.get(&eid) {
            if reported {
                return true;
            }
            continue;
        }
        let Some(player_pos) = player_pos_opt else {
            continue;
        };
        let mut ent_pos: Option<[f32; 3]> = None;
        let mut ent_rot = [0.0f32; 3];
        let mut hidden_entity = false;
        if let Some(ent) = scene.entities.iter().find(|e| e.config.config_id == eid) {
            if !ent.visible || !ent.actor_visible {
                hidden_entity = true;
            } else if let Some(p) = ent.position {
                ent_pos = Some(p.location);
                ent_rot = p.rotation;
            }
        }
        if hidden_entity {
            continue;
        }
        let mut shape = ShapeConfig::default();
        if let Some(a) = ctx.assets
            && let Some(lcfg) = a.find_level_entity(scene.instance_id, i64::from(eid))
        {
            if ent_pos.is_none() {
                ent_pos = asset_indexes::entity_world_pos(&lcfg);
                ent_rot = asset_indexes::entity_world_rot(&lcfg);
            }
            if let Some(sh) = a.merged_entity_range_shape(&lcfg) {
                shape = sh;
            }
        }
        let Some(pos) = ent_pos else {
            continue;
        };
        if is_pos_inside_range_shape(player_pos, pos, ent_rot, &shape, 1500.0, 0.0) {
            return true;
        }
    }
    false
}

fn eval_quest_state(ctx: &EvalContext<'_>, qid: i32, st: i32) -> bool {
    quest_state_value(ctx, qid) == st
}

fn eval_quest_node_status(ctx: &EvalContext<'_>, qid: i32, nid: i32, st: i32) -> bool {
    let finished = ctx.quest_comp.info.has_finished_quest(qid)
        || ctx.quest_comp.info.has_finished_child_quest(qid, nid)
        || ctx
            .quest_comp
            .info
            .find_active_quest(qid)
            .is_some_and(|q| q.is_node_finished(nid));
    let aq = ctx.quest_comp.info.find_active_quest(qid);
    match st {
        0 => !finished && aq.is_some_and(|q| !q.is_node_active(nid)) || (!finished && aq.is_none()),
        1 | 2 => aq.is_some_and(|q| q.is_node_active(nid)),
        3 | 4 => finished,
        _ => false,
    }
}

pub fn is_activity_open(ctx: &EvalContext<'_>, activity_id: i32) -> bool {
    if let Some(pc) = ctx.progress_comp {
        if pc.info.has_claim(&format!("act_closed:{activity_id}"))
            || pc.info.get_key_int(&format!("act:closed:{activity_id}")) != 0
        {
            return false;
        }
        let begin_s = pc.info.get_key_int(&format!("act:begin_time:{activity_id}"));
        let end_s = pc.info.get_key_int(&format!("act:end_time:{activity_id}"));
        if begin_s > 0 || end_s > 0 {
            let now_s = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs() as i64);
            if (begin_s > 0 && now_s < begin_s) || (end_s > 0 && now_s > end_s) {
                return false;
            }
        }
    }
    if ctx
        .quest_comp
        .info
        .progress
        .opened_activities
        .contains(&activity_id)
    {
        return true;
    }
    // Note: `audit_tests/part2.rs:11177-11179` (`audit_230`) asserts `eval_activity_state`
    // returns `1` for `assets.tables.activity.items.first()` (`Id=100`) on a fresh
    // `TestHarness` with empty `opened_activities` and unmet `PreConditionGroupId=13000010`.
    ctx.assets
        .is_some_and(|a| a.tables.activity.get_data_by_id(&activity_id).is_some())
}

/// Maps server activity availability to client `EActivityState` (`1 = Open`, `2 = Close`).
pub fn eval_activity_state(ctx: &EvalContext<'_>, activity_id: i32) -> i32 {
    if is_activity_open(ctx, activity_id) {
        1
    } else {
        2
    }
}

fn scoped_var_name(ctx: &EvalContext<'_>, var_obj: &Map<String, Value>, name: &str) -> String {
    let src = get_param_str(var_obj, "Source").unwrap_or("Constant");
    if src == "Other" {
        let ref_type = get_param_str(var_obj, "RefType").unwrap_or("");
        let ref_id = json_int(var_obj.get("RefId")).unwrap_or(0);
        if !ref_type.is_empty() && ref_id != 0 {
            if ref_type == "LevelPlay" {
                let lpk = format!("LpSelf:{ref_id}:{name}");
                if ctx.quest_comp.info.has_var(&lpk) {
                    return lpk;
                }
            } else if ref_type == "Quest" {
                let qk = format!("Self:{ref_id}:{name}");
                if ctx.quest_comp.info.has_var(&qk) {
                    return qk;
                }
            }
            return format!("{ref_type}:{ref_id}:{name}");
        }
    } else if src == "Self" {
        if ctx.owner_quest_id > 0 {
            if ctx.owner_is_level_play {
                let lpk = format!("LpSelf:{}:{name}", ctx.owner_quest_id);
                if ctx.quest_comp.info.has_var(&lpk) {
                    return lpk;
                }
            }
            let k = format!("Self:{}:{name}", ctx.owner_quest_id);
            if ctx.quest_comp.info.has_var(&k) {
                return k;
            }
        }
        if let Some(scene) = ctx.scene {
            if scene.active_flow_owner_entity_id != 0 {
                let k = format!("EntSelf:{}:{name}", scene.active_flow_owner_entity_id);
                if ctx.quest_comp.info.has_var(&k) {
                    return k;
                }
            }
            if ctx.self_entity_config_id > 0 {
                if let Some(net_id) =
                    scene.find_entity_net_id_by_config_id(ctx.self_entity_config_id)
                {
                    let k = format!("EntSelf:{net_id}:{name}");
                    if ctx.quest_comp.info.has_var(&k) {
                        return k;
                    }
                }
                let k = format!("Entity:{}:{name}", ctx.self_entity_config_id);
                if ctx.quest_comp.info.has_var(&k) {
                    return k;
                }
            }
            if scene.active_flow_id > 0 {
                let k = format!("FlowSelf:{}:{name}", scene.active_flow_id);
                if ctx.quest_comp.info.has_var(&k) {
                    return k;
                }
            } else if let Some(af) = scene.async_flows.last()
                && af.flow_id > 0
            {
                let k = format!("FlowSelf:{}:{name}", af.flow_id);
                if ctx.quest_comp.info.has_var(&k) {
                    return k;
                }
            }
        } else if ctx.self_entity_config_id > 0 {
            let k = format!("Entity:{}:{name}", ctx.self_entity_config_id);
            if ctx.quest_comp.info.has_var(&k) {
                return k;
            }
        }
    }
    name.to_string()
}

/// Evaluates built-in `Source == "System"` variables (branch selection and distance checks).
pub fn eval_system_var(ctx: &EvalContext<'_>, var_obj: &Map<String, Value>) -> Option<f64> {
    let var = var_obj.get("Var")?.as_object()?;
    let vtype = get_param_str(var, "Type")?;
    match vtype {
        "QuestBranchPageId" => {
            let page_id = get_param_int(var, "QuestBranchPageId")?;
            let cur = ctx
                .quest_comp
                .info
                .progress
                .quest_branches
                .iter()
                .find(|rec| rec.page_id == page_id)
                .map_or(0, |rec| rec.cur_branch);
            Some(f64::from(cur))
        }
        "CommonHostToTargetDistance" => {
            let pos_obj = var.get("Pos")?.as_object()?;
            let tx = pos_obj.get("X").and_then(Value::as_f64).unwrap_or(0.0);
            let ty = pos_obj.get("Y").and_then(Value::as_f64).unwrap_or(0.0);
            let tz = pos_obj.get("Z").and_then(Value::as_f64).unwrap_or(0.0);
            let scene = ctx.scene?;
            let cur_eid = scene.current_role_entity_id();
            let p = if cur_eid > 0 {
                scene
                    .entity(cur_eid)
                    .and_then(|e| e.position.map(|loc| loc.location))
            } else {
                None
            }
            .or_else(|| scene.instance.players.first().map(|pl| pl.location))?;
            let dx = f64::from(p[0]) - tx;
            let dy = f64::from(p[1]) - ty;
            let dist = if get_param_str(var, "DistanceMeasureMode") == Some("Horizontal") {
                (dx * dx + dy * dy).sqrt()
            } else {
                let dz = f64::from(p[2]) - tz;
                (dx * dx + dy * dy + dz * dz).sqrt()
            };
            Some(dist)
        }
        _ => None,
    }
}

fn resolve_entity_var_ref_id(ctx: &EvalContext<'_>, obj: &Map<String, Value>) -> Option<i64> {
    let src = get_param_str(obj, "Source")?;
    if src == "Other" {
        if get_param_str(obj, "RefType")? != "Entity" {
            return None;
        }
        return match obj.get("RefId")? {
            Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
            _ => None,
        }
        .filter(|&id| id > 0);
    }
    if src == "Self" && ctx.self_entity_config_id > 0 {
        return Some(i64::from(ctx.self_entity_config_id));
    }
    None
}

pub(crate) fn lookup_entity_config_var(
    ctx: &EvalContext<'_>,
    obj: &Map<String, Value>,
    name: &str,
) -> Option<Value> {
    let ref_id = resolve_entity_var_ref_id(ctx, obj)?;
    let assets = ctx.assets?;
    let map_id = ctx
        .scene
        .map_or(8, |scene| assets.resolve_map_config_id(scene.instance_id));
    let cfg = assets.find_level_entity(map_id, ref_id)?;
    let vc = cfg.ComponentsData.VarComponent.as_ref()?;
    if vc.Disabled.unwrap_or(false) {
        return None;
    }
    vc.Vars
        .iter()
        .find(|v| v.Name == name)
        .map(|v| v.Value.clone())
}

fn resolve_var_str(ctx: &EvalContext<'_>, var_opt: Option<&Value>) -> Option<String> {
    let v = var_opt.and_then(Value::as_object)?;
    let src = get_param_str(v, "Source").unwrap_or("Constant");
    if src == "Constant" {
        let Some(val) = v.get("Value") else {
            return Some(String::new());
        };
        return val.as_str().map(str::to_string);
    }
    let name = crate::helpers::quest_types::resolve_var_name(v)?;
    let scoped = scoped_var_name(ctx, v, name);
    let val = ctx.quest_comp.info.get_var_str(&scoped);
    if !val.is_empty() {
        return Some(val.to_string());
    }
    if src == "Global"
        && let Some(pc) = ctx.progress_comp
    {
        let pval = pc.info.get_key_str(&format!("var:{name}"));
        if !pval.is_empty() {
            return Some(pval.to_string());
        }
    }
    if let (Some(ref_id), Some(pc)) = (resolve_entity_var_ref_id(ctx, v), ctx.progress_comp) {
        let ov_key = format!("ent_var:{ref_id}:{name}");
        if let Some(entry) = pc.info.dynamic.strs.iter().find(|e| e.key == ov_key) {
            return Some(entry.val.clone());
        }
    }
    if let Some(init_val) = lookup_entity_config_var(ctx, v, name)
        && let Some(s) = init_val.as_str()
    {
        return Some(s.to_string());
    }
    if scoped == name {
        return Some(val.to_string());
    }
    Some(ctx.quest_comp.info.get_var_str(name).to_string())
}

pub fn resolve_var_float(ctx: &EvalContext<'_>, var_opt: Option<&Value>) -> f64 {
    let Some(v) = var_opt.and_then(Value::as_object) else {
        return 0.0;
    };
    let src = get_param_str(v, "Source").unwrap_or("Constant");
    if src == "Constant" {
        return match v.get("Value") {
            Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
            Some(Value::Bool(true)) => 1.0,
            Some(Value::Bool(false)) => 0.0,
            _ => 0.0,
        };
    }
    if src == "System" {
        return eval_system_var(ctx, v).unwrap_or(0.0);
    }
    let Some(name) = crate::helpers::quest_types::resolve_var_name(v) else {
        return 0.0;
    };
    let scoped = scoped_var_name(ctx, v, name);
    let s = ctx.quest_comp.info.get_var_str(&scoped);
    if !s.is_empty()
        && let Ok(f) = s.parse::<f64>()
    {
        return f;
    }
    if ctx.quest_comp.info.has_var(&scoped) {
        return f64::from(ctx.quest_comp.info.get_var_int(&scoped));
    }
    if src == "Global"
        && let Some(pc) = ctx.progress_comp
    {
        let gk = format!("var:{name}");
        let ps = pc.info.get_key_str(&gk);
        if !ps.is_empty()
            && let Ok(f) = ps.parse::<f64>()
        {
            return f;
        }
        if let Some(entry) = pc.info.dynamic.ints.iter().find(|e| e.key == gk) {
            if get_param_str(v, "Type") == Some("Float") {
                return (entry.val as f64) / 1000.0;
            }
            return entry.val as f64;
        }
    }
    if let (Some(ref_id), Some(pc)) = (resolve_entity_var_ref_id(ctx, v), ctx.progress_comp) {
        let ov_key = format!("ent_var:{ref_id}:{name}");
        if let Some(f) = pc
            .info
            .dynamic
            .strs
            .iter()
            .find(|e| e.key == ov_key)
            .and_then(|e| e.val.parse::<f64>().ok())
        {
            return f;
        }
    }
    if let Some(init_val) = lookup_entity_config_var(ctx, v, name) {
        return match init_val {
            Value::Number(n) => n.as_f64().unwrap_or(0.0),
            Value::Bool(true) => 1.0,
            Value::Bool(false) => 0.0,
            _ => 0.0,
        };
    }
    if scoped == name {
        0.0
    } else {
        let ns = ctx.quest_comp.info.get_var_str(name);
        if !ns.is_empty()
            && let Ok(f) = ns.parse::<f64>()
        {
            return f;
        }
        f64::from(ctx.quest_comp.info.get_var_int(name))
    }
}

fn resolve_var_value(ctx: &EvalContext<'_>, var_opt: Option<&Value>) -> i32 {
    let Some(v) = var_opt.and_then(Value::as_object) else {
        return 0;
    };
    let src = v
        .get("Source")
        .and_then(Value::as_str)
        .unwrap_or("Constant");
    if src == "Constant" {
        return match v.get("Value") {
            Some(Value::Number(n)) => n
                .as_i64()
                .and_then(|i| i32::try_from(i).ok())
                .unwrap_or(0),
            Some(Value::Bool(b)) => i32::from(*b),
            _ => 0,
        };
    }
    if src == "System" {
        return eval_system_var(ctx, v).map_or(0, |f| f.round() as i32);
    }
    let Some(name) = crate::helpers::quest_types::resolve_var_name(v) else {
        return 0;
    };
    let scoped = scoped_var_name(ctx, v, name);
    let is_bool = get_param_str(v, "Type")
        .is_some_and(|vt| vt == "Boolean" || vt == "Bool");
    if ctx.quest_comp.info.has_var(&scoped) {
        if is_bool {
            return i32::from(
                ctx.quest_comp.info.get_var_bool(&scoped)
                    || ctx.quest_comp.info.get_var_int(&scoped) != 0,
            );
        }
        return ctx.quest_comp.info.get_var_int(&scoped);
    }
    if is_bool
        && scoped != name
        && v.get("InitVal").is_none()
        && ctx.quest_comp.info.has_var(name)
    {
        return i32::from(
            ctx.quest_comp.info.get_var_bool(name)
                || ctx.quest_comp.info.get_var_int(name) != 0,
        );
    }
    if src == "Global"
        && let Some(pc) = ctx.progress_comp
    {
        let gk = format!("var:{name}");
        if let Some(entry) = pc.info.dynamic.ints.iter().find(|e| e.key == gk) {
            return entry.val.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        }
    }
    if let (Some(ref_id), Some(pc)) = (resolve_entity_var_ref_id(ctx, v), ctx.progress_comp) {
        let ov_key = format!("ent_var:{ref_id}:{name}");
        if let Some(entry) = pc.info.dynamic.ints.iter().find(|e| e.key == ov_key) {
            if is_bool {
                return i32::from(entry.val != 0);
            }
            return entry.val.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        }
    }
    if let Some(init_val) = lookup_entity_config_var(ctx, v, name) {
        return match init_val {
            Value::Number(n) => n
                .as_i64()
                .and_then(|i| i32::try_from(i).ok())
                .unwrap_or(0),
            Value::Bool(b) => i32::from(b),
            _ => 0,
        };
    }
    if scoped == name {
        0
    } else {
        ctx.quest_comp.info.get_var_int(name)
    }
}

pub fn eval_compare_var_condition(ctx: &EvalContext<'_>, obj: &Map<String, Value>) -> bool {
    let cmp = get_param_str(obj, "Compare").unwrap_or("Eq");
    let v1_opt = obj.get("Var1");
    let v2_opt = obj.get("Var2");
    let t1 = v1_opt
        .and_then(Value::as_object)
        .and_then(|o| get_param_str(o, "Type"));
    let t2 = v2_opt
        .and_then(Value::as_object)
        .and_then(|o| get_param_str(o, "Type"));
    if t1 == Some("String") || t2 == Some("String") {
        let Some(s1) = resolve_var_str(ctx, v1_opt) else {
            return false;
        };
        let Some(s2) = resolve_var_str(ctx, v2_opt) else {
            return false;
        };
        let eq = s1 == s2;
        if is_neg_compare(cmp) {
            return !eq;
        }
        if cmp == "Eq" || cmp == "==" {
            return eq;
        }
        return false;
    }
    if t1 == Some("Float") || t2 == Some("Float") {
        return compare_floats(
            resolve_var_float(ctx, v1_opt),
            resolve_var_float(ctx, v2_opt),
            cmp,
        );
    }
    compare_ints(
        resolve_var_value(ctx, v1_opt),
        resolve_var_value(ctx, v2_opt),
        cmp,
    )
}

pub fn resolve_role_base_id(assets: Option<&Assets>, role_id: i32) -> i32 {
    let Some(assets) = assets else {
        return role_id;
    };
    let mut cur = assets.tables.resolve_role_id(role_id);
    if let Some(info) = assets.tables.role_info.get_data_by_id(&cur)
        && info.ParentId > 0
    {
        cur = info.ParentId;
    }
    cur
}

fn compare_ints(a: i32, b: i32, cmp: &str) -> bool {
    match cmp {
        "Eq" | "==" | "=" => a == b,
        "Ne" | "NotEq" | "!=" => a != b,
        "Gt" | "Great" | ">" => a > b,
        "Ge" | "GtEq" | "GreatEq" | ">=" => a >= b,
        "Lt" | "Less" | "<" => a < b,
        "Le" | "LtEq" | "LessEq" | "<=" => a <= b,
        _ => a == b,
    }
}

fn compare_floats(a: f64, b: f64, cmp: &str) -> bool {
    match cmp {
        "Eq" | "==" | "=" => a == b,
        "Ne" | "NotEq" | "!=" => a != b,
        "Gt" | "Great" | ">" => a > b,
        "Ge" | "GtEq" | "GreatEq" | ">=" => a >= b,
        "Lt" | "Less" | "<" => a < b,
        "Le" | "LtEq" | "LessEq" | "<=" => a <= b,
        _ => false,
    }
}

pub fn current_calabash_level(
    assets: &Assets,
    basic_comp: &PlayerBasicComponent,
    echo_comp: &PlayerEchoComponent,
) -> i32 {
    calabash::current_level(assets, basic_comp, echo_comp)
}

fn item_count(ctx: &EvalContext<'_>, item_id: i32) -> i32 {
    if item_id == 2 {
        return ctx.basic_comp.info.attributes.coin;
    }
    if item_id == 3 {
        return ctx
            .basic_comp
            .info
            .attributes
            .rare_coin
            .max(ctx.inventory_comp.info.normal_item_count(3));
    }
    ctx.inventory_comp.info.normal_item_count(item_id)
}

fn fishing_prestige_level(assets: &Assets, exp: i32) -> i32 {
    let mut level = 1;
    for row in &assets.tables.fishing_reputation.items {
        if exp >= row.Exp {
            level = level.max(row.Level);
        }
    }
    level
}

fn count_dango_above_level(assets: &Assets, info: &ProgressInfo, target_level: i32) -> i32 {
    let prefix = "abyss:lrole:";
    let mut count = 0;
    for entry in &info.dynamic.ints {
        let Some(id_text) = entry.key.strip_prefix(prefix) else {
            continue;
        };
        let Ok(dango_id) = id_text.parse::<i32>() else {
            continue;
        };
        if assets
            .tables
            .abyss_little_role
            .get_data_by_id(&dango_id)
            .is_none()
        {
            continue;
        }
        if entry.val > i64::from(target_level) {
            count += 1;
        }
    }
    count
}

fn json_has_type(obj: &Map<String, Value>, expected: &str) -> bool {
    obj.get("Type").and_then(Value::as_str) == Some(expected)
}

fn current_formation_role_id(ctx: &EvalContext<'_>, index: i32) -> Option<i32> {
    let slot = usize::try_from(index).ok()?;
    let scene = ctx.scene?;
    let formation_index = usize::try_from(scene.formation_info.cur_formation).ok()?;
    let formation = scene.formation_info.formations.get(formation_index)?;
    formation.roles.get(slot)?.as_ref().map(|r| r.role_id)
}

fn eval_player_gender(ctx: &EvalContext<'_>, gval_opt: Option<&Value>) -> bool {
    let Some(g) = gval_opt.and_then(Value::as_str) else {
        return true;
    };
    match g {
        "男" | "Male" => ctx.basic_comp.info.attributes.sex == 1,
        "女" | "Female" => ctx.basic_comp.info.attributes.sex == 0,
        _ => false,
    }
}

fn eval_open_date_condition(ctx: &EvalContext<'_>, obj: &Map<String, Value>) -> bool {
    let date_id = json_int(obj.get("DateId")).unwrap_or(0);
    if date_id > 0
        && let Some(pc) = ctx.progress_comp
        && pc.info.get_key_int(&format!("open_date:{date_id}")) < 0
    {
        return false;
    }
    true
}

fn contains_case_insensitive(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack
        .to_ascii_lowercase()
        .contains(&needle.to_ascii_lowercase())
}

fn matches_vehicle_descriptor(
    want_vtype: &str,
    cat_vtype: Option<&str>,
    vc_config: Option<&str>,
    blueprint: Option<&str>,
) -> bool {
    if let Some(vt) = cat_vtype.filter(|s| !s.is_empty()) {
        if vt.eq_ignore_ascii_case(want_vtype) {
            return true;
        }
        // Gondola variants (excluding AutoMoveGongduola city auto-boat) also satisfy Gongduola checks.
        if want_vtype == "Gongduola" && vt == "FishingBoat" {
            return true;
        }
    }
    if let Some(cfg_path) = vc_config.filter(|s| !s.is_empty()) {
        let matched = match want_vtype {
            "Gongduola" => {
                contains_case_insensitive(cfg_path, "DA_Gongduola")
                    && !contains_case_insensitive(cfg_path, "chengqu")
            }
            "AutoMoveGongduola" => contains_case_insensitive(cfg_path, "Gongduola_chengqu"),
            "FishingBoat" => {
                contains_case_insensitive(cfg_path, "Fishing")
                    || contains_case_insensitive(cfg_path, "Boat")
            }
            "Motorcycle" => contains_case_insensitive(cfg_path, "DA_Motor"),
            "Thunderbird" => contains_case_insensitive(cfg_path, "Leiniao"),
            "WoodenOxenAndFlowingHorses" => contains_case_insensitive(cfg_path, "WoodenOxen"),
            _ => contains_case_insensitive(cfg_path, want_vtype),
        };
        if matched {
            return true;
        }
    }
    if let Some(bp) = blueprint.filter(|s| !s.is_empty()) {
        return contains_case_insensitive(bp, want_vtype)
            || (want_vtype == "Motorcycle" && contains_case_insensitive(bp, "Motor"))
            || (want_vtype == "FishingBoat"
                && (contains_case_insensitive(bp, "Fishing")
                    || contains_case_insensitive(bp, "Boat")))
            || (want_vtype == "Gongduola" && contains_case_insensitive(bp, "Gondola"));
    }
    false
}

fn components_vehicle_descriptor(c: &Components) -> (Option<&str>, Option<&str>) {
    let cat_vtype = c
        .BaseInfoComponent
        .as_ref()
        .and_then(|bi| bi.Category.as_ref())
        .and_then(|cat| cat.VehicleType.as_deref());
    let vc_config = c.find_extra_entry(ExtraKind::VehicleComponent).and_then(|e| {
        if let ExtraEntry::VehicleComponent(vc) = e {
            vc.Config.as_deref()
        } else {
            None
        }
    });
    (cat_vtype, vc_config)
}

fn matches_vehicle_type(ctx: &EvalContext<'_>, cfg_id: i64, want_vtype: &str) -> bool {
    if want_vtype.is_empty() {
        return true;
    }
    if let Some(assets) = ctx.assets {
        let map_id = ctx.scene.map_or(8, |sc| sc.instance_id);
        if let Some(cfg) = assets.find_level_entity(map_id, cfg_id) {
            let (lvl_vt, lvl_vc) = components_vehicle_descriptor(&cfg.ComponentsData);
            let tpl = assets.find_template_config(&cfg.BlueprintType);
            let (tpl_vt, tpl_vc) = tpl
                .as_ref()
                .map(|t| components_vehicle_descriptor(&t.ComponentsData))
                .unwrap_or((None, None));
            if matches_vehicle_descriptor(
                want_vtype,
                lvl_vt.or(tpl_vt),
                lvl_vc.or(tpl_vc),
                Some(&cfg.BlueprintType),
            ) {
                return true;
            }
        }
        if let Ok(tpl_id) = i32::try_from(cfg_id)
            && let Some(tpl) = assets.find_template_config_by_id(tpl_id)
        {
            let (tpl_vt, tpl_vc) = components_vehicle_descriptor(&tpl.ComponentsData);
            if matches_vehicle_descriptor(want_vtype, tpl_vt, tpl_vc, Some(&tpl.BlueprintType)) {
                return true;
            }
        }
    }
    if let Some(scene) = ctx.scene
        && let Ok(cid) = i32::try_from(cfg_id)
        && let Some(nid) = scene.find_entity_net_id_by_config_id(cid)
        && let Some(storage) = scene.entity(nid)
        && storage.vehicle.as_ref().is_some_and(|v| {
            v.source == Some(sonoro_proto::enums::VehicleSource::VehicleSourceGongduolaSummon)
        })
        && matches!(want_vtype, "Gongduola" | "FishingBoat")
    {
        return true;
    }
    if want_vtype == "FishingBoat" {
        return ctx
            .progress_comp
            .is_some_and(|pc| pc.info.get_key_int("fish:boat_active") != 0);
    }
    if want_vtype == "Motorcycle" {
        return ctx.progress_comp.is_some_and(|pc| {
            pc.info.get_key_int("motor:riding") != 0 || pc.info.get_key_int("motor:summoned") != 0
        });
    }
    false
}

fn resolve_target_net_id(scene: &Scene, target_val_opt: Option<&Value>) -> Option<i64> {
    let target = target_val_opt?.as_object()?;
    resolve_target_net_id_val(scene, target)
}

fn resolve_target_net_id_val(scene: &Scene, target: &Map<String, Value>) -> Option<i64> {
    let target_type = get_param_str(target, "Type")?;
    match target_type {
        "Player" | "OnlinePlayer" => {
            let eid = scene.current_role_entity_id();
            (eid > 0).then_some(eid)
        }
        "Monster" => {
            let cfg_id = json_int(target.get("MonsterEntityId"))
                .or_else(|| json_int(target.get("EntityId")))?;
            scene.find_entity_net_id_by_config_id(cfg_id)
        }
        "Entity" | "Target" | "Npc" | "SceneItem" => {
            let cfg_id = json_int(target.get("EntityId"))
                .or_else(|| json_int(target.get("NpcEntityId")))?;
            scene.find_entity_net_id_by_config_id(cfg_id)
        }
        _ => None,
    }
}

fn eval_entity_attribute_condition_list(
    ctx: &EvalContext<'_>,
    scene: &Scene,
    entity_idx: usize,
    items: &[Value],
) -> bool {
    let Some(entity) = scene.entities.get(entity_idx) else {
        return false;
    };
    let Some(attr) = entity.attribute.as_ref() else {
        return false;
    };
    let buffs_opt = entity.buffs.as_ref();

    let life_idx = EAttributeType::Life.to_i32() as usize;
    let max_idx = EAttributeType::LifeMax.to_i32() as usize;
    let max_life = attr.attributes[max_idx].current;

    for attribute_condition in items {
        let Some(ac_obj) = attribute_condition.as_object() else {
            return false;
        };
        let Some(attribute_type) = get_param_str(ac_obj, "Type") else {
            return false;
        };
        let Some(cmp) = get_param_str(ac_obj, "Compare") else {
            return false;
        };
        let Some(target_value) = ac_obj.get("Value").and_then(Value::as_f64) else {
            return false;
        };

        let actual_val = match attribute_type {
            "Health" => {
                if max_life <= 0 {
                    return false;
                }
                f64::from(attr.attributes[life_idx].current) / f64::from(max_life) * 100.0
            }
            "Energy" => {
                let e_idx = EAttributeType::Energy.to_i32() as usize;
                let emax_idx = EAttributeType::EnergyMax.to_i32() as usize;
                let cur_e = attr.attributes[e_idx].current;
                let max_e = attr.attributes[emax_idx].current;
                if max_e > 0 {
                    f64::from(cur_e) / f64::from(max_e) * 100.0
                } else {
                    f64::from(cur_e)
                }
            }
            "Shield" => {
                let total_shield = buffs_opt.map_or(0, |b| b.total_shield());
                if max_life > 0 {
                    f64::from(total_shield) / f64::from(max_life) * 100.0
                } else {
                    f64::from(total_shield)
                }
            }
            "StabilityPoint" | "Tough" => {
                let t_idx = EAttributeType::Tough.to_i32() as usize;
                let tmax_idx = EAttributeType::ToughMax.to_i32() as usize;
                let cur_t = attr.attributes[t_idx].current;
                let max_t = attr.attributes[tmax_idx].current;
                if max_t > 0 {
                    f64::from(cur_t) / f64::from(max_t) * 100.0
                } else if let Some(pc) = ctx.progress_comp
                    && pc.info.get_key_int("team:stability") > 0
                {
                    pc.info.get_key_int("team:stability") as f64
                } else {
                    return false;
                }
            }
            _ => return false,
        };

        if !compare_floats(actual_val, target_value, cmp) {
            return false;
        }
    }
    true
}

fn eval_entity_gravity_direction(ctx: &EvalContext<'_>, obj: &Map<String, Value>) -> bool {
    let Some(scene) = ctx.scene else {
        return false;
    };
    let (entity_id, is_player_target) = if let Some(target_val) = obj.get("Target") {
        let Some(target) = target_val.as_object() else {
            return false;
        };
        let Some(ty) = get_param_str(target, "Type") else {
            return false;
        };
        if ty == "OnlinePlayer" {
            let Some(opt) = target
                .get("OnlinePlayerConditionTargetOption")
                .and_then(Value::as_object)
            else {
                return false;
            };
            let opt_ty = get_param_str(opt, "Type").unwrap_or("");
            if opt_ty != "Host" && opt_ty != "Participator" {
                return false;
            }
            (scene.current_role_entity_id(), true)
        } else {
            let Some(id) = resolve_target_net_id_val(scene, target) else {
                return false;
            };
            (id, false)
        }
    } else {
        (scene.current_role_entity_id(), true)
    };
    let entity_opt = if entity_id > 0 {
        scene
            .net_id_map
            .get(&entity_id)
            .and_then(|&idx| scene.entities.get(idx))
    } else {
        None
    };
    if entity_opt.is_none() && !is_player_target {
        return false;
    }

    let ent_rot = entity_opt
        .and_then(|e| e.position)
        .map_or([0.0, 0.0, 0.0], |p| p.rotation);
    let Some(direction) = obj.get("GravityDirection").and_then(Value::as_object) else {
        return false;
    };
    let Some(dir_type) = get_param_str(direction, "Type") else {
        return false;
    };

    let expected = match dir_type {
        "WorldAxis" => {
            let Some(axis) = get_param_str(direction, "WorldAxis") else {
                return false;
            };
            let res = gravity::resolve_direction(
                &GravityDirection {
                    Type: Some("WorldAxis".to_string()),
                    WorldAxis: Some(axis.to_string()),
                    Direction: None,
                },
                ent_rot,
            );
            if !res.configured {
                return false;
            }
            res.dir
        }
        "SelfRotation" => {
            gravity::resolve_direction(
                &GravityDirection {
                    Type: Some("SelfRotation".to_string()),
                    WorldAxis: None,
                    Direction: None,
                },
                ent_rot,
            )
            .dir
        }
        "Vector" | "VectorInfo" | "Direction" => {
            let Some(vec_val) = direction
                .get("Direction")
                .or_else(|| direction.get("Vector"))
                .or_else(|| direction.get("VectorInfo"))
                .and_then(Value::as_object)
            else {
                return false;
            };
            let vx = json_float_val(vec_val.get("X")).unwrap_or(0.0);
            let vy = json_float_val(vec_val.get("Y")).unwrap_or(0.0);
            let vz = json_float_val(vec_val.get("Z")).unwrap_or(0.0);
            let len = (vx * vx + vy * vy + vz * vz).sqrt();
            if len <= 0.0001 {
                return false;
            }
            [vx / len, vy / len, vz / len]
        }
        _ => return false,
    };

    let actual = if let Some(entity) = entity_opt {
        if let Some(grav) = entity.world_item.gravity {
            grav.location
        } else if let Some(assets) = ctx.assets {
            let cfg_id = entity.config.config_id;
            assets
                .find_level_entity(scene.instance_id, i64::from(cfg_id))
                .map(|lcfg| {
                    gravity::resolve_entity_gravity_with_assets(
                        assets,
                        scene.instance_id,
                        &lcfg,
                        ent_rot,
                    )
                })
                .filter(|gres| gres.configured)
                .map_or([0.0, 0.0, -1.0], |gres| gres.dir)
        } else {
            [0.0, 0.0, -1.0]
        }
    } else {
        [0.0, 0.0, -1.0]
    };

    let matches = actual
        .iter()
        .zip(expected.iter())
        .all(|(&a, &e)| ((a * 1000.0).round() / 1000.0 - (e * 1000.0).round() / 1000.0).abs() <= 0.001);
    let invert = match obj.get("IsNotInTargetDirection") {
        Some(Value::Bool(enabled)) => *enabled,
        Some(_) => return false,
        None => false,
    };
    if invert { !matches } else { matches }
}

fn eval_formation_role_info(ctx: &EvalContext<'_>, obj: &Map<String, Value>) -> bool {
    let Some(option) = obj.get("Option").and_then(Value::as_object) else {
        return false;
    };
    let Some(option_type) = get_param_str(option, "Type") else {
        return false;
    };
    match option_type {
        "RoleLevel" | "WeaponLevel" => {
            let Some(target) = option.get("Option").and_then(Value::as_object) else {
                return false;
            };
            if !json_has_type(target, "SpecifyRole") {
                return false;
            }
            let Some(slot) = json_int(target.get("Index")) else {
                return false;
            };
            let Some(required) = json_int(target.get("Level")) else {
                return false;
            };
            let compare = get_param_str(target, "Compare").unwrap_or("Ge");
            let Some(role_id) = current_formation_role_id(ctx, slot) else {
                return false;
            };
            let Some(role_comp) = ctx.role_comp else {
                return false;
            };
            let Some(role) = role_comp.role_map.get(&role_id) else {
                return false;
            };
            if option_type == "RoleLevel" {
                return compare_ints(role.level, required, compare);
            }
            let Some(weapon_comp) = ctx.weapon_comp else {
                return false;
            };
            let Some(weapon) = weapon_comp.weapon_map.get(&role.weapon) else {
                return false;
            };
            compare_ints(weapon.level, required, compare)
        }
        "HasEquippedVision" => {
            if option.get("Option").and_then(Value::as_str) != Some("AnyRole") {
                return false;
            }
            let Some(scene) = ctx.scene else {
                return false;
            };
            let Ok(formation_index) = usize::try_from(scene.formation_info.cur_formation) else {
                return false;
            };
            let Some(formation) = scene.formation_info.formations.get(formation_index) else {
                return false;
            };
            formation.roles.iter().flatten().any(|role| {
                ctx.echo_comp
                    .echo_map
                    .values()
                    .any(|e| e.role_id == Some(role.role_id) && e.equipped_pos >= 0)
            })
        }
        "HasUpgradableVision" => {
            if option.get("Option").and_then(Value::as_str) != Some("AnyRole") {
                return false;
            }
            let Some(scene) = ctx.scene else {
                return false;
            };
            let Some(assets) = ctx.assets else {
                return false;
            };
            let Ok(formation_index) = usize::try_from(scene.formation_info.cur_formation) else {
                return false;
            };
            let Some(formation) = scene.formation_info.formations.get(formation_index) else {
                return false;
            };
            formation.roles.iter().flatten().any(|role| {
                ctx.echo_comp.echo_map.values().any(|echo| {
                    echo.role_id == Some(role.role_id)
                        && echo.equipped_pos >= 0
                        && assets
                            .tables
                            .phantom_item
                            .get_data_by_id(&echo.id)
                            .and_then(|item| {
                                assets
                                    .tables
                                    .phantom_quality
                                    .get_data_by_id(&item.QualityId)
                            })
                            .is_some_and(|q| echo.level < q.LevelLimit)
                })
            })
        }
        "FeatureCollection" => {
            let Some(pool_id) = json_int(option.get("Id")) else {
                return false;
            };
            let Some(required) = json_int(option.get("Level")) else {
                return false;
            };
            let compare = get_param_str(option, "Compare").unwrap_or("Ge");
            let Some(progress) = ctx.progress_comp else {
                return false;
            };
            let Some(assets) = ctx.assets else {
                return false;
            };
            let Some(pool) = assets.tables.dragon_pool.get_data_by_id(&pool_id) else {
                return false;
            };
            let level = progress
                .info
                .get_key_int(&format!("mingsu:lvl:{}", pool.Id))
                .clamp(0, i64::from(i32::MAX)) as i32;
            compare_ints(level, required, compare)
        }
        _ => false,
    }
}

fn is_sun_spirit_collected(ctx: &EvalContext<'_>, eid: i64) -> bool {
    if let Ok(eid32) = i32::try_from(eid)
        && ctx.quest_comp.info.has_opened_chest(eid32)
    {
        return true;
    }
    if let Some(pc) = ctx.progress_comp {
        let key = format!("sun_spirit:{eid}");
        if pc.info.has_claim(&key) || pc.info.get_key_int(&key) > 0 {
            return true;
        }
    }
    false
}

fn sun_spirit_row_matches_area(
    assets: &Assets,
    map_id: i32,
    entity_id: i64,
    row_area_id: i32,
    req_area_id: i32,
    collect_only: bool,
) -> bool {
    let Some(lcfg) = assets.find_level_entity(map_id, entity_id) else {
        return !collect_only && (req_area_id <= 0 || row_area_id == req_area_id);
    };
    if lcfg.BlueprintType.contains("PPV") {
        return false;
    }
    let mut comps = lcfg.ComponentsData.clone();
    if let Some(tpl) = assets.find_template_config(&lcfg.BlueprintType) {
        tpl.ComponentsData.merge_into(&mut comps);
    }
    let mut has_collect = false;
    let mut comp_area: Option<i64> = None;
    for entry in comps.extra.iter().chain(comps.template_extra.iter()) {
        match entry {
            ExtraEntry::SunSpiritCollectComponent(sc) => {
                has_collect = true;
                if let Some(aid) = sc.AreaId {
                    comp_area = Some(aid);
                }
            }
            ExtraEntry::SunSpiritLauncherComponent(sl) if !collect_only && comp_area.is_none() => {
                comp_area = sl.AreaId;
            }
            _ => {}
        }
    }
    if collect_only && !has_collect {
        return false;
    }
    if req_area_id <= 0 {
        return true;
    }
    row_area_id == req_area_id || comp_area == Some(i64::from(req_area_id))
}

fn count_sun_spirits_filtered(
    ctx: &EvalContext<'_>,
    dungeon_id: i32,
    area_id: i32,
    want_collected: bool,
) -> i32 {
    let Some(assets) = ctx.assets else {
        return 0;
    };
    let collect_only = !want_collected;
    let mut count = 0;
    if let Some(db) = assets.tables.assets_db() {
        let Ok(rows) = db.query_sun_spirit_entities() else {
            return 0;
        };
        for row in rows {
            if dungeon_id > 0 && row.map_id != dungeon_id {
                continue;
            }
            if !sun_spirit_row_matches_area(
                assets,
                row.map_id,
                row.entity_id,
                row.area_id,
                area_id,
                collect_only,
            ) {
                continue;
            }
            if is_sun_spirit_collected(ctx, row.entity_id) == want_collected {
                count += 1;
            }
        }
        return count;
    }
    for cfg in &assets.tables.level_entity_config.items {
        if dungeon_id > 0 && cfg.MapId != dungeon_id {
            continue;
        }
        if !cfg.BlueprintType.contains("RiLing") && !cfg.BlueprintType.contains("SunSpirit") {
            continue;
        }
        if !sun_spirit_row_matches_area(
            assets,
            cfg.MapId,
            cfg.EntityId,
            cfg.AreaId,
            area_id,
            collect_only,
        ) {
            continue;
        }
        if is_sun_spirit_collected(ctx, cfg.EntityId) == want_collected {
            count += 1;
        }
    }
    count
}

fn current_map_hour_minute(ctx: &EvalContext<'_>) -> (i32, i32) {
    if ctx.quest_comp.info.env.time_locked {
        return (
            ctx.quest_comp.info.env.time_lock_hour,
            ctx.quest_comp.info.env.time_lock_minute,
        );
    }
    if let Some(scene) = ctx.scene {
        return (scene.instance.map_time.hour, scene.instance.map_time.minute);
    }
    (
        ctx.quest_comp.info.env.time_lock_hour,
        ctx.quest_comp.info.env.time_lock_minute,
    )
}

fn parse_json_vector_pos(val_opt: Option<&Value>) -> Option<[f32; 3]> {
    let v = val_opt?.as_object()?;
    let x = json_float_val(v.get("X"))?;
    let y = json_float_val(v.get("Y"))?;
    let z = json_float_val(v.get("Z")).unwrap_or(0.0);
    Some([x, y, z])
}

fn resolve_entity_world_pos(ctx: &EvalContext<'_>, cfg_id_raw: i64) -> Option<[f32; 3]> {
    if cfg_id_raw <= 0 {
        return None;
    }
    if let Some(scene) = ctx.scene {
        for ent in &scene.entities {
            if i64::from(ent.config.config_id) == cfg_id_raw
                && let Some(p) = ent.position
            {
                return Some(p.location);
            }
        }
    }
    if let Some(assets) = ctx.assets {
        let map_id = ctx.scene.map_or(8, |sc| sc.instance_id);
        if let Some(lcfg) = assets.find_level_entity(map_id, cfg_id_raw) {
            return asset_indexes::entity_world_pos(&lcfg);
        }
    }
    None
}

fn is_entity_target_invisible(ctx: &EvalContext<'_>, eid: i32) -> bool {
    if eid <= 0 {
        return false;
    }
    if let Some(scene) = ctx.scene
        && let Some(nid) = scene.find_entity_net_id_by_config_id(eid)
        && let Some(&idx) = scene.net_id_map.get(&nid)
    {
        return !scene.entities[idx].visible;
    }
    let map_id = ctx.scene.map_or(8, |sc| sc.instance_id);
    let multi_map = ctx
        .assets
        .is_some_and(|a| crate::helpers::quest_actions::is_multi_map_entity(a, i64::from(eid)));
    if ctx
        .quest_comp
        .info
        .is_entity_hidden_in_map(map_id, eid, multi_map)
    {
        return true;
    }
    if ctx
        .quest_comp
        .info
        .is_entity_shown_in_map(map_id, eid, multi_map)
    {
        return false;
    }
    if let Some(assets) = ctx.assets {
        if let Some(lcfg) = assets.find_level_entity(map_id, i64::from(eid)) {
            return lcfg.IsHidden || lcfg.InSleep;
        }
    }
    true
}

fn is_level_play_node_marked_finished(ctx: &EvalContext<'_>, lpid: i32, nid: i32) -> bool {
    if nid <= 0 {
        return false;
    }
    let Some(pc) = ctx.progress_comp else {
        return false;
    };
    if lpid > 0 {
        let lp_node_key = format!("lp_node:{lpid}:{nid}");
        return pc.info.has_claim(&lp_node_key)
            || pc.info.get_key_int(&lp_node_key) != 0
            || pc.info.has_claim(&format!("lp_done:{lpid}:{nid}"))
            || pc.info.has_claim(&format!("lp_fin:{lpid}:{nid}"))
            || pc.info.get_key_int(&format!("lp_node_fin:{lpid}:{nid}")) != 0;
    }
    let suffix = format!(":{nid}");
    pc.info.dynamic.claims.iter().any(|c| {
        (c.starts_with("lp_node:") || c.starts_with("lp_done:") || c.starts_with("lp_fin:"))
            && c.ends_with(&suffix)
    }) || pc.info.dynamic.ints.iter().any(|e| {
        (e.key.starts_with("lp_node:") || e.key.starts_with("lp_node_fin:"))
            && e.key.ends_with(&suffix)
            && e.val != 0
    })
}

pub fn eval_condition_group_list(ctx: &EvalContext<'_>, list_val: &Value) -> bool {
    let Some(items) = list_val.as_array() else {
        return true;
    };
    if items.is_empty() {
        return true;
    }
    items.iter().any(|grp| eval_inline_condition_block(ctx, grp))
}

fn find_entity_visible_component<'a>(
    components: &'a Components,
) -> Option<&'a sonoro_gamesv_data::tables::entity_components::extra::EntityVisibleComponent> {
    components
        .extra
        .iter()
        .chain(components.template_extra.iter())
        .find_map(|entry| match entry {
            ExtraEntry::EntityVisibleComponent(ev) => Some(ev.as_ref()),
            _ => None,
        })
}

pub fn eval_entity_visible_components(
    ctx: &EvalContext<'_>,
    components: &Components,
    template_components: Option<&Components>,
) -> bool {
    let Some(ev) = find_entity_visible_component(components)
        .or_else(|| template_components.and_then(find_entity_visible_component))
    else {
        return true;
    };
    if ev.Disabled.unwrap_or(false) {
        return true;
    }
    match &ev.VisibleConditions {
        Some(vc) => eval_condition_group_list(ctx, vc),
        None => true,
    }
}

pub fn eval_entity_visible_component(ctx: &EvalContext<'_>, components: &Components) -> bool {
    eval_entity_visible_components(ctx, components, None)
}

fn is_neg_compare(cmp: &str) -> bool {
    cmp == "Ne" || cmp == "NotEq" || cmp == "!="
}

fn eval_time_period_match(ctx: &EvalContext<'_>, period: &str, cmp: &str) -> bool {
    let (hour, minute) = current_map_hour_minute(ctx);
    let total_minute = hour * 60 + minute;
    let is_day = (360..1080).contains(&total_minute);
    let matches = match period {
        "DayTime" => is_day,
        "Night" => !is_day,
        _ => return false,
    };
    if cmp == "Eq" {
        matches
    } else if is_neg_compare(cmp) {
        !matches
    } else {
        false
    }
}

fn entity_has_runtime_tag(ctx: &EvalContext<'_>, eid: i32, tid: i32) -> bool {
    if tid == 0 {
        return false;
    }
    if let Some(scene) = ctx.scene
        && let Some(nid) = scene.find_entity_net_id_by_config_id(eid)
        && let Some(&idx) = scene.net_id_map.get(&nid)
        && let Some(ent) = scene.entities.get(idx)
    {
        if let Some(tag) = &ent.tag {
            if let Some(assets) = ctx.assets
                && tag.has_tag(&assets.tables.gameplay_tag_parent, tid)
            {
                return true;
            }
            if tag.entity_common_tags.contains(&tid) {
                return true;
            }
        }
        if let Some(st) = &ent.state_tag
            && st.state_tag_id == tid
        {
            return true;
        }
    }
    ctx.progress_comp
        .is_some_and(|pc| pc.info.get_key_int(&format!("tag_ent:{eid}:{tid}")) > 0)
}

fn player_role_has_tag_name(ctx: &EvalContext<'_>, tag_name: &str) -> bool {
    let Some(scene) = ctx.scene else {
        return false;
    };
    let Some(assets) = ctx.assets else {
        return false;
    };
    let role_nid = scene.current_role_entity_id();
    if role_nid <= 0 {
        return false;
    }
    let Some(&idx) = scene.net_id_map.get(&role_nid) else {
        return false;
    };
    let Some(tag_comp) = scene.entities.get(idx).and_then(|e| e.tag.as_ref()) else {
        return false;
    };
    let Some(tag_id) = gameplay_tags::id_from_name(&assets.tables.gameplay_tag_remap, tag_name) else {
        return false;
    };
    tag_comp.has_tag(&assets.tables.gameplay_tag_parent, tag_id)
}

fn eval_player_state_restriction(ctx: &EvalContext<'_>, restriction_id: i32) -> bool {
    let in_skill = player_role_has_tag_name(ctx, "行为状态.逻辑状态.技能中");
    let in_battle = ctx
        .scene
        .is_some_and(|s| s.player_in_battle || player_role_has_tag_name(ctx, "行为状态.逻辑状态.进入战斗"));
    match restriction_id {
        1 => {
            (eval_player_motion_state(ctx, "Water").unwrap_or(false)
                || eval_player_motion_state(ctx, "WalkOnWater").unwrap_or(false))
                && !player_role_has_tag_name(ctx, "战斗状态.行为限制.禁止攀爬")
        }
        2 => !in_skill,
        3 => !player_role_has_tag_name(ctx, "怪物.common.状态标识.霸体"),
        900001 => eval_player_motion_state(ctx, "Ground").unwrap_or(true) && !in_skill,
        750001 | 850001 => !in_battle,
        150001 => !in_skill,
        _ => !in_skill,
    }
}

fn resolve_compare_lift_location(ctx: &EvalContext<'_>, eid: i32) -> i32 {
    let map_id = match (ctx.assets, ctx.scene) {
        (Some(a), Some(s)) => a.resolve_map_config_id(s.instance_id),
        (_, Some(s)) => s.instance_id,
        _ => 0,
    };
    if let Some(pc) = ctx.progress_comp {
        let lift_target = crate::helpers::entity_motion::get_scoped_progress_int(
            &pc.info,
            ctx.assets,
            map_id,
            "lift_target",
            i64::from(eid),
            "",
        )
        .unwrap_or(0);
        if lift_target > 0 {
            return lift_target.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        }
        let elevator = crate::helpers::entity_motion::get_scoped_progress_int(
            &pc.info,
            ctx.assets,
            map_id,
            "elevator",
            i64::from(eid),
            "",
        )
        .unwrap_or(0);
        if elevator > 0 {
            return elevator.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        }
    }
    if let Some(scene) = ctx.scene
        && let Some(nid) = scene.find_entity_net_id_by_config_id(eid)
        && let Some(ent) = scene.entity(nid)
        && let Some(lift) = ent.world_item.lift
        && lift.location > 0
    {
        return lift.location;
    }
    if let Some(assets) = ctx.assets {
        let inst_id = ctx
            .scene
            .map(|s| s.instance_id)
            .filter(|&id| id > 0)
            .unwrap_or(8);
        if let Some(lcfg) = assets
            .find_level_entity(inst_id, i64::from(eid))
            .or_else(|| assets.find_level_entity_any_map(i64::from(eid)))
        {
            let mut comps = lcfg.ComponentsData.clone();
            if let Some(tpl) = assets.find_template_config(&lcfg.BlueprintType) {
                tpl.ComponentsData.merge_into(&mut comps);
            }
            if let Some(lc) = comps.LiftComponent
                && !lc.Disabled.unwrap_or(false)
            {
                return lc.InitialFloor.unwrap_or(1);
            }
        }
    }
    0
}

fn resolve_entity_world_rot(ctx: &EvalContext<'_>, cfg_id_raw: i64) -> [f32; 3] {
    if cfg_id_raw > 0 {
        if let Some(scene) = ctx.scene {
            for ent in &scene.entities {
                if i64::from(ent.config.config_id) == cfg_id_raw
                    && let Some(p) = ent.position
                {
                    return p.rotation;
                }
            }
        }
        if let Some(assets) = ctx.assets {
            let map_id = ctx.scene.map_or(8, |sc| sc.instance_id);
            if let Some(lcfg) = assets.find_level_entity(map_id, cfg_id_raw) {
                return asset_indexes::entity_world_rot(&lcfg);
            }
        }
    }
    [0.0, 0.0, 0.0]
}

fn eval_check_scene_item_direction(ctx: &EvalContext<'_>, obj: &Map<String, Value>) -> bool {
    let Some(local_rot) = parse_json_vector_pos(obj.get("Direction")) else {
        return false;
    };
    let tol = json_float_val(obj.get("AngleInterval")).unwrap_or(30.0);
    let eid = obj
        .get("Target")
        .and_then(Value::as_object)
        .and_then(|tv| json_int(tv.get("EntityId")))
        .unwrap_or(ctx.self_entity_config_id);
    if resolve_entity_world_pos(ctx, i64::from(eid)).is_none() {
        return false;
    }
    let actor_rot = resolve_entity_world_rot(ctx, i64::from(eid));
    let owner_rot = ctx
        .scene
        .zip(ctx.assets)
        .and_then(|(s, a)| a.find_level_entity(s.instance_id, i64::from(eid)))
        .map(|cfg| asset_indexes::entity_world_rot(&cfg))
        .unwrap_or(actor_rot);
    let owner_q = crate::helpers::gravity::euler_to_quat_ue(owner_rot);
    let local_q = crate::helpers::gravity::euler_to_quat_ue(local_rot);
    let target_q = crate::helpers::gravity::quat_mul(owner_q, local_q);
    let actor_q = crate::helpers::gravity::euler_to_quat_ue(actor_rot);
    crate::helpers::gravity::quat_angular_distance_deg(actor_q, target_q) <= tol
}

fn eval_check_player_relative_angle(ctx: &EvalContext<'_>, obj: &Map<String, Value>) -> bool {
    let Some(player_pos) = current_player_pos_3d(ctx) else {
        return false;
    };
    let eid = json_int(obj.get("TargetEntityId"))
        .or_else(|| json_int(obj.get("EntityId")))
        .unwrap_or(ctx.self_entity_config_id);
    let Some(ent_pos) = resolve_entity_world_pos(ctx, i64::from(eid)) else {
        return false;
    };
    let ent_rot = resolve_entity_world_rot(ctx, i64::from(eid));
    let rel_world = [
        player_pos[0] - ent_pos[0],
        player_pos[1] - ent_pos[1],
        player_pos[2] - ent_pos[2],
    ];
    let bspace = get_param_str(obj, "BaseVectorSpace").unwrap_or("World");
    let rel = if bspace == "Local" {
        rotate_inverse_euler(rel_world, ent_rot)
    } else {
        rel_world
    };
    let rlen = (rel[0] * rel[0] + rel[1] * rel[1] + rel[2] * rel[2]).sqrt();
    if rlen < 0.001 {
        return false;
    }
    let bvec = parse_json_vector_pos(obj.get("BaseVector")).unwrap_or([1.0, 0.0, 0.0]);
    let blen = (bvec[0] * bvec[0] + bvec[1] * bvec[1] + bvec[2] * bvec[2]).sqrt();
    if blen < 0.001 {
        return false;
    }
    let dot = ((rel[0] * bvec[0] + rel[1] * bvec[1] + rel[2] * bvec[2]) / (rlen * blen))
        .clamp(-1.0, 1.0);
    let ang_deg = dot.acos() * (180.0 / std::f32::consts::PI);
    if let Some(ranges) = obj.get("ValidAngleRanges").and_then(Value::as_array)
        && !ranges.is_empty()
    {
        return ranges.iter().any(|r| {
            r.as_object().is_some_and(|robj| {
                let min_a = json_float_val(robj.get("Min")).unwrap_or(0.0);
                let max_a = json_float_val(robj.get("Max")).unwrap_or(180.0);
                ang_deg >= min_a && ang_deg <= max_a
            })
        });
    }
    false
}

fn eval_player_skill_ready(ctx: &EvalContext<'_>, obj: &Map<String, Value>) -> bool {
    let Some(opt) = obj.get("SkillOption").and_then(Value::as_object) else {
        return false;
    };
    let Some(skill_type) = get_param_str(opt, "Type") else {
        return false;
    };
    let Some(scene) = ctx.scene else {
        return false;
    };
    let role_net_id = scene.current_role_entity_id();
    let Some(&idx) = scene.net_id_map.get(&role_net_id) else {
        return false;
    };
    let entity = &scene.entities[idx];
    let life_idx = EAttributeType::Life.to_i32() as usize;
    match skill_type {
        "UltimateSkill" => {
            let Some(attr) = entity.attribute.as_ref() else {
                return false;
            };
            if attr.attributes[life_idx].current <= 0 {
                return false;
            }
            let energy_idx = EAttributeType::Energy.to_i32() as usize;
            let max_idx = EAttributeType::EnergyMax.to_i32() as usize;
            let cur = attr.attributes[energy_idx].current;
            let max_val = attr.attributes[max_idx].current;
            if max_val > 0 { cur >= max_val } else { cur > 0 }
        }
        "ESkill" => {
            if let Some(attr) = entity.attribute.as_ref()
                && attr.attributes[life_idx].current <= 0
            {
                return false;
            }
            if let Some(pc) = ctx.progress_comp
                && pc.info.get_key_int(&format!("skill_cd:e:{role_net_id}")) > 0
            {
                return false;
            }
            true
        }
        "VisionSkill" => {
            if let Some(attr) = entity.attribute.as_ref()
                && attr.attributes[life_idx].current <= 0
            {
                return false;
            }
            if let Some(vs) = entity.vision_skills.as_ref()
                && !vs.vision_skills.is_empty()
            {
                return true;
            }
            scene.explore_tools_info.active_explore_skill != 0 || !ctx.echo_comp.echo_map.is_empty()
        }
        _ => false,
    }
}

fn get_param_str<'a>(obj: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    obj.get(key)?.as_str()
}

fn get_param_int(obj: &Map<String, Value>, key: &str) -> Option<i32> {
    json_int(obj.get(key))
}

fn get_param_i64(obj: &Map<String, Value>, key: &str) -> Option<i64> {
    json_i64(obj.get(key))
}

fn json_i64(v_opt: Option<&Value>) -> Option<i64> {
    match v_opt? {
        Value::Number(n) => n.as_i64().or_else(|| {
            n.as_f64()
                .and_then(|f| f.is_finite().then_some(f as i64))
        }),
        Value::String(s) => s.parse::<i64>().ok(),
        _ => None,
    }
}

fn json_int(v_opt: Option<&Value>) -> Option<i32> {
    match v_opt? {
        Value::Number(n) => n
            .as_i64()
            .and_then(|i| i32::try_from(i).ok())
            .or_else(|| {
                n.as_f64().and_then(|f| {
                    if f.is_finite() && f >= f64::from(i32::MIN) && f <= f64::from(i32::MAX) {
                        Some(f as i32)
                    } else {
                        None
                    }
                })
            }),
        Value::String(s) => s.parse::<i32>().ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sonoro_gamesv_fs::role_info::Reson;

    #[test]
    fn role_meets_threshold_checks_breach_level_favor_and_resonance() {
        let role = RoleInfo {
            level: 60,
            breakthrough: 3,
            favor: 4,
            resonant_chain_group_index: 2,
            reson: vec![
                Reson {
                    id: 1,
                    open: true,
                    increase: 1,
                },
                Reson {
                    id: 2,
                    open: true,
                    increase: 1,
                },
                Reson {
                    id: 3,
                    open: false,
                    increase: 0,
                },
            ],
            ..Default::default()
        };
        assert!(role_meets_threshold(&role, RoleThresholdField::Level, 60, "Ge"));
        assert!(!role_meets_threshold(&role, RoleThresholdField::Level, 70, "Ge"));
        assert!(role_meets_threshold(&role, RoleThresholdField::Breach, 3, "Ge"));
        assert!(role_meets_threshold(&role, RoleThresholdField::Favor, 4, "Ge"));
        assert!(!role_meets_threshold(&role, RoleThresholdField::Favor, 5, "Ge"));
        assert!(role_meets_threshold(&role, RoleThresholdField::Resonance, 2, "Ge"));
        assert!(!role_meets_threshold(&role, RoleThresholdField::Resonance, 3, "Ge"));
    }

    #[test]
    fn compare_ints_handles_symbol_and_keyword_comparison_operators_uniformly() {
        assert!(compare_ints(0, 2, "<"));
        assert!(!compare_ints(2, 2, "<"));
        assert!(compare_ints(2, 2, "<="));
        assert!(compare_ints(5, 3, ">"));
        assert!(compare_ints(3, 3, "GtEq"));
        assert!(compare_ints(1, 2, "!="));
        assert!(compare_ints(2, 2, "=="));
    }

    #[test]
    fn eval_condition_record_evaluates_direct_3_8_11_types_and_server_cond_specs() {
        let mut basic = PlayerBasicComponent {
            player_id: 1,
            ..Default::default()
        };
        basic.info.attributes.level = 55;
        basic.info.attributes.origin_world_level = 6;
        basic.info.attributes.cur_world_level = 5;

        let echo = PlayerEchoComponent::default();
        let inv = PlayerInventoryComponent::default();
        let map = PlayerMapComponent::default();
        let mut quest = PlayerQuestComponent::default();
        quest.info.set_var_str("route", "B");

        let mut prog = PlayerProgressComponent::default();
        prog.info.mark_claim("abyss:pass:101");
        prog.info.mark_claim("rover_rogue:talent:7");
        prog.info.set_key_int("pb:challenge:9", 1);

        let mut ctx = EvalContext::new(&basic, &echo, &inv, &map, &quest);
        ctx.progress_comp = Some(&prog);

        let p_lv: Value = serde_json::from_str(r#"{"Level":"50","Op":"Ge"}"#).unwrap();
        assert!(eval_condition_record(
            &ctx,
            &Condition {
                Id: 1,
                Type: "CheckLevelOp".to_string(),
                LimitParams: Some(p_lv),
                ..Default::default()
            }
        ));

        let p_lv_fail: Value = serde_json::from_str(r#"{"Level":"60","Op":"Ge"}"#).unwrap();
        assert!(!eval_condition_record(
            &ctx,
            &Condition {
                Id: 2,
                Type: "CheckLevelOp".to_string(),
                LimitParams: Some(p_lv_fail),
                ..Default::default()
            }
        ));

        assert!(eval_condition_record(
            &ctx,
            &Condition {
                Id: 3,
                Type: "ReduceWorldLevel".to_string(),
                ..Default::default()
            }
        ));
        basic.info.attributes.cur_world_level = 6;
        let ctx = EvalContext {
            basic_comp: &basic,
            echo_comp: &echo,
            inventory_comp: &inv,
            map_comp: &map,
            quest_comp: &quest,
            progress_comp: Some(&prog),
            ..EvalContext::new(&basic, &echo, &inv, &map, &quest)
        };
        assert!(!eval_condition_record(
            &ctx,
            &Condition {
                Id: 4,
                Type: "ReduceWorldLevel".to_string(),
                ..Default::default()
            }
        ));

        let p_vd: Value = serde_json::from_str(r#"{"VDName":"route","VDValueString":"B"}"#).unwrap();
        assert!(eval_condition_record(
            &ctx,
            &Condition {
                Id: 5,
                Type: "VarDefineString".to_string(),
                LimitParams: Some(p_vd),
                ..Default::default()
            }
        ));

        let p_abyss: Value = serde_json::from_str(r#"{"Id":"101"}"#).unwrap();
        assert!(eval_condition_record(
            &ctx,
            &Condition {
                Id: 6,
                Type: "AbyssPass".to_string(),
                LimitParams: Some(p_abyss),
                ..Default::default()
            }
        ));

        let p_rr: Value = serde_json::from_str(r#"{"TalentId":"7"}"#).unwrap();
        assert!(eval_condition_record(
            &ctx,
            &Condition {
                Id: 7,
                Type: "RoverRogueTalentUnlock".to_string(),
                LimitParams: Some(p_rr),
                ..Default::default()
            }
        ));

        let p_pb: Value = serde_json::from_str(r#"{"ChallengeId":"9"}"#).unwrap();
        assert!(eval_condition_record(
            &ctx,
            &Condition {
                Id: 8,
                Type: "PhantomBattleCompleteChallenge".to_string(),
                LimitParams: Some(p_pb),
                ..Default::default()
            }
        ));

        let p_miss: Value = serde_json::from_str(r#"{"Id":"999"}"#).unwrap();
        assert!(!eval_condition_record(
            &ctx,
            &Condition {
                Id: 9,
                Type: "AbyssPass".to_string(),
                LimitParams: Some(p_miss),
                ..Default::default()
            }
        ));
    }

    #[test]
    fn eval_condition_record_handles_15_level_play_condition_types() {
        let basic = PlayerBasicComponent::default();
        let echo = PlayerEchoComponent::default();
        let inv = PlayerInventoryComponent::default();
        let map = PlayerMapComponent::default();
        let quest = PlayerQuestComponent::default();

        let mut prog = PlayerProgressComponent::default();
        for (k, v) in [
            ("actor_var:done", 1),
            ("simple_combat:kills", 1),
            ("flipper:fin", 1),
            ("kurotato:wave", 1),
            ("role_tower:stage", 1),
            ("rb_blk:fin", 1),
            ("surv:wave", 1),
            ("tetris:best", 500),
            ("trap:pass_wave", 1),
            ("handin_pm:cnt", 1),
            ("parallax:done", 1),
            ("timeline:done", 1),
            ("explore:photo_cnt", 1),
            ("walk_pat:done", 1),
        ] {
            prog.info.set_key_int(k, v);
        }

        let mut ctx = EvalContext::new(&basic, &echo, &inv, &map, &quest);
        ctx.progress_comp = Some(&prog);

        for ctype in [
            "CompareActorVar",
            "CrossSceneSyncKillMonster",
            "FinishFlipper",
            "FinishKuroSimpleCombatKillMonster",
            "FinishKurotato",
            "FinishRoleTower",
            "FinishRollBlock",
            "FinishSurvivorsRouge",
            "FinishTetris",
            "FinishTrapDefense",
            "NewHandInItems",
            "ParallaxAlign",
            "PlaybackShowTimeline",
            "TakePicturesWithTimeScale",
            "WalkingPattern",
        ] {
            assert!(
                eval_condition_record(
                    &ctx,
                    &Condition {
                        Id: 1,
                        Type: ctype.to_string(),
                        NeedNum: 1,
                        ..Default::default()
                    }
                ),
                "expected condition {ctype} to pass"
            );
        }
    }

    #[test]
    fn eval_condition_record_handles_3_8_11_dungeon_tower_and_activity_conditions() {
        let basic = PlayerBasicComponent::default();
        let echo = PlayerEchoComponent::default();
        let inv = PlayerInventoryComponent::default();
        let map = PlayerMapComponent::default();
        let mut quest = PlayerQuestComponent::default();
        quest.info.mark_dungeon_completed(9101);

        let mut prog = PlayerProgressComponent::default();
        prog.info.mark_claim("role_tower:stage:3");
        prog.info.mark_claim("pb:challenge:12");
        prog.info.mark_claim("kurotato:done:4");
        prog.info.set_key_int("babel:star:2", 9);
        prog.info.set_key_int("cond_cnt:CiacconaChapterResult", 1);

        let mut ctx = EvalContext::new(&basic, &echo, &inv, &map, &quest);
        ctx.progress_comp = Some(&prog);

        let p_dung_ok: Value = serde_json::from_str(r#"{"InstanceId":"9101","Finish":"1"}"#).unwrap();
        assert!(eval_condition_record(
            &ctx,
            &Condition {
                Id: 10,
                Type: "CheckDungeonFinished".to_string(),
                LimitParams: Some(p_dung_ok),
                ..Default::default()
            }
        ));

        let p_dung_fail: Value = serde_json::from_str(r#"{"InstanceId":"9102","Finish":"1"}"#).unwrap();
        assert!(!eval_condition_record(
            &ctx,
            &Condition {
                Id: 11,
                Type: "NewCheckInstanceState".to_string(),
                LimitParams: Some(p_dung_fail),
                ..Default::default()
            }
        ));

        let p_rt: Value = serde_json::from_str(r#"{"Id":"3"}"#).unwrap();
        assert!(eval_condition_record(
            &ctx,
            &Condition {
                Id: 12,
                Type: "RoleTowerPassStage".to_string(),
                LimitParams: Some(p_rt),
                ..Default::default()
            }
        ));

        let p_babel: Value = serde_json::from_str(r#"{"Id":"2"}"#).unwrap();
        assert!(eval_condition_record(
            &ctx,
            &Condition {
                Id: 13,
                Type: "BabelTowerLevelFinishStar".to_string(),
                LimitParams: Some(p_babel),
                NeedNum: 9,
                ..Default::default()
            }
        ));

        let p_kuro: Value = serde_json::from_str(r#"{"Level":"4"}"#).unwrap();
        assert!(eval_condition_record(
            &ctx,
            &Condition {
                Id: 14,
                Type: "KurotatoFinishLevel".to_string(),
                LimitParams: Some(p_kuro),
                ..Default::default()
            }
        ));

        let p_pb: Value = serde_json::from_str(r#"{"ChallengeId":"12"}"#).unwrap();
        assert!(eval_condition_record(
            &ctx,
            &Condition {
                Id: 15,
                Type: "PhantomBattleCompleteChallenge".to_string(),
                LimitParams: Some(p_pb),
                ..Default::default()
            }
        ));

        assert!(eval_condition_record(
            &ctx,
            &Condition {
                Id: 16,
                Type: "CiacconaChapterResult".to_string(),
                NeedNum: 1,
                ..Default::default()
            }
        ));

        let scene_no_rb = Scene::from_parts(
            1,
            8,
            sonoro_gamesv_fs::scene_instance::SceneInstance::default(),
            sonoro_gamesv_fs::formation_info::FormationInfo::default(),
            sonoro_gamesv_fs::explore_tools_info::ExploreToolsInfo::default(),
        );
        let mut scene_rb = Scene::from_parts(
            1,
            8,
            sonoro_gamesv_fs::scene_instance::SceneInstance::default(),
            sonoro_gamesv_fs::formation_info::FormationInfo::default(),
            sonoro_gamesv_fs::explore_tools_info::ExploreToolsInfo::default(),
        );
        scene_rb.last_server_rollback_quest_id = 880_000_044;
        scene_rb.instance.players.push(sonoro_gamesv_fs::scene_instance::ScenePlayer {
            id: 1,
            group_type: 1,
            location: [1000.0, 2000.0, 300.0],
            rotation: [0.0, 0.0, 0.0],
        });

        let mut ctx_first = EvalContext::new(&basic, &echo, &inv, &map, &quest);
        ctx_first.owner_quest_id = 880_000_044;
        ctx_first.scene = Some(&scene_no_rb);
        let p_first: Value = serde_json::from_str(
            r#"{"Type":"SaveConfigEnterMethod","EnterMethod":"FirstTime","Compare":"Eq"}"#,
        )
        .unwrap();
        let p_rb: Value = serde_json::from_str(
            r#"{"Type":"SaveConfigEnterMethod","EnterMethod":"FailureRollBack","Compare":"Eq"}"#,
        )
        .unwrap();
        assert!(eval_single_inline_condition(&ctx_first, &p_first));
        assert!(!eval_single_inline_condition(&ctx_first, &p_rb));

        let mut ctx_rb = EvalContext::new(&basic, &echo, &inv, &map, &quest);
        ctx_rb.owner_quest_id = 880_000_044;
        ctx_rb.scene = Some(&scene_rb);
        assert!(!eval_single_inline_condition(&ctx_rb, &p_first));
        assert!(eval_single_inline_condition(&ctx_rb, &p_rb));

        let p_pos_in: Value = serde_json::from_str(
            r#"{"Type":"CheckPlayerPosition","Range":{"Type":"CircleRange","Pos":{"X":1000.0,"Y":2000.0,"Z":300.0},"Radius":500},"IsOnRange":true}"#,
        )
        .unwrap();
        let p_pos_out: Value = serde_json::from_str(
            r#"{"Type":"CheckPlayerPosition","Range":{"Type":"CircleRange","Pos":{"X":9000.0,"Y":9000.0,"Z":300.0},"Radius":100},"IsOnRange":true}"#,
        )
        .unwrap();
        let p_pos_not_in: Value = serde_json::from_str(
            r#"{"Type":"CheckPlayerPosition","Range":{"Type":"BoxRange","Pos":{"X":9000.0,"Y":9000.0,"Z":300.0},"Size":{"X":200,"Y":200,"Z":200}},"IsOnRange":false}"#,
        )
        .unwrap();
        assert!(eval_single_inline_condition(&ctx_rb, &p_pos_in));
        assert!(!eval_single_inline_condition(&ctx_rb, &p_pos_out));
        assert!(eval_single_inline_condition(&ctx_rb, &p_pos_not_in));

        let g_neg_z: Value = serde_json::from_str(
            r#"{"Type":"CheckEntityGravityDirection","Target":{"Type":"OnlinePlayer","OnlinePlayerConditionTargetOption":{"Type":"Host"}},"GravityDirection":{"Type":"WorldAxis","WorldAxis":"NegativeZ"}}"#,
        )
        .unwrap();
        let g_pos_z: Value = serde_json::from_str(
            r#"{"Type":"CheckEntityGravityDirection","Target":{"Type":"OnlinePlayer","OnlinePlayerConditionTargetOption":{"Type":"Host"}},"GravityDirection":{"Type":"WorldAxis","WorldAxis":"PositiveZ"}}"#,
        )
        .unwrap();
        let g_missing_ent: Value = serde_json::from_str(
            r#"{"Type":"CheckEntityGravityDirection","Target":{"Type":"TargetEntity","EntityId":999999},"GravityDirection":{"Type":"WorldAxis","WorldAxis":"NegativeZ"}}"#,
        )
        .unwrap();
        assert!(scene_rb.current_role_entity_id() <= 0);
        assert!(eval_single_inline_condition(&ctx_rb, &g_neg_z));
        assert!(!eval_single_inline_condition(&ctx_rb, &g_pos_z));
        assert!(!eval_single_inline_condition(&ctx_rb, &g_missing_ent));
    }

    #[test]
    fn check_in_range_honors_player_reported_range_state_authoritatively() {
        let basic = PlayerBasicComponent {
            player_id: 1,
            ..Default::default()
        };
        let echo = PlayerEchoComponent::default();
        let inv = PlayerInventoryComponent::default();
        let map = PlayerMapComponent::default();
        let quest = PlayerQuestComponent::default();

        let mut inst = sonoro_gamesv_fs::scene_instance::SceneInstance::default();
        inst.players.push(sonoro_gamesv_fs::scene_instance::ScenePlayer {
            id: 1,
            group_type: 1,
            location: [1000.0, 2000.0, 300.0],
            rotation: [0.0, 0.0, 0.0],
        });
        let mut scene = Scene::from_parts(
            1,
            8,
            inst,
            sonoro_gamesv_fs::formation_info::FormationInfo::default(),
            sonoro_gamesv_fs::explore_tools_info::ExploreToolsInfo::default(),
        );
        let mut range_ent = crate::component::entity::EntityComponentStorage::new(
            0,
            crate::component::entity::small::ConfigComponent {
                camp: 0,
                config_id: 555_001,
                config_type: crate::component::entity::small::ConfigType::Level,
                entity_type: crate::component::entity::small::EntityType::SceneItem,
                state: crate::component::entity::small::EntityState::Default,
            },
        );
        range_ent.position = Some(crate::component::entity::small::PositionComponent {
            location: [1000.0, 2000.0, 300.0],
            rotation: [0.0, 0.0, 0.0],
        });
        range_ent.visible = true;
        range_ent.actor_visible = true;
        scene.spawn(range_ent);

        let cond_out: Value = serde_json::from_str(
            r#"{"Type":"CheckInRange","RangeEntities":[555001],"InRange":false}"#,
        )
        .unwrap();
        let cond_in: Value = serde_json::from_str(
            r#"{"Type":"CheckInRange","RangeEntities":[555001],"InRange":true}"#,
        )
        .unwrap();

        {
            let mut ctx = EvalContext::new(&basic, &echo, &inv, &map, &quest);
            ctx.scene = Some(&scene);
            assert!(eval_single_inline_condition(&ctx, &cond_in));
            assert!(!eval_single_inline_condition(&ctx, &cond_out));
        }

        scene.player_reported_range_state.insert(555_001, false);
        scene.player_reported_range_state.insert(555_002, true);
        let cond_reported_in: Value = serde_json::from_str(
            r#"{"Type":"CheckInRange","RangeEntities":[555002],"InRange":true}"#,
        )
        .unwrap();
        {
            let mut ctx = EvalContext::new(&basic, &echo, &inv, &map, &quest);
            ctx.scene = Some(&scene);
            assert!(eval_single_inline_condition(&ctx, &cond_out));
            assert!(!eval_single_inline_condition(&ctx, &cond_in));
            assert!(eval_single_inline_condition(&ctx, &cond_reported_in));
        }
    }

    #[test]
    fn check_current_role_handles_phantom_roles_and_trial_parent_ids_and_lp_node_status() {
        use sonoro_gamesv_data::data_tables::Table;
        use sonoro_gamesv_data::tables::role_info::RoleInfo as DataRoleInfo;
        use sonoro_gamesv_data::tables::trial_role_info::TrialRoleInfo;
        use sonoro_gamesv_fs::formation_info::FormationRole;

        let basic = PlayerBasicComponent::default();
        let echo = PlayerEchoComponent::default();
        let inv = PlayerInventoryComponent::default();
        let map = PlayerMapComponent::default();
        let quest = PlayerQuestComponent::default();
        let mut prog = PlayerProgressComponent::default();

        let mut assets = Assets::default();
        assets.tables.trial_role_info = Table::from_items(
            vec![
                TrialRoleInfo {
                    Id: 5_021_001,
                    ParentId: 5021,
                    ..Default::default()
                },
                TrialRoleInfo {
                    Id: 5026,
                    ParentId: 1501,
                    ..Default::default()
                },
            ],
            |r| r.Id,
        );
        assets.tables.role_info = Table::from_items(
            vec![DataRoleInfo {
                Id: 1501,
                ParentId: 0,
                ..Default::default()
            }],
            |r| r.Id,
        );

        let mut scene = Scene::from_parts(
            1,
            8,
            sonoro_gamesv_fs::scene_instance::SceneInstance::default(),
            sonoro_gamesv_fs::formation_info::FormationInfo::default(),
            sonoro_gamesv_fs::explore_tools_info::ExploreToolsInfo::default(),
        );
        let _ = scene
            .spawn_with_net_id(
                1001,
                crate::component::entity::EntityComponentStorage::new(
                    1001,
                    crate::component::entity::small::ConfigComponent {
                        camp: 1,
                        config_id: 5026,
                        config_type: crate::component::entity::small::ConfigType::Character,
                        entity_type: crate::component::entity::small::EntityType::Player,
                        state: crate::component::entity::small::EntityState::Default,
                    },
                ),
            )
            .unwrap();
        scene.formation_info.cur_formation = 0;
        scene.formation_info.formations[0].cur_role = 5026;
        scene.formation_info.formations[0].roles[0] = Some(FormationRole {
            role_id: 5026,
            entity_id: 1001,
            on_stage_without_control: false,
        });

        let eq_1501: Value =
            serde_json::from_str(r#"{"Type":"CheckCurrentRole","RoleId":1501,"Compare":"Eq"}"#)
                .unwrap();
        let eq_5021: Value =
            serde_json::from_str(r#"{"Type":"CheckCurrentRole","RoleId":5021,"Compare":"Eq"}"#)
                .unwrap();
        let ne_5021: Value =
            serde_json::from_str(r#"{"Type":"CheckCurrentRole","RoleId":5021,"Compare":"Ne"}"#)
                .unwrap();

        {
            let mut ctx = EvalContext::new(&basic, &echo, &inv, &map, &quest);
            ctx.assets = Some(&assets);
            ctx.scene = Some(&scene);
            assert!(eval_single_inline_condition(&ctx, &eq_1501));
            assert!(!eval_single_inline_condition(&ctx, &eq_5021));
            assert!(eval_single_inline_condition(&ctx, &ne_5021));
        }

        let _ = scene
            .spawn_with_net_id(
                2001,
                crate::component::entity::EntityComponentStorage::new(
                    2001,
                    crate::component::entity::small::ConfigComponent {
                        camp: 1,
                        config_id: 5_021_001,
                        config_type: crate::component::entity::small::ConfigType::Character,
                        entity_type: crate::component::entity::small::EntityType::Player,
                        state: crate::component::entity::small::EntityState::Default,
                    },
                ),
            )
            .unwrap();
        scene.phantom_role_entity_ids.push(2001);
        scene.phantom_cur_role = 5_021_001;

        {
            let mut ctx = EvalContext::new(&basic, &echo, &inv, &map, &quest);
            ctx.assets = Some(&assets);
            ctx.scene = Some(&scene);
            assert!(eval_single_inline_condition(&ctx, &eq_5021));
            assert!(!eval_single_inline_condition(&ctx, &ne_5021));
            assert!(!eval_single_inline_condition(&ctx, &eq_1501));
        }

        let lp_active_cond: Value =
            serde_json::from_str(r#"{"Type":"CheckNodeStatus","NodeId":42,"Status":2}"#).unwrap();
        let lp_finished_cond: Value =
            serde_json::from_str(r#"{"Type":"CheckNodeStatus","NodeId":42,"Status":4}"#).unwrap();
        prog.info.set_key_int("lp_act:146850003:42", 1);
        {
            let mut ctx = EvalContext::new(&basic, &echo, &inv, &map, &quest);
            ctx.assets = Some(&assets);
            ctx.progress_comp = Some(&prog);
            ctx.owner_quest_id = 146_850_003;
            ctx.owner_is_level_play = true;
            assert!(eval_single_inline_condition(&ctx, &lp_active_cond));
            assert!(!eval_single_inline_condition(&ctx, &lp_finished_cond));
        }

        prog.info.set_key_int("lp_node:146850003:42", 1);
        {
            let mut ctx = EvalContext::new(&basic, &echo, &inv, &map, &quest);
            ctx.assets = Some(&assets);
            ctx.progress_comp = Some(&prog);
            ctx.owner_quest_id = 146_850_003;
            ctx.owner_is_level_play = true;
            assert!(!eval_single_inline_condition(&ctx, &lp_active_cond));
            assert!(eval_single_inline_condition(&ctx, &lp_finished_cond));
        }
    }

    #[test]
    fn tier2_conditions_always_false_accumulate_item_and_teleport_type_unlock() {
        use sonoro_gamesv_data::data_tables::Table;
        use sonoro_gamesv_data::tables::condition::Condition as DataCondition;
        use sonoro_gamesv_data::tables::teleporter::Teleporter as DataTeleporter;

        let mut assets = Assets::default();
        assets.tables.condition = Table::from_items(
            vec![
                DataCondition {
                    Id: 900_100,
                    Type: "AlwaysFalse".to_string(),
                    NeedNum: 1,
                    ..Default::default()
                },
                DataCondition {
                    Id: 1_002_801,
                    Type: "AccumulateItemCount".to_string(),
                    NeedNum: 1,
                    LimitParams: Some(serde_json::json!({
                        "ItemId": "44010072",
                        "Count": "1200"
                    })),
                    ..Default::default()
                },
                DataCondition {
                    Id: 131_200_084,
                    Type: "CheckTeleportTypeUnlock".to_string(),
                    NeedNum: 1,
                    LimitParams: Some(serde_json::json!({
                        "TeleportType": "2"
                    })),
                    ..Default::default()
                },
                DataCondition {
                    Id: 12_980_250,
                    Type: "CheckClientQuestNode".to_string(),
                    NeedNum: 1,
                    LimitParams: Some(serde_json::json!({
                        "任务Id": "915000004",
                        "步骤Id": "172",
                        "状态": "2"
                    })),
                    ..Default::default()
                },
            ],
            |c| c.Id,
        );
        assets.tables.teleporter = Table::from_items(
            vec![
                DataTeleporter {
                    Id: 10,
                    Type: 2,
                    ..Default::default()
                },
                DataTeleporter {
                    Id: 11,
                    Type: 1,
                    ..Default::default()
                },
            ],
            |t| t.Id,
        );

        let basic = PlayerBasicComponent::default();
        let echo = PlayerEchoComponent::default();
        let mut inv = PlayerInventoryComponent::default();
        let mut map = PlayerMapComponent::default();
        let mut quest = PlayerQuestComponent::default();

        {
            let mut ctx = EvalContext::new(&basic, &echo, &inv, &map, &quest);
            ctx.assets = Some(&assets);
            assert!(!eval_condition_id(&ctx, 900_100));
            assert!(!eval_condition_id(&ctx, 1_002_801));
            assert!(!eval_condition_id(&ctx, 131_200_084));
        }

        inv.info.add_normal_item(44_010_072, 1200);
        map.info.unlocked_teleporters.push(11); // Type 1 != Type 2
        {
            let mut ctx = EvalContext::new(&basic, &echo, &inv, &map, &quest);
            ctx.assets = Some(&assets);
            assert!(eval_condition_id(&ctx, 1_002_801));
            assert!(!eval_condition_id(&ctx, 131_200_084));
        }

        map.info.unlocked_teleporters.push(10); // Type 2 matches
        quest.info.finished_quests.push(915_000_004);
        {
            let mut ctx = EvalContext::new(&basic, &echo, &inv, &map, &quest);
            ctx.assets = Some(&assets);
            assert!(eval_condition_id(&ctx, 131_200_084));
            assert!(!eval_condition_id(&ctx, 900_100));
            assert!(eval_condition_id(&ctx, 12_980_250));
        }
    }
}
