use std::collections::HashSet;
use std::io;

use sonoro_common::fs::FileSystem;
use sonoro_gamesv_data::Assets;
use sonoro_gamesv_fs::echo_info;
use sonoro_gamesv_fs::progress_info::ProgressInfo;
use sonoro_gamesv_fs::role_info::RoleInfo;
use sonoro_gamesv_fs::special_item_incr::{self, TRIAL_INCR_MIN};
use sonoro_gamesv_fs::weapon_item::WeaponItem;
use sonoro_proto::enums::{EAttributeType, PlayerAttrKey, PlayerAttrType};
use sonoro_proto::pb::{
    AttributeChangedNotify, CalabashMsgNotify, CombatCommon, CombatNotifyData,
    CombatNotifyDataMessageOneof, CombatReceiveData, CombatReceiveDataMessageOneof,
    CombatReceivePackNotify, CookingInfo, CookingInfoUpdateNotify, FormationAttr,
    FormationAttrNotify, MapUnlockFieldNotify, OneSynthesisInfo, PbGetRoleListNotify,
    PhantomItemUpdateNotify, PlayerAttr, PlayerAttrNotify, PlayerAttrValueOneof, RoleSkinAddNotify,
    SynthesisInfoUpdateNotify, SynthesisLevelInfo, SynthesisLevelUpdateNotify,
    TeleportUpdateNotify, WeaponItemAddNotify,
};
use sonoro_proto::wire::PbEnum;

use crate::commands::respond;
use crate::component::comp_util;
use crate::component::entity::EntityType;
use crate::component::player::{
    PlayerBasicComponent, PlayerCosmeticComponent, PlayerEchoComponent, PlayerInventoryComponent,
    PlayerMapComponent, PlayerProgressComponent, PlayerRoleComponent, PlayerWeaponComponent,
};
use crate::event_queue::EventQueue;
use crate::events::Event;
use crate::fsm::types::wake_reason;
use crate::helpers::quest_types::QuestContext;
use crate::helpers::reward::{self, RewardContext, RewardItem};
use crate::helpers::{
    achievement as ach_helper,
    attributes::{self, AttributeChangeType, AttributeValueType},
    buff as buff_helper, calabash, client_compat, energy,
    level_play::{self, LevelPlayContext},
    quest_actions, quest_engine, role as role_helper, role_attribute_sync, role_stats,
};
use crate::scene::Scene;
use crate::schedulers::{BuffTimerScheduler, DirtySaveQueue};
use crate::sink::PushSink;

pub const fn breach_for_level(lv: i32) -> i32 {
    if lv > 80 {
        6
    } else if lv > 70 {
        5
    } else if lv > 60 {
        4
    } else if lv > 50 {
        3
    } else if lv > 40 {
        2
    } else if lv > 20 {
        1
    } else {
        0
    }
}

fn push_all_owned_roles<S: PushSink + ?Sized>(
    sink: &mut S,
    assets: &Assets,
    basic_comp: &PlayerBasicComponent,
    role_comp: &mut PlayerRoleComponent,
    weapon_comp: &PlayerWeaponComponent,
    echo_comp: &PlayerEchoComponent,
) {
    let selected_main_role = role_helper::selected_main_role_id(
        assets,
        role_comp,
        basic_comp.info.attributes.sex,
        basic_comp.info.selected_main_role_id,
    );
    let mut role_list = Vec::with_capacity(role_comp.role_map.len());
    let role_entries: Vec<(i32, RoleInfo)> = role_comp
        .role_map
        .iter()
        .filter(|&(&rid, _)| (1000..=1999).contains(&rid))
        .filter(|&(&rid, _)| {
            selected_main_role
                .is_none_or(|selected| !role_helper::is_main_role(assets, rid) || rid == selected)
        })
        .map(|(&rid, info)| (rid, info.clone()))
        .collect();
    for (rid, role_info) in &role_entries {
        if let Ok(pb_role) = role_stats::to_client_role_info(
            assets,
            role_comp,
            *rid,
            role_info,
            weapon_comp,
            echo_comp,
        ) {
            role_list.push(pb_role);
        }
    }
    if !role_list.is_empty() {
        sink.push(
            PbGetRoleListNotify::MSG_ID,
            &PbGetRoleListNotify {
                RoleList: role_list,
            },
        );
    }
}


fn max_resonant_chain_index(assets: &Assets, group_id: i32) -> i32 {
    if group_id <= 0 {
        return 6;
    }
    let max_idx = assets
        .tables
        .resonant_chain
        .items
        .iter()
        .filter(|c| c.GroupId == group_id)
        .map(|c| c.GroupIndex)
        .max()
        .unwrap_or(0);
    if max_idx > 0 { max_idx } else { 6 }
}

fn max_skill_level_for_id(assets: &Assets, skill_id: i32) -> i32 {
    assets
        .tables
        .skill
        .get_data_by_id(&skill_id)
        .filter(|s| s.MaxSkillLevel > 0)
        .map_or(10, |s| s.MaxSkillLevel)
}

