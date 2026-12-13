use sonoro_gamesv_data::Assets;
use sonoro_gamesv_data::data_tables::{DataTables, Table};
use sonoro_gamesv_data::tables::area::Area;
use sonoro_gamesv_data::tables::blueprint_config::EntityLogic;
use sonoro_gamesv_data::tables::entity_components::components::Components;
use sonoro_gamesv_data::tables::monster_property_growth::MonsterPropertyGrowth;
use sonoro_proto::enums::EAttributeType;
use sonoro_proto::pb::CombatReceiveData;
use sonoro_proto::wire::PbEnum;

use crate::component::entity::{AttributeComponent, EntityType};

const SCALE: i64 = 10000;
const WORLD_LEVEL_BONUS_FIXED_ID: i32 = 10011;
const RED_NAME_ELITE_BUFF_ID: i64 = 600_000_004;
const RED_NAME_AI_TEAM_LEVEL_ID: i32 = 901;
const HIGH_STORY_TRIAL_THRESHOLD: i32 = 80;

fn attr_index(attr_type: EAttributeType) -> usize {
    attr_type.to_i32() as usize
}

fn scale_property(value: &mut i32, ratio: i32) {
    *value = ((i64::from(*value) * i64::from(ratio)) / SCALE) as i32;
}

fn scale_if_present(props: &mut [i32], attr_type: EAttributeType, ratio: i32) {
    let idx = attr_index(attr_type);
    if let Some(slot) = props.get_mut(idx) {
        scale_property(slot, ratio);
    }
}

fn set_if_present(props: &mut [i32], attr_type: EAttributeType, value: i32) {
    let idx = attr_index(attr_type);
    if let Some(slot) = props.get_mut(idx) {
        *slot = value;
    }
}

fn value_if_present(props: &[i32], attr_type: EAttributeType) -> i32 {
    props.get(attr_index(attr_type)).copied().unwrap_or(0)
}

fn clamp_level(level: i32) -> i32 {
    level.clamp(1, 120)
}

fn property_id(components: &Components, entity_logic: EntityLogic) -> Option<i32> {
    if let Some(attr) = &components.AttributeComponent
        && !attr.Disabled.unwrap_or(false)
        && let Some(id) = attr.PropertyId
        && id > 0
    {
        return Some(id);
    }
    if let Some(base_info) = &components.BaseInfoComponent
        && let Some(id) = base_info.EntityPropertyId
        && id > 0
    {
        return Some(id);
    }
    match entity_logic {
        EntityLogic::Animal | EntityLogic::Monster | EntityLogic::Npc | EntityLogic::Vision => {
            Some(2)
        }
        _ => None,
    }
}

fn area_monster_level(
    area_table: &Table<Area, i32>,
    area_id: i32,
    world_level: i32,
) -> Option<i32> {
    let mut current_area_id = area_id;
    let mut remaining = area_table.items.len();
    while current_area_id > 0 && remaining > 0 {
        remaining -= 1;
        let area = area_table.get_data_by_id(&current_area_id)?;
        if let Some(&level) = area.WorldMonsterLevelMax.get(&world_level) {
            return Some(clamp_level(level));
        }
        if area.Father <= 0 || area.Father == current_area_id {
            return None;
        }
        current_area_id = area.Father;
    }
    None
}

fn fallback_monster_level(world_level: i32) -> Option<i32> {
    match world_level {
        1 => Some(10),
        2 => Some(21),
        3 => Some(32),
        4 => Some(43),
        5 => Some(54),
        6 => Some(65),
        7 => Some(76),
        8 => Some(85),
        _ => None,
    }
}

fn is_fixed_special_elite(components: &Components, explicit_level: Option<i32>) -> bool {
    if explicit_level.is_some_and(|lv| lv >= 120) {
        return true;
    }
    if components
        .AttributeComponent
        .as_ref()
        .and_then(|a| a.AppendBuffIds.as_ref())
        .is_some_and(|buffs| buffs.contains(&RED_NAME_ELITE_BUFF_ID))
    {
        return true;
    }
    components
        .AiComponent
        .as_ref()
        .filter(|ai| !ai.Disabled.unwrap_or(false))
        .and_then(|ai| ai.AiTeamLevelId)
        == Some(RED_NAME_AI_TEAM_LEVEL_ID)
}

