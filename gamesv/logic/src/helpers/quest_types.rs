use serde_json::{Map, Value};
use sonoro_common::fs::FileSystem;
use sonoro_gamesv_data::Assets;
use sonoro_gamesv_data::lazy_node_store::NodeEntry;
use sonoro_proto::enums::BtType;
use sonoro_proto::pb::VarDefinePb;

/// Disjoint `TreeIncId` base for `BtTypeLevelPlay` trees so shared IDs (e.g. `169750001`)
/// never collide with `BtTypeQuest` trees in the client's `GeneralLogicTreeModel`.
pub const LEVEL_PLAY_TREE_INC_OFFSET: i64 = 1_000_000_000;

/// Returns a protocol `TreeIncId` disjoint between Quest and LevelPlay behavior trees.
#[inline]
pub fn bt_tree_inc_id(bt_type: BtType, owner_id: i32) -> i64 {
    if bt_type == BtType::BtTypeLevelPlay && owner_id > 0 {
        let raw = i64::from(owner_id);
        if raw < LEVEL_PLAY_TREE_INC_OFFSET {
            LEVEL_PLAY_TREE_INC_OFFSET + raw
        } else {
            raw
        }
    } else {
        i64::from(owner_id)
    }
}

/// Decodes an inbound `TreeIncId`, returning `(is_level_play_inc, owner_id)`.
#[inline]
pub fn decode_tree_inc_id(tree_inc_id: i64) -> (bool, i32) {
    if tree_inc_id >= LEVEL_PLAY_TREE_INC_OFFSET {
        let raw = tree_inc_id - LEVEL_PLAY_TREE_INC_OFFSET;
        (true, i32::try_from(raw).unwrap_or(0))
    } else {
        (false, i32::try_from(tree_inc_id).unwrap_or(0))
    }
}

use crate::component::comp_util;
use crate::component::player::{
    PlayerBasicComponent, PlayerCosmeticComponent, PlayerEchoComponent, PlayerGuideComponent,
    PlayerInventoryComponent, PlayerMailComponent, PlayerMapComponent, PlayerProgressComponent,
    PlayerQuestComponent, PlayerRoleComponent, PlayerSceneComponent, PlayerWeaponComponent,
};
use crate::event_queue::EventQueue;
use crate::helpers::condition::{self, EvalContext};
use crate::helpers::reward::RewardContext;
use crate::scene::Scene;
use crate::schedulers::DirtySaveQueue;
use crate::sink::PushSink;
use sonoro_gamesv_fs::cosmetic_info::CosmeticInfo;

#[derive(Debug, Clone)]
pub struct DeferredBtVar {
    pub bt_type: BtType,
    pub owner_id: i32,
    pub var_name: String,
    pub var_define: VarDefinePb,
}

pub type ActivityNotifyFn<S> = fn(
    &mut S,
    &Assets,
    &PlayerProgressComponent,
    &PlayerBasicComponent,
    &PlayerEchoComponent,
    &PlayerInventoryComponent,
    &PlayerMapComponent,
    &PlayerQuestComponent,
    Option<&PlayerRoleComponent>,
    i32,
);

pub struct QuestContext<'a, S: PushSink + ?Sized> {
    pub assets: &'a Assets,
    pub fs: &'a FileSystem,
    pub sink: &'a mut S,
    pub scene: Option<&'a mut Scene>,
    pub scene_comp: Option<&'a mut PlayerSceneComponent>,
    pub events: &'a mut EventQueue,
    pub basic_comp: &'a mut PlayerBasicComponent,
    pub inventory_comp: &'a mut PlayerInventoryComponent,
    pub weapon_comp: &'a mut PlayerWeaponComponent,
    pub echo_comp: &'a mut PlayerEchoComponent,
    pub map_comp: &'a mut PlayerMapComponent,
    pub quest_comp: &'a mut PlayerQuestComponent,
    pub role_comp: Option<&'a mut PlayerRoleComponent>,
    pub guide_comp: Option<&'a mut PlayerGuideComponent>,
    pub mail_comp: Option<&'a mut PlayerMailComponent>,
    pub progress_comp: Option<&'a mut PlayerProgressComponent>,
    pub dirty_saves: Option<&'a mut DirtySaveQueue>,
    pub activity_notify: Option<ActivityNotifyFn<S>>,
}

