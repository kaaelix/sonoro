use std::borrow::Cow;

use serde_json::Value;
use sonoro_common::fs::FileSystem;
use sonoro_gamesv_data::Assets;
use sonoro_gamesv_data::asset_indexes;
use sonoro_gamesv_data::data_tables::Table;
use sonoro_gamesv_data::tables::ai_state_machine_config::StateMachineTransition;
use sonoro_gamesv_data::tables::blueprint_config::{BlueprintConfig, EntityLogic};
use sonoro_gamesv_data::tables::buff::buff_list_from_ids;
use sonoro_gamesv_data::tables::entity_components::base_info::BaseInfoComponent;
use sonoro_gamesv_data::tables::entity_components::components::{
    Components, gravity_flip_from_default,
};
use sonoro_gamesv_data::tables::entity_components::extra::{ExtraEntry, ExtraKind};
use sonoro_gamesv_data::tables::gameplay_tag_remap::GameplayTagRemap;
use sonoro_gamesv_data::tables::level_entity_config::LevelEntityConfig;
use sonoro_gamesv_data::tables::template_config::TemplateConfig;
use sonoro_gamesv_fs::progress_info::ProgressInfo;
use sonoro_proto::enums::{EAttributeType, GameCtxType, VehicleSource};
use sonoro_proto::pb::{
    BehaviorTreeCtxPb, DynamicInteractInfo, EntityAddNotify, EntityComponentPb,
    EntityComponentPbComponentPbOneof, EntityCtxPb, EntityPb, GameCtxPb, GameCtxPbCtxInfoOneof,
    InteractComponentPb,
};

use crate::commands::respond;
use crate::component::entity::fsm::FsmComponent;
use crate::component::entity::interact_state::InteractStateComponent;
use crate::component::entity::small::{
    CharacterAttachComponent, ConfigComponent, ConfigType, EntityState, EntityType, LiftComponent,
    MonsterAiComponent, PassiveGaSkillComponent, PositionComponent, SceneItemComponent,
    StateTagComponent, VehicleComponent,
};
use crate::component::entity::{
    EntityComponentStorage, FightBuffComponent, LogicStateComponent, PartComponent, TagComponent,
};
use crate::component::player::{
    PlayerBasicComponent, PlayerEchoComponent, PlayerRoleComponent, PlayerWeaponComponent,
};
use crate::event_queue::EventQueue;
use crate::events::EntityHandle;
use crate::helpers::{entity_attributes, gameplay_tags, role as role_helper};
use crate::scene::{Scene, now_millis};
use crate::schedulers::BuffTimerScheduler;
use crate::sink::PushSink;

pub const ALIAS: &str = "s";
pub const DESCRIPTION: &str =
    "spawns an entity.\nusage: spawn [entity_id] [freeze?] [tune_break?]";

#[derive(Debug, Clone, Copy)]
struct EntitySpawnBase {
    config_type: ConfigType,
    entity_type: EntityType,
    entity_state: EntityState,
}

const FROZEN_BUFFS: &[i64] = &[10010001];
const TUNE_BROKEN_BUFFS: &[i64] = &[3161, 3162, 3163, 3164, 9000000000];
const REPEAT_BOSS_TAG_ID: i32 = 1639442014;
const STORY_BOSS_TAG_ID: i32 = -1276461747;

pub(crate) struct SpawnConfig {
    pub(crate) entity_config: LevelEntityConfig,
    pub(crate) blueprint_config: BlueprintConfig,
    pub(crate) template_config: TemplateConfig,
    score: i32,
}

pub fn spawn_capsule_half_height(blueprint_config: &BlueprintConfig) -> f32 {
    let Some(spawn_base) = spawn_base_from_logic(blueprint_config.EntityLogic) else {
        return 0.0;
    };
    match spawn_base.entity_type {
        EntityType::Npc => {
            if blueprint_config.HalfHeight > 0 {
                blueprint_config.HalfHeight as f32
            } else {
                77.0
            }
        }
        EntityType::Monster if blueprint_config.HalfHeight > 0 => {
            blueprint_config.HalfHeight as f32
        }
        _ => 0.0,
    }
}

fn spawn_base_from_logic(entity_logic: EntityLogic) -> Option<EntitySpawnBase> {
    match entity_logic {
        EntityLogic::Item => Some(EntitySpawnBase {
            config_type: ConfigType::Level,
            entity_type: EntityType::SceneItem,
            entity_state: EntityState::Default,
        }),
        EntityLogic::Animal => Some(EntitySpawnBase {
            config_type: ConfigType::Level,
            entity_type: EntityType::Animal,
            entity_state: EntityState::Default,
        }),
        EntityLogic::Monster => Some(EntitySpawnBase {
            config_type: ConfigType::Level,
            entity_type: EntityType::Monster,
            entity_state: EntityState::Born,
        }),
        EntityLogic::Vehicle => Some(EntitySpawnBase {
            config_type: ConfigType::Level,
            entity_type: EntityType::Vehicle,
            entity_state: EntityState::Default,
        }),
        EntityLogic::Npc => Some(EntitySpawnBase {
            config_type: ConfigType::Level,
            entity_type: EntityType::Npc,
            entity_state: EntityState::Default,
        }),
        EntityLogic::Vision => Some(EntitySpawnBase {
            config_type: ConfigType::Level,
            entity_type: EntityType::Vision,
            entity_state: EntityState::Default,
        }),
        EntityLogic::Custom => Some(EntitySpawnBase {
            config_type: ConfigType::Level,
            entity_type: EntityType::Custom,
            entity_state: EntityState::Default,
        }),
        EntityLogic::SimpleCombat => Some(EntitySpawnBase {
            config_type: ConfigType::Level,
            entity_type: EntityType::Monster,
            entity_state: EntityState::Default,
        }),
        EntityLogic::ClientOnly | EntityLogic::ServerOnly | EntityLogic::Unknown => None,
    }
}

fn has_enabled_vehicle_component(
    entity_type: EntityType,
    components_data: &sonoro_gamesv_data::tables::entity_components::components::Components,
) -> bool {
    if entity_type == EntityType::Vehicle {
        return true;
    }
    let (ent, tpl) = components_data.find_extra_entry_pair(ExtraKind::VehicleComponent);
    if let Some(ExtraEntry::VehicleComponent(vc)) = ent {
        if let Some(d) = vc.Disabled {
            return !d;
        }
        return !matches!(tpl, Some(ExtraEntry::VehicleComponent(tvc)) if tvc.Disabled == Some(true));
    }
    matches!(tpl, Some(ExtraEntry::VehicleComponent(tvc)) if !tvc.Disabled.unwrap_or(false))
}

fn build_monster_passive_ga_skill(assets: &Assets, model_id: i32) -> Option<PassiveGaSkillComponent> {
    if model_id <= 0 {
        return None;
    }
    let model = assets.tables.model_config_preload.get_data_by_id(&model_id)?;
    if model.ActorClassPath.is_empty() {
        return None;
    }

    let mut comp = PassiveGaSkillComponent::default();
    if let Some(db) = assets.tables.assets_db() {
        if let Ok(skill_ids) = db.query_skill_ids_by_actor_blueprint(&model.ActorClassPath) {
            for sid in skill_ids {
                comp.add_skill(sid);
            }
        }
    } else {
        for entry in &assets.tables.entity_skill_preload.items {
            if entry.ActorBlueprint == model.ActorClassPath {
                comp.add_skill(entry.SkillId);
            }
        }
    }
    if comp.skill_component_pb.is_empty() {
        None
    } else {
        Some(comp)
    }
}

fn use_ai_runtime(entity_type: EntityType) -> bool {
    matches!(
        entity_type,
        EntityType::Animal | EntityType::Monster | EntityType::Npc | EntityType::Vision
    )
}

fn has_usable_fsm(assets: &Assets, components: &Components) -> bool {
    components
        .AiComponent
        .as_ref()
        .filter(|ai| !ai.Disabled.unwrap_or(false))
        .and_then(|ai| ai.AiId)
        .is_some_and(|aid| crate::fsm::config_loader::has_usable_ai_base_id(assets, aid))
}

fn transition_has_tag(transition: &StateMachineTransition, tag_id: i32) -> bool {
    transition
        .Conditions
        .iter()
        .any(|c| c.CondTag.as_ref().is_some_and(|t| t.TagId == Some(tag_id)))
}

fn use_repeat_boss_startup(ai_id: Option<i32>, assets: &Assets) -> bool {
    let Some(id) = ai_id else {
        return false;
    };
    let Some(ai_base) = assets.tables.ai_base.get_data_by_id(&id) else {
        return false;
    };
    let Some(config) = assets
        .tables
        .ai_state_machine_config
        .get_data_by_id(&ai_base.StateMachine)
    else {
        return false;
    };

    for node in &config.StateMachineJson.Nodes {
        for repeat_transition in &node.Transitions {
            if !transition_has_tag(repeat_transition, REPEAT_BOSS_TAG_ID) {
                continue;
            }
            for story_transition in &node.Transitions {
                if story_transition.From == repeat_transition.From
                    && transition_has_tag(story_transition, STORY_BOSS_TAG_ID)
                {
                    return true;
                }
            }
        }
    }
    false
}

fn has_combat_attributes(components: &Components) -> bool {
    components
        .AttributeComponent
        .as_ref()
        .is_some_and(|attr| !attr.Disabled.unwrap_or(false))
}

