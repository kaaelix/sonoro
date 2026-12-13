use std::collections::BTreeSet;

use sonoro_gamesv_data::Assets;
use sonoro_gamesv_data::tables::achievement::Achievement;
use sonoro_gamesv_data::tables::achievement_group::AchievementGroup;
use sonoro_gamesv_fs::progress_info::{AchievementRecord, ProgressInfo};
use sonoro_gamesv_fs::role_info::RoleInfo;
use sonoro_proto::pb::{
    AchievementCountChangeNotify, AchievementEntry, AchievementGroupEntry,
    AchievementGroupProgressNotify, AchievementListProgressNotify, AchievementProgress,
    AchievementProgressNotify,
};

use crate::component::player::{PlayerEchoComponent, PlayerRoleComponent};
use crate::helpers::{client_compat, energy};
use crate::sink::PushSink;

pub fn is_main_trophy_group(grp: &AchievementGroup) -> bool {
    grp.Enable && (1..=4).contains(&grp.Category)
}

pub fn resolve_achievement_drop_id(assets: &Assets, cfg: &Achievement) -> i32 {
    if cfg.OverrideDropId > 0 {
        cfg.OverrideDropId
    } else {
        assets
            .tables
            .achievement_star_level
            .get_data_by_id(&cfg.Level)
            .map_or(0, |star| star.DropId)
    }
}

pub fn fallback_astrite_for_level(level: i32) -> i32 {
    match level {
        1 => 5,
        2 => 10,
        3 => 20,
        l => l.clamp(1, 3) * 5,
    }
}

pub fn entry_to_pb(rec: &AchievementRecord) -> AchievementEntry {
    AchievementEntry {
        Id: rec.id,
        FinishTime: rec.finish_time,
        IsReceive: rec.received,
        Progress: Some(AchievementProgress {
            CurProgress: rec.cur_progress,
            TotalProgress: rec.total_progress,
        }),
    }
}

pub fn now_u32() -> u32 {
    energy::now_seconds().clamp(1, i64::from(u32::MAX)) as u32
}

pub fn compute_totals(assets: &Assets, progress: &ProgressInfo, pre_4_0: bool) -> (i32, i32) {
    let mut finish_count = 0i32;
    let mut star_count = 0i32;
    for rec in &progress.achievement.entries {
        if rec.finish_time == 0 {
            continue;
        }
        if pre_4_0 && client_compat::is_v4_only_achievement(rec.id) {
            continue;
        }
        let Some(cfg) = assets.tables.achievement.get_data_by_id(&rec.id) else {
            continue;
        };
        let Some(grp) = assets.tables.achievement_group.get_data_by_id(&cfg.GroupId) else {
            continue;
        };
        if !is_main_trophy_group(&grp) {
            continue;
        }
        finish_count += 1;
        star_count += cfg.Level.clamp(1, 3);
    }
    (finish_count, star_count)
}

pub fn group_completion_time(
    assets: &Assets,
    progress: &ProgressInfo,
    group_id: i32,
    pre_4_0: bool,
) -> Option<u32> {
    let grp = assets.tables.achievement_group.get_data_by_id(&group_id)?;
    if !grp.Enable {
        return None;
    }
    let mut has_any = false;
    let mut max_finish_time = 0u32;
    for ach in &assets.tables.achievement.items {
        if ach.GroupId != group_id {
            continue;
        }
        if pre_4_0 && client_compat::is_v4_only_achievement(ach.Id) {
            continue;
        }
        has_any = true;
        let Some(rec) = progress
            .achievement
            .entries
            .iter()
            .find(|r| r.id == ach.Id && r.finish_time > 0)
        else {
            return None;
        };
        max_finish_time = max_finish_time.max(rec.finish_time);
    }
    has_any.then(|| max_finish_time.max(1))
}

pub fn unlock_achievement_and_notify<S: PushSink + ?Sized>(
    assets: &Assets,
    progress: &mut ProgressInfo,
    sink: &mut S,
    player_id: i32,
    ach_id: i32,
    finish_ts: u32,
) -> bool {
    let Some(cfg) = assets.tables.achievement.get_data_by_id(&ach_id) else {
        return false;
    };
    let pre_4_0 = client_compat::is_player_pre_4_0(player_id);
    if pre_4_0 && client_compat::is_v4_only_achievement(ach_id) {
        return false;
    }
    if progress
        .achievement
        .entries
        .iter()
        .any(|r| r.id == ach_id && r.finish_time > 0)
    {
        return false;
    }
    let rec = progress.finish_achievement(ach_id, finish_ts);
    let entry_pb = entry_to_pb(rec);
    sink.push(
        AchievementProgressNotify::MSG_ID,
        &AchievementProgressNotify {
            AchievementEntry: Some(entry_pb),
        },
    );
    if let Some(grp_time) = group_completion_time(assets, progress, cfg.GroupId, pre_4_0) {
        let received = progress.achievement.claimed_groups.contains(&cfg.GroupId);
        sink.push(
            AchievementGroupProgressNotify::MSG_ID,
            &AchievementGroupProgressNotify {
                AchievementGroupEntry: Some(AchievementGroupEntry {
                    Id: cfg.GroupId,
                    FinishTime: grp_time,
                    IsReceive: received,
                }),
            },
        );
    }
    let (finish_count, star_count) = compute_totals(assets, progress, pre_4_0);
    sink.push(
        AchievementCountChangeNotify::MSG_ID,
        &AchievementCountChangeNotify {
            StarCount: star_count,
            FinishCount: finish_count,
        },
    );
    true
}