impl<'a, S: PushSink + ?Sized> QuestContext<'a, S> {
    pub fn with_sink<'b, S2: PushSink + ?Sized>(
        &'b mut self,
        sink: &'b mut S2,
    ) -> QuestContext<'b, S2> {
        QuestContext {
            assets: self.assets,
            fs: self.fs,
            sink,
            scene: self.scene.as_deref_mut(),
            scene_comp: self.scene_comp.as_deref_mut(),
            events: self.events,
            basic_comp: self.basic_comp,
            inventory_comp: self.inventory_comp,
            weapon_comp: self.weapon_comp,
            echo_comp: self.echo_comp,
            map_comp: self.map_comp,
            quest_comp: self.quest_comp,
            role_comp: self.role_comp.as_deref_mut(),
            guide_comp: self.guide_comp.as_deref_mut(),
            mail_comp: self.mail_comp.as_deref_mut(),
            progress_comp: self.progress_comp.as_deref_mut(),
            dirty_saves: self.dirty_saves.as_deref_mut(),
            activity_notify: None,
        }
    }

    pub fn save_quest_dirty(&mut self) -> std::io::Result<()> {
        if let Some(ds) = self.dirty_saves.as_deref_mut() {
            ds.mark_quest_dirty();
            Ok(())
        } else {
            self.quest_comp.save(self.fs)
        }
    }

    pub fn save_progress_dirty(&mut self) -> std::io::Result<()> {
        if let Some(ds) = self.dirty_saves.as_deref_mut() {
            ds.mark_progress_dirty();
            Ok(())
        } else if let Some(pc) = self.progress_comp.as_deref() {
            pc.save(self.fs)
        } else {
            Ok(())
        }
    }

    pub fn save_basic_dirty(&mut self) -> std::io::Result<()> {
        if let Some(ds) = self.dirty_saves.as_deref_mut() {
            ds.mark_basic_dirty();
            Ok(())
        } else {
            comp_util::save_struct(
                self.fs,
                &self.basic_comp.info,
                &format!("player/{}/basic_info", self.basic_comp.player_id),
            )
        }
    }

    pub fn save_inventory_dirty(&mut self) -> std::io::Result<()> {
        if let Some(ds) = self.dirty_saves.as_deref_mut() {
            ds.mark_inventory_dirty();
            Ok(())
        } else {
            self.inventory_comp.save(self.fs)
        }
    }

    pub fn save_map_dirty(&mut self) -> std::io::Result<()> {
        if let Some(ds) = self.dirty_saves.as_deref_mut() {
            ds.mark_map_dirty();
            Ok(())
        } else {
            self.map_comp.save(self.fs)
        }
    }

    pub fn save_guide_dirty(&mut self) -> std::io::Result<()> {
        if let Some(ds) = self.dirty_saves.as_deref_mut() {
            ds.mark_guide_dirty();
            Ok(())
        } else if let Some(gc) = self.guide_comp.as_deref() {
            comp_util::save_struct(
                self.fs,
                &gc.info,
                &format!("player/{}/{}", gc.player_id, sonoro_gamesv_fs::guide_info::GuideInfo::DATA_PATH),
            )
        } else {
            Ok(())
        }
    }

    pub fn save_mail_dirty(&mut self) -> std::io::Result<()> {
        if let Some(ds) = self.dirty_saves.as_deref_mut() {
            ds.mark_mail_dirty();
            Ok(())
        } else if let Some(mc) = self.mail_comp.as_deref() {
            mc.save(self.fs)
        } else {
            Ok(())
        }
    }

    pub fn save_role_dirty(&mut self, role_id: i32) -> std::io::Result<()> {
        if let Some(ds) = self.dirty_saves.as_deref_mut() {
            ds.mark_role_dirty(role_id);
            Ok(())
        } else if let Some(rc) = self.role_comp.as_deref() {
            crate::helpers::role::save_role_info(self.fs, rc, role_id)
        } else {
            Ok(())
        }
    }

    pub fn save_weapon_dirty(&mut self, weapon_id: i32) -> std::io::Result<()> {
        if let Some(ds) = self.dirty_saves.as_deref_mut() {
            ds.mark_weapon_dirty(weapon_id);
            Ok(())
        } else {
            PlayerWeaponComponent::save_all(
                self.fs,
                self.weapon_comp.player_id,
                &self.weapon_comp.weapon_map,
            )
        }
    }

    pub fn save_echo_all_dirty(&mut self) -> std::io::Result<()> {
        if let Some(ds) = self.dirty_saves.as_deref_mut() {
            ds.mark_echo_all_dirty();
            Ok(())
        } else {
            PlayerEchoComponent::save_all(self.fs, self.echo_comp.player_id, &self.echo_comp.echo_map)
        }
    }

    pub fn save_scene_persistent_dirty(&mut self) -> std::io::Result<()> {
        if let Some(ds) = self.dirty_saves.as_deref_mut() {
            ds.mark_scene_persistent_dirty();
            Ok(())
        } else if let Some(sc) = self.scene.as_deref() {
            sc.save_persistent(self.fs)
        } else {
            Ok(())
        }
    }

    pub fn save_scene_instance_dirty(&mut self) -> std::io::Result<()> {
        if let Some(ds) = self.dirty_saves.as_deref_mut() {
            ds.mark_scene_instance_dirty();
            Ok(())
        } else if let Some(sc) = self.scene.as_deref() {
            sc.save_instance(self.fs)
        } else {
            Ok(())
        }
    }

    pub fn save_entity_by_net_id_dirty(&mut self, net_id: i64) -> std::io::Result<()> {
        if let Some(ds) = self.dirty_saves.as_deref_mut() {
            ds.mark_entity_dirty(net_id);
            Ok(())
        } else if let Some(sc) = self.scene.as_deref() {
            sc.save_entity_by_net_id(self.fs, net_id)
        } else {
            Ok(())
        }
    }

    pub fn save_cosmetic_dirty(&mut self, player_id: i32, info: &CosmeticInfo) -> std::io::Result<()> {
        if let Some(ds) = self.dirty_saves.as_deref_mut() {
            ds.mark_cosmetic_dirty();
            Ok(())
        } else {
            PlayerCosmeticComponent::save(self.fs, player_id, info)
        }
    }

    pub fn make_eval_context(&self) -> EvalContext<'_> {
        self.make_eval_context_for_quest(0)
    }

    pub fn make_eval_context_for_role(&self, target_role_id: i32) -> EvalContext<'_> {
        let mut ctx = self.make_eval_context_for_quest(0);
        ctx.target_role_id = target_role_id;
        ctx
    }

    pub fn make_eval_context_for_quest(&self, owner_quest_id: i32) -> EvalContext<'_> {
        self.make_eval_context_for_bt(BtType::BtTypeQuest, owner_quest_id)
    }

    pub fn make_eval_context_for_bt(&self, bt_type: BtType, owner_id: i32) -> EvalContext<'_> {
        EvalContext {
            assets: Some(self.assets),
            basic_comp: self.basic_comp,
            echo_comp: self.echo_comp,
            inventory_comp: self.inventory_comp,
            map_comp: self.map_comp,
            quest_comp: self.quest_comp,
            role_comp: self.role_comp.as_deref(),
            weapon_comp: Some(&*self.weapon_comp),
            guide_comp: self.guide_comp.as_deref(),
            progress_comp: self.progress_comp.as_deref(),
            scene: self.scene.as_deref(),
            owner_quest_id: owner_id,
            owner_is_level_play: bt_type == BtType::BtTypeLevelPlay,
            target_role_id: 0,
            self_entity_config_id: 0,
        }
    }

    pub fn make_reward_context(&mut self) -> RewardContext<'_, S> {
        RewardContext {
            fs: self.fs,
            assets: self.assets,
            sink: self.sink,
            basic_comp: self.basic_comp,
            inventory_comp: self.inventory_comp,
            weapon_comp: self.weapon_comp,
            echo_comp: self.echo_comp,
            progress_comp: self.progress_comp.as_deref_mut(),
            quest_comp: Some(self.quest_comp),
            map_comp: Some(self.map_comp),
            role_comp: self.role_comp.as_deref(),
            guide_comp: self.guide_comp.as_deref(),
            dirty_saves: self.dirty_saves.as_deref_mut(),
        }
    }
}