fn add_startup_tag(
    result: &mut TagComponent,
    tag_remaps: &Table<GameplayTagRemap, i32>,
    tag_name: &str,
    repeat_boss_startup: bool,
) {
    let Some(mut tag_id) = gameplay_tags::id_from_name(tag_remaps, tag_name) else {
        return;
    };
    if tag_id == 0 {
        return;
    }
    if repeat_boss_startup && tag_id == STORY_BOSS_TAG_ID {
        tag_id = REPEAT_BOSS_TAG_ID;
    }
    result.add_tag(tag_id, 1);
}

fn standby_tag_has_non_empty_condition(conditions: Option<&Value>, idx: usize) -> bool {
    let Some(conds) = conditions else {
        return false;
    };
    let entry = match conds {
        Value::Object(map) => map.get(&idx.to_string()),
        Value::Array(arr) => arr.get(idx),
        _ => None,
    };
    entry
        .and_then(|v| v.get("Conditions"))
        .and_then(Value::as_array)
        .is_some_and(|arr| !arr.is_empty())
}

fn apply_ai_startup_tags(
    result: &mut TagComponent,
    ai: &sonoro_gamesv_data::tables::entity_components::ai::AiComponent,
    tag_remaps: &Table<GameplayTagRemap, i32>,
    repeat_boss_startup: bool,
) {
    if let Some(init_obj) = ai.InitState.as_ref().and_then(Value::as_object) {
        match init_obj.get("Type").and_then(Value::as_i64) {
            Some(0) => {
                add_startup_tag(
                    result,
                    tag_remaps,
                    "怪物.common.状态标识.播放出生",
                    repeat_boss_startup,
                );
                if let Some(bt) = init_obj
                    .get("BirthTag")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    add_startup_tag(result, tag_remaps, bt, repeat_boss_startup);
                }
            }
            Some(1) => {
                if let Some(standby) = init_obj.get("StandbyTags").and_then(Value::as_array) {
                    let conds = init_obj.get("Conditions");
                    for (idx, tag_val) in standby.iter().enumerate() {
                        if standby_tag_has_non_empty_condition(conds, idx) {
                            continue;
                        }
                        if let Some(tag_name) = tag_val.as_str().filter(|s| !s.is_empty()) {
                            add_startup_tag(result, tag_remaps, tag_name, repeat_boss_startup);
                        }
                    }
                }
            }
            Some(2) => {
                add_startup_tag(
                    result,
                    tag_remaps,
                    "怪物.common.关卡.无音区专用.怪物首次出场",
                    repeat_boss_startup,
                );
            }
            Some(3) => {
                add_startup_tag(
                    result,
                    tag_remaps,
                    "怪物.common.关卡.屏障锁定中",
                    repeat_boss_startup,
                );
            }
            Some(4) => {
                add_startup_tag(
                    result,
                    tag_remaps,
                    "怪物.common.关卡.数码效果出生",
                    repeat_boss_startup,
                );
            }
            Some(5) => {
                add_startup_tag(
                    result,
                    tag_remaps,
                    "怪物.common.关卡.定制出生.拉海洛磁暴",
                    repeat_boss_startup,
                );
            }
            _ => {}
        }
    }

    if let Some(rep_list) = &ai.StateRepPerfList {
        for item in rep_list {
            if let Some(state_tag) = item.StateTag.as_deref().filter(|s| !s.is_empty()) {
                add_startup_tag(result, tag_remaps, state_tag, repeat_boss_startup);
            }
        }
    }
}

fn initial_tag_component(
    components: &Components,
    tag_remaps: &Table<GameplayTagRemap, i32>,
    repeat_boss_startup: bool,
) -> TagComponent {
    let mut result = TagComponent::default();
    let has_combat_attrs = has_combat_attributes(components);
    if let Some(monster) = &components.MonsterComponent
        && !monster.Disabled.unwrap_or(false)
        && let Some(startup_tags) = &monster.InitGasTag
    {
        for tag_name in startup_tags {
            if has_combat_attrs && tag_name == "功能.逻辑状态标识.隐藏状态条" {
                continue;
            }
            add_startup_tag(&mut result, tag_remaps, tag_name, repeat_boss_startup);
        }
    }

    let monster_enabled = components
        .MonsterComponent
        .as_ref()
        .is_some_and(|m| !m.Disabled.unwrap_or(false));
    if (monster_enabled || has_combat_attrs)
        && let Some(ai) = &components.AiComponent
        && !ai.Disabled.unwrap_or(false)
    {
        // Match CharacterBirthTagComponent.OnStart so server FSMs see standby/birth/barrier tags on spawn.
        apply_ai_startup_tags(&mut result, ai, tag_remaps, repeat_boss_startup);
    }

    if monster_enabled && has_combat_attrs {
        if let Some(fight_tag_id) =
            gameplay_tags::id_from_name(tag_remaps, "行为状态.逻辑状态.进入战斗")
            && fight_tag_id != 0
        {
            result.add_tag(fight_tag_id, 1);
            if !result.entity_common_tags.contains(&fight_tag_id) {
                result.entity_common_tags.push(fight_tag_id);
            }
        }
    }
    result
}

fn spawn_candidate_score(
    assets: &Assets,
    scene_map_id: i32,
    entity_config: &LevelEntityConfig,
    blueprint_config: &BlueprintConfig,
) -> i32 {
    let mut score = 0;
    if entity_config.MapId == scene_map_id {
        score += 10000;
    }
    if let Some(base) = spawn_base_from_logic(blueprint_config.EntityLogic) {
        if use_ai_runtime(base.entity_type) {
            score += 1000;
        }
        if base.entity_type == EntityType::Monster {
            score += 3000;
        }
    }
    if has_usable_fsm(assets, &entity_config.ComponentsData) {
        score += 2500;
    }
    if has_combat_attributes(&entity_config.ComponentsData) {
        score += 1500;
    }
    if !entity_config.IsHidden {
        score += 100;
    }
    if !entity_config.InSleep {
        score += 50;
    }
    score
}

pub(crate) fn select_spawn_config(
    assets: &Assets,
    entity_id: i64,
    scene_map_id: i32,
    source_map_id: Option<i32>,
) -> Option<SpawnConfig> {
    let mut best: Option<SpawnConfig> = None;
    for &idx in assets.indexes.level_entity_indices_by_id(entity_id) {
        let Some(cfg) = assets.get_level_entity_by_idx(idx) else {
            continue;
        };
        if let Some(map_id) = source_map_id
            && cfg.MapId != map_id
        {
            continue;
        }
        let Some(blueprint_config) = assets.find_blueprint_config(&cfg.BlueprintType) else {
            continue;
        };
        let Some(template_config) = assets.find_template_config(&cfg.BlueprintType) else {
            continue;
        };
        let mut entity_config = cfg.into_owned();
        template_config
            .ComponentsData
            .merge_into(&mut entity_config.ComponentsData);

        let score = spawn_candidate_score(
            assets,
            source_map_id.unwrap_or(scene_map_id),
            &entity_config,
            blueprint_config,
        );
        if best.as_ref().is_none_or(|b| score > b.score) {
            best = Some(SpawnConfig {
                entity_config,
                blueprint_config: blueprint_config.clone(),
                template_config: template_config.into_owned(),
                score,
            });
        }
    }
    best
}

fn spawn_camp(
    base_info: &BaseInfoComponent,
    template_config: &TemplateConfig,
    spawn_base: EntitySpawnBase,
) -> i32 {
    let base_camp = base_info.Camp;
    let tpl_camp = template_config
        .ComponentsData
        .BaseInfoComponent
        .as_ref()
        .and_then(|b| b.Camp);
    if spawn_base.entity_type == EntityType::Monster
        && let Some(camp) = tpl_camp
        && matches!(base_camp, None | Some(2))
    {
        // Only unset (`None`) or neutral-default (`2`) monster configs inherit the template camp;
        // explicit `Some(0)` (ECamp.Player, e.g. ally NPC-monsters like Lupa 159850044) stays ally.
        return camp;
    }
    base_camp.or(tpl_camp).unwrap_or(0)
}

fn gravity_for_spawn(base_info: &BaseInfoComponent, rotation: [f32; 3]) -> [f32; 3] {
    base_info
        .GravityConfig
        .as_ref()
        .and_then(|gc| gc.GravityDirection.as_ref())
        .map_or([0.0, 0.0, -1.0], |dir| {
            crate::helpers::gravity::resolve_direction(dir, rotation).dir
        })
}

fn append_configured_buff_ids(buff_ids: &mut Vec<i64>, components: &Components) {
    let Some(attr) = &components.AttributeComponent else {
        return;
    };
    if let Some(configured_ids) = &attr.AppendBuffIds {
        buff_ids.extend_from_slice(configured_ids);
    }
}

