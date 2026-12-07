pub mod attribute;
pub mod fight_buff;
pub mod fsm;
pub mod interact_state;
pub mod logic_state;
pub mod part;
pub mod small;
pub mod tag;

use crate::component::comp_util;
use sonoro_common::fs::FileSystem;
use sonoro_gamesv_data::Assets;
use sonoro_gamesv_data::tables::entity_components::components::Components;
use sonoro_gamesv_data::tables::entity_components::extra::ExtraEntry;
use sonoro_gamesv_fs::file_util::load_zon;
use sonoro_gamesv_fs::progress_info::ProgressInfo;
use sonoro_gamesv_fs::quest_info::QuestInfo;
use sonoro_proto::enums::{
    BlackboardParamType, DirectionType, EAttributeType, TemplateSpawnerType,
};
use sonoro_proto::pb::{
    AnimalPerformComponentPb, AnimationStateComponentPb, AttributesIdsComponentPb,
    BatchBulletCastComponentPb, BeControlledComponentPb, BlackboardParam,
    BlackboardParamComponentPb, BlackboardParamValueOneof, BoardGridDynamicConfig, BoardPb,
    BubbleComponentPb, BubbleInfo, BuffConsumerComponentPb, BuffProducerComponentPb,
    BulletComponentPb, ClientDataComponentPb, ConnectorComponentPb, CrystalMonsterInfoPb,
    CrystalMonsterSlotInfo, DollGrabMachineComponentPb, DollGrabShowcaseComponentPb,
    DropComponentPb, DynAttachComponentPb, ElementalHolderComponentPb, EntityComponentPb,
    EntityComponentPbComponentPbOneof, EntityFoundationComponentPb,
    EntityFoundationComponentPbEgMOneof, EntityPb, EntityPbD3sOneof, EntityRewardItemPb,
    EntityVarComponentPb, ExhibitionComponentPb, FanComponentPb, FlowerPollutionComponentPb,
    FoundationCoreInfo, FurnitureComponentPb, GrapplingHookPointComponentPb,
    GravityFlipComponent, GridObjectComponentPb, GridPlacementPbInfo, HackTargetComponentPb,
    HackingComponentPb, HoldHandComponentPb, JigsawBaseComponentPb, MonsterGachaDataPb,
    MonsterWeaponComponentPb, NPCPerformGroupComponentPb, NearbyTrackingComponentPb, NpcPb,
    OccupiedBoardGridInfo, PatrolComponentPb, PatrolInfoComponentPb, PatrolInfoPb,
    PatrolInfoPbDataOneof, PlacementItemPb, PullingFoundationComponentPb, RangeComponentPb,
    RbBlockComponentPb, RbFloorComponentPb, RbItemComponentPb, RoadNavMoveData,
    RoadNetworkComponentPb, RoadNetworkComponentPbMoveDataOneof, RoleRecordComponentPb,
    SceneItemEventListenerComponentPb, ShieldComponentPb, ShieldInfoPb, SimpleCombatComponentPb,
    SmartObjectComponent, StateComponentPb, SunSpiritGearComponentPb, SysBuffComponentPb,
    SysBuffInformation, TemplateEntitySpawnerComponentPb, TimelineTrackComponentPb,
    TimelineTrackControlDataPb, TriggerComponentPb, VarDefinePb, VarDefinePbValueOneof, Vector,
};
use sonoro_proto::wire::PbEnum;
use std::collections::BTreeMap;
use std::io;

pub use attribute::AttributeComponent;
pub use fight_buff::FightBuffComponent;
pub use fsm::FsmComponent;
pub use interact_state::InteractStateComponent;
pub use logic_state::LogicStateComponent;
pub use part::PartComponent;
pub use small::*;
pub use tag::TagComponent;

/// Resolves client `SubEntityType` (1 = SimpleNpc, 2 = PasserbyNpc) across level overrides,
/// template configs, and blueprint entity types.
pub fn resolve_npc_sub_entity_type(
    assets: &Assets,
    base_info: Option<&sonoro_gamesv_data::tables::entity_components::base_info::BaseInfoComponent>,
    blueprint_type: &str,
) -> i32 {
    if let Some(nt) = base_info.and_then(|bi| bi.Category.as_ref()).and_then(|c| c.NpcType) {
        return nt;
    }
    if let Some(tpl) = assets.find_template_config(blueprint_type)
        && let Some(nt) = tpl
            .ComponentsData
            .BaseInfoComponent
            .as_ref()
            .and_then(|bi| bi.Category.as_ref())
            .and_then(|c| c.NpcType)
    {
        return nt;
    }
    if let Some(bp) = assets.indexes.find_blueprint_config(&assets.tables, blueprint_type) {
        match bp.EntityType {
            sonoro_gamesv_data::tables::blueprint_config::EntityType::SimpleNPc => return 1,
            sonoro_gamesv_data::tables::blueprint_config::EntityType::PasserbyNpc => return 2,
            _ => {}
        }
    }
    if matches!(blueprint_type, "SimpleNpc" | "SimpleNPc") {
        1
    } else if blueprint_type == "PasserbyNpc" {
        2
    } else {
        0
    }
}