#[derive(Debug, Default, Clone)]
pub struct AchievementSyncResult {
    pub dirty: bool,
    pub changed_entries: Vec<AchievementEntry>,
    pub completed_groups: Vec<AchievementGroupEntry>,
}

fn role_all_skills_maxed(assets: &Assets, role_id: i32, role: &RoleInfo) -> bool {
    let Some(role_cfg) = assets.tables.resolve_base_role_info(role_id) else {
        return false;
    };
    let mut upgradeable_count = 0i32;
    for skill in &assets.tables.skill.items {
        if skill.SkillGroupId == role_cfg.SkillId && skill.MaxSkillLevel > 1 {
            upgradeable_count += 1;
            let cur_lv = role
                .skills
                .iter()
                .find(|entry| entry.0 == skill.Id)
                .map_or(0, |entry| entry.1);
            if cur_lv < skill.MaxSkillLevel {
                return false;
            }
        }
    }
    upgradeable_count >= 5
}

fn hazard_zone_all_crests(assets: &Assets, progress: &ProgressInfo) -> bool {
    let season = progress.challenge.tower_season;
    let mut has_floor = false;
    for cfg in &assets.tables.tower_config.items {
        if cfg.Difficulty == 3 && (cfg.Season == 0 || cfg.Season == season) {
            has_floor = true;
            if !progress
                .challenge
                .tower_floors
                .iter()
                .any(|fl| fl.config_id == cfg.Id && fl.star >= 3)
            {
                return false;
            }
        }
    }
    has_floor
}

pub fn sync_player_achievements(
    assets: &Assets,
    progress: &mut ProgressInfo,
    role_comp: &PlayerRoleComponent,
    echo_comp: &PlayerEchoComponent,
    player_id: i32,
    finish_ts: u32,
) -> AchievementSyncResult {
    let pre_4_0 = client_compat::is_player_pre_4_0(player_id);

    // Verified official trophy milestones:
    // - 400206 ("Ace Trainer"): Upgrade a 5-Star Echo to max level (Lv 25)
    // - 400111 ("Hero of Justice"): Resonator Ascension reaches Rank 6
    // - 400115 ("The Fragile Me is Already Dead"): Upgrade all skills of any Resonator to max level
    // - 300505 ("Ghost of Dark Forest: Observer"): Obtain all Crests in Tower of Adversity: Hazard Zone
    let has_ace_trainer = echo_comp.echo_map.iter().any(|(&incr_id, echo)| {
        incr_id < sonoro_gamesv_fs::special_item_incr::TRIAL_INCR_MIN
            && echo.level >= 25
            && assets
                .tables
                .phantom_item
                .get_data_by_id(&echo.id)
                .is_some_and(|p| p.QualityId >= 5)
    });
    let has_hero_of_justice = role_comp
        .role_map
        .iter()
        .any(|(&role_id, role)| !role_comp.is_trial_role(role_id) && role.breakthrough >= 6);
    let has_max_skills_role = role_comp
        .role_map
        .iter()
        .any(|(&role_id, role)| {
            !role_comp.is_trial_role(role_id) && role_all_skills_maxed(assets, role_id, role)
        });
    let has_hazard_crests = hazard_zone_all_crests(assets, progress);

    let checks = [
        (400_206, has_ace_trainer),
        (400_111, has_hero_of_justice),
        (400_115, has_max_skills_role),
        (300_505, has_hazard_crests),
    ];

    let mut result = AchievementSyncResult::default();
    let mut candidate_groups = BTreeSet::new();

    for (ach_id, unlocked) in checks {
        if !unlocked || (pre_4_0 && client_compat::is_v4_only_achievement(ach_id)) {
            continue;
        }
        let Some(cfg) = assets.tables.achievement.get_data_by_id(&ach_id) else {
            continue;
        };
        if progress
            .achievement
            .entries
            .iter()
            .any(|r| r.id == ach_id && r.finish_time > 0)
        {
            continue;
        }
        let rec = progress.finish_achievement(ach_id, finish_ts);
        result.changed_entries.push(entry_to_pb(rec));
        result.dirty = true;
        candidate_groups.insert(cfg.GroupId);
    }

    for group_id in candidate_groups {
        if let Some(grp_time) = group_completion_time(assets, progress, group_id, pre_4_0) {
            result.completed_groups.push(AchievementGroupEntry {
                Id: group_id,
                FinishTime: grp_time,
                IsReceive: progress.achievement.claimed_groups.contains(&group_id),
            });
        }
    }

    result
}

pub fn push_sync_notifications<S: PushSink + ?Sized>(
    assets: &Assets,
    progress: &ProgressInfo,
    sink: &mut S,
    player_id: i32,
    res: &AchievementSyncResult,
) {
    if res.changed_entries.is_empty() && res.completed_groups.is_empty() {
        return;
    }
    if !res.changed_entries.is_empty() {
        sink.push(
            AchievementListProgressNotify::MSG_ID,
            &AchievementListProgressNotify {
                AchievementEntryList: res.changed_entries.clone(),
            },
        );
    }
    for grp in &res.completed_groups {
        sink.push(
            AchievementGroupProgressNotify::MSG_ID,
            &AchievementGroupProgressNotify {
                AchievementGroupEntry: Some(grp.clone()),
            },
        );
    }
    let pre_4_0 = client_compat::is_player_pre_4_0(player_id);
    let (finish_count, star_count) = compute_totals(assets, progress, pre_4_0);
    sink.push(
        AchievementCountChangeNotify::MSG_ID,
        &AchievementCountChangeNotify {
            StarCount: star_count,
            FinishCount: finish_count,
        },
    );
}
