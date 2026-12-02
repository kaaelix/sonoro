use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

static PLAYER_PRE_4_0: OnceLock<RwLock<HashMap<i32, bool>>> = OnceLock::new();

fn compat_map() -> &'static RwLock<HashMap<i32, bool>> {
    PLAYER_PRE_4_0.get_or_init(|| RwLock::new(HashMap::new()))
}

/// Parses the major client version (e.g. `3.8.0` -> `Some(true)`, `4.0.0` -> `Some(false)`).
pub fn parse_is_pre_4_0(app_version: &[u8], resource_version: &[u8]) -> Option<bool> {
    let raw = if !app_version.is_empty() {
        app_version
    } else if !resource_version.is_empty() {
        resource_version
    } else {
        return None;
    };
    let s = std::str::from_utf8(raw).ok()?.trim();
    if s.is_empty() {
        return None;
    }
    let first = s.split('.').next()?.trim();
    let major: u32 = first.parse().ok()?;
    Some(major < 4)
}

pub fn set_player_pre_4_0(player_id: i32, pre_4_0: bool) {
    if player_id <= 0 {
        return;
    }
    if let Ok(mut guard) = compat_map().write() {
        guard.insert(player_id, pre_4_0);
    }
}

pub fn clear_player_compat(player_id: i32) {
    if let Ok(mut guard) = compat_map().write() {
        guard.remove(&player_id);
    }
}

/// Returns true only when the player was recorded as connecting with a `< 4.0` client.
pub fn is_player_pre_4_0(player_id: i32) -> bool {
    if player_id <= 0 {
        return false;
    }
    compat_map()
        .read()
        .ok()
        .and_then(|guard| guard.get(&player_id).copied())
        .unwrap_or(false)
}

pub fn is_v4_only_activity(id: i32) -> bool {
    matches!(
        id,
        100700047
            | 100700048
            | 101000013
            | 101200011
            | 101300028
            | 102700008
            | 103400017
            | 104600006
            | 106900010
            | 112100001
            | 112200001
            | 112300001
    )
}

pub fn is_v4_only_achievement(id: i32) -> bool {
    matches!(
        id,
        200381
            | 200382
            | 200801..=200813
            | 200901..=200913
            | 201701..=201705
            | 301119
            | 301120
            | 400325..=400330
    )
}

pub fn is_v4_only_background_card(id: i32) -> bool {
    matches!(id, 80061014 | 80061015 | 80065033 | 80065034 | 80069024)
}

pub fn is_v4_only_player_head(id: i32) -> bool {
    matches!(id, 82000021 | 82000022 | 82000023 | 82001213 | 82001513)
}

pub fn is_v4_only_player_title(id: i32) -> bool {
    matches!(id, 100075 | 100076 | 110011..=110014)
}

pub fn is_v4_only_calabash_monster(monster_id: i32) -> bool {
    matches!(
        monster_id,
        6000226..=6000246 | 6000252 | 6010197 | 6010234 | 6010236
    )
}

pub fn is_v4_only_pay_gift(id: i32) -> bool {
    matches!(
        id,
        103103034 | 103103063..=103103068 | 103103080..=103103083 | 107100109
    )
}

pub fn is_v4_only_slash_tower(id: i32) -> bool {
    matches!(id, 157..=162)
}

pub fn is_v4_only_data_layer(id: i32) -> bool {
    matches!(id, 750110..=750158 | 850130)
}

pub fn is_v4_only_monster_detection(id: i32) -> bool {
    matches!(
        id,
        310001050
            | 310001060
            | 310001070
            | 310001080
            | 310001090
            | 310001100
            | 310001110
            | 310001120
            | 310001130
            | 310001140
            | 320000720
            | 320000730
            | 320000740
            | 320000750
            | 320000760
            | 320000770
            | 320000780
            | 320000790
            | 320000800
            | 320000810
            | 340000340
            | 340000350
            | 340000360
    )
}

pub fn is_v4_only_dungeon_detection(id: i32) -> bool {
    matches!(id, 20010560 | 20010701..=20010708)
}

pub fn is_v4_only_silent_area_detection(id: i32) -> bool {
    id == 30020025
}

pub fn is_v4_only_quest(id: i32) -> bool {
    matches!(
        id,
        24700003
            | 119000001
            | 158700005
            | 181000000
            | 237700000
            | 244750001
            | 298750001
            | 298750002
            | 298750003
            | 298750005
            | 298750006
            | 456700000
    )
}