#[derive(Debug, Clone)]
pub struct WorldItemState {
    pub gravity: Option<GravityComponent>,
    pub lift: Option<LiftComponent>,
    pub move_spline: Option<MoveSplineComponent>,
    pub move_to_point: Option<MoveToPointComponent>,
    pub scene_item: Option<SceneItemComponent>,
    pub interact: Option<InteractStateComponent>,
    pub monster_capture: Option<MonsterCaptureComponent>,
    pub fan_turns: Option<i32>,
    pub gravity_flip: Option<i32>,
    pub hook_disabled: Option<bool>,
    pub connector_initiated: Option<bool>,
    pub elemental_holder_enable: Option<bool>,
    pub nearby_tracking_enable: Option<bool>,
    pub flower_pollution: bool,
    pub flower_unpolluted_splines: Vec<i32>,
    pub range_present: bool,
    pub trigger_present: bool,
    pub patrol_dir: Option<bool>,
    pub monster_weapon_id: Option<i32>,
    pub buff_producer_present: bool,
    pub buff_producer_constate_id: i64,
    pub buff_consumer_present: bool,
    pub buff_consumer_constate_id: i64,
    pub listener_present: bool,
    pub listener_constate_id: i64,
    pub batch_bullet_cast_present: bool,
    pub be_controlled_present: bool,
    pub be_controlled_relation_id: i32,
    pub be_controlled_match_index: i32,
    pub be_controlled_constate_id: i64,
    pub drop_present: bool,
    pub hacking_present: bool,
    pub hack_target_present: bool,
    pub pulling_foundation_present: bool,
    pub pulling_relation_id: i32,
    pub pulling_match_index: i32,
    pub board_present: bool,
    pub board_can_move: bool,
    pub board_occupied: Vec<OccupiedBoardGridInfo>,
    pub board_dynamic_configs: Vec<BoardGridDynamicConfig>,
    pub spirit_gear_present: bool,
    pub exhibition_item_id: Option<i32>,
    pub furniture: Option<(i32, i32)>,
    pub doll_machine: Option<(Vec<i32>, i32, i32)>,
    pub doll_showcase_items: Option<Vec<i32>>,
    pub rb_block: Option<RbBlockComponentPb>,
    pub rb_floor: Option<RbFloorComponentPb>,
    pub rb_item: Option<RbItemComponentPb>,
    pub foundation_source_entity_id: i32,
    pub sub_entity_type: i32,
    /// Remaining durability of a destructible item; 0 for non-destructible entities.
    pub durability: i32,
    pub drop_item_id: i32,
    pub drop_item_count: i32,
    pub in_range_entity_ids: [i64; 8],
    pub in_range_entity_len: u8,
    pub be_controlled_player_id: Option<i64>,
    pub be_controlled_show: bool,
    pub npc_spline_id: i32,
    pub npc_spawn_id: i32,
    pub hold_hand_target_id: Option<i64>,
    pub hold_hand_type: i32,
    pub in_range_player_id: i32,
    pub trigger_count: i32,
    pub exit_trigger_count: i32,
    pub trample_down: bool,
    pub scene_item_attributes: Option<Vec<i32>>,
    pub timeline_track: Option<(i32, Vec<TimelineTrackControlDataPb>)>,
    pub bubble_guids: Vec<String>,
    pub reward_count: Option<i32>,
    pub road_network: Option<(i32, i32, i32, i32)>,
    pub entity_vars: Option<BTreeMap<Vec<u8>, VarDefinePb>>,
    pub dyn_attach: Option<DynAttachComponentPb>,
    pub npc_perform: Option<(String, String)>,
    pub lifecycle_state_id: Option<i64>,
    pub bullet_constate_id: Option<i64>,
    pub scene_item_ai: Option<(bool, i32)>,
    pub animal_part_ids: Option<Vec<i32>>,
    pub placement_board_cfg_id: Option<i32>,
    pub jigsaw_renju: Option<(i32, i32, i32)>,
    pub template_spawner: Option<TemplateEntitySpawnerComponentPb>,
    pub monster_gacha: Option<MonsterGachaDataPb>,
    pub grid_object: Option<(i32, i32)>,
    pub simple_combat_id: Option<i32>,
    pub animation_state: Option<AnimationStateComponentPb>,
    pub sys_buffs: Vec<SysBuffInformation>,
    pub client_data: Option<(bool, i64, i32)>,
    pub role_record_auto: Option<(bool, i64)>,
}

impl Default for WorldItemState {
    fn default() -> Self {
        Self {
            gravity: None,
            lift: None,
            move_spline: None,
            move_to_point: None,
            scene_item: None,
            interact: None,
            monster_capture: None,
            fan_turns: None,
            gravity_flip: None,
            hook_disabled: None,
            connector_initiated: None,
            elemental_holder_enable: None,
            nearby_tracking_enable: None,
            flower_pollution: false,
            flower_unpolluted_splines: Vec::new(),
            range_present: false,
            trigger_present: false,
            patrol_dir: None,
            monster_weapon_id: None,
            buff_producer_present: false,
            buff_producer_constate_id: 0,
            buff_consumer_present: false,
            buff_consumer_constate_id: 0,
            listener_present: false,
            listener_constate_id: 0,
            batch_bullet_cast_present: false,
            be_controlled_present: false,
            be_controlled_relation_id: 0,
            be_controlled_match_index: 0,
            be_controlled_constate_id: 0,
            drop_present: false,
            hacking_present: false,
            hack_target_present: false,
            pulling_foundation_present: false,
            pulling_relation_id: 0,
            pulling_match_index: 0,
            board_present: false,
            board_can_move: false,
            board_occupied: Vec::new(),
            board_dynamic_configs: Vec::new(),
            spirit_gear_present: false,
            exhibition_item_id: None,
            furniture: None,
            doll_machine: None,
            doll_showcase_items: None,
            rb_block: None,
            rb_floor: None,
            rb_item: None,
            foundation_source_entity_id: 0,
            sub_entity_type: 0,
            durability: 0,
            drop_item_id: 0,
            drop_item_count: 1,
            in_range_entity_ids: [0; 8],
            in_range_entity_len: 0,
            be_controlled_player_id: None,
            be_controlled_show: false,
            npc_spline_id: 0,
            npc_spawn_id: 0,
            hold_hand_target_id: None,
            hold_hand_type: 0,
            in_range_player_id: 0,
            trigger_count: 0,
            exit_trigger_count: 0,
            trample_down: false,
            scene_item_attributes: None,
            timeline_track: None,
            bubble_guids: Vec::new(),
            reward_count: None,
            road_network: None,
            entity_vars: None,
            dyn_attach: None,
            npc_perform: None,
            lifecycle_state_id: None,
            bullet_constate_id: None,
            scene_item_ai: None,
            animal_part_ids: None,
            placement_board_cfg_id: None,
            jigsaw_renju: None,
            template_spawner: None,
            monster_gacha: None,
            grid_object: None,
            simple_combat_id: None,
            animation_state: None,
            sys_buffs: Vec::new(),
            client_data: None,
            role_record_auto: None,
        }
    }
}