pub fn attach_dynamic_interact_infos(scene: &Scene, entity_pb: &mut EntityPb) {
    let net_id = entity_pb.Id;
    let mut infos = Vec::new();
    for opt in &scene.dynamic_interact_options {
        if opt.entity_net_id != net_id || opt.option_guid.is_empty() {
            continue;
        }
        let game_ctx = if opt.quest_id > 0 {
            GameCtxPb {
                CtxType: Some(GameCtxType::BehaviorTree),
                CtxInfo: Some(GameCtxPbCtxInfoOneof::BehaviorTree(BehaviorTreeCtxPb {
                    IncId: i64::from(opt.quest_id),
                    BtType: Some(opt.bt_type),
                    BtId: opt.quest_id,
                    NodeId: opt.node_id,
                })),
            }
        } else {
            GameCtxPb {
                CtxType: Some(GameCtxType::Entity),
                CtxInfo: Some(GameCtxPbCtxInfoOneof::Entity(EntityCtxPb {
                    ConfigId: opt.entity_config_id,
                    IncId: opt.entity_net_id,
                })),
            }
        };
        infos.push(DynamicInteractInfo {
            OptionGuid: opt.option_guid.as_bytes().to_vec(),
            GameCtx: Some(game_ctx),
            Text: opt.text.as_bytes().to_vec(),
            DelayRemove: false,
        });
    }
    if infos.is_empty() {
        return;
    }
    for comp in &mut entity_pb.ComponentPbs {
        if let Some(EntityComponentPbComponentPbOneof::InteractComponent(ic)) = &mut comp.ComponentPb
        {
            for info in infos {
                if !ic
                    .DynamicInteractInfos
                    .iter()
                    .any(|cur| cur.OptionGuid == info.OptionGuid)
                {
                    ic.DynamicInteractInfos.push(info);
                }
            }
            return;
        }
    }
    entity_pb.ComponentPbs.push(EntityComponentPb {
        ComponentPb: Some(EntityComponentPbComponentPbOneof::InteractComponent(
            InteractComponentPb {
                DynamicInteractInfos: infos,
                ..Default::default()
            },
        )),
    });
}

fn apply_persisted_common_tag(storage: &mut EntityComponentStorage, tid: i32, active: bool) {
    if active {
        let tags = storage.tag.get_or_insert_with(TagComponent::default);
        if !tags.entity_common_tags.contains(&tid) {
            tags.entity_common_tags.push(tid);
        }
        let cur = tags.tag_count(tid);
        if cur <= 0 {
            tags.add_tag(tid, 1 - cur);
        }
    } else if let Some(tags) = storage.tag.as_mut() {
        tags.entity_common_tags.retain(|&t| t != tid);
        tags.remove_tag(tid);
    }
}

pub fn apply_persisted_entity_attribute_tags(
    progress_info: &ProgressInfo,
    config_id: i32,
    storage: &mut EntityComponentStorage,
) {
    if config_id <= 0 {
        return;
    }
    let attr_prefix = format!("tag_ent:{config_id}:");
    let battle_prefix = format!("battle_tag_ent:{config_id}:");
    for entry in &progress_info.dynamic.ints {
        let (is_scene_attr, raw_tid) = if let Some(rest) = entry.key.strip_prefix(&attr_prefix) {
            (true, rest)
        } else if let Some(rest) = entry.key.strip_prefix(&battle_prefix) {
            (false, rest)
        } else {
            continue;
        };
        let Ok(tid) = raw_tid.parse::<i32>() else {
            continue;
        };
        if tid == 0 {
            continue;
        }
        let active = entry.val > 0;
        if is_scene_attr {
            if active {
                let attrs = storage
                    .world_item
                    .scene_item_attributes
                    .get_or_insert_with(Vec::new);
                if !attrs.contains(&tid) {
                    attrs.push(tid);
                }
            } else if let Some(attrs) = storage.world_item.scene_item_attributes.as_mut() {
                attrs.retain(|&id| id != tid);
            }
        }
        apply_persisted_common_tag(storage, tid, active);
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_debug_spawn<S: PushSink + ?Sized>(
    scene: &mut Scene,
    fs: &FileSystem,
    assets: &Assets,
    _sink: &mut S,
    entity: EntityHandle,
    config_id: i64,
    source_map_id: i32,
    repeat_boss: bool,
    components: &Components,
    is_frozen: bool,
    is_tune_broken: bool,
) -> Result<EntityPb, &'static str> {
    scene.register_debug_spawn_route(entity.net_id, config_id, source_map_id, repeat_boss)?;

    let mut buff_ids = Vec::new();
    append_configured_buff_ids(&mut buff_ids, components);
    if repeat_boss && !buff_ids.contains(&70_000_103) {
        buff_ids.push(70_000_103);
    }
    if is_tune_broken {
        buff_ids.extend_from_slice(TUNE_BROKEN_BUFFS);
    }
    if is_frozen {
        buff_ids.extend_from_slice(FROZEN_BUFFS);
    }
    if !buff_ids.is_empty() {
        let born_buffs: Vec<crate::events::BuffAdditionEntry> = buff_list_from_ids(&buff_ids)
            .into_iter()
            .map(|b| crate::events::BuffAdditionEntry {
                id: b.id,
                is_active: b.is_active,
                stack_count: b.stack_count,
                ..Default::default()
            })
            .collect();
        let buff_infos = scene.build_fight_buff_infos(&born_buffs, entity.net_id);
        if let Some(storage) = scene.entity_mut(entity.net_id)
            && let Some(buffs) = storage.buffs.as_mut()
        {
            buffs.buffs = buff_infos;
        }
        let _ = scene.save_entity(fs, entity);
    }

    let now_ms = now_millis();
    let mut entity_pb = scene
        .entity(entity.net_id)
        .ok_or("EntityNotFound")?
        .to_proto(assets, now_ms);
    attach_dynamic_interact_infos(scene, &mut entity_pb);
    Ok(entity_pb)
}

fn publish_debug_spawn<S: PushSink + ?Sized>(
    scene: &mut Scene,
    fs: &FileSystem,
    assets: &Assets,
    sink: &mut S,
    entity: EntityHandle,
    config_id: i64,
    source_map_id: i32,
    repeat_boss: bool,
    components: &Components,
    is_frozen: bool,
    is_tune_broken: bool,
) -> Result<(), &'static str> {
    let entity_pb = prepare_debug_spawn(
        scene,
        fs,
        assets,
        sink,
        entity,
        config_id,
        source_map_id,
        repeat_boss,
        components,
        is_frozen,
        is_tune_broken,
    )?;

    sink.push(
        EntityAddNotify::MSG_ID,
        &EntityAddNotify {
            EntityPbs: vec![entity_pb],
            RemoveTagIds: false,
        },
    );
    Ok(())
}