pub fn is_v4_only_level_play(id: i32) -> bool {
    matches!(
        id,
        21750000
            | 39700003
            | 108000000..=108000004
            | 108000007..=108000010
            | 121700002
            | 121700003
            | 158700002
            | 177750002..=177750007
            | 181000000
            | 181700030..=181700035
            | 239851442
            | 244750019
            | 244750020
            | 246750000
            | 251700013
            | 258700000
            | 267000000
            | 267700000
            | 285700000
            | 298750002
            | 316700033
            | 316750067..=316750074
            | 316750083
            | 316750084
            | 316750086..=316750089
            | 316750091
    )
}

pub fn is_v4_only_map8_area(area_id: i32) -> bool {
    matches!(
        area_id,
        4000 | 4001
            | 46045
            | 4001001..=4001007
            | 4001101..=4001119
            | 4001201..=4001230
            | 4001301
            | 4001401..=4001423
    )
}

pub fn is_v4_only_map8_entity(area_id: i32, blueprint_type: &str) -> bool {
    is_v4_only_map8_area(area_id) || blueprint_type.contains("B4_0")
}

pub fn is_v4_only_gacha(id: i32) -> bool {
    matches!(id, 100087..=100093 | 200087..=200092)
}

pub fn is_v4_only_role(id: i32) -> bool {
    matches!(id, 1213 | 1513 | 5066 | 5071..=5073 | 5301 | 7101)
}

pub fn is_v4_only_weapon(id: i32) -> bool {
    matches!(id, 21010114 | 21030086 | 21050126)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pre_4_0_versions_accurately() {
        assert_eq!(parse_is_pre_4_0(b"3.8.0", b""), Some(true));
        assert_eq!(parse_is_pre_4_0(b"", b"3.8.15"), Some(true));
        assert_eq!(parse_is_pre_4_0(b"4.0.0", b"4.0.1"), Some(false));
        assert_eq!(parse_is_pre_4_0(b"", b""), None);
        assert_eq!(parse_is_pre_4_0(b"invalid", b""), None);
    }

    #[test]
    fn tracks_per_player_pre_4_0_flag() {
        let pid = 999_111_001;
        clear_player_compat(pid);
        assert!(!is_player_pre_4_0(pid));
        set_player_pre_4_0(pid, true);
        assert!(is_player_pre_4_0(pid));
        set_player_pre_4_0(pid, false);
        assert!(!is_player_pre_4_0(pid));
        clear_player_compat(pid);
        assert!(!is_player_pre_4_0(pid));
    }

    #[test]
    fn v4_only_predicates_match_known_ids() {
        assert!(is_v4_only_activity(112100001));
        assert!(is_v4_only_activity(100700047));
        assert!(!is_v4_only_activity(109500001));

        assert!(is_v4_only_achievement(200801));
        assert!(!is_v4_only_achievement(100101));

        assert!(is_v4_only_background_card(80061014));
        assert!(is_v4_only_player_head(82000021));
        assert!(is_v4_only_player_title(100075));
        assert!(is_v4_only_calabash_monster(6000226));
        assert!(is_v4_only_pay_gift(103103034));
        assert!(is_v4_only_pay_gift(103103063));
        assert!(is_v4_only_pay_gift(103103080));
        assert!(is_v4_only_pay_gift(107100109));
        assert!(!is_v4_only_pay_gift(103103090));
        assert!(!is_v4_only_pay_gift(107100108));
        assert!(is_v4_only_slash_tower(157));
        assert!(is_v4_only_data_layer(750110));
        assert!(is_v4_only_monster_detection(310001050));
        assert!(is_v4_only_dungeon_detection(20010701));
        assert!(is_v4_only_silent_area_detection(30020025));
        assert!(is_v4_only_quest(244750001));
        assert!(is_v4_only_level_play(244750020));
        assert!(is_v4_only_map8_entity(4001001, "NPC_A"));
        assert!(is_v4_only_map8_entity(1, "SceneObj_B4_0_Prop"));
        assert!(!is_v4_only_map8_entity(1, "SceneObj_Common"));
        assert!(is_v4_only_gacha(100087));
        assert!(is_v4_only_gacha(200092));
        assert!(!is_v4_only_gacha(100086));
        assert!(is_v4_only_role(1213));
        assert!(is_v4_only_role(5072));
        assert!(!is_v4_only_role(1312));
        assert!(is_v4_only_weapon(21010114));
        assert!(is_v4_only_weapon(21050126));
        assert!(!is_v4_only_weapon(21020107));
    }
}