pub type StartFlowFn<S> = fn(
    &mut QuestContext<'_, S>,
    quest_id: i32,
    node_id: i32,
    params: &Map<String, Value>,
    persist: bool,
    is_async: Option<bool>,
) -> std::io::Result<()>;

pub type StartFlowStateFn<S> = fn(
    &mut QuestContext<'_, S>,
    quest_id: i32,
    node_id: i32,
    flow_name: &str,
    flow_id: i32,
    state_id: i32,
    update_node_if_busy: bool,
) -> std::io::Result<()>;

pub type VoidCallbackFn<S> = fn(&mut QuestContext<'_, S>) -> std::io::Result<()>;
pub type IdCallbackFn<S> = fn(&mut QuestContext<'_, S>, id: i32) -> std::io::Result<()>;
pub type PairIdCallbackFn<S> = fn(&mut QuestContext<'_, S>, a: i32, b: i32) -> std::io::Result<()>;
pub type StateCallbackFn<S> = fn(&mut QuestContext<'_, S>, id: i32, text: &str) -> std::io::Result<()>;
pub type LevelPlayCallbackFn<S> =
    fn(&mut QuestContext<'_, S>, lp_id: i32, enable: bool) -> std::io::Result<()>;

pub struct ActionCallbacks<'a, S: PushSink + ?Sized> {
    pub bt_type: sonoro_proto::enums::BtType,
    pub is_flow_action: bool,
    pub flow_action_ctx: Option<(String, i32, i32)>,
    pub defer_flow_transition: bool,
    pub deferred_bt_vars: Option<&'a mut Vec<DeferredBtVar>>,
    pub start_flow: Option<StartFlowFn<S>>,
    pub start_flow_state: Option<StartFlowStateFn<S>>,
    pub complete_guide: Option<IdCallbackFn<S>>,
    pub on_entity_state_changed: Option<StateCallbackFn<S>>,
    pub on_phone_message: Option<PairIdCallbackFn<S>>,
    pub on_npc_mail: Option<IdCallbackFn<S>>,
    pub on_time_changed: Option<PairIdCallbackFn<S>>,
    pub on_weather_changed: Option<IdCallbackFn<S>>,
    pub on_item_gained: Option<IdCallbackFn<S>>,
    pub on_level_play_enabled: Option<LevelPlayCallbackFn<S>>,
    pub on_accept_focus_wait: Option<VoidCallbackFn<S>>,
    pub on_finish_flow_state: Option<VoidCallbackFn<S>>,
    pub on_destroy_quest: Option<IdCallbackFn<S>>,
    pub on_finish_condition: Option<PairIdCallbackFn<S>>,
    pub on_trace_current_quest: Option<IdCallbackFn<S>>,
    pub on_var_changed: Option<StateCallbackFn<S>>,
    pub on_alert_changed: Option<VoidCallbackFn<S>>,
    pub self_entity_config_id: i32,
    pub force_destroy_entities: bool,
    pub bt_level_event: Option<crate::scene::PendingBtLevelEventMeta>,
    pub client_level_events_pushed: bool,
}

impl<S: PushSink + ?Sized> Default for ActionCallbacks<'_, S> {
    fn default() -> Self {
        Self {
            bt_type: sonoro_proto::enums::BtType::BtTypeQuest,
            is_flow_action: false,
            flow_action_ctx: None,
            defer_flow_transition: false,
            deferred_bt_vars: None,
            start_flow: None,
            start_flow_state: None,
            complete_guide: None,
            on_entity_state_changed: None,
            on_phone_message: None,
            on_npc_mail: None,
            on_time_changed: None,
            on_weather_changed: None,
            on_item_gained: None,
            on_level_play_enabled: None,
            on_accept_focus_wait: None,
            on_finish_flow_state: None,
            on_destroy_quest: None,
            on_finish_condition: None,
            on_trace_current_quest: None,
            on_var_changed: None,
            on_alert_changed: None,
            self_entity_config_id: 0,
            force_destroy_entities: false,
            bt_level_event: None,
            client_level_events_pushed: false,
        }
    }
}

pub fn json_str(v_opt: Option<&Value>) -> Option<&str> {
    v_opt.and_then(|v| v.as_str())
}

pub fn json_i64(v_opt: Option<&Value>) -> Option<i64> {
    let v = v_opt?;
    match v {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(i)
            } else {
                let f = n.as_f64()?;
                if f.is_finite() && f >= (i64::MIN as f64) && f < 9_223_372_036_854_775_808.0 {
                    Some(f as i64)
                } else {
                    None
                }
            }
        }
        Value::String(s) => s.parse::<i64>().ok(),
        Value::Bool(b) => Some(i64::from(*b)),
        _ => None,
    }
}

pub fn json_int(v_opt: Option<&Value>) -> Option<i32> {
    let n = json_i64(v_opt)?;
    i32::try_from(n).ok()
}

pub fn json_float(v_opt: Option<&Value>) -> Option<f32> {
    let f = v_opt?.as_f64()?;
    if f.is_finite() {
        Some(f as f32)
    } else {
        None
    }
}

pub fn json_bool(v_opt: Option<&Value>) -> Option<bool> {
    let v = v_opt?;
    match v {
        Value::Bool(b) => Some(*b),
        Value::Number(n) => Some(n.as_i64().unwrap_or(0) != 0),
        _ => None,
    }
}

pub fn resolve_var_name(obj: &Map<String, Value>) -> Option<&str> {
    if let Some(n) = json_str(obj.get("Name"))
        && !n.is_empty()
    {
        return Some(n);
    }
    if let Some(k) = json_str(obj.get("Keyword"))
        && !k.is_empty()
    {
        return Some(k);
    }
    None
}

pub fn scoped_var_key_with_owner(
    scene: Option<&Scene>,
    owner_id: i32,
    obj: &Map<String, Value>,
    var_name: &str,
) -> Option<String> {
    scoped_var_key_with_bt(scene, BtType::BtTypeQuest, owner_id, obj, var_name)
}

pub fn scoped_var_key_with_bt(
    scene: Option<&Scene>,
    bt_type: BtType,
    owner_id: i32,
    obj: &Map<String, Value>,
    var_name: &str,
) -> Option<String> {
    let src = json_str(obj.get("Source")).unwrap_or("");
    if src == "Global" {
        return None;
    }
    let ref_id = json_i64(obj.get("RefId")).unwrap_or(0);
    if ref_id > 0 {
        let ref_type = json_str(obj.get("RefType")).unwrap_or("Entity");
        if ref_type == "Quest" {
            return Some(format!("Self:{ref_id}:{var_name}"));
        }
        if ref_type == "LevelPlay" {
            return Some(format!("LpSelf:{ref_id}:{var_name}"));
        }
        return Some(format!("{ref_type}:{ref_id}:{var_name}"));
    }
    if owner_id > 0 {
        if bt_type == BtType::BtTypeLevelPlay {
            return Some(format!("LpSelf:{owner_id}:{var_name}"));
        }
        return Some(format!("Self:{owner_id}:{var_name}"));
    }
    if let Some(sc) = scene {
        if sc.active_flow_owner_entity_id != 0 {
            return Some(format!(
                "EntSelf:{}:{var_name}",
                sc.active_flow_owner_entity_id
            ));
        }
        if sc.active_flow_id > 0 {
            return Some(format!("FlowSelf:{}:{var_name}", sc.active_flow_id));
        }
        if let Some(af) = sc.async_flows.last() {
            if af.owner_entity_id != 0 {
                return Some(format!("EntSelf:{}:{var_name}", af.owner_entity_id));
            }
            if af.flow_id > 0 {
                return Some(format!("FlowSelf:{}:{var_name}", af.flow_id));
            }
        }
    }
    None
}

pub fn scoped_var_key(obj: &Map<String, Value>, var_name: &str) -> Option<String> {
    scoped_var_key_with_bt(None, BtType::BtTypeQuest, 0, obj, var_name)
}

pub fn resolve_var_int<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    var_opt: Option<&Value>,
) -> i32 {
    resolve_var_int_for_bt(ctx, BtType::BtTypeQuest, 0, var_opt)
}