fn effective_level(
    area_table: &Table<Area, i32>,
    components: &Components,
    dungeon_entity_level: i32,
    area_id: i32,
    world_level: i32,
    trial_max_level: Option<i32>,
) -> i32 {
    if dungeon_entity_level > 0 {
        return clamp_level(dungeon_entity_level);
    }
    let world_cap = area_monster_level(area_table, area_id, world_level)
        .or_else(|| fallback_monster_level(world_level));
    let attr = components.AttributeComponent.as_ref();
    let explicit_level = attr.and_then(|a| a.Level).map(clamp_level);
    if is_fixed_special_elite(components, explicit_level)
        && let Some(level) = explicit_level
    {
        return level;
    }
    // Open-world story bosses/challengers (e.g. Lv 100 Boss 125850038 paired with Trial 14091005
    // Lv 90) keep their authored high level when a fixed Lv 80+ story trial is active.
    if trial_max_level.is_some_and(|lv| lv >= HIGH_STORY_TRIAL_THRESHOLD)
        && let Some(level) = explicit_level.filter(|&lv| lv >= HIGH_STORY_TRIAL_THRESHOLD)
    {
        return level;
    }
    let world_bonus_type = attr
        .and_then(|a| a.WorldLevelBonusType.as_ref())
        .and_then(|w| w.Type)
        .unwrap_or(0);
    if world_bonus_type == 1 {
        return world_cap.or(explicit_level).unwrap_or(1);
    }
    // Check WorldLevelBonusType.WorldLevelBonusId first (2.4+ bosses like 125850038
    // override top-level 10011 with WorldLevelBonusType.WorldLevelBonusId = 201001).
    let world_bonus_id = attr
        .and_then(|a| a.WorldLevelBonusType.as_ref())
        .and_then(|w| w.WorldLevelBonusId)
        .filter(|&id| id > 0)
        .or_else(|| attr.and_then(|a| a.WorldLevelBonusId))
        .unwrap_or(0);
    if world_bonus_id > 0 && world_bonus_id != WORLD_LEVEL_BONUS_FIXED_ID {
        return world_cap.or(explicit_level).unwrap_or(1);
    }
    if let Some(level) = explicit_level {
        return world_cap.map_or(level, |cap| level.min(cap));
    }
    world_cap.unwrap_or(1)
}

fn configured_curve_id(components: &Components, dungeon_curve_id: i32) -> i32 {
    components
        .AttributeComponent
        .as_ref()
        .and_then(|a| a.MonsterPropGrowthId)
        .filter(|&id| id > 0)
        .unwrap_or(dungeon_curve_id)
}

fn hardness_mode_id(components: &Components) -> i32 {
    components
        .AttributeComponent
        .as_ref()
        .and_then(|a| a.HardnessModeId)
        .unwrap_or(0)
}

fn rage_mode_id(components: &Components) -> i32 {
    components
        .AttributeComponent
        .as_ref()
        .and_then(|a| a.RageModeId)
        .unwrap_or(0)
}

fn monster_growth_at(
    tables: &DataTables,
    level: i32,
    curve_id: i32,
) -> Option<MonsterPropertyGrowth> {
    if curve_id != 0 {
        tables
            .get_monster_property_growth(level, curve_id)
            .or_else(|| tables.get_monster_property_growth(level, 0))
            .cloned()
    } else {
        tables.get_monster_property_growth(level, 0).cloned()
    }
}