fn json_to_var_define(
    var_type: &str,
    val: &serde_json::Value,
    progress_info: Option<&ProgressInfo>,
    entity_id: i64,
    var_name: &str,
) -> Option<VarDefinePb> {
    let ov_key = format!("ent_var:{entity_id}:{var_name}");
    match var_type {
        "Boolean" => {
            let b = progress_info
                .and_then(|pi| pi.dynamic.ints.iter().find(|e| e.key == ov_key).map(|e| e.val != 0))
                .or_else(|| val.as_bool())
                .unwrap_or(false);
            Some(VarDefinePb {
                VarType: 0,
                Value: Some(VarDefinePbValueOneof::Boolean(b)),
            })
        }
        "Int" => {
            let iv = progress_info
                .and_then(|pi| pi.dynamic.ints.iter().find(|e| e.key == ov_key).map(|e| e.val))
                .or_else(|| val.as_i64())
                .unwrap_or(0);
            Some(VarDefinePb {
                VarType: 1,
                Value: Some(VarDefinePbValueOneof::Int(iv)),
            })
        }
        "String" => {
            let s = progress_info
                .and_then(|pi| pi.dynamic.strs.iter().find(|e| e.key == ov_key).map(|e| e.val.clone()))
                .or_else(|| val.as_str().map(str::to_string))
                .unwrap_or_default();
            Some(VarDefinePb {
                VarType: 2,
                Value: Some(VarDefinePbValueOneof::String(s.into_bytes())),
            })
        }
        "Float" => {
            let fv = progress_info
                .and_then(|pi| {
                    pi.dynamic
                        .strs
                        .iter()
                        .find(|e| e.key == ov_key)
                        .and_then(|e| e.val.parse::<f32>().ok())
                })
                .or_else(|| val.as_f64().map(|f| f as f32))
                .unwrap_or(0.0);
            Some(VarDefinePb {
                VarType: 3,
                Value: Some(VarDefinePbValueOneof::Float(fv)),
            })
        }
        _ => None,
    }
}

/// Hydrates `entity_vars` from `quest_info`'s `"Entity:{cfg_id}:{name}"` entries when
/// `progress_info` has no explicit `"ent_var:{cfg_id}:{name}"` override yet.
pub fn apply_quest_info_entity_vars(
    storage: &mut EntityComponentStorage,
    quest_info: &QuestInfo,
    progress_info: Option<&ProgressInfo>,
) {
    let cfg_id = storage.config.config_id;
    let Some(vars) = storage.world_item.entity_vars.as_mut() else {
        return;
    };
    if cfg_id <= 0 {
        return;
    }
    for (var_name_bytes, var_def) in vars.iter_mut() {
        let Ok(var_name) = std::str::from_utf8(var_name_bytes) else {
            continue;
        };
        let ov_key = format!("ent_var:{cfg_id}:{var_name}");
        let has_progress_ov = progress_info.is_some_and(|pi| match var_def.VarType {
            0 | 1 => pi.dynamic.ints.iter().any(|e| e.key == ov_key),
            2 | 3 => pi.dynamic.strs.iter().any(|e| e.key == ov_key),
            _ => false,
        });
        if has_progress_ov {
            continue;
        }
        let qkey = format!("Entity:{cfg_id}:{var_name}");
        if !quest_info.has_var(&qkey) {
            continue;
        }
        match var_def.VarType {
            0 => {
                let b = quest_info.get_var_bool(&qkey) || quest_info.get_var_int(&qkey) != 0;
                var_def.Value = Some(VarDefinePbValueOneof::Boolean(b));
            }
            1 => {
                let iv = i64::from(quest_info.get_var_int(&qkey));
                var_def.Value = Some(VarDefinePbValueOneof::Int(iv));
            }
            2 => {
                let s = quest_info.get_var_str(&qkey);
                var_def.Value = Some(VarDefinePbValueOneof::String(s.as_bytes().to_vec()));
            }
            3 => {
                let s = quest_info.get_var_str(&qkey);
                let fv = if !s.is_empty() {
                    s.parse::<f32>()
                        .unwrap_or(quest_info.get_var_int(&qkey) as f32)
                } else {
                    quest_info.get_var_int(&qkey) as f32
                };
                var_def.Value = Some(VarDefinePbValueOneof::Float(fv));
            }
            _ => {}
        }
    }
}