pub fn resolve_var_int_for_owner<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    owner_id: i32,
    var_opt: Option<&Value>,
) -> i32 {
    resolve_var_int_for_bt(ctx, BtType::BtTypeQuest, owner_id, var_opt)
}

pub fn resolve_var_int_for_bt<S: PushSink + ?Sized>(
    ctx: &QuestContext<'_, S>,
    bt_type: BtType,
    owner_id: i32,
    var_opt: Option<&Value>,
) -> i32 {
    let Some(Value::Object(obj)) = var_opt else {
        return 0;
    };
    let src = json_str(obj.get("Source")).unwrap_or("Constant");
    if src == "Constant" {
        return json_int(obj.get("Value")).unwrap_or(0);
    }
    if src == "System" {
        return condition::eval_system_var(&ctx.make_eval_context_for_bt(bt_type, owner_id), obj)
            .map_or(0, |f| f.round() as i32);
    }
    let Some(name) = resolve_var_name(obj) else {
        return 0;
    };
    let is_bool = matches!(json_str(obj.get("Type")), Some("Bool" | "Boolean"));
    if src == "Global"
        && let Some(pc) = ctx.progress_comp.as_deref()
    {
        let gkey = format!("var:{name}");
        for entry in &pc.info.dynamic.ints {
            if entry.key == gkey {
                return entry.val.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
            }
        }
    }
    if let Some(sk) = scoped_var_key_with_bt(ctx.scene.as_deref(), bt_type, owner_id, obj, name) {
        if ctx.quest_comp.info.has_var(&sk) {
            if is_bool {
                return i32::from(ctx.quest_comp.info.get_var_bool(&sk));
            }
            return ctx.quest_comp.info.get_var_int(&sk);
        }
        if bt_type == BtType::BtTypeLevelPlay
            && owner_id > 0
            && (src.is_empty() || src == "Self")
        {
            let legacy_k = format!("Self:{owner_id}:{name}");
            if ctx.quest_comp.info.has_var(&legacy_k) {
                if is_bool {
                    return i32::from(ctx.quest_comp.info.get_var_bool(&legacy_k));
                }
                return ctx.quest_comp.info.get_var_int(&legacy_k);
            }
        }
    }
    if ctx.quest_comp.info.has_var(name) {
        if is_bool {
            return i32::from(ctx.quest_comp.info.get_var_bool(name));
        }
        return ctx.quest_comp.info.get_var_int(name);
    }
    if let Some(init_val) =
        condition::lookup_entity_config_var(&ctx.make_eval_context_for_bt(bt_type, owner_id), obj, name)
    {
        return match init_val {
            Value::Number(n) => n
                .as_i64()
                .and_then(|v| i32::try_from(v).ok())
                .unwrap_or(0),
            Value::Bool(b) => i32::from(b),
            _ => 0,
        };
    }
    0
}

