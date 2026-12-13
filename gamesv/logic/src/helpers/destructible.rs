//! Durability of destructible scene items (the `DestructibleItem` entity component).
//!
//! The client only sends `ThrowDamageRequest` while an entity's spawn `DurabilityValue` is above
//! zero, and each hit subtracts the `WeaponDamage` configured for the attacker's weapon family.

pub const DEFAULT_DURABILITY: i32 = 100;
pub const DEFAULT_HIT_DAMAGE: i32 = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeaponKind {
    GreatSword,
    Dagger,
    Pistol,
    Pugilism,
    Ring,
    Unknown,
}

pub fn weapon_kind_from_role_weapon_type(weapon_type: i32) -> WeaponKind {
    match weapon_type {
        1 => WeaponKind::GreatSword,
        2 => WeaponKind::Dagger,
        3 => WeaponKind::Pistol,
        4 => WeaponKind::Pugilism,
        5 => WeaponKind::Ring,
        _ => WeaponKind::Unknown,
    }
}

pub fn initial_durability(config_durability: Option<i32>, saved_durability: i64) -> i32 {
    if saved_durability > 0
        && let Ok(saved) = i32::try_from(saved_durability)
    {
        return saved;
    }
    let configured = config_durability.unwrap_or(0);
    if configured > 0 {
        configured
    } else {
        DEFAULT_DURABILITY
    }
}

pub fn hit_damage(
    weapon_damage: Option<&sonoro_gamesv_data::tables::entity_components::destructible_item::WeaponDamageConfig>,
    kind: WeaponKind,
) -> i32 {
    let Some(cfg) = weapon_damage else {
        return DEFAULT_HIT_DAMAGE;
    };
    let for_weapon = match kind {
        WeaponKind::GreatSword => cfg.GreatSword,
        WeaponKind::Dagger => cfg.Dagger,
        WeaponKind::Pistol => cfg.Pistol,
        WeaponKind::Pugilism => cfg.Pugilism,
        WeaponKind::Ring => cfg.Ring,
        WeaponKind::Unknown => None,
    };
    let dmg = for_weapon.or(cfg.DefaultValue).unwrap_or(DEFAULT_HIT_DAMAGE);
    if dmg > 0 { dmg } else { DEFAULT_HIT_DAMAGE }
}

pub fn hit_damage_with_skill(
    weapon_damage: Option<&sonoro_gamesv_data::tables::entity_components::destructible_item::WeaponDamageConfig>,
    skill_damage: Option<&sonoro_gamesv_data::tables::entity_components::destructible_item::SkillDamageConfig>,
    kind: WeaponKind,
    damage_type: Option<i32>,
    calculate_id: i64,
) -> i32 {
    if calculate_id > 0
        && let Some(sd) = skill_damage
    {
        let picked = match damage_type {
            None | Some(6) => sd.ExploreVersion.or(sd.DefaultValue),
            Some(0) => sd.NormalAttack.or(sd.NormalSkill).or(sd.DefaultValue),
            Some(4) => sd.AccumulatorAttack.or(sd.FightVersion).or(sd.DefaultValue),
            Some(1 | 5) => sd.SuperSkill.or(sd.FightVersion).or(sd.DefaultValue),
            Some(7) => sd.QteAttack.or(sd.DefaultValue),
            Some(_) => sd.FightVersion.or(sd.ExploreVersion).or(sd.DefaultValue),
        };
        if let Some(dmg) = picked
            && dmg > 0
        {
            return dmg;
        }
    }
    if weapon_damage.is_none()
        && let Some(sd) = skill_damage
        && let Some(dmg) = sd.ExploreVersion.or(sd.DefaultValue)
        && dmg > 0
    {
        return dmg;
    }
    hit_damage(weapon_damage, kind)
}

pub fn after_hit(current: i32, damage: i32) -> i32 {
    (current - damage).max(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sonoro_gamesv_data::tables::entity_components::destructible_item::WeaponDamageConfig;

    fn ore_weapon_damage() -> WeaponDamageConfig {
        WeaponDamageConfig {
            DefaultValue: Some(100),
            GreatSword: Some(150),
            Dagger: Some(100),
            Pugilism: Some(75),
            Pistol: Some(60),
            Ring: Some(50),
        }
    }

    #[test]
    fn initial_durability_uses_saved_or_config_or_default() {
        assert_eq!(initial_durability(Some(300), 0), 300);
        assert_eq!(initial_durability(Some(300), 100), 100);
        assert_eq!(initial_durability(None, 0), DEFAULT_DURABILITY);
        assert_eq!(initial_durability(Some(0), 0), DEFAULT_DURABILITY);
    }

    #[test]
    fn hit_damage_uses_weapon_family_and_fallbacks() {
        let ore = ore_weapon_damage();
        assert_eq!(hit_damage(Some(&ore), weapon_kind_from_role_weapon_type(1)), 150);
        assert_eq!(hit_damage(Some(&ore), weapon_kind_from_role_weapon_type(2)), 100);
        assert_eq!(hit_damage(Some(&ore), weapon_kind_from_role_weapon_type(3)), 60);
        assert_eq!(hit_damage(Some(&ore), weapon_kind_from_role_weapon_type(4)), 75);
        assert_eq!(hit_damage(Some(&ore), weapon_kind_from_role_weapon_type(5)), 50);

        let only_default = WeaponDamageConfig {
            DefaultValue: Some(40),
            GreatSword: Some(80),
            ..Default::default()
        };
        assert_eq!(hit_damage(Some(&only_default), WeaponKind::Pistol), 40);
        assert_eq!(hit_damage(Some(&only_default), WeaponKind::Unknown), 40);
        assert_eq!(hit_damage(None, WeaponKind::Dagger), DEFAULT_HIT_DAMAGE);
        assert_eq!(after_hit(100, 100), 0);
        assert_eq!(after_hit(1, 100), 0);
    }
}