fn set_role_max_skills_and_chain(
    assets: &Assets,
    role_id: i32,
    role: &mut RoleInfo,
    chain_opt: Option<i32>,
) {
    let Some(rc) = assets.tables.resolve_base_role_info(role_id) else {
        return;
    };
    let max_chain = max_resonant_chain_index(assets, rc.ResonantChainGroupId);
    role.resonant_chain_group_index = chain_opt.map_or(max_chain, |c| c.clamp(0, max_chain));

    if role.skill_node_state.is_empty() {
        let _ = role.add_default_skills(assets, role_id);
    }
    for sn in &mut role.skill_node_state {
        sn.active = true;
    }

    let mut skill_pairs: Vec<(i32, i32)> = Vec::new();
    for node in &assets.tables.skill_tree.items {
        if node.NodeGroup != rc.SkillTreeGroupId || node.SkillId <= 0 {
            continue;
        }
        if !skill_pairs.iter().any(|&(id, _)| id == node.SkillId) {
            skill_pairs.push((node.SkillId, max_skill_level_for_id(assets, node.SkillId)));
        }
    }
    if !skill_pairs.is_empty() {
        role.skills = skill_pairs;
    } else {
        for s in &mut role.skills {
            s.1 = max_skill_level_for_id(assets, s.0);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn sync_role_on_scene_or_notify<S: PushSink + ?Sized>(
    events: &mut EventQueue,
    fs: &FileSystem,
    dirty_saves: &mut DirtySaveQueue,
    assets: &Assets,
    sink: &mut S,
    scene_opt: Option<&mut Scene>,
    role_comp: &mut PlayerRoleComponent,
    weapon_comp: &PlayerWeaponComponent,
    echo_comp: &PlayerEchoComponent,
    role_id: i32,
) -> io::Result<()> {
    let player_id = role_comp.player_id;
    events.enqueue(Event::RoleInfoModified { player_id, role_id });
    if let Some(scene) = scene_opt {
        role_attribute_sync::refresh_role_with_dirty(
            sink,
            fs,
            scene,
            assets,
            role_comp,
            weapon_comp,
            echo_comp,
            role_id,
            Some(dirty_saves),
        )
    } else {
        role_attribute_sync::push_role_info_notify(
            sink,
            assets,
            role_comp,
            weapon_comp,
            echo_comp,
            role_id,
        );
        Ok(())
    }
}

pub mod world_level {
    use super::*;

    pub const ALIAS: &str = "wl";
    pub const DESCRIPTION: &str = "sets SOL3 Phase / World Level (1..8).\nusage: world_level [1..8]";

    pub fn call<S: PushSink + ?Sized>(
        events: &mut EventQueue,
        _fs: &FileSystem,
        sink: &mut S,
        dirty_saves: &mut DirtySaveQueue,
        basic_comp: &mut PlayerBasicComponent,
        target_wl: i32,
    ) -> io::Result<()> {
        let player_id = basic_comp.player_id;
        let wl = target_wl.clamp(1, 8);
        basic_comp.info.attributes.origin_world_level = wl;
        basic_comp.info.attributes.cur_world_level = wl;
        dirty_saves.mark_basic_dirty();

        sink.push(
            PlayerAttrNotify::MSG_ID,
            &PlayerAttrNotify {
                Attributes: vec![
                    PlayerAttr {
                        Key: Some(PlayerAttrKey::OriginWorldLevel),
                        ValueType: Some(PlayerAttrType::Int32),
                        Value: Some(PlayerAttrValueOneof::Int32Value(wl)),
                    },
                    PlayerAttr {
                        Key: Some(PlayerAttrKey::CurWorldLevel),
                        ValueType: Some(PlayerAttrType::Int32),
                        Value: Some(PlayerAttrValueOneof::Int32Value(wl)),
                    },
                ],
            },
        );
        respond(events, player_id, format!("set SOL3 / World Level to {wl}"));
        Ok(())
    }
}

pub mod unlock_roles {
    use super::*;

    pub const ALIAS: &str = "uroles";
    pub const DESCRIPTION: &str =
        "unlocks all playable resonators or one role by id.\nusage: unlock_roles [all|role_id?]";

    #[allow(clippy::too_many_arguments)]
    pub fn call<S: PushSink + ?Sized>(
        events: &mut EventQueue,
        fs: &FileSystem,
        assets: &Assets,
        sink: &mut S,
        dirty_saves: &mut DirtySaveQueue,
        basic_comp: &mut PlayerBasicComponent,
        role_comp: &mut PlayerRoleComponent,
        weapon_comp: &mut PlayerWeaponComponent,
        echo_comp: &mut PlayerEchoComponent,
        target_opt: Option<&str>,
    ) -> io::Result<()> {
        let player_id = role_comp.player_id;
        let token = target_opt.unwrap_or("all");
        let mut added = 0usize;
        let mut starter_weapons = Vec::new();

        if !token.eq_ignore_ascii_case("all") {
            let Ok(raw_id) = token.parse::<i32>() else {
                respond(events, player_id, format!("invalid role_id: {token}"));
                return Ok(());
            };
            let rid = if raw_id >= 10_000_000 {
                raw_id - 10_000_000
            } else {
                raw_id
            };
            if client_compat::is_player_pre_4_0(player_id) && client_compat::is_v4_only_role(rid) {
                respond(
                    events,
                    player_id,
                    format!("role {rid} is unavailable on pre-4.0 client"),
                );
                return Ok(());
            }
            let Some(rc) = assets.tables.role_info.get_data_by_id(&rid) else {
                respond(events, player_id, format!("unknown role id: {rid}"));
                return Ok(());
            };
            if rc.IsTrial || rc.RoleType != 1 || !(1000..=1999).contains(&rid) {
                respond(
                    events,
                    player_id,
                    format!("role id {rid} is not a playable character"),
                );
                return Ok(());
            }
            role_comp.trial_roles.remove(&rid);
            if role_helper::is_main_role(assets, rid) {
                let target_main = role_helper::main_role_id_for_element(
                    assets,
                    basic_comp.info.attributes.sex,
                    rc.ElementId,
                )
                .unwrap_or(rid);
                let fallback_main = if basic_comp.info.attributes.sex == 0 {
                    1502
                } else {
                    1501
                };
                let src_main = role_helper::selected_main_role_id(
                    assets,
                    role_comp,
                    basic_comp.info.attributes.sex,
                    basic_comp.info.selected_main_role_id,
                )
                .unwrap_or(fallback_main);
                let _ = role_helper::transfer_main_role_state_with_dirty(
                    fs,
                    assets,
                    None,
                    basic_comp,
                    role_comp,
                    weapon_comp,
                    echo_comp,
                    src_main,
                    target_main,
                    Some(dirty_saves),
                )
                .map_err(io::Error::other)?;
                dirty_saves.mark_basic_dirty();
                added = 1;
            } else if let std::collections::btree_map::Entry::Vacant(entry) =
                role_comp.role_map.entry(rid)
            {
                let new_role = RoleInfo::create_default(assets, rid).map_err(io::Error::other)?;
                entry.insert(new_role);
                dirty_saves.mark_role_dirty(rid);
                added = 1;
            }
            if role_helper::ensure_role_weapon_with_dirty(
                fs,
                assets,
                role_comp,
                weapon_comp,
                rid,
                Some(dirty_saves),
            )
                .unwrap_or(false)
                && let Some(rinfo) = role_comp.role_map.get(&rid)
                && let Some(witem) = weapon_comp.weapon_map.get(&rinfo.weapon)
            {
                starter_weapons.push(witem.to_proto(rinfo.weapon));
            }
            if !starter_weapons.is_empty() {
                sink.push(
                    WeaponItemAddNotify::MSG_ID,
                    &WeaponItemAddNotify {
                        WeaponItemList: starter_weapons,
                        AddFromRole: true,
                        Reason: 1,
                    },
                );
            }
            push_all_owned_roles(sink, assets, basic_comp, role_comp, weapon_comp, echo_comp);
            respond(
                events,
                player_id,
                format!("unlocked role {rid} (new={added})"),
            );
            return Ok(());
        }

        let selected_main = role_helper::selected_main_role_id(
            assets,
            role_comp,
            basic_comp.info.attributes.sex,
            basic_comp.info.selected_main_role_id,
        );
        let pre_4_0 = client_compat::is_player_pre_4_0(player_id);
        for rc in &assets.tables.role_info.items {
            if !(1000..=1999).contains(&rc.Id)
                || rc.IsTrial
                || rc.RoleType != 1
                || (pre_4_0 && client_compat::is_v4_only_role(rc.Id))
            {
                continue;
            }
            if role_helper::is_main_role(assets, rc.Id) {
                if let Some(sel) = selected_main {
                    if rc.Id != sel {
                        continue;
                    }
                } else if !role_helper::is_main_role_for_gender(
                    assets,
                    basic_comp.info.attributes.sex,
                    rc.Id,
                ) {
                    continue;
                }
            }
            role_comp.trial_roles.remove(&rc.Id);
            if let std::collections::btree_map::Entry::Vacant(entry) =
                role_comp.role_map.entry(rc.Id)
            {
                let Ok(new_role) = RoleInfo::create_default(assets, rc.Id) else {
                    continue;
                };
                entry.insert(new_role);
                dirty_saves.mark_role_dirty(rc.Id);
                added += 1;
            }
            if role_helper::ensure_role_weapon_with_dirty(
                fs,
                assets,
                role_comp,
                weapon_comp,
                rc.Id,
                Some(dirty_saves),
            )
                .unwrap_or(false)
                && let Some(rinfo) = role_comp.role_map.get(&rc.Id)
                && let Some(witem) = weapon_comp.weapon_map.get(&rinfo.weapon)
            {
                starter_weapons.push(witem.to_proto(rinfo.weapon));
            }
        }
        if !starter_weapons.is_empty() {
            sink.push(
                WeaponItemAddNotify::MSG_ID,
                &WeaponItemAddNotify {
                    WeaponItemList: starter_weapons,
                    AddFromRole: true,
                    Reason: 1,
                },
            );
        }
        push_all_owned_roles(sink, assets, basic_comp, role_comp, weapon_comp, echo_comp);
        respond(
            events,
            player_id,
            format!(
                "unlocked {added} new resonator(s) (total owned={})",
                role_comp.role_map.len()
            ),
        );
        Ok(())
    }
}

pub mod role_max {
    use super::*;

    pub const ALIAS: &str = "rmax";
    pub const DESCRIPTION: &str = "maxes level, breakthrough, resonance chain S6, and skills.\nusage: role_max [current|team|all|role_id?] [level?]";

    #[allow(clippy::too_many_arguments)]
    pub fn call<S: PushSink + ?Sized>(
        events: &mut EventQueue,
        fs: &FileSystem,
        assets: &Assets,
        sink: &mut S,
        dirty_saves: &mut DirtySaveQueue,
        mut scene_opt: Option<&mut Scene>,
        role_comp: &mut PlayerRoleComponent,
        weapon_comp: &PlayerWeaponComponent,
        echo_comp: &PlayerEchoComponent,
        subject_opt: Option<&str>,
        lv_opt: Option<i32>,
    ) -> io::Result<()> {
        let player_id = role_comp.player_id;
        let subject = subject_opt.unwrap_or("team");
        let lv = lv_opt.unwrap_or(90).clamp(1, 90);
        let breach = breach_for_level(lv);
        let mut updated = 0usize;

        let target_ids: Vec<i32> = if subject.eq_ignore_ascii_case("all") {
            role_comp
                .role_map
                .keys()
                .copied()
                .filter(|rid| (1000..=1999).contains(rid))
                .collect()
        } else if subject.eq_ignore_ascii_case("current") {
            scene_opt
                .as_deref()
                .and_then(|sc| {
                    usize::try_from(sc.formation_info.cur_formation)
                        .ok()
                        .and_then(|idx| sc.formation_info.formations.get(idx))
                })
                .filter(|f| f.cur_role > 0)
                .map(|f| vec![f.cur_role])
                .unwrap_or_default()
        } else if subject.eq_ignore_ascii_case("team") {
            scene_opt
                .as_deref()
                .and_then(|sc| {
                    usize::try_from(sc.formation_info.cur_formation)
                        .ok()
                        .and_then(|idx| sc.formation_info.formations.get(idx))
                })
                .map(|f| f.roles.iter().flatten().map(|r| r.role_id).collect())
                .unwrap_or_default()
        } else if let Ok(parsed) = subject.parse::<i32>() {
            vec![if parsed >= 10_000_000 {
                parsed - 10_000_000
            } else {
                parsed
            }]
        } else {
            Vec::new()
        };

        for rid in target_ids {
            let Some(role) = role_comp.role_map.get_mut(&rid) else {
                continue;
            };
            role.level = lv;
            role.breakthrough = breach;
            role.exp = 0;
            set_role_max_skills_and_chain(assets, rid, role, None);
            let _ = role.refresh_scaled_properties(assets, rid);
            dirty_saves.mark_role_dirty(rid);
            sync_role_on_scene_or_notify(
                events,
                fs,
                dirty_saves,
                assets,
                sink,
                scene_opt.as_deref_mut(),
                role_comp,
                weapon_comp,
                echo_comp,
                rid,
            )?;
            updated += 1;
        }

        if updated > 0 {
            events.enqueue(Event::UpdateFormations {
                player_id,
                formation_id: 0,
                role_ids: Vec::new(),
            });
        }
        respond(
            events,
            player_id,
            format!("maxxed {updated} resonator(s) to Lv.{lv} S6 + Max Skills"),
        );
        Ok(())
    }
}

pub mod role_chain {
    use super::*;

    pub const ALIAS: &str = "s";
    pub const DESCRIPTION: &str =
        "sets resonance chain rank (0..6).\nusage: role_chain [current|team|all|role_id] [0..6]";

    #[allow(clippy::too_many_arguments)]
    pub fn call<S: PushSink + ?Sized>(
        events: &mut EventQueue,
        fs: &FileSystem,
        assets: &Assets,
        sink: &mut S,
        dirty_saves: &mut DirtySaveQueue,
        mut scene_opt: Option<&mut Scene>,
        role_comp: &mut PlayerRoleComponent,
        weapon_comp: &PlayerWeaponComponent,
        echo_comp: &PlayerEchoComponent,
        subject: &str,
        rank: i32,
    ) -> io::Result<()> {
        let player_id = role_comp.player_id;
        let clamped = rank.clamp(0, 6);
        let mut updated = 0usize;

        let target_ids: Vec<i32> = if subject.eq_ignore_ascii_case("all") {
            role_comp
                .role_map
                .keys()
                .copied()
                .filter(|rid| (1000..=1999).contains(rid))
                .collect()
        } else if subject.eq_ignore_ascii_case("current") {
            scene_opt
                .as_deref()
                .and_then(|sc| {
                    usize::try_from(sc.formation_info.cur_formation)
                        .ok()
                        .and_then(|idx| sc.formation_info.formations.get(idx))
                })
                .map(|f| vec![f.cur_role])
                .unwrap_or_default()
        } else if subject.eq_ignore_ascii_case("team") {
            scene_opt
                .as_deref()
                .and_then(|sc| {
                    usize::try_from(sc.formation_info.cur_formation)
                        .ok()
                        .and_then(|idx| sc.formation_info.formations.get(idx))
                })
                .map(|f| f.roles.iter().flatten().map(|r| r.role_id).collect())
                .unwrap_or_default()
        } else if let Ok(parsed) = subject.parse::<i32>() {
            vec![if parsed >= 10_000_000 {
                parsed - 10_000_000
            } else {
                parsed
            }]
        } else {
            Vec::new()
        };

        for rid in target_ids {
            let Some(role) = role_comp.role_map.get_mut(&rid) else {
                continue;
            };
            role.resonant_chain_group_index = clamped;
            dirty_saves.mark_role_dirty(rid);
            sync_role_on_scene_or_notify(
                events,
                fs,
                dirty_saves,
                assets,
                sink,
                scene_opt.as_deref_mut(),
                role_comp,
                weapon_comp,
                echo_comp,
                rid,
            )?;
            updated += 1;
        }
        respond(
            events,
            player_id,
            format!("set Resonance Chain S{clamped} on {updated} role(s)"),
        );
        Ok(())
    }
}

pub mod weapon_max {
    use super::*;

    pub const ALIAS: &str = "wmax";
    pub const DESCRIPTION: &str =
        "maxes equipped or all weapons to Lv.90 R5.\nusage: weapon_max [equipped|current|all] [level?] [rank?]";

    #[allow(clippy::too_many_arguments)]
    pub fn call<S: PushSink + ?Sized>(
        events: &mut EventQueue,
        fs: &FileSystem,
        assets: &Assets,
        sink: &mut S,
        dirty_saves: &mut DirtySaveQueue,
        mut scene_opt: Option<&mut Scene>,
        role_comp: &mut PlayerRoleComponent,
        weapon_comp: &mut PlayerWeaponComponent,
        echo_comp: &PlayerEchoComponent,
        scope_opt: Option<&str>,
        lv_opt: Option<i32>,
        rank_opt: Option<i32>,
    ) -> io::Result<()> {
        let player_id = role_comp.player_id;
        let scope = scope_opt.unwrap_or("equipped");
        let lv = lv_opt.unwrap_or(90).clamp(1, 90);
        let rank = rank_opt.unwrap_or(5).clamp(1, 5);
        let breach = breach_for_level(lv);

        let cur_weapon_incr = scene_opt
            .as_deref()
            .and_then(|sc| {
                usize::try_from(sc.formation_info.cur_formation)
                    .ok()
                    .and_then(|idx| sc.formation_info.formations.get(idx))
            })
            .and_then(|f| role_comp.role_map.get(&f.cur_role))
            .map_or(0, |r| r.weapon);

        let mut updated_weapons = Vec::new();
        let mut touched_roles = Vec::new();
        for (&incr_id, w) in &mut weapon_comp.weapon_map {
            let matched = if scope.eq_ignore_ascii_case("all") {
                true
            } else if scope.eq_ignore_ascii_case("current") {
                incr_id == cur_weapon_incr
            } else {
                w.role_id.is_some()
            };
            if !matched {
                continue;
            }
            let max_reson = assets
                .tables
                .weapon_conf
                .get_data_by_id(&w.id)
                .filter(|c| c.ResonLevelLimit > 0)
                .map_or(5, |c| c.ResonLevelLimit);
            w.level = lv;
            w.breach = breach;
            w.exp = 0;
            w.reson_level = rank.min(max_reson);

            dirty_saves.mark_weapon_dirty(incr_id);
            events.enqueue(Event::WeaponInfoModified { player_id, incr_id });
            updated_weapons.push(w.to_proto(incr_id));
            if let Some(rid) = w.role_id {
                touched_roles.push(rid);
            }
        }

        let updated_count = updated_weapons.len();
        if !updated_weapons.is_empty() {
            sink.push(
                WeaponItemAddNotify::MSG_ID,
                &WeaponItemAddNotify {
                    WeaponItemList: updated_weapons,
                    AddFromRole: false,
                    Reason: 0,
                },
            );
        }
        for rid in touched_roles {
            sync_role_on_scene_or_notify(
                events,
                fs,
                dirty_saves,
                assets,
                sink,
                scene_opt.as_deref_mut(),
                role_comp,
                weapon_comp,
                echo_comp,
                rid,
            )?;
        }
        respond(
            events,
            player_id,
            format!("upgraded {updated_count} weapon(s) to Lv.{lv} R{rank}"),
        );
        Ok(())
    }
}

pub mod quest_pick {
    use super::*;

    pub const ALIAS: &str = "qpick";
    pub const DESCRIPTION: &str =
        "picks/starts and tracks a quest by ID.\nusage: quest_pick [quest_id] [force?]";

    pub fn call<S: PushSink + ?Sized>(
        qctx: &mut QuestContext<'_, S>,
        quest_id: i32,
        force_opt: Option<bool>,
    ) -> io::Result<()> {
        let player_id = qctx.basic_comp.player_id;
        let ok = quest_engine::gm_pick_quest(qctx, quest_id, force_opt.unwrap_or(false))?;
        if !ok {
            respond(qctx.events, player_id, format!("unknown quest id {quest_id}"));
            return Ok(());
        }
        respond(
            qctx.events,
            player_id,
            format!("picked and tracked quest {quest_id}"),
        );
        Ok(())
    }
}

pub mod quest_step {
    use super::*;

    pub const ALIAS: &str = "qstep";
    pub const DESCRIPTION: &str =
        "skips the active objective node of current/target quest.\nusage: quest_step [quest_id?]";

    pub fn call<S: PushSink + ?Sized>(
        qctx: &mut QuestContext<'_, S>,
        quest_id_opt: Option<i32>,
    ) -> io::Result<()> {
        let player_id = qctx.basic_comp.player_id;
        let qid = quest_engine::gm_skip_quest_node(qctx, quest_id_opt)?;
        if qid == 0 {
            respond(qctx.events, player_id, "no active quest node found to step");
            return Ok(());
        }
        respond(
            qctx.events,
            player_id,
            format!("skipped current step of quest {qid}"),
        );
        Ok(())
    }
}

pub mod quest_skip {
    use super::*;

    pub const ALIAS: &str = "qskip";
    pub const DESCRIPTION: &str =
        "skips/completes entire tracked or specified quest.\nusage: quest_skip [quest_id?]";

    pub fn call<S: PushSink + ?Sized>(
        qctx: &mut QuestContext<'_, S>,
        quest_id_opt: Option<i32>,
    ) -> io::Result<()> {
        let player_id = qctx.basic_comp.player_id;
        let qid = quest_engine::gm_skip_quest(qctx, quest_id_opt)?;
        if qid == 0 {
            respond(qctx.events, player_id, "no matching quest found to skip");
            return Ok(());
        }
        respond(
            qctx.events,
            player_id,
            format!("completed/skipped quest {qid}"),
        );
        Ok(())
    }
}

pub mod unlock_tp {
    use super::*;

    pub const ALIAS: &str = "tpall";
    pub const DESCRIPTION: &str =
        "unlocks all Resonance Beacons / Nexus teleporters and map fog.\nusage: unlock_tp";

    pub fn call<S: PushSink + ?Sized>(
        events: &mut EventQueue,
        _fs: &FileSystem,
        assets: &Assets,
        sink: &mut S,
        dirty_saves: &mut DirtySaveQueue,
        map_comp: &mut PlayerMapComponent,
    ) -> io::Result<()> {
        let player_id = map_comp.player_id;
        let pre_4_0 = client_compat::is_player_pre_4_0(player_id);
        let mut tp_added = 0usize;
        let mut fog_added = 0usize;

        for tp in &assets.tables.teleporter.items {
            if pre_4_0 && client_compat::is_v4_only_teleporter(tp.Id) {
                continue;
            }
            if map_comp.info.unlock_teleporter(tp.Id) {
                tp_added += 1;
            }
            if tp.FogId > 0 && map_comp.info.unlock_fog(tp.FogId) {
                fog_added += 1;
                sink.push(
                    MapUnlockFieldNotify::MSG_ID,
                    &MapUnlockFieldNotify { FieldId: tp.FogId },
                );
            }
        }
        for fog in &assets.tables.map_fog.items {
            if fog.Fog > 0 && map_comp.info.unlock_fog(fog.Fog) {
                fog_added += 1;
                sink.push(
                    MapUnlockFieldNotify::MSG_ID,
                    &MapUnlockFieldNotify { FieldId: fog.Fog },
                );
            }
        }
        if tp_added > 0 || fog_added > 0 {
            dirty_saves.mark_map_dirty();
        }
        let tp_ids = map_comp.info.unlocked_teleporters.clone();
        let total = tp_ids.len();
        sink.push(
            TeleportUpdateNotify::MSG_ID,
            &TeleportUpdateNotify { Ids: tp_ids },
        );
        respond(
            events,
            player_id,
            format!("unlocked +{tp_added} teleporters (+{fog_added} map fog zones, total={total})"),
        );
        Ok(())
    }
}

pub mod unlock_func {
    use super::*;

    pub const ALIAS: &str = "funcall";
    pub const DESCRIPTION: &str =
        "unlocks all system menus/functions (Convene, Events, Tower, Co-op, Synthesis).\nusage: unlock_func";

    pub fn call<S: PushSink + ?Sized>(qctx: &mut QuestContext<'_, S>) -> io::Result<()> {
        let player_id = qctx.basic_comp.player_id;
        let pre_4_0 = client_compat::is_player_pre_4_0(player_id);
        let mut added = 0usize;
        for fc in &qctx.assets.tables.function_condition.items {
            if fc.FunctionId <= 0
                || !fc.IsOn
                || (pre_4_0 && client_compat::is_v4_only_function_condition(fc.FunctionId))
            {
                continue;
            }
            if qctx.quest_comp.info.unlock_system(fc.FunctionId) {
                added += 1;
            }
        }
        quest_actions::push_func_open(qctx);
        qctx.save_quest_dirty()?;
        let total = qctx.quest_comp.info.unlocked_systems.len();
        respond(
            qctx.events,
            player_id,
            format!("unlocked +{added} functions (total={total})"),
        );
        Ok(())
    }
}

pub mod money {
    use super::*;

    pub const ALIAS: &str = "cash";
    pub const DESCRIPTION: &str =
        "grants Astrite, Shell Credit, Lunite, Tides, and Waveplates.\nusage: money";

    #[allow(clippy::too_many_arguments)]
    pub fn call<S: PushSink + ?Sized>(
        events: &mut EventQueue,
        fs: &FileSystem,
        assets: &Assets,
        sink: &mut S,
        basic_comp: &mut PlayerBasicComponent,
        inventory_comp: &mut PlayerInventoryComponent,
        weapon_comp: &mut PlayerWeaponComponent,
        echo_comp: &mut PlayerEchoComponent,
    ) -> io::Result<()> {
        let player_id = basic_comp.player_id;
        const ITEMS: &[RewardItem] = &[
            RewardItem {
                item_id: 3,
                count: 160_000,
            },
            RewardItem {
                item_id: 2,
                count: 10_000_000,
            },
            RewardItem {
                item_id: 4,
                count: 64_800,
            },
            RewardItem {
                item_id: 50002,
                count: 500,
            },
            RewardItem {
                item_id: 50005,
                count: 500,
            },
            RewardItem {
                item_id: 50001,
                count: 500,
            },
            RewardItem {
                item_id: 50013,
                count: 5000,
            },
            RewardItem {
                item_id: 5,
                count: 1000,
            },
        ];
        let mut rctx = RewardContext {
            fs,
            assets,
            sink,
            basic_comp,
            inventory_comp,
            weapon_comp,
            echo_comp,
            progress_comp: None,
            quest_comp: None,
            map_comp: None,
            role_comp: None,
            guide_comp: None,
            dirty_saves: None,
        };
        let _ = reward::grant_items(&mut rctx, 0, true, ITEMS, 1)?;
        respond(
            events,
            player_id,
            "Granted currencies: +160k Astrite, +10M Shell Credit, +64.8k Lunite, +500 Tides, +1000 Waveplates",
        );
        Ok(())
    }
}

pub mod time_set {
    use super::*;

    pub const ALIAS: &str = "time";
    pub const DESCRIPTION: &str =
        "sets in-game clock hour and minute.\nusage: time_set [0..23] [0..59?]";

    pub fn call<S: PushSink + ?Sized>(
        qctx: &mut QuestContext<'_, S>,
        hour: i32,
        minute_opt: Option<i32>,
    ) -> io::Result<()> {
        let player_id = qctx.basic_comp.player_id;
        let h = hour.rem_euclid(24);
        let m = minute_opt.unwrap_or(0).rem_euclid(60);
        quest_engine::set_scene_time(qctx, h, m, true)?;
        qctx.save_quest_dirty()?;
        respond(
            qctx.events,
            player_id,
            format!("set in-game time to {h:02}:{m:02}"),
        );
        Ok(())
    }
}

pub mod repair_account {
    use super::*;

    pub const ALIAS: &str = "repair";
    pub const DESCRIPTION: &str = "repairs broken quest unlocks, orphaned trial roles/locks, Rover & RoleInfo weapons.\nusage: repair_account";

    pub fn call<S: PushSink + ?Sized>(qctx: &mut QuestContext<'_, S>) -> io::Result<()> {
        let player_id = qctx.basic_comp.player_id;
        let rep = quest_engine::reconcile_account_state(qctx, true)?;
        if let Some(role_comp) = qctx.role_comp.as_deref_mut() {
            role_helper::push_role_metadata_notifies(qctx.sink, qctx.assets, qctx.basic_comp, role_comp);
            push_all_owned_roles(
                qctx.sink,
                qctx.assets,
                qctx.basic_comp,
                role_comp,
                qctx.weapon_comp,
                qctx.echo_comp,
            );
        }
        respond(
            qctx.events,
            player_id,
            format!(
                "repaired account: quests={}, systems=+{}, trials_cleared={}, locks_cleared={}, leaked_roles_removed={}, roles_fixed={}, weapons_fixed={}",
                rep.repaired_quests,
                rep.unlocked_systems,
                rep.removed_trial_roles,
                rep.unlocked_locks,
                rep.role_summary.removed_leaks,
                rep.role_summary.fixed_roles,
                rep.role_summary.fixed_weapons,
            ),
        );
        Ok(())
    }
}

pub mod switch_rover {
    use super::*;

    pub const ALIAS: &str = "rover";
    pub const DESCRIPTION: &str =
        "switches Rover element safely (spectro|havoc|aero|electro).\nusage: switch_rover [spectro|havoc|aero|electro]";

    #[allow(clippy::too_many_arguments)]
    pub fn call<S: PushSink + ?Sized>(
        events: &mut EventQueue,
        fs: &FileSystem,
        assets: &Assets,
        sink: &mut S,
        scene_opt: Option<&mut Scene>,
        basic_comp: &mut PlayerBasicComponent,
        role_comp: &mut PlayerRoleComponent,
        weapon_comp: &mut PlayerWeaponComponent,
        echo_comp: &mut PlayerEchoComponent,
        element_arg: &str,
    ) -> io::Result<()> {
        call_with_dirty(
            events,
            fs,
            assets,
            sink,
            None,
            scene_opt,
            basic_comp,
            role_comp,
            weapon_comp,
            echo_comp,
            element_arg,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn call_with_dirty<S: PushSink + ?Sized>(
        events: &mut EventQueue,
        fs: &FileSystem,
        assets: &Assets,
        sink: &mut S,
        mut dirty_saves: Option<&mut DirtySaveQueue>,
        mut scene_opt: Option<&mut Scene>,
        basic_comp: &mut PlayerBasicComponent,
        role_comp: &mut PlayerRoleComponent,
        weapon_comp: &mut PlayerWeaponComponent,
        echo_comp: &mut PlayerEchoComponent,
        element_arg: &str,
    ) -> io::Result<()> {
        let player_id = basic_comp.player_id;
        let elem_id = if element_arg.eq_ignore_ascii_case("spectro")
            || element_arg == "1501"
            || element_arg == "1502"
        {
            5
        } else if element_arg.eq_ignore_ascii_case("havoc")
            || element_arg == "1604"
            || element_arg == "1605"
        {
            6
        } else if element_arg.eq_ignore_ascii_case("aero")
            || element_arg == "1406"
            || element_arg == "1408"
        {
            4
        } else if element_arg.eq_ignore_ascii_case("electro")
            || element_arg == "1309"
            || element_arg == "1310"
        {
            3
        } else {
            respond(
                events,
                player_id,
                format!("unknown Rover element '{element_arg}' (use spectro|havoc|aero|electro)"),
            );
            return Ok(());
        };

        let gender = if basic_comp.info.attributes.sex == 0 {
            0
        } else {
            1
        };
        let Some(target_id) = role_helper::main_role_id_for_element(assets, gender, elem_id) else {
            respond(
                events,
                player_id,
                format!("Rover element {elem_id} not found for gender {gender}"),
            );
            return Ok(());
        };
        let default_main = if gender == 0 { 1502 } else { 1501 };
        let source_id = role_helper::selected_main_role_id(
            assets,
            role_comp,
            gender,
            basic_comp.info.selected_main_role_id,
        )
        .unwrap_or(default_main);

        let res = role_helper::transfer_main_role_state_with_dirty(
            fs,
            assets,
            scene_opt.as_deref_mut(),
            basic_comp,
            role_comp,
            weapon_comp,
            echo_comp,
            source_id,
            target_id,
            dirty_saves.as_deref_mut(),
        )
        .map_err(io::Error::other)?;

        if let Some(ds) = dirty_saves {
            if res.basic_changed {
                ds.mark_basic_dirty();
            }
            if res.formation_changed && scene_opt.is_some() {
                ds.mark_scene_persistent_dirty();
            }
        } else {
            if res.basic_changed {
                role_helper::save_basic_info(fs, basic_comp)?;
            }
            if res.formation_changed
                && let Some(sc) = scene_opt.as_deref()
            {
                let _ = sc.save_persistent(fs);
            }
        }

        role_helper::push_role_metadata_notifies(sink, assets, basic_comp, role_comp);
        push_all_owned_roles(sink, assets, basic_comp, role_comp, weapon_comp, echo_comp);
        respond(
            events,
            player_id,
            format!("switched Rover from {source_id} to {target_id} ({element_arg})"),
        );
        Ok(())
    }
}

pub mod achievement_cmd {
    use super::*;

    pub const ALIAS: &str = "ach";
    pub const DESCRIPTION: &str =
        "syncs or unlocks trophies.\nusage: achievement [sync|unlock <id>|group <group_id>]";

    #[allow(clippy::too_many_arguments)]
    pub fn call<S: PushSink + ?Sized>(
        events: &mut EventQueue,
        _fs: &FileSystem,
        assets: &Assets,
        sink: &mut S,
        dirty_saves: &mut DirtySaveQueue,
        player_id: i32,
        role_comp: &PlayerRoleComponent,
        echo_comp: &PlayerEchoComponent,
        progress_comp: &mut PlayerProgressComponent,
        action: Option<&str>,
        id_opt: Option<i32>,
    ) -> io::Result<()> {
        let now_ts = ach_helper::now_u32();
        match action {
            None | Some("sync") => {
                let res = ach_helper::sync_player_achievements(
                    assets,
                    &mut progress_comp.info,
                    role_comp,
                    echo_comp,
                    player_id,
                    now_ts,
                );
                let count = res.changed_entries.len();
                if res.dirty {
                    dirty_saves.mark_progress_dirty();
                    ach_helper::push_sync_notifications(
                        assets,
                        &progress_comp.info,
                        sink,
                        player_id,
                        &res,
                    );
                }
                respond(events, player_id, format!("synced +{count} trophies"));
            }
            Some("unlock") => {
                let Some(ach_id) = id_opt.filter(|&v| v > 0) else {
                    respond(events, player_id, "usage: achievement unlock <achievement_id>");
                    return Ok(());
                };
                if assets.tables.achievement.get_data_by_id(&ach_id).is_none() {
                    respond(events, player_id, format!("unknown achievement {ach_id}"));
                    return Ok(());
                }
                let unlocked = ach_helper::unlock_achievement_and_notify(
                    assets,
                    &mut progress_comp.info,
                    sink,
                    player_id,
                    ach_id,
                    now_ts,
                );
                if unlocked {
                    dirty_saves.mark_progress_dirty();
                    respond(events, player_id, format!("unlocked achievement {ach_id}"));
                } else {
                    respond(
                        events,
                        player_id,
                        format!("achievement {ach_id} already unlocked or filtered"),
                    );
                }
            }
            Some("group") => {
                let Some(group_id) = id_opt.filter(|&v| v > 0) else {
                    respond(events, player_id, "usage: achievement group <group_id>");
                    return Ok(());
                };
                if assets
                    .tables
                    .achievement_group
                    .get_data_by_id(&group_id)
                    .is_none()
                {
                    respond(events, player_id, format!("unknown achievement group {group_id}"));
                    return Ok(());
                }
                let pre_4_0 = client_compat::is_player_pre_4_0(player_id);
                let ids: Vec<i32> = assets
                    .tables
                    .achievement
                    .items
                    .iter()
                    .filter(|a| {
                        a.GroupId == group_id
                            && !(pre_4_0 && client_compat::is_v4_only_achievement(a.Id))
                    })
                    .map(|a| a.Id)
                    .collect();
                let mut res = ach_helper::AchievementSyncResult::default();
                for ach_id in ids {
                    if !progress_comp
                        .info
                        .achievement
                        .entries
                        .iter()
                        .any(|r| r.id == ach_id && r.finish_time > 0)
                    {
                        let rec = progress_comp.info.finish_achievement(ach_id, now_ts);
                        res.changed_entries.push(ach_helper::entry_to_pb(rec));
                        res.dirty = true;
                    }
                }
                if let Some(grp_time) = ach_helper::group_completion_time(
                    assets,
                    &progress_comp.info,
                    group_id,
                    pre_4_0,
                ) {
                    res.completed_groups.push(
                        sonoro_proto::pb::AchievementGroupEntry {
                            Id: group_id,
                            FinishTime: grp_time,
                            IsReceive: progress_comp
                                .info
                                .achievement
                                .claimed_groups
                                .contains(&group_id),
                        },
                    );
                }
                let unlocked = res.changed_entries.len();
                if res.dirty {
                    dirty_saves.mark_progress_dirty();
                    ach_helper::push_sync_notifications(
                        assets,
                        &progress_comp.info,
                        sink,
                        player_id,
                        &res,
                    );
                }
                respond(
                    events,
                    player_id,
                    format!("unlocked +{unlocked} achievements in group {group_id}"),
                );
            }
            Some("all") => {
                let pre_4_0 = client_compat::is_player_pre_4_0(player_id);
                let ids: Vec<i32> = assets
                    .tables
                    .achievement
                    .items
                    .iter()
                    .filter(|a| !(pre_4_0 && client_compat::is_v4_only_achievement(a.Id)))
                    .map(|a| a.Id)
                    .collect();
                let mut unlocked_cnt = 0usize;
                for ach_id in ids {
                    if ach_helper::unlock_achievement_and_notify(
                        assets,
                        &mut progress_comp.info,
                        sink,
                        player_id,
                        ach_id,
                        now_ts,
                    ) {
                        unlocked_cnt += 1;
                    }
                }
                if unlocked_cnt > 0 {
                    dirty_saves.mark_progress_dirty();
                }
                respond(
                    events,
                    player_id,
                    format!("unlocked +{unlocked_cnt} achievement(s)"),
                );
            }
            Some(other) => {
                respond(
                    events,
                    player_id,
                    format!("unknown subcommand '{other}' (use sync|unlock|group|all)"),
                );
            }
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn sync_all_scene_roles<S: PushSink + ?Sized>(
    events: &mut EventQueue,
    fs: &FileSystem,
    dirty_saves: &mut DirtySaveQueue,
    assets: &Assets,
    sink: &mut S,
    scene: &mut Scene,
    role_comp: &mut PlayerRoleComponent,
    weapon_comp: &PlayerWeaponComponent,
    echo_comp: &PlayerEchoComponent,
) -> io::Result<usize> {
    let player_id = scene.player_id;
    let mut role_ids = Vec::new();
    for ent in &scene.entities {
        if ent.player_id == Some(player_id)
            && ent.config.entity_type == EntityType::Player
            && (1000..=1999).contains(&ent.config.config_id)
            && !role_ids.contains(&ent.config.config_id)
        {
            role_ids.push(ent.config.config_id);
        }
    }
    let count = role_ids.len();
    for rid in role_ids {
        sync_role_on_scene_or_notify(
            events,
            fs,
            dirty_saves,
            assets,
            sink,
            Some(scene),
            role_comp,
            weapon_comp,
            echo_comp,
            rid,
        )?;
    }
    Ok(count)
}

pub mod god_mode {
    use super::*;

    pub const ALIAS: &str = "god";
    pub const DESCRIPTION: &str =
        "toggles player invincibility (god mode).\nusage: god_mode [on|off|true|false?]";

    pub fn call(events: &mut EventQueue, scene: &mut Scene, on_opt: Option<bool>) -> io::Result<()> {
        let next = on_opt.unwrap_or(!scene.cheat_god_mode);
        scene.cheat_god_mode = next;
        let state_str = if next { "ON" } else { "OFF" };
        respond(events, scene.player_id, format!("god_mode {state_str}"));
        Ok(())
    }
}

pub mod one_hit_kill {
    use super::*;

    pub const ALIAS: &str = "ohk";
    pub const DESCRIPTION: &str =
        "toggles one-hit kill on enemies.\nusage: one_hit_kill [on|off|true|false?]";

    pub fn call(events: &mut EventQueue, scene: &mut Scene, on_opt: Option<bool>) -> io::Result<()> {
        let next = on_opt.unwrap_or(!scene.cheat_one_hit_kill);
        scene.cheat_one_hit_kill = next;
        let state_str = if next { "ON" } else { "OFF" };
        respond(events, scene.player_id, format!("one_hit_kill {state_str}"));
        Ok(())
    }
}

pub mod damage_mult {
    use super::*;

    pub const ALIAS: &str = "dmg";
    pub const DESCRIPTION: &str =
        "sets player damage multiplier (1..=100).\nusage: damage_mult [mult?]";

    pub fn call(
        events: &mut EventQueue,
        scene: &mut Scene,
        mult_opt: Option<i32>,
    ) -> io::Result<()> {
        let next = mult_opt
            .unwrap_or(if scene.cheat_damage_mult > 1 { 1 } else { 10 })
            .clamp(1, 100);
        scene.cheat_damage_mult = next;
        respond(
            events,
            scene.player_id,
            format!("damage_mult set to {next}x"),
        );
        Ok(())
    }
}

pub mod reset_cd {
    use super::*;

    #[allow(clippy::too_many_arguments)]
    pub fn call<S: PushSink + ?Sized>(
        events: &mut EventQueue,
        fs: &FileSystem,
        assets: &Assets,
        sink: &mut S,
        dirty_saves: &mut DirtySaveQueue,
        scene: &mut Scene,
        role_comp: &mut PlayerRoleComponent,
        weapon_comp: &PlayerWeaponComponent,
        echo_comp: &PlayerEchoComponent,
    ) -> io::Result<()> {
        let _ = crate::commands::js_patches::reset_cd::call(events, sink, scene.player_id);
        sync_all_scene_roles(
            events,
            fs,
            dirty_saves,
            assets,
            sink,
            scene,
            role_comp,
            weapon_comp,
            echo_comp,
        )?;
        Ok(())
    }
}

pub mod no_cd {
    use super::*;

    pub const ALIAS: &str = "nocd";
    pub const DESCRIPTION: &str =
        "toggles 0s native skill & liberation cooldown (works in 3.8).\nusage: no_cd [on|off?]";

    #[allow(clippy::too_many_arguments)]
    pub fn call<S: PushSink + ?Sized>(
        events: &mut EventQueue,
        fs: &FileSystem,
        assets: &Assets,
        sink: &mut S,
        dirty_saves: &mut DirtySaveQueue,
        scene: &mut Scene,
        role_comp: &mut PlayerRoleComponent,
        weapon_comp: &PlayerWeaponComponent,
        echo_comp: &PlayerEchoComponent,
        on_opt: Option<bool>,
    ) -> io::Result<()> {
        let next = on_opt.unwrap_or(!scene.cheat_no_cd);
        scene.cheat_no_cd = next;
        sync_all_scene_roles(
            events,
            fs,
            dirty_saves,
            assets,
            sink,
            scene,
            role_comp,
            weapon_comp,
            echo_comp,
        )?;
        let state_str = if next { "ON" } else { "OFF" };
        respond(events, scene.player_id, format!("no_cd {state_str}"));
        Ok(())
    }
}

pub mod inf_stamina {
    use super::*;

    pub const ALIAS: &str = "stamina";
    pub const DESCRIPTION: &str =
        "toggles infinite dodge/sprint/swim/gliding stamina.\nusage: inf_stamina [on|off?]";

    #[allow(clippy::too_many_arguments)]
    pub fn call<S: PushSink + ?Sized>(
        events: &mut EventQueue,
        fs: &FileSystem,
        assets: &Assets,
        sink: &mut S,
        dirty_saves: &mut DirtySaveQueue,
        scene: &mut Scene,
        role_comp: &mut PlayerRoleComponent,
        weapon_comp: &PlayerWeaponComponent,
        echo_comp: &PlayerEchoComponent,
        on_opt: Option<bool>,
    ) -> io::Result<()> {
        let next = on_opt.unwrap_or(!scene.cheat_inf_stamina);
        scene.cheat_inf_stamina = next;
        sync_all_scene_roles(
            events,
            fs,
            dirty_saves,
            assets,
            sink,
            scene,
            role_comp,
            weapon_comp,
            echo_comp,
        )?;
        let attrs = if next {
            vec![
                FormationAttr {
                    AttrId: 1,
                    Ratio: 10_000,
                    BaseMaxValue: 100_000,
                    MaxValue: 100_000,
                    CurrentValue: 100_000,
                },
                FormationAttr {
                    AttrId: 14,
                    Ratio: 10_000,
                    BaseMaxValue: 100_000,
                    MaxValue: 100_000,
                    CurrentValue: 100_000,
                },
                FormationAttr {
                    AttrId: 17,
                    Ratio: 10_000,
                    BaseMaxValue: 100_000,
                    MaxValue: 100_000,
                    CurrentValue: 100_000,
                },
            ]
        } else {
            vec![
                FormationAttr {
                    AttrId: 1,
                    Ratio: 10_000,
                    BaseMaxValue: 14_000,
                    MaxValue: 14_000,
                    CurrentValue: 2_400,
                },
                FormationAttr {
                    AttrId: 14,
                    Ratio: 10_000,
                    BaseMaxValue: 10_000,
                    MaxValue: 10_000,
                    CurrentValue: 2_000,
                },
                FormationAttr {
                    AttrId: 17,
                    Ratio: 10_000,
                    BaseMaxValue: 10_000,
                    MaxValue: 10_000,
                    CurrentValue: 2_000,
                },
            ]
        };
        sink.push(
            FormationAttrNotify::MSG_ID,
            &FormationAttrNotify {
                Duration: crate::scene::now_millis(),
                FormationAttrs: attrs,
            },
        );
        let state_str = if next { "ON" } else { "OFF" };
        respond(events, scene.player_id, format!("inf_stamina {state_str}"));
        Ok(())
    }
}

pub mod full_energy {
    use super::*;

    pub const ALIAS: &str = "energy";
    pub const DESCRIPTION: &str =
        "fills Resonance Energy, Forte/Concerto gauges, and stamina for active team.\nusage: full_energy";

    pub fn call<S: PushSink + ?Sized>(
        events: &mut EventQueue,
        _fs: &FileSystem,
        sink: &mut S,
        dirty_saves: &mut DirtySaveQueue,
        scene: &mut Scene,
    ) -> io::Result<()> {
        let player_id = scene.player_id;
        let pairs = [
            (EAttributeType::Energy, EAttributeType::EnergyMax),
            (EAttributeType::SpecialEnergy1, EAttributeType::SpecialEnergy1Max),
            (EAttributeType::SpecialEnergy2, EAttributeType::SpecialEnergy2Max),
            (EAttributeType::SpecialEnergy3, EAttributeType::SpecialEnergy3Max),
            (EAttributeType::SpecialEnergy4, EAttributeType::SpecialEnergy4Max),
            (EAttributeType::SpecialEnergy5, EAttributeType::SpecialEnergy5Max),
            (EAttributeType::ElementEnergy, EAttributeType::ElementEnergyMax),
            (EAttributeType::Strength, EAttributeType::StrengthMax),
        ];
        let mut pack = Vec::new();
        let mut touched = 0usize;
        for entity in &mut scene.entities {
            if entity.player_id != Some(player_id)
                || entity.config.entity_type != EntityType::Player
            {
                continue;
            }
            let Some(attr_comp) = entity.attribute.as_mut() else {
                continue;
            };
            let mut changed_attrs = Vec::new();
            for &(cur_t, max_t) in &pairs {
                let max_val = attributes::get_attr_value(attr_comp, max_t);
                if max_val <= 0 {
                    continue;
                }
                let idx = cur_t.to_i32() as usize;
                if idx >= attr_comp.attributes.len() {
                    continue;
                }
                let _ = attributes::change_attr(
                    attr_comp,
                    cur_t,
                    AttributeChangeType::Override,
                    AttributeValueType::Current,
                    max_val,
                );
                changed_attrs.push(attributes::gameplay_attribute_data(
                    cur_t,
                    attr_comp.attributes[idx],
                ));
            }
            if !changed_attrs.is_empty() {
                dirty_saves.mark_entity_dirty(entity.net_id);
                pack.push(CombatReceiveData {
                    Message: Some(CombatReceiveDataMessageOneof::CombatNotifyData(
                        CombatNotifyData {
                            CombatCommon: Some(CombatCommon {
                                EntityId: entity.net_id,
                                ..Default::default()
                            }),
                            Message: Some(CombatNotifyDataMessageOneof::AttributeChangedNotify(
                                AttributeChangedNotify {
                                    Attributes: changed_attrs,
                                },
                            )),
                        },
                    )),
                });
                touched += 1;
            }
        }
        if !pack.is_empty() {
            sink.push(CombatReceivePackNotify::MSG_ID, &CombatReceivePackNotify { Data: pack });
        }
        respond(
            events,
            player_id,
            format!("filled Resonance & Forte energy for {touched} role entity(ies)"),
        );
        Ok(())
    }
}

pub mod speed_mult {
    use super::*;

    pub const ALIAS: &str = "speed";
    pub const DESCRIPTION: &str =
        "sets movement speed percentage (50..=500, default toggle 100/200).\nusage: speed_mult [pct?]";

    #[allow(clippy::too_many_arguments)]
    pub fn call<S: PushSink + ?Sized>(
        events: &mut EventQueue,
        fs: &FileSystem,
        assets: &Assets,
        sink: &mut S,
        dirty_saves: &mut DirtySaveQueue,
        scene: &mut Scene,
        role_comp: &mut PlayerRoleComponent,
        weapon_comp: &PlayerWeaponComponent,
        echo_comp: &PlayerEchoComponent,
        pct_opt: Option<i32>,
    ) -> io::Result<()> {
        let next = match pct_opt {
            Some(v) if v > 0 && v <= 5 => (v * 100).clamp(50, 500),
            Some(v) => v.clamp(50, 500),
            None => {
                if scene.cheat_speed_mult == 100 {
                    200
                } else {
                    100
                }
            }
        };
        scene.cheat_speed_mult = next;
        sync_all_scene_roles(
            events,
            fs,
            dirty_saves,
            assets,
            sink,
            scene,
            role_comp,
            weapon_comp,
            echo_comp,
        )?;
        respond(
            events,
            scene.player_id,
            format!("speed_mult set to {next}%"),
        );
        Ok(())
    }
}

pub mod atk_speed {
    use super::*;

    pub const ALIAS: &str = "aspeed";
    pub const DESCRIPTION: &str =
        "sets attack/cast speed percentage (50..=200, default toggle 100/200).\nusage: atk_speed [pct?]";

    #[allow(clippy::too_many_arguments)]
    pub fn call<S: PushSink + ?Sized>(
        events: &mut EventQueue,
        fs: &FileSystem,
        assets: &Assets,
        sink: &mut S,
        dirty_saves: &mut DirtySaveQueue,
        scene: &mut Scene,
        role_comp: &mut PlayerRoleComponent,
        weapon_comp: &PlayerWeaponComponent,
        echo_comp: &PlayerEchoComponent,
        pct_opt: Option<i32>,
    ) -> io::Result<()> {
        let next = match pct_opt {
            Some(2) => 200,
            Some(v) => v.clamp(50, 200),
            None => {
                if scene.cheat_atk_speed == 100 {
                    200
                } else {
                    100
                }
            }
        };
        scene.cheat_atk_speed = next;
        sync_all_scene_roles(
            events,
            fs,
            dirty_saves,
            assets,
            sink,
            scene,
            role_comp,
            weapon_comp,
            echo_comp,
        )?;
        respond(events, scene.player_id, format!("atk_speed set to {next}%"));
        Ok(())
    }
}

pub mod stat_boost {
    use super::*;

    pub const ALIAS: &str = "boost";
    pub const DESCRIPTION: &str =
        "sets team combat stat overdrive (0=OFF, 1=Strong, 2=Extreme).\nusage: stat_boost [0|1|2?]";

    #[allow(clippy::too_many_arguments)]
    pub fn call<S: PushSink + ?Sized>(
        events: &mut EventQueue,
        fs: &FileSystem,
        assets: &Assets,
        sink: &mut S,
        dirty_saves: &mut DirtySaveQueue,
        scene: &mut Scene,
        role_comp: &mut PlayerRoleComponent,
        weapon_comp: &PlayerWeaponComponent,
        echo_comp: &PlayerEchoComponent,
        tier_opt: Option<i32>,
    ) -> io::Result<()> {
        let next = tier_opt
            .unwrap_or(if scene.cheat_stat_boost > 0 { 0 } else { 1 })
            .clamp(0, 2) as u8;
        scene.cheat_stat_boost = next;
        sync_all_scene_roles(
            events,
            fs,
            dirty_saves,
            assets,
            sink,
            scene,
            role_comp,
            weapon_comp,
            echo_comp,
        )?;
        let label = match next {
            0 => "OFF",
            1 => "Strong (+10k ATK, 100% CR, 350% CD, 300% ER)",
            _ => "Extreme (+50k ATK, 100% CR, 500% CD, 300% ER)",
        };
        respond(events, scene.player_id, format!("stat_boost {label}"));
        Ok(())
    }
}

pub mod kill_all {
    use super::*;

    pub const ALIAS: &str = "ka";
    pub const DESCRIPTION: &str =
        "kills all living monsters in the current scene.\nusage: kill_all";

    pub fn call<S: PushSink + ?Sized>(
        qctx: &mut QuestContext<'_, S>,
        buff_timers: &mut BuffTimerScheduler,
    ) -> io::Result<()> {
        let player_id = qctx.basic_comp.player_id;
        let now_ms = crate::scene::now_millis();
        let targets: Vec<(i64, i32)> = {
            let Some(scene) = qctx.scene.as_deref() else {
                respond(qctx.events, player_id, "no active scene");
                return Ok(());
            };
            scene
                .entities
                .iter()
                .filter(|ent| {
                    ent.config.entity_type == EntityType::Monster
                        && !ent.dead_notified
                        && ent
                            .attribute
                            .as_ref()
                            .is_some_and(|a| attributes::get_attr_value(a, EAttributeType::Life) > 0)
                })
                .map(|ent| (ent.net_id, ent.config.config_id))
                .collect()
        };
        if targets.is_empty() {
            respond(qctx.events, player_id, "kill_all: no living monsters on scene");
            return Ok(());
        }

        let mut combat_pack = Vec::new();
        {
            let Some(scene) = qctx.scene.as_deref_mut() else {
                return Ok(());
            };
            for &(eid, _) in &targets {
                if let Some(ent) = scene.entity_mut(eid)
                    && let Some(attr_comp) = ent.attribute.as_mut()
                {
                    let life_idx = EAttributeType::Life.to_i32() as usize;
                    if life_idx < attr_comp.attributes.len() {
                        let _ = attributes::change_attr(
                            attr_comp,
                            EAttributeType::Life,
                            AttributeChangeType::Override,
                            AttributeValueType::Current,
                            0,
                        );
                        combat_pack.push(CombatReceiveData {
                            Message: Some(CombatReceiveDataMessageOneof::CombatNotifyData(
                                CombatNotifyData {
                                    CombatCommon: Some(CombatCommon {
                                        EntityId: eid,
                                        ..Default::default()
                                    }),
                                    Message: Some(
                                        CombatNotifyDataMessageOneof::AttributeChangedNotify(
                                            AttributeChangedNotify {
                                                Attributes: vec![
                                                    attributes::gameplay_attribute_data(
                                                        EAttributeType::Life,
                                                        attr_comp.attributes[life_idx],
                                                    ),
                                                ],
                                            },
                                        ),
                                    ),
                                },
                            )),
                        });
                    }
                }
                let removed = buff_helper::handle_entity_death(
                    &mut combat_pack,
                    scene,
                    qctx.assets,
                    eid,
                );
                for h in removed {
                    buff_timers.cancel_handle(eid, h);
                }
                scene.queue_killed_monster_removal_at(eid, now_ms + 800);
                scene.mark_fsm_dirty(eid, wake_reason::ATTRIBUTE);
            }
        }

        if !combat_pack.is_empty() {
            qctx.sink.push(
                CombatReceivePackNotify::MSG_ID,
                &CombatReceivePackNotify { Data: combat_pack },
            );
        }

        for &(eid, cfg_id) in &targets {
            let _ = quest_engine::events::on_entity_killed(qctx, eid, Some(cfg_id));
            if let Some(mut lp_ctx) = LevelPlayContext::from_quest_ctx(qctx) {
                let _ =
                    level_play::on_entity_killed_with_conditions(&mut lp_ctx, eid, Some(cfg_id));
            }
        }

        respond(
            qctx.events,
            player_id,
            format!("killed {} monster(s)", targets.len()),
        );
        Ok(())
    }
}

pub mod refill_energy {
    use super::*;

    pub const ALIAS: &str = "wp";
    pub const DESCRIPTION: &str =
        "sets Waveplates (default max 2400).\nusage: refill_energy [amount?]";

    pub fn call<S: PushSink + ?Sized>(
        events: &mut EventQueue,
        _fs: &FileSystem,
        sink: &mut S,
        dirty_saves: &mut DirtySaveQueue,
        basic_comp: &mut PlayerBasicComponent,
        amount_opt: Option<i32>,
    ) -> io::Result<()> {
        let now_sec = energy::now_seconds();
        let target = amount_opt
            .unwrap_or(energy::WAVEPLATE_HARD_CAP)
            .clamp(0, energy::WAVEPLATE_HARD_CAP);
        basic_comp.info.energy_count = target;
        basic_comp.info.last_renew_energy_time = now_sec;
        basic_comp.info.last_store_energy_time = now_sec;
        dirty_saves.mark_basic_dirty();
        energy::push_energy_notify(sink, basic_comp);
        respond(
            events,
            basic_comp.player_id,
            format!("Waveplates set to {target}"),
        );
        Ok(())
    }
}

pub mod calabash_max {
    use super::*;

    pub const ALIAS: &str = "databank";
    pub const DESCRIPTION: &str =
        "discovers all Echo entries at 5-star to max Data Bank.\nusage: calabash_max";

    pub fn call<S: PushSink + ?Sized>(
        events: &mut EventQueue,
        _fs: &FileSystem,
        assets: &Assets,
        sink: &mut S,
        dirty_saves: &mut DirtySaveQueue,
        basic_comp: &mut PlayerBasicComponent,
        echo_comp: &mut PlayerEchoComponent,
    ) -> io::Result<()> {
        let player_id = basic_comp.player_id;
        let pre_4_0 = client_compat::is_player_pre_4_0(player_id);
        let monster_ids: Vec<i32> = assets
            .tables
            .calabash_develop_reward
            .items
            .iter()
            .filter(|r| {
                r.IsShow && !(pre_4_0 && client_compat::is_v4_only_calabash_monster(r.MonsterId))
            })
            .map(|r| r.MonsterId)
            .collect();
        let mut unlocked = 0usize;
        for monster_id in monster_ids {
            let out = calabash::record_echo_discovery(assets, echo_comp, monster_id, 5);
            if out.changed {
                unlocked += 1;
            }
        }
        dirty_saves.mark_echo_calabash_dirty();
        sink.push(
            CalabashMsgNotify::MSG_ID,
            &calabash::build_msg_notify(assets, basic_comp, echo_comp),
        );
        let db_lv = calabash::current_level(assets, basic_comp, echo_comp);
        respond(
            events,
            player_id,
            format!("Data Bank updated (+{unlocked} 5* Echo records, Level {db_lv})"),
        );
        Ok(())
    }
}

pub mod unlock_skins {
    use super::*;

    pub const ALIAS: &str = "skins";
    pub const DESCRIPTION: &str =
        "unlocks all Resonator outfits, glider skins, and weapon skins.\nusage: unlock_skins";

    pub fn call<S: PushSink + ?Sized>(
        events: &mut EventQueue,
        _fs: &FileSystem,
        assets: &Assets,
        sink: &mut S,
        dirty_saves: &mut DirtySaveQueue,
        player_id: i32,
        cosmetic_comp: &mut PlayerCosmeticComponent,
    ) -> io::Result<()> {
        let pre_4_0 = client_compat::is_player_pre_4_0(player_id);
        let mut added_roles = Vec::new();
        let mut total_added = 0usize;

        for row in &assets.tables.role_skin.items {
            if pre_4_0 && client_compat::is_v4_only_role_skin(row.Id) {
                continue;
            }
            if !cosmetic_comp.info.role_skins.contains(&row.Id) {
                cosmetic_comp.info.role_skins.push(row.Id);
                added_roles.push(row.Id);
                total_added += 1;
            }
        }
        for row in &assets.tables.fly_skin_config.items {
            if !cosmetic_comp.info.fly_skins.contains(&row.Id) {
                cosmetic_comp.info.fly_skins.push(row.Id);
                total_added += 1;
            }
        }
        for row in &assets.tables.weapon_skin.items {
            if !cosmetic_comp.info.weapon_skins.contains(&row.Id) {
                cosmetic_comp.info.weapon_skins.push(row.Id);
                total_added += 1;
            }
        }

        if total_added > 0 {
            dirty_saves.mark_cosmetic_dirty();
        }
        if !added_roles.is_empty() {
            sink.push(
                RoleSkinAddNotify::MSG_ID,
                &RoleSkinAddNotify {
                    SkinIds: added_roles,
                },
            );
        }
        respond(
            events,
            player_id,
            format!("unlocked +{total_added} skin(s)"),
        );
        Ok(())
    }
}

pub mod unlock_recipes {
    use super::*;

    pub const ALIAS: &str = "recipes";
    pub const DESCRIPTION: &str =
        "unlocks all Synthesis, Cooking, and Forging recipes.\nusage: unlock_recipes";

    pub fn call<S: PushSink + ?Sized>(
        events: &mut EventQueue,
        _fs: &FileSystem,
        assets: &Assets,
        sink: &mut S,
        dirty_saves: &mut DirtySaveQueue,
        player_id: i32,
        progress_comp: &mut PlayerProgressComponent,
    ) -> io::Result<()> {
        let pre_4_0 = client_compat::is_player_pre_4_0(player_id);
        let craft = &mut progress_comp.info.craft;
        let mut added = 0usize;
        let mut synth_pb = Vec::new();

        for row in &assets.tables.synthesis_formula.items {
            if pre_4_0 && client_compat::is_v4_only_synthesis_formula(row.Id) {
                continue;
            }
            if !craft.unlocked_synth.contains(&row.Id) {
                craft.unlocked_synth.push(row.Id);
                added += 1;
            }
            let rec = ProgressInfo::find_id_role_count(&craft.synth_counts, row.Id);
            let cnt = rec.as_ref().map_or(0, |r| r.count);
            synth_pb.push(OneSynthesisInfo {
                Id: row.Id,
                Count: cnt,
                LastRoleId: rec.map_or(0, |r| r.last_role_id),
                LimitCount: row.LimitCount,
                LimitSynthesisCount: cnt,
                ..Default::default()
            });
        }
        for row in &assets.tables.cook_formula.items {
            if pre_4_0 && client_compat::is_v4_only_cook_formula(row.Id) {
                continue;
            }
            if !craft.unlocked_cook.contains(&row.Id) {
                craft.unlocked_cook.push(row.Id);
                added += 1;
            }
        }
        for row in &assets.tables.forge_formula.items {
            if !craft.unlocked_forge.contains(&row.Id) {
                craft.unlocked_forge.push(row.Id);
                added += 1;
            }
        }
        craft.synth_level = craft.synth_level.max(5);
        craft.cook_level = craft.cook_level.max(5);
        let synth_level = craft.synth_level;
        let synth_prof = craft.synth_proficiency;
        let cook_level = craft.cook_level;
        let cook_prof = craft.cook_proficiency;

        dirty_saves.mark_progress_dirty();
        sink.push(
            SynthesisLevelUpdateNotify::MSG_ID,
            &SynthesisLevelUpdateNotify {
                LevelInfo: Some(SynthesisLevelInfo {
                    Level: synth_level,
                    TotalProficiency: synth_prof,
                }),
            },
        );
        sink.push(
            CookingInfoUpdateNotify::MSG_ID,
            &CookingInfoUpdateNotify {
                CookingInfo: Some(CookingInfo {
                    CookingLevel: cook_level,
                    TotalProficiencys: cook_prof,
                }),
            },
        );
        for chunk in synth_pb.chunks(50) {
            sink.push(
                SynthesisInfoUpdateNotify::MSG_ID,
                &SynthesisInfoUpdateNotify {
                    HideSynthesisIdList: Vec::new(),
                    SynthesisInfoList: chunk.to_vec(),
                },
            );
        }
        respond(
            events,
            player_id,
            format!("unlocked +{added} Synthesis/Cook/Forge recipe(s)"),
        );
        Ok(())
    }
}

pub mod give_all_weapons {
    use super::*;

    pub const ALIAS: &str = "allweps";
    pub const DESCRIPTION: &str =
        "grants missing weapons >= min_star (default 5).\nusage: give_all_weapons [min_star?] [level?] [rank?]";

    #[allow(clippy::too_many_arguments)]
    pub fn call<S: PushSink + ?Sized>(
        events: &mut EventQueue,
        fs: &FileSystem,
        assets: &Assets,
        sink: &mut S,
        dirty_saves: &mut DirtySaveQueue,
        player_id: i32,
        weapon_comp: &mut PlayerWeaponComponent,
        min_star_opt: Option<i32>,
        lv_opt: Option<i32>,
        rank_opt: Option<i32>,
    ) -> io::Result<()> {
        let min_star = min_star_opt.unwrap_or(5).clamp(1, 5);
        let lv = lv_opt.unwrap_or(90).clamp(1, 90);
        let rank = rank_opt.unwrap_or(5).clamp(1, 5);
        let breach = breach_for_level(lv);
        let pre_4_0 = client_compat::is_player_pre_4_0(player_id);

        let existing_ids: HashSet<i32> = weapon_comp
            .weapon_map
            .iter()
            .filter(|&(&incr_id, _)| incr_id < TRIAL_INCR_MIN)
            .map(|(_, w)| w.id)
            .collect();

        let mut added_protos = Vec::new();
        for wcfg in &assets.tables.weapon_conf.items {
            if wcfg.QualityId < min_star
                || existing_ids.contains(&wcfg.ItemId)
                || (pre_4_0 && client_compat::is_v4_only_weapon(wcfg.ItemId))
                || assets.tables.item_info.get_data_by_id(&wcfg.ItemId).is_none()
            {
                continue;
            }
            let max_reson = if wcfg.ResonLevelLimit > 0 {
                wcfg.ResonLevelLimit
            } else {
                5
            };
            let incr_id = special_item_incr::next(fs, player_id)?;
            let weapon = WeaponItem {
                id: wcfg.ItemId,
                func_value: WeaponItem::default_func_value(assets, wcfg.ItemId),
                level: lv,
                exp: 0,
                breach,
                reson_level: rank.min(max_reson),
                role_id: None,
            };
            weapon_comp.weapon_map.insert(incr_id, weapon.clone());
            dirty_saves.mark_weapon_dirty(incr_id);
            events.enqueue(Event::WeaponInfoModified { player_id, incr_id });
            added_protos.push(weapon.to_proto(incr_id));
        }

        let total = added_protos.len();
        for chunk in added_protos.chunks(40) {
            sink.push(
                WeaponItemAddNotify::MSG_ID,
                &WeaponItemAddNotify {
                    WeaponItemList: chunk.to_vec(),
                    AddFromRole: false,
                    Reason: 0,
                },
            );
        }
        respond(
            events,
            player_id,
            format!("granted +{total} {min_star}*+ weapon(s) at Lv.{lv} R{rank}"),
        );
        Ok(())
    }
}

pub mod echo_max_all {
    use super::*;

    pub const ALIAS: &str = "emax";
    pub const DESCRIPTION: &str =
        "upgrades all owned Echoes to max level and full substats.\nusage: echo_max_all";

    #[allow(clippy::too_many_arguments)]
    pub fn call<S: PushSink + ?Sized>(
        events: &mut EventQueue,
        fs: &FileSystem,
        assets: &Assets,
        sink: &mut S,
        dirty_saves: &mut DirtySaveQueue,
        mut scene_opt: Option<&mut Scene>,
        role_comp: &mut PlayerRoleComponent,
        weapon_comp: &PlayerWeaponComponent,
        echo_comp: &mut PlayerEchoComponent,
    ) -> io::Result<()> {
        let player_id = role_comp.player_id;
        let now_seed = crate::scene::now_millis().max(1) as u64;
        let mut updated_protos = Vec::new();
        let mut equipped_roles = Vec::new();

        for (&incr_id, echo) in &mut echo_comp.echo_map {
            if incr_id >= TRIAL_INCR_MIN {
                continue;
            }
            let Some(cfg) = assets.tables.phantom_item.get_data_by_id(&echo.id) else {
                continue;
            };
            let target_lv = match cfg.QualityId {
                5 => 25,
                4 => 20,
                3 => 15,
                2 => 10,
                _ => 5,
            };
            echo.level = echo.level.max(target_lv);
            echo.exp = 0;
            echo.refresh_main_prop_values(assets);
            if let Some(unlocked) = echo_info::unlocked_sub_prop_count(assets, cfg.QualityId, echo.level)
            {
                let missing = unlocked.saturating_sub(echo.sub_prop.len());
                if missing > 0 {
                    let seed = now_seed ^ (incr_id as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
                    echo.append_sub_props(assets, cfg.QualityId, unlocked, missing, seed);
                }
            }
            updated_protos.push(echo.to_proto(incr_id));
            if let Some(rid) = echo.role_id
                && rid > 0
                && !equipped_roles.contains(&rid)
            {
                equipped_roles.push(rid);
            }
        }

        let total = updated_protos.len();
        if total > 0 {
            dirty_saves.mark_echo_all_dirty();
            for chunk in updated_protos.chunks(40) {
                sink.push(
                    PhantomItemUpdateNotify::MSG_ID,
                    &PhantomItemUpdateNotify {
                        UpdateInfo: chunk.to_vec(),
                    },
                );
            }
            for rid in equipped_roles {
                sync_role_on_scene_or_notify(
                    events,
                    fs,
                    dirty_saves,
                    assets,
                    sink,
                    scene_opt.as_deref_mut(),
                    role_comp,
                    weapon_comp,
                    echo_comp,
                    rid,
                )?;
            }
        }
        respond(events, player_id, format!("maxed {total} owned Echo(es)"));
        Ok(())
    }
}

pub mod gacha_5star {
    use super::*;

    pub const ALIAS: &str = "g5";
    pub const DESCRIPTION: &str =
        "toggles 100% 5-star Convene gacha guarantee.\nusage: gacha_5star [on|off?]";

    pub fn call(
        events: &mut EventQueue,
        _fs: &FileSystem,
        dirty_saves: &mut DirtySaveQueue,
        progress_comp: &mut PlayerProgressComponent,
        on_opt: Option<bool>,
    ) -> io::Result<()> {
        let player_id = progress_comp.player_id;
        let current = progress_comp
            .info
            .get_key_int("gm:gacha_always_5star")
            > 0;
        let next = on_opt.unwrap_or(!current);
        progress_comp
            .info
            .set_key_int("gm:gacha_always_5star", if next { 1 } else { 0 });
        dirty_saves.mark_progress_dirty();
        let state_str = if next { "ON" } else { "OFF" };
        respond(events, player_id, format!("gacha_5star {state_str}"));
        Ok(())
    }
}

pub mod unlock_all_achievements {
    use super::*;

    pub const ALIAS: &str = "achall";
    pub const DESCRIPTION: &str =
        "unlocks all client-compatible achievements.\nusage: unlock_all_achievements";

    #[allow(clippy::too_many_arguments)]
    pub fn call<S: PushSink + ?Sized>(
        events: &mut EventQueue,
        fs: &FileSystem,
        assets: &Assets,
        sink: &mut S,
        dirty_saves: &mut DirtySaveQueue,
        player_id: i32,
        role_comp: &PlayerRoleComponent,
        echo_comp: &PlayerEchoComponent,
        progress_comp: &mut PlayerProgressComponent,
    ) -> io::Result<()> {
        achievement_cmd::call(
            events,
            fs,
            assets,
            sink,
            dirty_saves,
            player_id,
            role_comp,
            echo_comp,
            progress_comp,
            Some("all"),
            None,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sink::NoopSink;
    use sonoro_gamesv_data::data_tables::Table;
    use sonoro_gamesv_data::tables::role_info::RoleInfo as DataRoleInfo;
    use std::collections::BTreeMap;

    #[test]
    fn unlock_roles_filters_v4_only_ids_for_pre_4_0_players() {
        let uid = 998_201;
        let dir = std::env::temp_dir().join("sonoro_cheat_test_998201");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let fs = FileSystem::open(&dir).expect("temp fs");
        client_compat::set_player_pre_4_0(uid, true);

        let mut assets = Assets::default();
        assets.tables.role_info = Table::from_items(
            vec![
                DataRoleInfo {
                    Id: 1304,
                    RoleType: 1,
                    ..Default::default()
                },
                DataRoleInfo {
                    Id: 1213,
                    RoleType: 1,
                    ..Default::default()
                },
                DataRoleInfo {
                    Id: 1513,
                    RoleType: 1,
                    ..Default::default()
                },
            ],
            |r| r.Id,
        );

        let mut events = EventQueue::new();
        let mut sink = NoopSink;
        let mut basic_comp = PlayerBasicComponent {
            player_id: uid,
            ..Default::default()
        };
        let mut role_comp = PlayerRoleComponent {
            player_id: uid,
            ..Default::default()
        };
        let mut weapon_comp = PlayerWeaponComponent {
            player_id: uid,
            weapon_map: BTreeMap::new(),
        };
        let mut echo_comp = PlayerEchoComponent::default();

        let mut dirty_saves = DirtySaveQueue::default();
        unlock_roles::call(
            &mut events,
            &fs,
            &assets,
            &mut sink,
            &mut dirty_saves,
            &mut basic_comp,
            &mut role_comp,
            &mut weapon_comp,
            &mut echo_comp,
            Some("1213"),
        )
        .unwrap();
        assert!(!role_comp.role_map.contains_key(&1213));

        unlock_roles::call(
            &mut events,
            &fs,
            &assets,
            &mut sink,
            &mut dirty_saves,
            &mut basic_comp,
            &mut role_comp,
            &mut weapon_comp,
            &mut echo_comp,
            Some("all"),
        )
        .unwrap();
        assert!(role_comp.role_map.contains_key(&1304));
        assert!(!role_comp.role_map.contains_key(&1213));
        assert!(!role_comp.role_map.contains_key(&1513));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