pub fn parse_int_list(val_opt: Option<&Value>) -> Vec<i32> {
    let Some(Value::Array(arr)) = val_opt else {
        return Vec::new();
    };
    arr.iter().filter_map(|v| json_int(Some(v))).collect()
}

pub fn parse_str_list(val_opt: Option<&Value>) -> Vec<String> {
    let Some(Value::Array(arr)) = val_opt else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|v| v.as_str().filter(|s| !s.is_empty()).map(ToString::to_string))
        .collect()
}

pub fn repeater_cooldown_key(tree_id: i32, node_id: i32) -> i64 {
    (i64::from(tree_id) << 32) | (i64::from(node_id) & 0xffff_ffff)
}

pub const SUBLEVEL_SWITCH_TELEPORT_DELAY_MS: i64 = 1_500;
pub const TRIAL_ROLE_READY_WAIT_MS: i64 = 1_500;

pub fn actions_contain_add_trial_character(items: &[Value]) -> bool {
    items.iter().any(action_contains_add_trial_character)
}

fn action_contains_add_trial_character(act: &Value) -> bool {
    let Some(obj) = act.as_object() else {
        return false;
    };
    let Some(name) = json_str(obj.get("Name")) else {
        return false;
    };
    if name == "AddTrialCharacter" {
        return true;
    }
    if name == "RunActions"
        && let Some(Value::Array(sub)) = obj.get("Params").and_then(|p| p.get("ActionList"))
    {
        return actions_contain_add_trial_character(sub);
    }
    false
}