fn apply_monster_growth_config(props: &mut [i32], config: &MonsterPropertyGrowth) {
    scale_if_present(props, EAttributeType::LifeMax, config.LifeMaxRatio);
    scale_if_present(props, EAttributeType::Life, config.LifeMaxRatio);
    scale_if_present(props, EAttributeType::Atk, config.AtkRatio);
    scale_if_present(props, EAttributeType::Def, config.DefRatio);
    scale_if_present(props, EAttributeType::HardnessMax, config.HardnessMaxRatio);
    scale_if_present(props, EAttributeType::Hardness, config.HardnessRatio);
    scale_if_present(
        props,
        EAttributeType::HardnessRecover,
        config.HardnessRecoverRatio,
    );
    scale_if_present(props, EAttributeType::RageMax, config.RageMaxRatio);
    scale_if_present(props, EAttributeType::Rage, config.RageRatio);
    scale_if_present(props, EAttributeType::RageRecover, config.RageRecoverRatio);
    scale_if_present(
        props,
        EAttributeType::WeaknessBuildUpMax,
        config.WeaknessBuildUpMaxRatio,
    );
}

fn apply_monster_growth(
    tables: &DataTables,
    props: &mut [i32],
    components: &Components,
    level: i32,
    dungeon_curve_id: i32,
) {
    if let Some(config) = monster_growth_at(tables, level, configured_curve_id(components, dungeon_curve_id)) {
        apply_monster_growth_config(props, &config);
    }
}

fn normalize_life(props: &mut [i32]) {
    let life_max = value_if_present(props, EAttributeType::LifeMax);
    let life = value_if_present(props, EAttributeType::Life);
    if life_max <= 0 {
        return;
    }
    if life <= 0 || life > life_max {
        set_if_present(props, EAttributeType::Life, life_max);
    }
}

pub fn create_combat_attributes(
    assets: &Assets,
    components: &Components,
    entity_logic: EntityLogic,
    instance_id: i32,
    area_id: i32,
    world_level: i32,
) -> Option<AttributeComponent> {
    create_combat_attributes_with_trial(
        assets,
        components,
        entity_logic,
        instance_id,
        area_id,
        world_level,
        None,
    )
}

pub fn create_combat_attributes_with_trial(
    assets: &Assets,
    components: &Components,
    entity_logic: EntityLogic,
    instance_id: i32,
    area_id: i32,
    world_level: i32,
    trial_max_level: Option<i32>,
) -> Option<AttributeComponent> {
    let prop_id = property_id(components, entity_logic)?;
    let instance_dungeon = (instance_id > 0 && instance_id != 8)
        .then(|| assets.tables.instance_dungeon.get_data_by_id(&instance_id))
        .flatten();
    let dungeon_entity_level = instance_dungeon.as_deref().map_or(0, |d| d.EntityLevel);
    let dungeon_curve_id = instance_dungeon.as_deref().map_or(0, |d| d.CurveId);
    let level = effective_level(
        &assets.tables.area,
        components,
        dungeon_entity_level,
        area_id,
        world_level,
        trial_max_level,
    );
    let mut props = assets.tables.get_props(prop_id);
    if props.is_empty() {
        return None;
    }
    set_if_present(&mut props, EAttributeType::Lv, level);
    apply_monster_growth(&assets.tables, &mut props, components, level, dungeon_curve_id);
    normalize_life(&mut props);

    Some(AttributeComponent::create_with_modes(
        &props,
        hardness_mode_id(components),
        rage_mode_id(components),
    ))
}