fn parse_optional_int(value: Option<&Value>) -> i32 {
    let Some(raw) = value else {
        return 0;
    };
    match raw {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i32::try_from(i).unwrap_or(0)
            } else if let Some(f) = n.as_f64()
                && f.is_finite()
            {
                f.clamp(-2147483648.0, 2147483647.0) as i32
            } else {
                0
            }
        }
        Value::String(s) => s.parse::<i32>().unwrap_or(0),
        _ => 0,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn call<S: PushSink + ?Sized>(
    events: &mut EventQueue,
    scene: &mut Scene,
    fs: &FileSystem,
    assets: &Assets,
    sink: &mut S,
    basic_comp: &PlayerBasicComponent,
    entity_id: i64,
    is_frozen: Option<bool>,
    is_tune_broken: Option<bool>,
) -> Result<(), &'static str> {
    let _ = spawn_with_location_internal(
        events,
        scene,
        fs,
        assets,
        sink,
        basic_comp,
        entity_id,
        is_frozen,
        is_tune_broken,
        None,
        None,
        false,
        None,
        false,
        false,
        true,
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn spawn_with_location<S: PushSink + ?Sized>(
    events: &mut EventQueue,
    scene: &mut Scene,
    fs: &FileSystem,
    assets: &Assets,
    sink: &mut S,
    basic_comp: &PlayerBasicComponent,
    entity_id: i64,
    is_frozen: Option<bool>,
    is_tune_broken: Option<bool>,
    source_map_id: Option<i32>,
    location_override: Option<[f32; 3]>,
    silent: bool,
) -> Result<(), &'static str> {
    let _ = spawn_with_location_internal(
        events,
        scene,
        fs,
        assets,
        sink,
        basic_comp,
        entity_id,
        is_frozen,
        is_tune_broken,
        source_map_id,
        location_override,
        silent,
        None,
        false,
        false,
        false,
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn spawn_with_location_and_progress<S: PushSink + ?Sized>(
    events: &mut EventQueue,
    scene: &mut Scene,
    fs: &FileSystem,
    assets: &Assets,
    sink: &mut S,
    basic_comp: &PlayerBasicComponent,
    entity_id: i64,
    is_frozen: Option<bool>,
    is_tune_broken: Option<bool>,
    source_map_id: Option<i32>,
    location_override: Option<[f32; 3]>,
    silent: bool,
    progress_info: &ProgressInfo,
    respect_sleep_hidden: bool,
    defer_publish: bool,
) -> Result<Option<EntityHandle>, &'static str> {
    spawn_with_location_internal(
        events,
        scene,
        fs,
        assets,
        sink,
        basic_comp,
        entity_id,
        is_frozen,
        is_tune_broken,
        source_map_id,
        location_override,
        silent,
        Some(progress_info),
        respect_sleep_hidden,
        defer_publish,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn spawn_synthetic_template_entity<S: PushSink + ?Sized>(
    scene: &mut Scene,
    fs: &FileSystem,
    assets: &Assets,
    sink: &mut S,
    basic_comp: &PlayerBasicComponent,
    blueprint_type: &str,
    config_id: i64,
    location: [f32; 3],
    rotation: [f32; 3],
) -> Option<i64> {
    let blueprint_config = assets.find_blueprint_config(blueprint_type)?;
    let template_config = assets.find_template_config(blueprint_type)?;
    let spawn_base = spawn_base_from_logic(blueprint_config.EntityLogic)?;
    let components_data = &template_config.ComponentsData;
    let base_info = components_data
        .BaseInfoComponent
        .as_ref()
        .map(Cow::Borrowed)
        .unwrap_or_else(|| Cow::Owned(BaseInfoComponent::default()));
    let final_camp = spawn_camp(&base_info, &template_config, spawn_base);
    let model_id = components_data
        .ModelComponent
        .as_ref()
        .filter(|m| !m.Disabled.unwrap_or(false))
        .map_or(0, |m| m.ModelType.ModelId);
    let ai_runtime = use_ai_runtime(spawn_base.entity_type);
    let mut storage = EntityComponentStorage::new(
        0,
        ConfigComponent {
            camp: final_camp,
            config_id: i32::try_from(config_id).unwrap_or(0),
            config_type: spawn_base.config_type,
            entity_type: spawn_base.entity_type,
            state: spawn_base.entity_state,
        },
    );
    storage.position = Some(PositionComponent { location, rotation });
    storage.buffs = Some(FightBuffComponent::default());
    if ai_runtime {
        let ai_id = components_data
            .AiComponent
            .as_ref()
            .filter(|c| !c.Disabled.unwrap_or(false))
            .and_then(|c| c.AiId);
        storage.fsm =
            ai_id.and_then(|aid| FsmComponent::from_ai_base_id(assets, aid, now_millis()).ok().flatten());
        let trial_max_level = scene.active_trial_max_level(assets);
        storage.attribute = Some(
            entity_attributes::create_combat_attributes_with_trial(
                assets,
                components_data,
                blueprint_config.EntityLogic,
                scene.instance_id,
                1,
                basic_comp.info.attributes.cur_world_level,
                trial_max_level,
            )
            .unwrap_or_default(),
        );
        storage.tag = Some(initial_tag_component(
            components_data,
            &assets.tables.gameplay_tag_remap,
            false,
        ));
        storage.logic_state = Some(LogicStateComponent::default());
        storage.character_attach = Some(CharacterAttachComponent::default());
        if let Some(aid) = ai_id
            && let Some(ab) = assets.tables.ai_base.get_data_by_id(&aid)
        {
            let mut hatred_id = 0i64;
            if let Some(sbc) = &ab.SubBehaviorConfigs
                && let Some(hate_str) = &sbc.AiHate
            {
                hatred_id = hate_str.parse::<i64>().unwrap_or(0);
            }
            storage.monster_ai = Some(MonsterAiComponent {
                weapon_id: 0,
                hatred_group_id: 0,
                ai_team_init_id: 100,
                combat_message_id: 1,
                hatred_id,
                perception_ids: [0i32; 8],
                perception_len: 0,
            });
        }
        if spawn_base.entity_type == EntityType::Monster {
            storage.passive_ga_skill = build_monster_passive_ga_skill(assets, model_id);
        }
    }
    if has_enabled_vehicle_component(spawn_base.entity_type, &components_data) {
        storage.vehicle = Some(VehicleComponent {
            source: Some(VehicleSource::VehicleSourceNone),
            occupied: false,
        });
    }
    if spawn_base.entity_type == EntityType::SceneItem {
        let state_tag_id = gameplay_tags::id_from_name(
            &assets.tables.gameplay_tag_remap,
            "关卡.Common.状态.常态",
        )
        .unwrap_or(0);
        storage.state_tag = Some(StateTagComponent { state_tag_id });
        storage.world_item.scene_item = Some(SceneItemComponent::from_progress(
            &ProgressInfo::default(),
            scene.player_id,
            storage.config.config_id,
        ));
    }
    crate::component::entity::populate_extended_world_item_from_components(
        &mut storage,
        config_id,
        &components_data,
        None,
    );

    let handle = scene.spawn(storage);
    let _ = scene.save_entity(fs, handle);
    let now_ms = now_millis();
    let mut entity_pb = scene.entity(handle.net_id)?.to_proto(assets, now_ms);
    attach_dynamic_interact_infos(scene, &mut entity_pb);
    sink.push(
        EntityAddNotify::MSG_ID,
        &EntityAddNotify {
            EntityPbs: vec![entity_pb],
            RemoveTagIds: false,
        },
    );
    Some(handle.net_id)
}

fn spline_start_location(spline_cfg: &LevelEntityConfig) -> Option<[f32; 3]> {
    let base_pos = asset_indexes::entity_world_pos(spline_cfg)?;
    let yaw_rad = asset_indexes::entity_world_rot(spline_cfg)[2].to_radians();
    let spline_opt = spline_cfg
        .ComponentsData
        .SplineComponent
        .as_ref()
        .and_then(|s| s.Option.as_ref());
    let points = spline_opt
        .and_then(|o| o.get("Points"))
        .and_then(Value::as_array)?;
    if points.len() < 2 {
        return None;
    }
    let p0 = points[0].get("Position");
    let ox = p0
        .and_then(|v| v.get("X"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0) as f32;
    let oy = p0
        .and_then(|v| v.get("Y"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0) as f32;
    let oz = p0
        .and_then(|v| v.get("Z"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0) as f32;
    let (sin_y, cos_y) = yaw_rad.sin_cos();
    Some([
        base_pos[0] + ox * cos_y - oy * sin_y,
        base_pos[1] + ox * sin_y + oy * cos_y,
        base_pos[2] + oz,
    ])
}

/// Spawns ambient `PasserbyNpc` pedestrians along configured spline routes for a
/// `PasserbyNpcSpawnComponent` spawner entity (`Gameplay581`).
pub fn spawn_passerby_npcs_for_spawner<S: PushSink + ?Sized>(
    scene: &mut Scene,
    fs: &FileSystem,
    assets: &Assets,
    sink: &mut S,
    spawner_cfg: &LevelEntityConfig,
    filter_spline_id: Option<i32>,
) -> Vec<i64> {
    let Ok(spawner_cfg_id) = i32::try_from(spawner_cfg.EntityId) else {
        return Vec::new();
    };
    if spawner_cfg_id <= 0 {
        return Vec::new();
    }
    let tpl_holder = assets.find_template_config(&spawner_cfg.BlueprintType);
    let comp = spawner_cfg
        .ComponentsData
        .find_extra_entry(ExtraKind::PasserbyNpcSpawnComponent)
        .or_else(|| {
            tpl_holder
                .as_ref()
                .and_then(|t| t.ComponentsData.find_extra_entry(ExtraKind::PasserbyNpcSpawnComponent))
        });
    let Some(ExtraEntry::PasserbyNpcSpawnComponent(sp_comp)) = comp else {
        return Vec::new();
    };
    let Some(template_ids) = sp_comp
        .SourceConfig
        .as_ref()
        .and_then(|v| v.get("TemplateIds"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let template_strs: Vec<&str> = template_ids
        .iter()
        .filter_map(Value::as_str)
        .filter(|s| !s.is_empty())
        .collect();
    if template_strs.is_empty() {
        return Vec::new();
    }
    let Some(routes) = sp_comp
        .MoveConfig
        .as_ref()
        .and_then(|v| v.get("Routes"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let max_spawn = sp_comp
        .SpawnConfig
        .as_ref()
        .and_then(|v| v.get("MaxSpawnCount"))
        .and_then(Value::as_i64)
        .unwrap_or(2)
        .clamp(1, 4) as usize;
    let initial_target = if filter_spline_id.is_some() {
        max_spawn
    } else {
        max_spawn.min(routes.len()).min(2)
    };

    let active_total = scene
        .entities
        .iter()
        .filter(|e| e.world_item.npc_spawn_id == spawner_cfg_id)
        .count();
    if active_total >= initial_target {
        return Vec::new();
    }

    let now_ms = now_millis();
    let mut spawned = Vec::new();
    let mut remaining = initial_target - active_total;
    for (idx, route) in routes.iter().enumerate() {
        if remaining == 0 {
            break;
        }
        let Some(spline_id) = route
            .get("SplineEntityId")
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok())
            .filter(|&id| id > 0)
        else {
            continue;
        };
        if let Some(want_sid) = filter_spline_id
            && spline_id != want_sid
        {
            continue;
        }
        let already_on_route = scene.entities.iter().any(|e| {
            e.world_item.npc_spawn_id == spawner_cfg_id && e.world_item.npc_spline_id == spline_id
        });
        if already_on_route {
            continue;
        }
        let Some(spline_cfg) = assets.find_level_entity(scene.instance_id, i64::from(spline_id))
        else {
            continue;
        };
        let Some(location) = spline_start_location(&spline_cfg) else {
            continue;
        };
        let rotation = asset_indexes::entity_world_rot(&spline_cfg);
        let tpl_name = template_strs[(spawner_cfg_id as usize + idx) % template_strs.len()];
        let Some(bp) = assets.find_blueprint_config(tpl_name) else {
            continue;
        };
        if bp.EntityLogic != EntityLogic::Npc {
            continue;
        }
        let Some(tpl) = assets.find_template_config(tpl_name) else {
            continue;
        };
        let base_info = tpl.ComponentsData.BaseInfoComponent.as_ref();
        let property_id = base_info.and_then(|i| i.EntityPropertyId).unwrap_or(2);
        let mut storage = EntityComponentStorage::new(
            0,
            ConfigComponent {
                camp: base_info.and_then(|i| i.Camp).unwrap_or(2),
                config_id: tpl.Id,
                config_type: ConfigType::Template,
                entity_type: EntityType::Npc,
                state: EntityState::Default,
            },
        );
        storage.position = Some(PositionComponent { location, rotation });
        storage.visible = true;
        storage.actor_visible = true;
        storage.buffs = Some(FightBuffComponent::default());
        storage.attribute = Some(crate::component::entity::AttributeComponent::create(
            &assets.tables.get_props(property_id),
        ));
        storage.world_item.sub_entity_type = crate::component::entity::resolve_npc_sub_entity_type(
            assets,
            base_info,
            tpl_name,
        );
        if storage.world_item.sub_entity_type == 0 {
            storage.world_item.sub_entity_type = 2;
        }
        storage.world_item.npc_spline_id = spline_id;
        storage.world_item.npc_spawn_id = spawner_cfg_id;

        let handle = scene.spawn(storage);
        let _ = scene.save_entity(fs, handle);
        if let Some(ent) = scene.entity(handle.net_id) {
            let pb = ent.to_proto(assets, now_ms);
            sink.push(
                EntityAddNotify::MSG_ID,
                &EntityAddNotify {
                    EntityPbs: vec![pb],
                    RemoveTagIds: false,
                },
            );
            spawned.push(handle.net_id);
            remaining -= 1;
        }
    }
    spawned
}

#[allow(clippy::too_many_arguments)]
const WORLD_SPAWN_BATCH_SIZE: usize = 25;

pub fn publish_world_spawn_batch<S: PushSink + ?Sized>(
    scene: &mut Scene,
    fs: &FileSystem,
    assets: &Assets,
    sink: &mut S,
    items: &[(EntityHandle, i64, i32)],
) -> Vec<EntityHandle> {
    if items.is_empty() {
        return Vec::new();
    }
    let mut prepared: Vec<(EntityHandle, EntityPb)> = Vec::with_capacity(items.len());
    for &(entity, entity_id, source_map_id) in items {
        let Some(selected) =
            select_spawn_config(assets, entity_id, scene.instance_id, Some(source_map_id))
        else {
            prepared.push((entity, EntityPb::default()));
            continue;
        };
        let repeat_boss = false;
        match prepare_debug_spawn(
            scene,
            fs,
            assets,
            sink,
            entity,
            entity_id,
            selected.entity_config.MapId,
            repeat_boss,
            &selected.entity_config.ComponentsData,
            false,
            false,
        ) {
            Ok(pb) => prepared.push((entity, pb)),
            Err(_) => {
                scene.rollback_spawn(entity.net_id);
            }
        }
    }

    let mut published = Vec::with_capacity(prepared.len());
    for chunk in prepared.chunks(WORLD_SPAWN_BATCH_SIZE) {
        let mut pbs = Vec::with_capacity(chunk.len());
        for (handle, pb) in chunk {
            published.push(*handle);
            if pb.Id == 0 {
                continue;
            }
            pbs.push(pb.clone());
        }
        if !pbs.is_empty() {
            sink.push(
                EntityAddNotify::MSG_ID,
                &EntityAddNotify {
                    EntityPbs: pbs,
                    RemoveTagIds: false,
                },
            );
        }
    }
    published
}

pub fn publish_world_spawn<S: PushSink + ?Sized>(
    scene: &mut Scene,
    fs: &FileSystem,
    assets: &Assets,
    sink: &mut S,
    entity: EntityHandle,
    entity_id: i64,
    source_map_id: i32,
) -> Result<(), &'static str> {
    if publish_world_spawn_batch(scene, fs, assets, sink, &[(entity, entity_id, source_map_id)])
        .is_empty()
    {
        return Err("PublishWorldSpawnFailed");
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn spawn_with_location_internal<S: PushSink + ?Sized>(
    events: &mut EventQueue,
    scene: &mut Scene,
    fs: &FileSystem,
    assets: &Assets,
    sink: &mut S,
    basic_comp: &PlayerBasicComponent,
    entity_id: i64,
    is_frozen: Option<bool>,
    is_tune_broken: Option<bool>,
    source_map_id: Option<i32>,
    location_override: Option<[f32; 3]>,
    silent: bool,
    progress_info: Option<&ProgressInfo>,
    respect_sleep_hidden: bool,
    defer_publish: bool,
    allow_repeat_boss: bool,
) -> Result<Option<EntityHandle>, &'static str> {
    let Some(selected) = select_spawn_config(assets, entity_id, scene.instance_id, source_map_id)
    else {
        if !silent {
            if let Some(map_id) = source_map_id {
                respond(
                    events,
                    scene.player_id,
                    format!(
                        "{entity_id} couldn't be spawned, no LevelEntityConfig row for map {map_id}"
                    ),
                );
            } else {
                respond(
                    events,
                    scene.player_id,
                    format!(
                        "{entity_id} couldn't be spawned, couldn't find it in LevelEntityConfig"
                    ),
                );
            }
        }
        return Ok(None);
    };
    let entity_config = &selected.entity_config;
    let blueprint_config = &selected.blueprint_config;
    let template_config = &selected.template_config;

    let Some(spawn_base) = spawn_base_from_logic(blueprint_config.EntityLogic) else {
        if !silent {
            respond(
                events,
                scene.player_id,
                format!(
                    "{entity_id} couldn't be spawned, unhandled entity logic: {:?}",
                    blueprint_config.EntityLogic
                ),
            );
        }
        return Ok(None);
    };
    let components_data = &entity_config.ComponentsData;
    let base_info = components_data
        .BaseInfoComponent
        .as_ref()
        .map(Cow::Borrowed)
        .unwrap_or_else(|| Cow::Owned(BaseInfoComponent::default()));

    let ai_comp = components_data
        .AiComponent
        .as_ref()
        .filter(|c| !c.Disabled.unwrap_or(false));
    let ai_id = ai_comp.and_then(|c| c.AiId);
    let repeat_boss_startup = allow_repeat_boss && use_repeat_boss_startup(ai_id, assets);
    if let Some(route) = scene.debug_spawn_route(entity_id)
        && !route.matches(entity_config.MapId, repeat_boss_startup)
    {
        respond(
            events,
            scene.player_id,
            format!(
                "{entity_id} couldn't be spawned, active instances use map {} with repeat_boss={}",
                route.source_map_id, route.repeat_boss
            ),
        );
        return Ok(None);
    }

    let weapon_id = ai_comp.map_or(0, |c| parse_optional_int(c.WeaponId.as_ref()));
    let final_camp = spawn_camp(&base_info, template_config, spawn_base);
    let world_rot = asset_indexes::entity_world_rot(entity_config);
    let gravity = gravity_for_spawn(&base_info, world_rot);
    let model_id = components_data
        .ModelComponent
        .as_ref()
        .filter(|m| !m.Disabled.unwrap_or(false))
        .map_or(0, |m| m.ModelType.ModelId);

    let ai_runtime = use_ai_runtime(spawn_base.entity_type);
    let mut fsm_component = None;
    let mut attribute_component = None;
    let mut tag_component = None;
    let mut part_component = None;
    let mut state_tag_component = None;
    let mut passive_ga_skill_component = None;
    let mut monster_ai_component = None;

    if ai_runtime {
        fsm_component =
            ai_id.and_then(|aid| FsmComponent::from_ai_base_id(assets, aid, now_millis()).ok().flatten());
        let trial_max_level = scene.active_trial_max_level(assets);
        attribute_component = Some(
            entity_attributes::create_combat_attributes_with_trial(
                assets,
                components_data,
                blueprint_config.EntityLogic,
                scene.instance_id,
                entity_config.AreaId,
                basic_comp.info.attributes.cur_world_level,
                trial_max_level,
            )
            .unwrap_or_default(),
        );
        tag_component = Some(initial_tag_component(
            components_data,
            &assets.tables.gameplay_tag_remap,
            repeat_boss_startup,
        ));
        let life_max = attribute_component
            .as_ref()
            .map_or(0, |a| a.get_current(EAttributeType::LifeMax));
        if let Some(part_cfg) = assets.tables.character_part_config.get_data_by_id(&model_id) {
            part_component = Some(PartComponent::from_config(&part_cfg, life_max));
        }
    }

    let enabled_entity_state = components_data
        .EntityStateComponent
        .as_ref()
        .filter(|es| !es.Disabled.unwrap_or(false));
    if spawn_base.entity_type == EntityType::SceneItem || enabled_entity_state.is_some()
    {
        let default_state: Option<&str> = if let Some(es) = enabled_entity_state {
            es.State.as_deref().or(if spawn_base.entity_type == EntityType::SceneItem {
                Some("关卡.Common.状态.常态")
            } else {
                None
            })
        } else if spawn_base.entity_type == EntityType::SceneItem {
            Some("关卡.Common.状态.常态")
        } else {
            None
        };
        let state_tag_id = default_state
            .and_then(|s| gameplay_tags::id_from_name(&assets.tables.gameplay_tag_remap, s))
            .unwrap_or(0);
        state_tag_component = Some(StateTagComponent { state_tag_id });
        if tag_component.is_none() {
            tag_component = Some(initial_tag_component(
                components_data,
                &assets.tables.gameplay_tag_remap,
                repeat_boss_startup,
            ));
        }
        if state_tag_id != 0
            && let Some(tags) = tag_component.as_mut()
        {
            tags.add_tag(state_tag_id, 1);
            if !tags.entity_common_tags.contains(&state_tag_id) {
                tags.entity_common_tags.push(state_tag_id);
            }
        }
    }

    let interact_state_component = components_data
        .InteractComponent
        .as_ref()
        .filter(|ic| !ic.Disabled.unwrap_or(false))
        .map(|ic| {
            InteractStateComponent::from_config(
                ic,
                scene.player_id,
                scene.instance_id,
                entity_id as i32,
            )
        });

    if let Some(part) = part_component.as_ref() {
        part.sync_active_tags(tag_component.as_mut());
    }

    let initially_hidden =
        respect_sleep_hidden && (entity_config.IsHidden || entity_config.InSleep);
    if spawn_base.entity_type == EntityType::Monster {
        passive_ga_skill_component = build_monster_passive_ga_skill(assets, model_id);
    }

    if ai_runtime {
        let mut hatred_id = 0i64;
        let mut perception_ids = [0i32; 8];
        let mut perception_len = 0u8;
        if let Some(aid) = ai_id
            && let Some(ab) = assets.tables.ai_base.get_data_by_id(&aid)
            && let Some(sbc) = &ab.SubBehaviorConfigs
        {
            if let Some(hate_str) = &sbc.AiHate {
                hatred_id = hate_str.parse::<i64>().unwrap_or(0);
            }
            if let Some(sense_str) = &sbc.AiSense
                && let Ok(sg_id) = sense_str.parse::<i32>()
                && sg_id > 0
                && let Some(sg) = assets.tables.ai_sense_group.get_data_by_id(&sg_id)
            {
                for &sid in &sg.AiSenseIds {
                    if usize::from(perception_len) >= perception_ids.len() {
                        break;
                    }
                    if sid != 0 {
                        perception_ids[usize::from(perception_len)] = sid;
                        perception_len += 1;
                    }
                }
            }
        }
        monster_ai_component = Some(MonsterAiComponent {
            weapon_id,
            hatred_group_id: 0,
            ai_team_init_id: 100,
            combat_message_id: 1,
            hatred_id,
            perception_ids,
            perception_len,
        });
    }

    let (default_loc, default_rot) = scene
        .instance
        .players
        .first()
        .map_or(([0.0, 0.0, 0.0], [0.0, 0.0, 0.0]), |p| {
            (p.location, p.rotation)
        });
    let mut location = location_override.unwrap_or(default_loc);
    if location_override.is_some() {
        let half_h = spawn_capsule_half_height(blueprint_config);
        if half_h > 0.0 {
            location = crate::helpers::gravity::offset_along_up(
                location,
                world_rot,
                Some(gravity),
                half_h,
            );
        }
    }
    let rotation = if location_override.is_some() {
        world_rot
    } else {
        default_rot
    };

    let mut storage = EntityComponentStorage::new(
        0,
        ConfigComponent {
            camp: final_camp,
            config_id: entity_id as i32,
            config_type: spawn_base.config_type,
            entity_type: spawn_base.entity_type,
            state: spawn_base.entity_state,
        },
    );
    storage.visible = !initially_hidden;
    storage.actor_visible = true;
    storage.position = Some(PositionComponent { location, rotation });
    storage.buffs = Some(FightBuffComponent::default());
    storage.attribute = attribute_component;
    if ai_runtime {
        storage.logic_state = Some(LogicStateComponent::default());
        storage.character_attach = Some(CharacterAttachComponent::default());
    }
    storage.monster_ai = monster_ai_component;
    if has_enabled_vehicle_component(spawn_base.entity_type, &components_data) {
        storage.vehicle = Some(VehicleComponent {
            source: Some(VehicleSource::VehicleSourceNone),
            occupied: false,
        });
    }
    storage.tag = tag_component;
    storage.part = part_component;
    storage.fsm = fsm_component;
    storage.state_tag = state_tag_component;
    storage.passive_ga_skill = passive_ga_skill_component;

    let map_id = assets.resolve_map_config_id(scene.instance_id);
    if base_info.GravityConfig.is_some() {
        storage.world_item.gravity = Some(crate::component::entity::small::GravityComponent {
            location: gravity,
        });
    }
    let saved_gravity = progress_info.and_then(|pi| {
        crate::helpers::entity_motion::get_scoped_progress_int(
            pi,
            Some(assets),
            map_id,
            "gravity",
            entity_id,
            "",
        )
        .filter(|raw| (0..=3).contains(raw))
        .map(|raw| raw as i32)
    });
    if let Some(raw_grav) = saved_gravity {
        storage.world_item.gravity_flip = Some(raw_grav);
    } else if let Some(gfc) = &components_data.GravityFlipComponent
        && let Some(dg) = gfc.DefaultGravity
    {
        storage.world_item.gravity_flip = gravity_flip_from_default(dg);
    }
    if let Some(gv) = storage.world_item.gravity_flip
        && location_override.is_some()
        && let Some(pos) = storage.position.as_mut()
    {
        pos.rotation = crate::helpers::gravity::gravity_flip_world_rot(world_rot, gv);
    }
    if components_data.TeleControl2.is_some() {
        storage.world_item.be_controlled_present = true;
        storage.world_item.be_controlled_constate_id = entity_id;
        if let Some(pi) = progress_info {
            let rel_id = pi.get_key_int(&format!("controlled_foundation:{entity_id}")) as i32;
            if rel_id > 0 {
                storage.world_item.be_controlled_relation_id = rel_id;
                let midx =
                    pi.get_key_int(&format!("controlled_foundation_match_idx:{entity_id}")) as i32;
                storage.world_item.be_controlled_match_index = if midx > 0 { midx } else { 1 };
            }
        }
    }
    if matches!(
        blueprint_config.EntityType,
        sonoro_gamesv_data::tables::blueprint_config::EntityType::Drop
            | sonoro_gamesv_data::tables::blueprint_config::EntityType::DropItem
    ) {
        storage.world_item.drop_present = true;
        let reward_id = components_data
            .RewardComponent
            .as_ref()
            .and_then(|rc| rc.RewardId)
            .filter(|&id| id > 0)
            .or_else(|| {
                template_config
                    .ComponentsData
                    .RewardComponent
                    .as_ref()
                    .and_then(|rc| rc.RewardId)
                    .filter(|&id| id > 0)
            });
        if let Some(rid) = reward_id
            && let Some(first) = crate::helpers::reward::preview_drop_items(assets, rid)
                .into_iter()
                .find(|item| item.item_id > 0)
        {
            storage.world_item.drop_item_id = first.item_id;
            storage.world_item.drop_item_count = first.count.max(1);
        }
    }
    if spawn_base.entity_type == EntityType::Npc {
        storage.world_item.sub_entity_type = crate::component::entity::resolve_npc_sub_entity_type(
            assets,
            Some(&base_info),
            &entity_config.BlueprintType,
        );
    }
    if components_data
        .RangeComponent
        .as_ref()
        .is_some_and(|rc| !rc.Disabled.unwrap_or(false))
    {
        storage.world_item.range_present = true;
    }
    if components_data.TriggerComponent.is_some() {
        storage.world_item.trigger_present = true;
    }
    if let Some(dc) = &components_data.DestructibleItem
        && !dc.Disabled.unwrap_or(false)
    {
        let empty = progress_info.is_some_and(|info| {
            info.has_claim(&format!("durability_empty:m{map_id}:{entity_id}"))
                || (assets.indexes.level_entity_indices_by_id(entity_id).len() <= 1
                    && info.has_claim(&format!("durability_empty:{entity_id}")))
        });
        if empty {
            storage.world_item.durability = 0;
        } else {
            let saved_durability = progress_info
                .and_then(|info| {
                    crate::helpers::entity_motion::get_scoped_progress_int(
                        info,
                        Some(assets),
                        map_id,
                        "durability",
                        entity_id,
                        "",
                    )
                })
                .unwrap_or(0);
            storage.world_item.durability =
                crate::helpers::destructible::initial_durability(dc.Durability, saved_durability);
        }
    }
    if let Some(lc) = &components_data.LiftComponent
        && !lc.Disabled.unwrap_or(false)
    {
        let saved_floor = progress_info.and_then(|info| {
            let target = crate::helpers::entity_motion::get_scoped_progress_int(
                info,
                Some(assets),
                map_id,
                "lift_target",
                entity_id,
                "",
            )
            .unwrap_or(0);
            let elev = crate::helpers::entity_motion::get_scoped_progress_int(
                info,
                Some(assets),
                map_id,
                "elevator",
                entity_id,
                "",
            )
            .unwrap_or(0);
            let picked = if target > 0 { target } else { elev };
            (picked > 0).then_some(picked as i32)
        });
        storage.world_item.lift = Some(LiftComponent {
            location: saved_floor.unwrap_or_else(|| lc.InitialFloor.unwrap_or(1)),
        });
    }
    if let Some(aic) = &components_data.AiComponent
        && !aic.Disabled.unwrap_or(false)
    {
        storage.world_item.patrol_dir = Some(false);
        if let Some(Value::Number(wid)) = &aic.WeaponId
            && let Some(w) = wid.as_i64()
            && w > 0
            && let Ok(w32) = i32::try_from(w)
        {
            storage.world_item.monster_weapon_id = Some(w32);
        }
    }
    let mut has_hook = false;
    let mut hook_disable_create: Option<bool> = None;
    let mut hook_disabled_flag: Option<bool> = None;
    let mut has_eh = false;
    let mut eh_disabled: Option<bool> = None;
    let mut has_nt = false;
    let mut nt_is_enable: Option<bool> = None;
    let mut nt_disabled: Option<bool> = None;
    let mut has_doll_machine = false;
    let mut doll_machine_belong: Option<String> = None;
    let mut doll_machine_items: Vec<Value> = Vec::new();
    let mut has_doll_showcase = false;
    let mut doll_showcase_belong: Option<String> = None;

    for entry in components_data
        .template_extra
        .iter()
        .chain(components_data.extra.iter())
    {
        match entry {
            ExtraEntry::FanComponent(fc) => {
                let stored = progress_info.and_then(|pi| {
                    pi.dynamic
                        .ints
                        .iter()
                        .find(|e| e.key == format!("fan_turns:{entity_id}"))
                        .map(|e| e.val)
                });
                if let Some(v) = stored.and_then(|v| i32::try_from(v).ok()) {
                    storage.world_item.fan_turns = Some(v);
                } else if fc.InitCircle.is_some() || storage.world_item.fan_turns.is_none() {
                    storage.world_item.fan_turns =
                        Some(fc.InitCircle.and_then(|v| i32::try_from(v).ok()).unwrap_or(0));
                }
            }
            ExtraEntry::HookLockPoint(hlp) => {
                has_hook = true;
                if let Some(v) = hlp.DisableAtCreateStage {
                    hook_disable_create = Some(v);
                }
                if let Some(v) = hlp.Disabled {
                    hook_disabled_flag = Some(v);
                }
            }
            ExtraEntry::ConnectorComponent(_) => {
                storage.world_item.connector_initiated = Some(false);
            }
            ExtraEntry::ElementalHolderComponent(eh) => {
                has_eh = true;
                if let Some(d) = eh.Disabled {
                    eh_disabled = Some(d);
                }
            }
            ExtraEntry::NearbyTrackingComponent(nt) => {
                has_nt = true;
                if let Some(v) = nt.IsEnable {
                    nt_is_enable = Some(v);
                }
                if let Some(v) = nt.Disabled {
                    nt_disabled = Some(v);
                }
            }
            ExtraEntry::FlowerPollutionComponent(_) => {
                storage.world_item.flower_pollution = true;
                if let Some(pi) = progress_info {
                    let key = format!("flower_unpolluted:{entity_id}");
                    storage.world_item.flower_unpolluted_splines = pi
                        .get_key_str(&key)
                        .split(',')
                        .filter_map(|tok| tok.trim().parse::<i32>().ok())
                        .filter(|&id| id > 0)
                        .collect();
                }
            }
            ExtraEntry::BuffProducerComponent(_) => {
                storage.world_item.buff_producer_present = true;
                storage.world_item.buff_producer_constate_id = entity_id;
            }
            ExtraEntry::BuffConsumerComponent(_) => {
                storage.world_item.buff_consumer_present = true;
                storage.world_item.buff_consumer_constate_id = entity_id;
            }
            ExtraEntry::SceneItemEventListenerComponent(_) => {
                storage.world_item.listener_present = true;
                storage.world_item.listener_constate_id = entity_id;
            }
            ExtraEntry::BatchBulletCasterComponent(_) => {
                storage.world_item.batch_bullet_cast_present = true;
            }
            ExtraEntry::QuickHackComponent(_) => {
                storage.world_item.hacking_present = true;
            }
            ExtraEntry::HackManagementComponent(_) => {
                storage.world_item.hack_target_present = true;
            }
            ExtraEntry::PullingObjectFoundation(pof) => {
                storage.world_item.pulling_foundation_present = true;
                if let Some(pi) = progress_info
                    && pi.has_claim(&format!("pull_foundation_set:{entity_id}"))
                {
                    let rel_id = pi.get_key_int(&format!("pull_foundation_rel:{entity_id}")) as i32;
                    let midx = pi.get_key_int(&format!("pull_foundation_idx:{entity_id}")) as i32;
                    storage.world_item.pulling_relation_id = rel_id.max(0);
                    storage.world_item.pulling_match_index =
                        if rel_id > 0 { midx.max(1) } else { 0 };
                } else if let Some(init_id) = pof
                    .Config
                    .as_ref()
                    .and_then(|c| c.get("InitMatchEntity"))
                    .and_then(|v| v.as_i64())
                    .and_then(|v| i32::try_from(v).ok())
                    && init_id > 0
                {
                    storage.world_item.pulling_relation_id = init_id;
                    storage.world_item.pulling_match_index = 1;
                }
            }
            ExtraEntry::JigsawFoundation(jf) => {
                storage.world_item.board_present = true;
                storage.world_item.board_can_move = true;
                if !jf.InitMatchList.is_empty() {
                    storage.world_item.board_occupied.clear();
                    for m in &jf.InitMatchList {
                        let Some(obj) = m.as_object() else {
                            continue;
                        };
                        let item_cfg = obj
                            .get("EntityId")
                            .and_then(|v| v.as_i64())
                            .and_then(|v| i32::try_from(v).ok())
                            .unwrap_or(0);
                        if item_cfg > 0
                            && let Some(idx) = obj.get("Index").and_then(|v| v.as_object())
                        {
                            let row = idx
                                .get("RowIndex")
                                .and_then(|v| v.as_i64())
                                .unwrap_or(0) as i32;
                            let col = idx
                                .get("ColumnIndex")
                                .and_then(|v| v.as_i64())
                                .unwrap_or(0) as i32;
                            storage.world_item.board_occupied.push(
                                sonoro_proto::pb::OccupiedBoardGridInfo {
                                    Pos: Some(sonoro_proto::pb::BoardGridPositionInfo {
                                        Row: row,
                                        Column: col,
                                        RotAngle: 0,
                                    }),
                                    OccupyingEntityConfigId: item_cfg,
                                    EntityConfigType: 0,
                                },
                            );
                        }
                    }
                }
            }
            ExtraEntry::SunSpiritGearComponent(_) => {
                storage.world_item.spirit_gear_present = true;
            }
            ExtraEntry::ExhibitComponent(_) => {
                let item_id = progress_info
                    .map(|pi| pi.get_key_int(&format!("exhibit:{entity_id}")) as i32)
                    .filter(|&v| v > 0)
                    .unwrap_or(0);
                storage.world_item.exhibition_item_id = Some(item_id);
            }
            ExtraEntry::FurnitureSlotComponent(_) => {
                let slot_id = i32::try_from(entity_id).unwrap_or(0);
                let persisted = progress_info
                    .map(|pi| pi.get_key_int(&format!("furn_slot:{entity_id}")) as i32)
                    .unwrap_or(0);
                let furn_id = if persisted > 0 {
                    persisted
                } else {
                    assets
                        .spring_festival_areas
                        .iter()
                        .find_map(|area| {
                            area.DefaultFurnitures
                                .get(&entity_id.to_string())
                                .and_then(|d| d.ArrayInt.first().copied())
                        })
                        .unwrap_or(0)
                };
                storage.world_item.furniture = Some((slot_id, furn_id));
            }
            ExtraEntry::DollGrabMachineComponent(dm) => {
                has_doll_machine = true;
                if let Some(b) = &dm.BelongType
                    && !b.is_empty()
                {
                    doll_machine_belong = Some(b.clone());
                }
                if !dm.Items.is_empty() {
                    doll_machine_items = dm.Items.clone();
                }
            }
            ExtraEntry::DollGrabShowcaseComponent(ds) => {
                has_doll_showcase = true;
                if let Some(b) = &ds.BelongType
                    && !b.is_empty()
                {
                    doll_showcase_belong = Some(b.clone());
                }
            }
            ExtraEntry::SceneItemAttributeComponent(sa) => {
                if sa.Disabled == Some(true) {
                    storage.world_item.scene_item_attributes = None;
                } else if let Some(ids) =
                    crate::component::entity::resolve_scene_item_attribute_ids(sa)
                {
                    storage.world_item.scene_item_attributes = Some(ids);
                }
            }
            ExtraEntry::TimelineTrackControlComponent(ttc) => {
                if ttc.Disabled == Some(true) {
                    storage.world_item.timeline_track = None;
                } else if let Some(tt) =
                    crate::component::entity::resolve_timeline_track_pb_state(
                        ttc,
                        progress_info,
                        entity_id,
                        entity_id,
                    )
                {
                    storage.world_item.timeline_track = Some(tt);
                }
            }
            ExtraEntry::RoadNetworkNavigationComponent(_) => {
                let road = progress_info
                    .map(|pi| pi.get_key_int(&format!("road:cur:{entity_id}")) as i32)
                    .unwrap_or(0);
                let ridx = progress_info
                    .map(|pi| pi.get_key_int(&format!("road:idx:{entity_id}")) as i32)
                    .unwrap_or(0);
                storage.world_item.road_network = Some((road, ridx, road, ridx));
            }
            _ => {}
        }
    }
    if has_hook {
        storage.world_item.hook_disabled =
            Some(hook_disable_create.unwrap_or(false) || hook_disabled_flag.unwrap_or(false));
    }
    if has_eh {
        storage.world_item.elemental_holder_enable = Some(!eh_disabled.unwrap_or(false));
    }
    if has_nt {
        storage.world_item.nearby_tracking_enable =
            Some(nt_is_enable.unwrap_or(!nt_disabled.unwrap_or(false)));
    }
    if has_doll_machine {
        let belong = doll_machine_belong.as_deref().unwrap_or("");
        let mut can_items: Vec<i32> = Vec::new();
        for v in &doll_machine_items {
            let uni_id = v
                .as_i64()
                .or_else(|| v.get("Id").and_then(|x| x.as_i64()))
                .or_else(|| v.get("ItemId").and_then(|x| x.as_i64()))
                .and_then(|x| i32::try_from(x).ok())
                .unwrap_or(0);
            let item_id = v
                .get("ItemId")
                .and_then(|x| x.as_i64())
                .and_then(|x| i32::try_from(x).ok())
                .unwrap_or(uni_id);
            if uni_id <= 0 || can_items.contains(&uni_id) {
                continue;
            }
            let caught_uni = progress_info
                .is_some_and(|pi| pi.get_key_int(&format!("doll:uni:{entity_id}:{uni_id}")) > 0);
            let max_reached = progress_info.is_some_and(|pi| {
                let max_cnt = assets
                    .tables
                    .doll_grab_items_csv
                    .get_data_by_id(&item_id)
                    .map(|c| c.MaxGetCount)
                    .unwrap_or(0);
                max_cnt > 0
                    && (pi.get_key_int(&format!("doll:cnt:{item_id}")) as i32) >= max_cnt
            });
            if !caught_uni && !max_reached {
                can_items.push(uni_id);
            }
        }
        if can_items.is_empty() && doll_machine_items.is_empty() {
            for row in assets.tables.doll_grab_items_csv.as_slice() {
                if belong.is_empty() || row.ShowcaseBelongType == belong {
                    let max_reached = progress_info.is_some_and(|pi| {
                        row.MaxGetCount > 0
                            && (pi.get_key_int(&format!("doll:cnt:{}", row.Id)) as i32)
                                >= row.MaxGetCount
                    });
                    if !max_reached {
                        can_items.push(row.Id);
                    }
                }
            }
        }
        let high = progress_info
            .map(|pi| pi.get_key_int(&format!("doll:high:{entity_id}")) as i32)
            .unwrap_or(0);
        let acc = progress_info
            .map(|pi| pi.get_key_int(&format!("doll:acc:{entity_id}")) as i32)
            .unwrap_or(0);
        storage.world_item.doll_machine = Some((can_items, high, acc));
    }
    if has_doll_showcase {
        let belong = doll_showcase_belong.as_deref().unwrap_or("LandOfXuanfang");
        let mut items = Vec::new();
        if let Some(pi) = progress_info {
            for row in assets.tables.doll_grab_items_csv.as_slice() {
                if (row.ShowcaseBelongType == belong || belong.is_empty())
                    && pi.get_key_int(&format!("doll:delivered:{}", row.Id)) > 0
                {
                    items.push(row.Id);
                }
            }
        }
        storage.world_item.doll_showcase_items = Some(items);
    }
    storage.world_item.interact = interact_state_component;
    if spawn_base.entity_type == EntityType::Npc
        && let Ok(cid32) = i32::try_from(entity_id)
    {
        storage.world_item.npc_spawn_id = cid32;
    }
    let cfg_id = storage.config.config_id;
    storage.world_item.bubble_guids = scene.play_bubble_guids_for_entity(cfg_id);
    if components_data.RewardComponent.is_some() || components_data.TreasureBoxComponent.is_some() {
        let claimed =
            progress_info.is_some_and(|pi| pi.has_claim(&format!("reward_claimed:{entity_id}")));
        storage.world_item.reward_count = Some(i32::from(!claimed));
    }
    if spawn_base.entity_type == EntityType::SceneItem {
        let default_progress = ProgressInfo::default();
        storage.world_item.scene_item = Some(SceneItemComponent::from_progress(
            progress_info.unwrap_or(&default_progress),
            scene.player_id,
            cfg_id,
        ));
    }
    crate::component::entity::populate_extended_world_item_from_components(
        &mut storage,
        entity_id,
        &components_data,
        progress_info,
    );
    if let Some(pi) = progress_info {
        apply_persisted_entity_attribute_tags(pi, cfg_id, &mut storage);
    }

    let handle = scene.spawn(storage);
    let _ = scene.save_entity(fs, handle);

    if !defer_publish
        && let Err(err) = publish_debug_spawn(
            scene,
            fs,
            assets,
            sink,
            handle,
            entity_id,
            entity_config.MapId,
            repeat_boss_startup,
            components_data,
            is_frozen.unwrap_or(false),
            is_tune_broken.unwrap_or(false),
        )
    {
        scene.rollback_spawn(handle.net_id);
        return Err(err);
    }

    if !silent {
        respond(
            events,
            scene.player_id,
            format!(
                "spawned {entity_id}, map: {}, bp: {}, camp: {final_camp}, ai_id: {ai_id:?}",
                entity_config.MapId, entity_config.BlueprintType
            ),
        );
    }
    Ok(Some(handle))
}

pub mod spawn_map {
    use super::*;

    pub const ALIAS: &str = "sm";
    pub const DESCRIPTION: &str = "spawns an entity using an exact source map row.\nusage: spawn_map [entity_id] [source_map_id] [freeze?] [tune_break?]";

    #[allow(clippy::too_many_arguments)]
    pub fn call<S: PushSink + ?Sized>(
        events: &mut EventQueue,
        scene: &mut Scene,
        fs: &FileSystem,
        assets: &Assets,
        sink: &mut S,
        basic_comp: &PlayerBasicComponent,
        entity_id: i64,
        source_map_id: i32,
        is_frozen: Option<bool>,
        is_tune_broken: Option<bool>,
    ) -> Result<(), &'static str> {
        let _ = spawn_with_location_internal(
            events,
            scene,
            fs,
            assets,
            sink,
            basic_comp,
            entity_id,
            is_frozen,
            is_tune_broken,
            Some(source_map_id),
            None,
            false,
            None,
            false,
            false,
            true,
        )?;
        Ok(())
    }
}

pub mod reset_formation {
    use super::*;

    pub const ALIAS: &str = "rf";
    pub const DESCRIPTION: &str =
        "resets the current formation by respawning all role entities.\nusage: reset_formation";

    #[allow(clippy::too_many_arguments)]
    pub fn call<S: PushSink + ?Sized>(
        events: &mut EventQueue,
        scene: &mut Scene,
        fs: &FileSystem,
        assets: &Assets,
        role_comp: &mut PlayerRoleComponent,
        weapon_comp: &PlayerWeaponComponent,
        echo_comp: &PlayerEchoComponent,
        sink: &mut S,
        buff_timers: &mut BuffTimerScheduler,
        now_ms: i64,
    ) -> Result<(), &'static str> {
        role_helper::reset_roles(
            scene,
            fs,
            assets,
            role_comp,
            weapon_comp,
            echo_comp,
            sink,
            None,
            buff_timers,
            now_ms,
        )?;
        respond(events, scene.player_id, "reset formation successfully");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spawn_camp_preserves_explicit_ally_camp_on_monster_level_entities() {
        let assets = Assets::load_default().expect("load default assets");
        let lupa_cfg = assets
            .find_level_entity(8, 159_850_044)
            .expect("159850044 TsEntity_NPC怪物_露帕 on map 8");
        let blueprint_config = assets
            .find_blueprint_config(&lupa_cfg.BlueprintType)
            .expect("blueprint for 159850044");
        let lupa_tpl = assets
            .find_template_config(&lupa_cfg.BlueprintType)
            .expect("template for 159850044");
        let base_info = lupa_cfg
            .ComponentsData
            .BaseInfoComponent
            .as_ref()
            .expect("BaseInfoComponent on 159850044");
        assert_eq!(base_info.Camp, Some(0));
        let spawn_base =
            spawn_base_from_logic(blueprint_config.EntityLogic).expect("spawn_base for 159850044");
        assert_eq!(spawn_base.entity_type, EntityType::Monster);
        assert_eq!(
            spawn_camp(base_info, &lupa_tpl, spawn_base),
            0,
            "Explicit Camp=0 ally monster (159850044) must NOT be overwritten by template camp"
        );

        let unset_base = BaseInfoComponent {
            Camp: None,
            ..base_info.clone()
        };
        assert_eq!(
            spawn_camp(&unset_base, &lupa_tpl, spawn_base),
            lupa_tpl
                .ComponentsData
                .BaseInfoComponent
                .as_ref()
                .and_then(|b| b.Camp)
                .unwrap_or(0),
            "Monster with Camp: None must inherit template camp"
        );

        let default_base = BaseInfoComponent {
            Camp: Some(2),
            ..base_info.clone()
        };
        assert_eq!(
            spawn_camp(&default_base, &lupa_tpl, spawn_base),
            lupa_tpl
                .ComponentsData
                .BaseInfoComponent
                .as_ref()
                .and_then(|b| b.Camp)
                .unwrap_or(0),
            "Monster with default Camp: Some(2) must still inherit template camp"
        );
    }
}