pub fn switch_sub_levels_teleport_defer_ms(actions: &[Value], idx: usize) -> i64 {
    let Some(obj) = actions.get(idx).and_then(Value::as_object) else {
        return 0;
    };
    if json_str(obj.get("Name")) != Some("SwitchSubLevels") {
        return 0;
    }
    let Some(Value::Object(params)) = obj.get("Params") else {
        return 0;
    };
    if json_str(params.get("Type")).unwrap_or("Directly") == "Preload" {
        return 0;
    }
    let has_loads = params
        .get("LoadLevels")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    let has_unloads = params
        .get("UnloadLevels")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    if !has_loads && !has_unloads {
        return 0;
    }
    for later in &actions[idx + 1..] {
        if wait_action_delay_ms(later) > 0 {
            return 0;
        }
        let Some(later_obj) = later.as_object() else {
            continue;
        };
        match json_str(later_obj.get("Name")) {
            Some("PlayFlow") if !json_bool(later_obj.get("Async")).unwrap_or(false) => {
                return 0;
            }
            Some("SetPlayerPos" | "ServerSetPlayerPos") => {
                return SUBLEVEL_SWITCH_TELEPORT_DELAY_MS;
            }
            _ => {}
        }
    }
    0
}

pub fn wait_action_delay_ms(act_val: &Value) -> i64 {
    let Some(obj) = act_val.as_object() else {
        return 0;
    };
    if json_str(obj.get("Name")) != Some("Wait") {
        return 0;
    }
    let Some(Value::Object(params)) = obj.get("Params") else {
        return 0;
    };
    let Some(secs) = json_float(params.get("Time")).or_else(|| json_float(params.get("Min"))) else {
        return 0;
    };
    if !secs.is_finite() || secs <= 0.0 {
        return 0;
    }
    (f64::from(secs) * 1000.0).round().max(1.0) as i64
}

pub fn action_list_wait_delay_ms(actions_opt: Option<&Value>) -> i64 {
    let Some(Value::Array(items)) = actions_opt else {
        return 0;
    };
    items.iter().map(wait_action_delay_ms).sum()
}

pub fn subtree_wait_delay_ms(nodes: &[NodeEntry], parent_id: i32) -> i64 {
    let mut total_ms = 0i64;
    for child in nodes {
        if child.parent_id != parent_id {
            continue;
        }
        if let Value::Object(obj) = &child.data {
            total_ms += action_list_wait_delay_ms(obj.get("Actions"));
            total_ms += action_list_wait_delay_ms(obj.get("FinishActions"));
            if let Some(single) = obj.get("Action") {
                total_ms += wait_action_delay_ms(single);
            }
        }
        total_ms += subtree_wait_delay_ms(nodes, child.id);
    }
    total_ms
}