/// Populates the 3D/world `EntityComponentPb`-backed fields in `storage.world_item` from merged
/// `Components` (LevelEntity + Template) and optional player `ProgressInfo`.
pub fn populate_extended_world_item_from_components(
    storage: &mut EntityComponentStorage,
    entity_id: i64,
    components: &Components,
    progress_info: Option<&ProgressInfo>,
) {
    let wi = &mut storage.world_item;

    if let Some(vc) = &components.VarComponent
        && !vc.Disabled.unwrap_or(false)
        && !vc.Vars.is_empty()
    {
        let mut vars = BTreeMap::new();
        for vdef in &vc.Vars {
            if vdef.Name.is_empty() {
                continue;
            }
            if let Some(pb_var) =
                json_to_var_define(&vdef.Type, &vdef.Value, progress_info, entity_id, &vdef.Name)
            {
                vars.insert(vdef.Name.as_bytes().to_vec(), pb_var);
            }
        }
        if !vars.is_empty() {
            wi.entity_vars = Some(vars);
        }
    }

    if let Some(lc) = &components.SceneItemLifeCycleComponent
        && !lc.Disabled.unwrap_or(false)
    {
        wi.lifecycle_state_id = Some(entity_id);
    }

    let mut mg_entity_ids: Vec<i32> = Vec::new();
    let mut mg_monster_type: Option<i32> = None;
    let mut has_scene_item_ai = false;
    let mut sai_disabled: Option<bool> = None;

    for entry in components.template_extra.iter().chain(components.extra.iter()) {
        match entry {
            ExtraEntry::AttachTargetComponent(atc) => {
                if atc.Disabled == Some(true) {
                    wi.dyn_attach = None;
                } else if !atc.Disabled.unwrap_or(false)
                    && let Some(tgt) = atc.AttachTarget.as_ref().and_then(|v| v.as_object())
                {
                    let target_cfg = tgt
                        .get("EntityId")
                        .and_then(|v| v.as_i64())
                        .and_then(|v| i32::try_from(v).ok())
                        .unwrap_or(0);
                    let path_name = tgt
                        .get("ActorRef")
                        .and_then(|v| v.get("PathName"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    if target_cfg > 0 || !path_name.is_empty() {
                        wi.dyn_attach = Some(DynAttachComponentPb {
                            PbDynAttachEntityConfigId: target_cfg,
                            PbDynAttachEntityActorKey: path_name.as_bytes().to_vec(),
                            ..Default::default()
                        });
                    }
                }
            }
            ExtraEntry::NpcPerformComponent(npc) => {
                if npc.Disabled == Some(true) {
                    wi.npc_perform = None;
                } else if !npc.Disabled.unwrap_or(false)
                    && let Some(init_state) = npc
                        .NpcPerformState
                        .as_ref()
                        .and_then(|v| v.get("InitState"))
                        .and_then(|v| v.as_object())
                {
                    let ptype = init_state
                        .get("Type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let state_name = init_state
                        .get("State")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    if !state_name.is_empty() {
                        wi.npc_perform = Some((ptype.to_string(), state_name.to_string()));
                    }
                }
            }
            ExtraEntry::SceneBulletComponent(sb) => {
                if sb.Disabled == Some(true) {
                    wi.bullet_constate_id = None;
                } else if !sb.Disabled.unwrap_or(false) {
                    wi.bullet_constate_id = Some(entity_id);
                }
            }
            ExtraEntry::SceneItemAiComponent(sai) => {
                has_scene_item_ai = true;
                if let Some(d) = sai.Disabled {
                    sai_disabled = Some(d);
                }
            }
            ExtraEntry::AnimalComponent(ac) => {
                if ac.Disabled == Some(true) {
                    wi.animal_part_ids = None;
                } else if !ac.Disabled.unwrap_or(false) {
                    wi.animal_part_ids.get_or_insert_with(Vec::new);
                }
            }
            ExtraEntry::JigsawItem(ji) => {
                if ji.Disabled == Some(true) {
                    wi.placement_board_cfg_id = None;
                } else if !ji.Disabled.unwrap_or(false) {
                    let loc_board = progress_info
                        .map(|pi| pi.get_key_int(&format!("jigsaw:item_board:{entity_id}")) as i32)
                        .unwrap_or(0);
                    wi.placement_board_cfg_id = Some(loc_board);
                }
            }
            ExtraEntry::TemplateEntitySpawnerComponent(_) => {
                wi.template_spawner = Some(TemplateEntitySpawnerComponentPb {
                    SpawnerType: Some(TemplateSpawnerType::TemplateDefault),
                    CreateEntityInfos: Vec::new(),
                });
            }
            ExtraEntry::MonsterGachaBaseComponent(mgb) => {
                if let Some(ids) = &mgb.MonsterEntityIds {
                    for &id in ids {
                        if let Ok(id32) = i32::try_from(id)
                            && !mg_entity_ids.contains(&id32)
                        {
                            mg_entity_ids.push(id32);
                        }
                    }
                }
            }
            ExtraEntry::MonsterGachaItemComponent(mgi) => {
                if let Some(ids) = &mgi.MonsterEntityIds {
                    for &id in ids {
                        if let Ok(id32) = i32::try_from(id)
                            && !mg_entity_ids.contains(&id32)
                        {
                            mg_entity_ids.push(id32);
                        }
                    }
                }
                if let Some(mt) = mgi.MonsterType.and_then(|v| i32::try_from(v).ok()) {
                    mg_monster_type = Some(mt);
                }
            }
            ExtraEntry::GridObjectComponent(gc) => {
                let cx = gc
                    .CellSize
                    .as_ref()
                    .and_then(|v| v.get("X"))
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0) as i32;
                let cy = gc
                    .CellSize
                    .as_ref()
                    .and_then(|v| v.get("Y"))
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0) as i32;
                wi.grid_object = Some((cx, cy));
            }
            ExtraEntry::SimpleCombatComponent(sc) => {
                if let Some(sub_id) = sc.Id.and_then(|v| i32::try_from(v).ok()) {
                    wi.simple_combat_id = Some(sub_id);
                }
            }
            _ => {}
        }
    }
    if has_scene_item_ai {
        let last_idx = progress_info
            .map(|pi| pi.get_key_int(&format!("patrol:pt:{entity_id}")) as i32)
            .unwrap_or(0);
        wi.scene_item_ai = Some((!sai_disabled.unwrap_or(false), last_idx));
    }

    if !mg_entity_ids.is_empty() || mg_monster_type.is_some() {
        wi.monster_gacha = Some(MonsterGachaDataPb {
            MonsterCrystalInfoList: vec![CrystalMonsterInfoPb {
                SlotInfoList: vec![CrystalMonsterSlotInfo {
                    EntityIds: mg_entity_ids,
                    MonsterType: mg_monster_type.unwrap_or(0),
                }],
            }],
        });
    }
}

pub fn resolve_scene_item_attribute_ids(
    attr: &sonoro_gamesv_data::tables::entity_components::extra::SceneItemAttributeComponent,
) -> Option<Vec<i32>> {
    if attr.Disabled.unwrap_or(false) {
        return None;
    }
    let tags = attr.DefaultTags.as_ref()?;
    let ids: Vec<i32> = tags
        .iter()
        .filter_map(|&t| i32::try_from(t).ok())
        .filter(|&id| id != 0)
        .collect();
    if ids.is_empty() { None } else { Some(ids) }
}

pub fn resolve_timeline_track_pb_state(
    ttc: &sonoro_gamesv_data::tables::entity_components::extra::TimelineTrackControlComponent,
    progress_info: Option<&sonoro_gamesv_fs::progress_info::ProgressInfo>,
    net_id: i64,
    config_id: i64,
) -> Option<(i32, Vec<TimelineTrackControlDataPb>)> {
    if ttc.Disabled.unwrap_or(false) || ttc.ControlGroups.is_empty() {
        return None;
    }
    let stored_idx = progress_info
        .map(|pi| {
            let v = pi.get_key_int(&format!("timeline_idx:{net_id}"));
            if v != 0 || pi.get_key_int(&format!("timeline_cp_max:{net_id}")) > 0 {
                v
            } else {
                pi.get_key_int(&format!("timeline_idx:{config_id}"))
            }
        })
        .unwrap_or(0)
        .clamp(0, (ttc.ControlGroups.len() - 1) as i64) as usize;
    let stored_cp = progress_info
        .map(|pi| {
            let v = pi.get_key_int(&format!("timeline_cp:{net_id}"));
            if v != 0 || pi.get_key_int(&format!("timeline_cp_max:{net_id}")) > 0 {
                v
            } else {
                pi.get_key_int(&format!("timeline_cp:{config_id}"))
            }
        })
        .unwrap_or(0);
    let mut control_datas = Vec::with_capacity(ttc.ControlGroups.len());
    for (gi, grp) in ttc.ControlGroups.iter().enumerate() {
        let max_cp = grp
            .ControlConfigs
            .iter()
            .map(|c| c.ControlPoints.len())
            .max()
            .unwrap_or(1)
            .saturating_sub(1) as i64;
        let cp = if gi == stored_idx {
            stored_cp.clamp(0, max_cp) as i32
        } else {
            0
        };
        control_datas.push(TimelineTrackControlDataPb { ControlPoint: cp });
    }
    Some((stored_idx as i32, control_datas))
}

#[derive(Debug, Clone)]
pub struct EntityComponentStorage {
    pub net_id: i64,
    pub source_map_id: i32,
    pub config: ConfigComponent,
    pub position: Option<PositionComponent>,
    pub world_item: WorldItemState,
    pub player_id: Option<i32>,
    pub visible: bool,
    pub actor_visible: bool,
    pub direct_control: bool,
    pub dead_notified: bool,
    pub client_activated: bool,
    pub attribute: Option<AttributeComponent>,
    pub tag: Option<TagComponent>,
    pub part: Option<PartComponent>,
    pub buffs: Option<FightBuffComponent>,
    pub character_attach: Option<CharacterAttachComponent>,
    pub concomitant: Option<ConcomitantComponent>,
    pub equip: Option<EquipComponent>,
    pub follower: Option<FollowerComponent>,
    pub vehicle: Option<VehicleComponent>,
    pub npc_drive_vehicle: Option<NpcDriveVehicleComponent>,
    pub motor_outlook: Option<MotorOutlookComponent>,
    pub motor_da_ctx: Option<MotorDaCtxComponent>,
    pub logic_state: Option<LogicStateComponent>,
    pub monster_ai: Option<MonsterAiComponent>,
    pub passive_ga_skill: Option<PassiveGaSkillComponent>,
    pub player_battle_binder: Option<PlayerBattleBinder>,
    pub summoner: Option<SummonerComponent>,
    pub follow_shooter: Option<FollowShooterComponent>,
    pub follow_entity: Option<FollowEntityComponent>,
    pub fsm: Option<FsmComponent>,
    pub vision_skills: Option<VisionSkillComponent>,
    pub base_skin: Option<BaseSkinComponent>,
    pub calabash_skin: Option<CalabashSkinComponent>,
    pub weapon_skin: Option<WeaponSkinComponent>,
    pub ornament: Option<OrnamentComponent>,
    pub state_tag: Option<StateTagComponent>,
}

impl EntityComponentStorage {
    pub fn new(net_id: i64, config: ConfigComponent) -> Self {
        Self {
            net_id,
            source_map_id: 0,
            config,
            position: None,
            world_item: WorldItemState::default(),
            player_id: None,
            visible: false,
            actor_visible: false,
            direct_control: false,
            dead_notified: false,
            client_activated: false,
            attribute: None,
            tag: None,
            part: None,
            buffs: None,
            character_attach: None,
            concomitant: None,
            equip: None,
            follower: None,
            vehicle: None,
            npc_drive_vehicle: None,
            motor_outlook: None,
            motor_da_ctx: None,
            logic_state: None,
            monster_ai: None,
            passive_ga_skill: None,
            player_battle_binder: None,
            summoner: None,
            follow_shooter: None,
            follow_entity: None,
            fsm: None,
            vision_skills: None,
            base_skin: None,
            calabash_skin: None,
            weapon_skin: None,
            ornament: None,
            state_tag: None,
        }
    }

    pub fn to_proto(&self, assets: &Assets, now_ms: i64) -> EntityPb {
        self.to_proto_with_player(assets, now_ms, self.player_id)
    }

    pub fn to_proto_for_player(&self, assets: &Assets, now_ms: i64, player_id: i32) -> EntityPb {
        self.to_proto_with_player(assets, now_ms, self.player_id.or(Some(player_id)))
    }

    fn to_proto_with_player(
        &self,
        assets: &Assets,
        now_ms: i64,
        resolved_player_id: Option<i32>,
    ) -> EntityPb {
        let base_skin_comp = self.base_skin.unwrap_or_default();
        let living_status = self.attribute.as_ref().and_then(|attr_comp| {
            let life_idx = EAttributeType::Life.to_i32() as usize;
            let max_idx = EAttributeType::LifeMax.to_i32() as usize;
            let life_max = attr_comp.attributes.get(max_idx).map_or(0, |a| a.current);
            if life_max <= 0 {
                return None;
            }
            let life = attr_comp.attributes.get(life_idx).map_or(0, |a| a.current);
            Some(if life <= 0 {
                sonoro_proto::enums::LivingStatus::Dead
            } else {
                sonoro_proto::enums::LivingStatus::Alive
            })
        });

        let resolved_sub_type = if self.world_item.sub_entity_type != 0 {
            self.world_item.sub_entity_type
        } else if self.config.entity_type == EntityType::Npc {
            let le_opt = if self.source_map_id > 0 {
                assets.find_level_entity(self.source_map_id, i64::from(self.config.config_id))
            } else {
                assets.find_level_entity_any_map(i64::from(self.config.config_id))
            };
            if let Some(le) = le_opt {
                resolve_npc_sub_entity_type(
                    assets,
                    le.ComponentsData.BaseInfoComponent.as_ref(),
                    &le.BlueprintType,
                )
            } else {
                0
            }
        } else {
            0
        };

        let mut entity = EntityPb {
            Id: self.net_id,
            ConfigId: self.config.config_id,
            ConfigType: Some(self.config.config_type.to_proto()),
            EntityType: Some(self.config.entity_type.to_proto()),
            SubEntityType: resolved_sub_type,
            DurabilityValue: self.world_item.durability,
            EntityState: Some(self.config.state.to_proto()),
            d3s: Some(EntityPbD3sOneof::Camp(self.config.camp)),
            LivingStatus: living_status,
            IsVisible: self.visible,
            IsActorVisible: self.actor_visible,
            PlayerId: self.player_id.unwrap_or(0),
            InitLinearVelocity: Some(Vector::default()),
            Gravity: Some(match self.world_item.gravity {
                Some(g) => Vector {
                    X: g.location[0],
                    Y: g.location[1],
                    Z: g.location[2],
                },
                None => Vector {
                    X: 0.0,
                    Y: 0.0,
                    Z: -1.0,
                },
            }),
            RoleSkinId: base_skin_comp.role_skin_id,
            ParaglidingSkinId: base_skin_comp.paragliding_skin_id,
            SoarWingSkinId: base_skin_comp.soar_skin_id,
            ..Default::default()
        };

        if let Some(pos_comp) = self.position {
            let t = pos_comp.to_proto();
            entity.Pos = t.Pos.clone();
            entity.Rot = t.Rot;
            entity.InitPos = t.Pos;
        }

        let wi = &self.world_item;
        let push = |out: &mut Vec<EntityComponentPb>, oneof: EntityComponentPbComponentPbOneof| {
            out.push(EntityComponentPb {
                ComponentPb: Some(oneof),
            });
        };

        if let Some(comp) = wi.lift {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::LiftComponentPb(comp.to_proto()),
            );
        }
        if let Some(comp) = &wi.move_spline {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::EntityMoveSplineComponentPb(comp.to_proto()),
            );
        }
        if let Some(comp) = wi.move_to_point {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::MoveToPointComponentPb(comp.to_proto()),
            );
        }
        if let Some(comp) = wi.scene_item {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::SceneItemComponentPb(comp.to_proto()),
            );
        }
        if let Some(comp) = &wi.interact {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::InteractComponent(comp.to_proto()),
            );
        }
        if let Some(comp) = wi.monster_capture {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::MonsterCaptureComponent(comp.to_proto()),
            );
        }
        if let Some(turns) = wi.fan_turns {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::FanComponentPb(FanComponentPb {
                    NumOfTurns: turns,
                }),
            );
        }
        if let Some(gt) = wi.gravity_flip
            && (0..=3).contains(&gt)
        {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::GravityFlipComponent(GravityFlipComponent {
                    Direction: Some(DirectionType::from_i32_or_default(gt)),
                }),
            );
        }
        if let Some(disabled) = wi.hook_disabled {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::GrapplingHookPointComponentPb(
                    GrapplingHookPointComponentPb {
                        HookLockPointDisabled: disabled,
                    },
                ),
            );
        }
        if let Some(initiated) = wi.connector_initiated {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::ConnectorComponentPb(ConnectorComponentPb {
                    HasInitiatedConnect: initiated,
                }),
            );
        }
        if let Some(enabled) = wi.elemental_holder_enable {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::ElementalHolderComponentPb(
                    ElementalHolderComponentPb { Enable: enabled },
                ),
            );
        }
        if let Some(enabled) = wi.nearby_tracking_enable {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::NearbyTrackingComponentPb(
                    NearbyTrackingComponentPb { IsEnable: enabled },
                ),
            );
        }
        if wi.flower_pollution {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::FlowerPollutionComponentPb(
                    FlowerPollutionComponentPb {
                        UnPollutionSpline: wi.flower_unpolluted_splines.clone(),
                    },
                ),
            );
        }
        if wi.range_present {
            let mut in_range_players = Vec::new();
            if wi.in_range_player_id > 0 {
                in_range_players.push(wi.in_range_player_id);
            }
            let n_ents = usize::from(wi.in_range_entity_len).min(wi.in_range_entity_ids.len());
            let in_range_entities = wi.in_range_entity_ids[..n_ents]
                .iter()
                .copied()
                .filter(|&eid| eid > 0)
                .collect();
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::RangeComponent(RangeComponentPb {
                    InRangePlayers: in_range_players,
                    InRangeEntities: in_range_entities,
                }),
            );
        }
        if wi.trigger_present {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::TriggerComponent(TriggerComponentPb {
                    TriggerCount: wi.trigger_count,
                    ExitTriggerCount: wi.exit_trigger_count,
                    ConstateId: 0,
                }),
            );
        }
        if let Some(dir) = wi.patrol_dir {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::PatrolComponent(PatrolComponentPb { Dir: dir }),
            );
        }
        if let Some(wid) = wi.monster_weapon_id {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::MonsterWeaponComponentPb(
                    MonsterWeaponComponentPb { WeaponId: wid },
                ),
            );
        }
        if wi.buff_producer_present {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::BuffProducerComponentPb(
                    BuffProducerComponentPb {
                        ConstateId: wi.buff_producer_constate_id,
                    },
                ),
            );
        }
        if wi.buff_consumer_present {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::BuffConsumerComponentPb(
                    BuffConsumerComponentPb {
                        ConstateId: wi.buff_consumer_constate_id,
                    },
                ),
            );
        }
        if wi.listener_present {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::SceneItemEventListenerComponentPb(
                    SceneItemEventListenerComponentPb {
                        ConstateId: wi.listener_constate_id,
                    },
                ),
            );
        }
        if let Some(attr_ids) = &wi.scene_item_attributes {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::AttributesIdsComponentPb(
                    AttributesIdsComponentPb {
                        PbSceneItemAttributeIds: attr_ids.clone(),
                    },
                ),
            );
        }
        if let Some((idx, datas)) = &wi.timeline_track {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::TimelineTrackComponentPb(
                    TimelineTrackComponentPb {
                        Index: *idx,
                        ControlDatas: datas.clone(),
                    },
                ),
            );
        }
        if let Some(manip_st) = wi.scene_item.and_then(|sc| sc.manipulatable_state) {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::BlackboardParamComponent(
                    BlackboardParamComponentPb {
                        BlackboardParams: vec![BlackboardParam {
                            Key: b"ManipulatableState".to_vec(),
                            Type: Some(BlackboardParamType::Int),
                            Value: Some(BlackboardParamValueOneof::IntValue(manip_st)),
                        }],
                    },
                ),
            );
        }
        if !wi.bubble_guids.is_empty() {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::BubbleComponent(BubbleComponentPb {
                    BubbleInfos: wi
                        .bubble_guids
                        .iter()
                        .map(|guid| BubbleInfo {
                            ActionGuid: guid.as_bytes().to_vec(),
                            GameCtx: None,
                        })
                        .collect(),
                }),
            );
        }
        if let Some(has_count) = wi.reward_count {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::EntityRewardItemPb(EntityRewardItemPb {
                    HasCount: has_count,
                    NextResetTime: 0,
                }),
            );
        }
        if let Some((dest_road, dest_idx, gen_road, gen_idx)) = wi.road_network {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::RoadNetworkComponentPb(
                    RoadNetworkComponentPb {
                        MoveData: Some(RoadNetworkComponentPbMoveDataOneof::NavMoveData(
                            RoadNavMoveData {
                                DestRoadId: dest_road,
                                DestIndex: dest_idx,
                                GenRoadId: gen_road,
                                GenRoadIndex: gen_idx,
                            },
                        )),
                        DestRoadId: dest_road,
                        DestIndex: dest_idx,
                        GenRoadId: gen_road,
                        GenRoadIndex: gen_idx,
                    },
                ),
            );
        }
        if wi.batch_bullet_cast_present {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::BatchBulletCastComponentPb(
                    BatchBulletCastComponentPb::default(),
                ),
            );
        }
        if wi.hacking_present {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::HackingComponentPb(
                    HackingComponentPb::default(),
                ),
            );
        }
        if wi.hack_target_present {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::HackTargetComponentPb(
                    HackTargetComponentPb::default(),
                ),
            );
        }
        if wi.pulling_foundation_present {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::PullingFoundationComponentPb(
                    PullingFoundationComponentPb {
                        RelationId: wi.pulling_relation_id,
                        MatchIndex: wi.pulling_match_index,
                    },
                ),
            );
        }
        if wi.board_present {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::BoardPb(BoardPb {
                    OccupiedGridList: wi.board_occupied.clone(),
                    DynamicGridConfigs: wi.board_dynamic_configs.clone(),
                    CanMove: wi.board_can_move,
                }),
            );
        }
        if wi.spirit_gear_present {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::SpiritGearComponentPb(
                    SunSpiritGearComponentPb::default(),
                ),
            );
        }
        if let Some(item_id) = wi.exhibition_item_id {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::ExhibitionComponentPb(ExhibitionComponentPb {
                    ItemId: item_id,
                }),
            );
        }
        if let Some((slot_id, furniture_id)) = wi.furniture {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::FurnitureComponentPb(FurnitureComponentPb {
                    SlotId: slot_id,
                    FurnitureId: furniture_id,
                }),
            );
        }
        if let Some((items, high_score, accum_score)) = &wi.doll_machine {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::DollGrabMachineComponentPb(
                    DollGrabMachineComponentPb {
                        CanCapturedItems: items.clone(),
                        HighScore: *high_score,
                        AccumulatedScore: *accum_score,
                    },
                ),
            );
        }
        if let Some(items) = &wi.doll_showcase_items {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::DollGrabShowcaseComponentPb(
                    DollGrabShowcaseComponentPb {
                        DollItems: items.clone(),
                    },
                ),
            );
        }
        if let Some(rb_block) = &wi.rb_block {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::RbBlockComponentPb(rb_block.clone()),
            );
        }
        if let Some(rb_floor) = &wi.rb_floor {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::RbFloorComponentPb(rb_floor.clone()),
            );
        }
        if let Some(rb_item) = &wi.rb_item {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::RbItemComponentPb(rb_item.clone()),
            );
        }
        if wi.be_controlled_present
            || wi.be_controlled_player_id.is_some()
            || wi.be_controlled_show
            || wi.be_controlled_relation_id != 0
        {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::BeControlledComponentPb(
                    BeControlledComponentPb {
                        PlayerEntityId: wi.be_controlled_player_id.unwrap_or(0),
                        RelationId: wi.be_controlled_relation_id,
                        IsShow: wi.be_controlled_show,
                        MatchIndex: wi.be_controlled_match_index,
                        ConstateId: wi.be_controlled_constate_id,
                    },
                ),
            );
        }
        if wi.drop_present {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::DropComponentPb(DropComponentPb {
                    ItemId: wi.drop_item_id,
                    ItemCount: wi.drop_item_count,
                    EntityConfigId: self.config.config_id,
                    ..Default::default()
                }),
            );
        }
        if wi.foundation_source_entity_id > 0 {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::EntityFoundationComponentPb(
                    EntityFoundationComponentPb {
                        egM: Some(EntityFoundationComponentPbEgMOneof::FoundationCoreInfo(
                            FoundationCoreInfo {
                                SourceEntityId: wi.foundation_source_entity_id,
                                State: "关卡.Common.状态.激活".as_bytes().to_vec(),
                                ..Default::default()
                            },
                        )),
                    },
                ),
            );
        }
        if self.config.entity_type == EntityType::Npc
            && (wi.npc_spline_id != 0 || wi.npc_spawn_id != 0)
        {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::NpcPb(NpcPb {
                    SplineEntityId: wi.npc_spline_id,
                    SpawnEntityId: wi.npc_spawn_id,
                }),
            );
        }
        if let Some(target_eid) = wi.hold_hand_target_id {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::HoldHandComponentPb(HoldHandComponentPb {
                    TargetEntityId: target_eid,
                    HandType: wi.hold_hand_type,
                    IsFollow: true,
                    ..Default::default()
                }),
            );
        }
        if let Some(vars) = &wi.entity_vars {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::EntityVarComponentPb(EntityVarComponentPb {
                    Vars: vars.clone(),
                }),
            );
        }
        if let Some(attach) = &wi.dyn_attach {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::DynAttachComponentPb(attach.clone()),
            );
        }
        if let Some((ptype, state)) = &wi.npc_perform {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::NPCPerformGroupComponentPb(
                    NPCPerformGroupComponentPb {
                        Type: ptype.as_bytes().to_vec(),
                        State: state.as_bytes().to_vec(),
                    },
                ),
            );
        }
        if let Some(cid) = wi.lifecycle_state_id {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::StateComponentPb(StateComponentPb {
                    ConstateId: cid,
                }),
            );
        }
        if let Some(cid) = wi.bullet_constate_id {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::BulletComponentPb(BulletComponentPb {
                    ConstateId: cid,
                }),
            );
        }
        if let Some((enabled, last_idx)) = wi.scene_item_ai {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::PatrolInfoComponentPb(PatrolInfoComponentPb {
                    SceneAiEnabled: enabled,
                    PatrolInfo: Some(PatrolInfoPb {
                        Data: Some(PatrolInfoPbDataOneof::SmartObjectComponent(
                            SmartObjectComponent {
                                LastPassIndex: last_idx,
                            },
                        )),
                    }),
                }),
            );
        }
        if let Some(part_ids) = &wi.animal_part_ids {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::AnimalPerformComponentPb(
                    AnimalPerformComponentPb {
                        AnimalInitialPartIds: part_ids.clone(),
                    },
                ),
            );
        }
        if let Some(board_cfg_id) = wi.placement_board_cfg_id {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::PlacementItemPb(PlacementItemPb {
                    LocatedBoardEntityConfigId: board_cfg_id,
                }),
            );
        }
        if let Some((move_count, ent_id, winner)) = wi.jigsaw_renju {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::JigsawBaseComponentPb(JigsawBaseComponentPb {
                    MoveCount: move_count,
                    EntityId: ent_id,
                    Winner: winner,
                }),
            );
        }
        if let Some(ts) = &wi.template_spawner {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::TemplateEntitySpawnerComponentPb(ts.clone()),
            );
        }
        if let Some(mg) = &wi.monster_gacha {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::MonsterGachaDataPb(mg.clone()),
            );
        }
        if let Some((x, y)) = wi.grid_object {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::GridObjectComponentPb(GridObjectComponentPb {
                    InitGridPlacementPbInfo: Some(GridPlacementPbInfo {
                        X: x,
                        Y: y,
                        ..Default::default()
                    }),
                }),
            );
        }
        if let Some(sub_id) = wi.simple_combat_id {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::SimpleCombatComponentPb(
                    SimpleCombatComponentPb {
                        SubTypeId: sub_id,
                        ..Default::default()
                    },
                ),
            );
        }
        if let Some(anim) = &wi.animation_state {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::AnimationStateComponent(anim.clone()),
            );
        }
        if !wi.sys_buffs.is_empty() {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::SysBuffComponent(SysBuffComponentPb {
                    SysBuffInfos: wi.sys_buffs.clone(),
                }),
            );
        }
        if let Some((is_static_init, owner_id, group_id)) = wi.client_data {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::ClientDataComponent(ClientDataComponentPb {
                    IsStaticInit: is_static_init,
                    OwnerId: owner_id,
                    GroupId: group_id,
                }),
            );
        }
        if let Some((is_auto, cid)) = wi.role_record_auto {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::RoleRecordComponentPb(RoleRecordComponentPb {
                    IsAutoRole: is_auto,
                    ConstateId: cid,
                }),
            );
        }

        if let Some(attr_comp) = &self.attribute {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::AttributeComponent(attr_comp.to_proto()),
            );
            let mut shield_list = Vec::new();
            let mut shield_total = 0i32;
            if let Some(buffs) = &self.buffs {
                for sh in &buffs.shields {
                    if sh.current <= 0 {
                        continue;
                    }
                    shield_total = shield_total.saturating_add(sh.current);
                    shield_list.push(ShieldInfoPb {
                        Handle: sh.handle_id,
                        ConfigId: i32::try_from(sh.shield_id).unwrap_or(0),
                        ShieldValue: sh.current,
                        Priority: sh.priority,
                        IsValid: true,
                        ..Default::default()
                    });
                }
            }
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::ShieldComponentPb(ShieldComponentPb {
                    ShieldInfoPbList: shield_list,
                    ShieldValueTotal: shield_total,
                }),
            );
        }

        if let Some(tag_comp) = &self.tag {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::TagComponent(tag_comp.to_proto()),
            );
        }
        if let Some(part_comp) = &self.part {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::PartComponent(part_comp.to_proto()),
            );
        }
        if let Some(buff_comp) = &self.buffs {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::FightBuffComponent(buff_comp.to_proto()),
            );
        }
        if let Some(comp) = &self.character_attach {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::CharacterAttachComponentPb(comp.to_proto()),
            );
        }
        if let Some(comp) = &self.concomitant {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::ConcomitantsComponentPb(comp.to_proto()),
            );
        }
        if let Some(comp) = self.equip {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::EquipComponent(comp.to_proto()),
            );
        }
        if let Some(comp) = &self.follower {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::FollowerComponentPb(comp.to_proto()),
            );
        }
        if let Some(comp) = &self.vehicle {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::VehiclePb(comp.to_proto()),
            );
        }
        if let Some(comp) = self.npc_drive_vehicle {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::NpcDriveVehicleComponentPb(comp.to_proto()),
            );
        }
        if let Some(comp) = &self.motor_outlook {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::MotorOutlookComponentPb(comp.to_proto()),
            );
        }
        if let Some(comp) = self.motor_da_ctx {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::MotorDaCtxComponentPb(comp.to_proto()),
            );
        }
        if let Some(comp) = self.logic_state {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::LogicStateComponentPb(comp.to_proto()),
            );
        }
        if let Some(comp) = self.monster_ai {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::MonsterAiComponentPb(comp.to_proto()),
            );
        }
        if let Some(comp) = &self.passive_ga_skill {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::PassiveGaSkillComponentPb(comp.to_proto()),
            );
            let passive_pb = comp.to_passive_skill_proto(assets, self.net_id);
            if !passive_pb.PassiveSkillItemPbList.is_empty() {
                push(
                    &mut entity.ComponentPbs,
                    EntityComponentPbComponentPbOneof::PassiveSkillComponentPb(passive_pb),
                );
            }
        }
        if let Some(comp) = self.player_battle_binder {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::PlayerSceneComponentPb(comp.to_proto()),
            );
        }
        if let Some(comp) = self.summoner {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::SummonerComponent(comp.to_proto()),
            );
        }
        if let Some(comp) = self.follow_shooter {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::FollowShooterComponentPb(comp.to_proto()),
            );
        }
        if let Some(comp) = self.follow_entity {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::FollowEntityComponentPb(comp.to_proto()),
            );
        }
        if let Some(comp) = &self.fsm {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::EntityFsmComponentPb(
                    comp.to_proto_for_player(now_ms, resolved_player_id),
                ),
            );
        }
        if let Some(comp) = &self.vision_skills {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::VisionSkillComponent(comp.to_proto()),
            );
        }
        if let Some(comp) = self.weapon_skin {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::WeaponSkinComponentPb(comp.to_proto()),
            );
        }
        if let Some(comp) = &self.ornament {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::OrnamentComponentPb(comp.to_proto()),
            );
        }
        if let Some(comp) = self.calabash_skin {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::CalabashSkinComponentPb(comp.to_proto()),
            );
        }
        if let Some(comp) = self.state_tag {
            push(
                &mut entity.ComponentPbs,
                EntityComponentPbComponentPbOneof::StateTagComponentPb(comp.to_proto()),
            );
        }

        entity
    }

    pub fn save(&self, fs: &FileSystem, player_id: i32, scene_id: i32) -> io::Result<()> {
        let base = format!("player/{player_id}/scene/{scene_id}/entity/{}", self.net_id);
        if let Some(pos) = self.position {
            #[derive(serde::Serialize)]
            struct DiskPos {
                location: [f32; 3],
                rotation: [f32; 3],
            }
            comp_util::save_struct(
                fs,
                &DiskPos {
                    location: pos.location,
                    rotation: pos.rotation,
                },
                &format!("{base}/position"),
            )?;
        }
        Ok(())
    }
}

pub fn load_position_file(
    fs: &FileSystem,
    player_id: i32,
    scene_id: i32,
    entity_id: i64,
) -> io::Result<Option<PositionComponent>> {
    #[derive(serde::Deserialize)]
    struct DiskPos {
        location: [f32; 3],
        rotation: [f32; 3],
    }
    let path = format!("player/{player_id}/scene/{scene_id}/entity/{entity_id}/position");
    Ok(load_zon::<DiskPos>(fs, &path)?.map(|d| PositionComponent {
        location: d.location,
        rotation: d.rotation,
    }))
}