/// Rescales already-spawned scene monsters when `cur_world_level` changes so their level, max HP,
/// combat stats, and proportional current HP update immediately without requiring reload/teleport.
pub fn rescale_scene_monsters_for_world_level(
    assets: &Assets,
    scene: &mut crate::scene::Scene,
    world_level: i32,
) -> Vec<CombatReceiveData> {
    let instance_id = scene.instance_id;
    let trial_max_level = scene.active_trial_max_level(assets);
    let max_enum = EAttributeType::MAX.to_i32();
    let life_idx = attr_index(EAttributeType::Life);
    let mut combat_pack = Vec::new();

    for entity in &mut scene.entities {
        if entity.config.entity_type != EntityType::Monster
            || entity.config.config_id <= 0
            || entity.attribute.is_none()
        {
            continue;
        }
        let Some(cfg) = crate::commands::entity::select_spawn_config(
            assets,
            i64::from(entity.config.config_id),
            instance_id,
            None,
        ) else {
            continue;
        };
        let Some(mut new_attr) = create_combat_attributes_with_trial(
            assets,
            &cfg.entity_config.ComponentsData,
            cfg.blueprint_config.EntityLogic,
            instance_id,
            cfg.entity_config.AreaId,
            world_level,
            trial_max_level,
        ) else {
            continue;
        };

        let Some(old_attr) = entity.attribute.as_ref() else {
            continue;
        };
        let old_life = old_attr.get_current(EAttributeType::Life);
        let old_life_max = old_attr.get_current(EAttributeType::LifeMax);
        let new_life_max = new_attr.get_current(EAttributeType::LifeMax);
        let scaled_life = if old_life <= 0 {
            0
        } else if old_life_max > 0 && new_life_max > 0 {
            ((i64::from(old_life) * i64::from(new_life_max)) / i64::from(old_life_max))
                .clamp(1, i64::from(new_life_max)) as i32
        } else {
            new_life_max
        };
        new_attr.set_prop(EAttributeType::Life, scaled_life);

        let limit = (max_enum as usize).min(new_attr.attributes.len());
        let mut changed = Vec::new();
        for idx in 1..limit {
            if idx == life_idx {
                continue;
            }
            if old_attr.attributes.get(idx) != new_attr.attributes.get(idx) {
                changed.push(EAttributeType::from_i32_or_default(idx as i32));
            }
        }
        if life_idx < limit && old_attr.attributes.get(life_idx) != new_attr.attributes.get(life_idx)
        {
            changed.push(EAttributeType::Life);
        }
        if changed.is_empty() {
            continue;
        }

        if let Some(attr_slot) = entity.attribute.as_mut() {
            let max_limit = attr_slot.attributes.len().min(new_attr.attributes.len());
            for idx in 1..max_limit {
                let attr_t = EAttributeType::from_i32_or_default(idx as i32);
                if matches!(
                    attr_t,
                    EAttributeType::Hardness
                        | EAttributeType::Rage
                        | EAttributeType::Tough
                        | EAttributeType::WeaknessBuildUp
                        | EAttributeType::ParalysisTime
                        | EAttributeType::StatusBuildUp1
                        | EAttributeType::StatusBuildUp2
                        | EAttributeType::StatusBuildUp3
                        | EAttributeType::StatusBuildUp4
                        | EAttributeType::StatusBuildUp5
                ) {
                    if let Some(max_attr) = crate::helpers::attributes::get_related_attr(
                        attr_t,
                        crate::helpers::attributes::RelatedAttrKind::Max,
                    ) {
                        let new_max = new_attr.get_current(max_attr).max(0);
                        let cur = attr_slot.attributes[idx].current.clamp(0, new_max);
                        attr_slot.attributes[idx].base = cur;
                        attr_slot.attributes[idx].increment = 0;
                        attr_slot.attributes[idx].current = cur;
                    }
                    continue;
                }
                let new_base = if idx == life_idx {
                    scaled_life
                } else {
                    new_attr.attributes[idx].base
                };
                let inc = attr_slot.attributes[idx].increment;
                let max_cap = crate::helpers::attributes::get_related_attr(
                    attr_t,
                    crate::helpers::attributes::RelatedAttrKind::Max,
                )
                .map(|m| new_attr.get_current(m).max(0));
                let cur = if let Some(cap) = max_cap {
                    (new_base + inc).clamp(0, cap)
                } else {
                    (new_base + inc).max(0)
                };
                attr_slot.attributes[idx].base = new_base;
                attr_slot.attributes[idx].current = cur;
            }
            crate::helpers::attributes::generate_attr_messages(
                &mut combat_pack,
                entity.net_id,
                attr_slot,
                &changed,
            );
        }
    }

    combat_pack
}
