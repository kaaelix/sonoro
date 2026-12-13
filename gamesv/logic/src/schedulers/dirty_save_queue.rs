use std::io;

use sonoro_common::fs::FileSystem;
use sonoro_gamesv_data::Assets;
use sonoro_gamesv_fs::echo_info::EchoInfo;
use sonoro_gamesv_fs::gacha_info::GachaInfo;
use sonoro_gamesv_fs::guide_info::GuideInfo;
use sonoro_gamesv_fs::last_scene_info::LastSceneInfo;
use sonoro_gamesv_fs::special_item_incr::TRIAL_INCR_MIN;

use crate::component::comp_util;
use crate::component::player::{
    PlayerCosmeticComponent, PlayerEchoComponent, PlayerRoleComponent, PlayerSaveRefs,
    PlayerWeaponComponent,
};
use crate::event_queue::EventQueue;
use crate::events::{EntityHandle, Event};
use crate::scene::{Scene, now_millis};
use crate::schedulers::BuffTimerScheduler;

const FLUSH_DELAY_MS: i64 = 30_000;

#[derive(Default, Debug)]
pub struct DirtySaveQueue {
    role_ids: Vec<i32>,
    weapon_ids: Vec<i32>,
    weapon_all_dirty: bool,
    echo_ids: Vec<i32>,
    echo_all_dirty: bool,
    echo_presets_dirty: bool,
    echo_calabash_dirty: bool,
    position_entity_ids: Vec<i64>,
    buff_entity_ids: Vec<i64>,
    entity_net_ids: Vec<i64>,
    scene_instance_dirty: bool,
    scene_persistent_dirty: bool,
    scene_all_dirty: bool,
    formation_dirty: bool,
    explore_tools_dirty: bool,
    basic_dirty: bool,
    cosmetic_dirty: bool,
    gacha_dirty: bool,
    guide_dirty: bool,
    inventory_dirty: bool,
    mail_dirty: bool,
    map_dirty: bool,
    motor_dirty: bool,
    music_dirty: bool,
    progress_dirty: bool,
    quest_dirty: bool,
    settings_dirty: bool,
    last_scene_dirty: bool,
    pub flush_due_ms: Option<i64>,
}

impl DirtySaveQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn next_wake_delay_ms(&self, now_ms: i64) -> Option<i64> {
        let due_ms = self.flush_due_ms?;
        if due_ms <= now_ms {
            return Some(0);
        }
        Some(((due_ms as i128) - (now_ms as i128)).min(i64::MAX as i128) as i64)
    }

    pub fn is_due(&self, now_ms: i64) -> bool {
        self.flush_due_ms.is_some_and(|due| due <= now_ms)
    }

    pub fn enqueue_due(&self, event_queue: &mut EventQueue, now_ms: i64) -> bool {
        if !self.is_due(now_ms) {
            return false;
        }
        event_queue.enqueue(Event::DirtySavesDue { now_ms });
        true
    }

    pub fn mark_role(&mut self, role_id: i32, now_ms: i64) {
        append_unique(&mut self.role_ids, role_id);
        self.arm_if_needed(now_ms);
    }

    pub fn mark_role_dirty(&mut self, role_id: i32) {
        self.mark_role(role_id, now_millis());
    }

    pub fn mark_weapon(&mut self, weapon_id: i32, now_ms: i64) {
        append_unique(&mut self.weapon_ids, weapon_id);
        self.arm_if_needed(now_ms);
    }

    pub fn mark_weapon_dirty(&mut self, weapon_id: i32) {
        self.mark_weapon(weapon_id, now_millis());
    }

    pub fn mark_weapon_all(&mut self, now_ms: i64) {
        self.weapon_all_dirty = true;
        self.arm_if_needed(now_ms);
    }

    pub fn mark_weapon_all_dirty(&mut self) {
        self.mark_weapon_all(now_millis());
    }

    pub fn mark_echo(&mut self, unique_id: i32, now_ms: i64) {
        append_unique(&mut self.echo_ids, unique_id);
        self.arm_if_needed(now_ms);
    }

    pub fn mark_echo_dirty(&mut self, unique_id: i32) {
        self.mark_echo(unique_id, now_millis());
    }

    pub fn mark_echo_all(&mut self, now_ms: i64) {
        self.echo_all_dirty = true;
        self.arm_if_needed(now_ms);
    }

    pub fn mark_echo_all_dirty(&mut self) {
        self.mark_echo_all(now_millis());
    }

    pub fn mark_echo_presets(&mut self, now_ms: i64) {
        self.echo_presets_dirty = true;
        self.arm_if_needed(now_ms);
    }

    pub fn mark_echo_presets_dirty(&mut self) {
        self.mark_echo_presets(now_millis());
    }

    pub fn mark_echo_calabash(&mut self, now_ms: i64) {
        self.echo_calabash_dirty = true;
        self.arm_if_needed(now_ms);
    }

    pub fn mark_echo_calabash_dirty(&mut self) {
        self.mark_echo_calabash(now_millis());
    }

    pub fn mark_movement(&mut self, entity: EntityHandle, now_ms: i64) {
        self.scene_instance_dirty = true;
        append_unique(&mut self.position_entity_ids, entity.net_id);
        self.arm_if_needed(now_ms);
    }

    pub fn mark_buff_change(&mut self, entity: EntityHandle, now_ms: i64) {
        self.scene_instance_dirty = true;
        append_unique(&mut self.buff_entity_ids, entity.net_id);
        self.arm_if_needed(now_ms);
    }

    pub fn mark_entity(&mut self, net_id: i64, now_ms: i64) {
        append_unique(&mut self.entity_net_ids, net_id);
        self.arm_if_needed(now_ms);
    }

    pub fn mark_entity_dirty(&mut self, net_id: i64) {
        self.mark_entity(net_id, now_millis());
    }

    pub fn mark_scene_instance(&mut self, now_ms: i64) {
        self.scene_instance_dirty = true;
        self.arm_if_needed(now_ms);
    }

    pub fn mark_scene_instance_dirty(&mut self) {
        self.mark_scene_instance(now_millis());
    }

    pub fn mark_scene_persistent(&mut self, now_ms: i64) {
        self.scene_persistent_dirty = true;
        self.arm_if_needed(now_ms);
    }

    pub fn mark_scene_persistent_dirty(&mut self) {
        self.mark_scene_persistent(now_millis());
    }

    pub fn mark_scene_all(&mut self, now_ms: i64) {
        self.scene_all_dirty = true;
        self.arm_if_needed(now_ms);
    }

    pub fn mark_scene_all_dirty(&mut self) {
        self.mark_scene_all(now_millis());
    }

    pub fn mark_formation_dirty(&mut self) {
        self.formation_dirty = true;
        self.arm_if_needed(now_millis());
    }

    pub fn mark_explore_tools_dirty(&mut self) {
        self.explore_tools_dirty = true;
        self.arm_if_needed(now_millis());
    }

    pub fn mark_basic(&mut self, now_ms: i64) {
        self.basic_dirty = true;
        self.arm_if_needed(now_ms);
    }

    pub fn mark_basic_dirty(&mut self) {
        self.mark_basic(now_millis());
    }

    pub fn mark_cosmetic(&mut self, now_ms: i64) {
        self.cosmetic_dirty = true;
        self.arm_if_needed(now_ms);
    }

    pub fn mark_cosmetic_dirty(&mut self) {
        self.mark_cosmetic(now_millis());
    }

    pub fn mark_gacha(&mut self, now_ms: i64) {
        self.gacha_dirty = true;
        self.arm_if_needed(now_ms);
    }

    pub fn mark_gacha_dirty(&mut self) {
        self.mark_gacha(now_millis());
    }

    pub fn mark_guide(&mut self, now_ms: i64) {
        self.guide_dirty = true;
        self.arm_if_needed(now_ms);
    }

    pub fn mark_guide_dirty(&mut self) {
        self.mark_guide(now_millis());
    }

    pub fn mark_inventory(&mut self, now_ms: i64) {
        self.inventory_dirty = true;
        self.arm_if_needed(now_ms);
    }

    pub fn mark_inventory_dirty(&mut self) {
        self.mark_inventory(now_millis());
    }

    pub fn mark_mail(&mut self, now_ms: i64) {
        self.mail_dirty = true;
        self.arm_if_needed(now_ms);
    }

    pub fn mark_mail_dirty(&mut self) {
        self.mark_mail(now_millis());
    }

    pub fn mark_map(&mut self, now_ms: i64) {
        self.map_dirty = true;
        self.arm_if_needed(now_ms);
    }

    pub fn mark_map_dirty(&mut self) {
        self.mark_map(now_millis());
    }

    pub fn mark_motor(&mut self, now_ms: i64) {
        self.motor_dirty = true;
        self.arm_if_needed(now_ms);
    }

    pub fn mark_motor_dirty(&mut self) {
        self.mark_motor(now_millis());
    }

    pub fn mark_music(&mut self, now_ms: i64) {
        self.music_dirty = true;
        self.arm_if_needed(now_ms);
    }

    pub fn mark_music_dirty(&mut self) {
        self.mark_music(now_millis());
    }

    pub fn mark_progress(&mut self, now_ms: i64) {
        self.progress_dirty = true;
        self.arm_if_needed(now_ms);
    }

    pub fn mark_progress_dirty(&mut self) {
        self.mark_progress(now_millis());
    }

    pub fn mark_quest(&mut self, now_ms: i64) {
        self.quest_dirty = true;
        self.arm_if_needed(now_ms);
    }

    pub fn mark_quest_dirty(&mut self) {
        self.mark_quest(now_millis());
    }

    pub fn mark_settings(&mut self, now_ms: i64) {
        self.settings_dirty = true;
        self.arm_if_needed(now_ms);
    }

    pub fn mark_settings_dirty(&mut self) {
        self.mark_settings(now_millis());
    }

    pub fn mark_last_scene(&mut self, now_ms: i64) {
        self.last_scene_dirty = true;
        self.arm_if_needed(now_ms);
    }

    pub fn mark_last_scene_dirty(&mut self) {
        self.mark_last_scene(now_millis());
    }

    pub fn take_progress_dirty(&mut self) -> bool {
        let was = std::mem::take(&mut self.progress_dirty);
        if !self.has_pending() {
            self.flush_due_ms = None;
        }
        was
    }

    #[allow(clippy::too_many_arguments)]
    pub fn flush(
        &mut self,
        fs: &FileSystem,
        role_comp: &PlayerRoleComponent,
        weapon_comp: &PlayerWeaponComponent,
        scene: Option<&mut Scene>,
        buff_timers: &mut BuffTimerScheduler,
        assets: &Assets,
        now_ms: i64,
    ) -> io::Result<()> {
        let flushed_scene = scene.is_some();
        if let Err(err) = self.flush_pending(
            fs,
            role_comp,
            weapon_comp,
            scene,
            buff_timers,
            assets,
            now_ms,
        ) {
            self.schedule_retry(now_ms);
            return Err(err);
        }
        if flushed_scene {
            self.clear_scene_roles_weapons_only();
        } else {
            self.clear_roles_weapons_only();
        }
        self.flush_due_ms = self.has_pending().then(|| deadline_after(now_ms));
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn flush_all(
        &mut self,
        fs: &FileSystem,
        comps: PlayerSaveRefs<'_>,
        scene: Option<&mut Scene>,
        buff_timers: &mut BuffTimerScheduler,
        assets: &Assets,
        now_ms: i64,
    ) -> io::Result<()> {
        if !self.has_pending() {
            self.flush_due_ms = None;
            return Ok(());
        }
        let flushed_scene = scene.is_some();
        if let Err(err) = self.flush_all_inner(fs, comps, scene, buff_timers, assets, now_ms) {
            self.schedule_retry(now_ms);
            return Err(err);
        }
        if flushed_scene {
            self.clear_retaining_capacity();
        } else {
            self.clear_non_scene_retaining_capacity();
            self.flush_due_ms = self.has_pending().then(|| deadline_after(now_ms));
        }
        Ok(())
    }

    pub fn flush_persistent(
        &mut self,
        fs: &FileSystem,
        role_comp: &PlayerRoleComponent,
        weapon_comp: &PlayerWeaponComponent,
        now_ms: i64,
    ) -> io::Result<()> {
        if (!self.role_ids.is_empty() || !self.weapon_ids.is_empty() || self.weapon_all_dirty)
            && let Err(err) = self.flush_roles_and_weapons(fs, role_comp, weapon_comp)
        {
            self.schedule_retry(now_ms);
            return Err(err);
        }
        self.role_ids.clear();
        self.weapon_ids.clear();
        self.weapon_all_dirty = false;
        self.flush_due_ms = self.has_pending().then(|| deadline_after(now_ms));
        Ok(())
    }

    fn flush_roles_and_weapons(
        &self,
        fs: &FileSystem,
        role_comp: &PlayerRoleComponent,
        weapon_comp: &PlayerWeaponComponent,
    ) -> io::Result<()> {
        for &role_id in &self.role_ids {
            if role_comp.is_trial_role(role_id) {
                continue;
            }
            if let Some(role_info) = role_comp.role_map.get(&role_id) {
                let path = format!("player/{}/role/{role_id}", role_comp.player_id);
                comp_util::save_struct(fs, role_info, &path)?;
            }
        }

        if self.weapon_all_dirty {
            PlayerWeaponComponent::save_all(fs, weapon_comp.player_id, &weapon_comp.weapon_map)?;
        } else {
            for &weapon_id in &self.weapon_ids {
                if weapon_id >= TRIAL_INCR_MIN {
                    continue;
                }
                if let Some(weapon_info) = weapon_comp.weapon_map.get(&weapon_id) {
                    let path = format!("player/{}/weapon/{weapon_id}", weapon_comp.player_id);
                    comp_util::save_struct(fs, weapon_info, &path)?;
                } else {
                    PlayerWeaponComponent::delete_weapon_file(fs, weapon_comp.player_id, weapon_id)?;
                }
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn flush_all_inner(
        &self,
        fs: &FileSystem,
        comps: PlayerSaveRefs<'_>,
        scene: Option<&mut Scene>,
        buff_timers: &mut BuffTimerScheduler,
        assets: &Assets,
        now_ms: i64,
    ) -> io::Result<()> {
        self.flush_pending(fs, comps.role, comps.weapon, scene, buff_timers, assets, now_ms)?;
        if self.basic_dirty {
            comp_util::save_struct(
                fs,
                &comps.basic.info,
                &format!("player/{}/basic_info", comps.basic.player_id),
            )?;
        }
        if self.cosmetic_dirty {
            PlayerCosmeticComponent::save(fs, comps.cosmetic.player_id, &comps.cosmetic.info)?;
        }
        if self.gacha_dirty {
            comp_util::save_struct(
                fs,
                &comps.gacha.info,
                &format!("player/{}/{}", comps.gacha.player_id, GachaInfo::DATA_PATH),
            )?;
        }
        if self.guide_dirty {
            comp_util::save_struct(
                fs,
                &comps.guide.info,
                &format!("player/{}/{}", comps.guide.player_id, GuideInfo::DATA_PATH),
            )?;
        }
        if self.inventory_dirty {
            comps.inventory.save(fs)?;
        }
        if self.mail_dirty {
            comps.mail.save(fs)?;
        }
        if self.map_dirty {
            comps.map.save(fs)?;
        }
        if self.motor_dirty {
            comps.motor.save(fs)?;
        }
        if self.music_dirty {
            comps.music.save(fs)?;
        }
        if self.progress_dirty {
            comps.progress.save(fs)?;
        }
        if self.quest_dirty {
            comps.quest.save(fs)?;
        }
        if self.settings_dirty {
            comps.settings.save(fs)?;
        }
        if self.last_scene_dirty {
            comp_util::save_struct::<LastSceneInfo>(
                fs,
                &comps.scene.last_scene_info,
                &format!("player/{}/last_scene", comps.scene.player_id),
            )?;
        }
        if self.echo_all_dirty {
            PlayerEchoComponent::save_all(fs, comps.echo.player_id, &comps.echo.echo_map)?;
        } else {
            for &unique_id in &self.echo_ids {
                if unique_id >= TRIAL_INCR_MIN {
                    continue;
                }
                if let Some(echo) = comps.echo.echo_map.get(&unique_id) {
                    comp_util::save_struct(
                        fs,
                        echo,
                        &format!(
                            "player/{}/{}/{unique_id}",
                            comps.echo.player_id,
                            EchoInfo::DATA_DIR
                        ),
                    )?;
                } else {
                    PlayerEchoComponent::delete_echo_file(fs, comps.echo.player_id, unique_id)?;
                }
            }
        }
        if self.echo_presets_dirty {
            PlayerEchoComponent::save_presets(fs, comps.echo.player_id, &comps.echo.preset_info)?;
        }
        if self.echo_calabash_dirty {
            PlayerEchoComponent::save_calabash(
                fs,
                comps.echo.player_id,
                &comps.echo.calabash_info,
            )?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn flush_pending(
        &self,
        fs: &FileSystem,
        role_comp: &PlayerRoleComponent,
        weapon_comp: &PlayerWeaponComponent,
        scene: Option<&mut Scene>,
        buff_timers: &mut BuffTimerScheduler,
        assets: &Assets,
        now_ms: i64,
    ) -> io::Result<()> {
        self.flush_roles_and_weapons(fs, role_comp, weapon_comp)?;

        if let Some(scene_ref) = scene {
            for &entity_id in &self.buff_entity_ids {
                buff_timers.ensure_entity_registered(scene_ref, assets, entity_id, now_ms);
            }
            for &entity_id in &self.buff_entity_ids {
                buff_timers.sync_entity_left_durations(scene_ref, entity_id, now_ms);
            }
            if self.scene_all_dirty {
                scene_ref.save(fs)?;
            } else {
                if self.scene_persistent_dirty {
                    scene_ref.save_persistent(fs)?;
                } else {
                    if self.scene_instance_dirty {
                        scene_ref.save_instance(fs)?;
                    }
                    if self.formation_dirty {
                        comp_util::save_struct(
                            fs,
                            &scene_ref.formation_info,
                            &format!("player/{}/formation_info", scene_ref.player_id),
                        )?;
                    }
                    if self.explore_tools_dirty {
                        comp_util::save_struct(
                            fs,
                            &scene_ref.explore_tools_info,
                            &format!("player/{}/explore_tools_info", scene_ref.player_id),
                        )?;
                    }
                }
                for &entity_id in &self.entity_net_ids {
                    if !self.position_entity_ids.contains(&entity_id) {
                        scene_ref.save_entity_by_net_id(fs, entity_id)?;
                    }
                }
                for &entity_id in &self.position_entity_ids {
                    scene_ref.save_entity_by_net_id(fs, entity_id)?;
                }
                for &entity_id in &self.buff_entity_ids {
                    if !self.entity_net_ids.contains(&entity_id)
                        && !self.position_entity_ids.contains(&entity_id)
                    {
                        scene_ref.save_entity_by_net_id(fs, entity_id)?;
                    }
                }
            }
        }
        Ok(())
    }

    pub fn save_all_buffs(
        fs: &FileSystem,
        scene: &mut Scene,
        buff_timers: &mut BuffTimerScheduler,
        assets: &Assets,
        now_ms: i64,
    ) -> io::Result<()> {
        buff_timers.ensure_all_registered(scene, assets, now_ms);
        buff_timers.sync_all_left_durations(scene, now_ms);

        for entity in &scene.entities {
            if entity.buffs.is_some() {
                entity.save(fs, scene.player_id, scene.instance_id)?;
            }
        }
        Ok(())
    }

    pub fn has_pending(&self) -> bool {
        self.scene_instance_dirty
            || self.scene_persistent_dirty
            || self.scene_all_dirty
            || self.formation_dirty
            || self.explore_tools_dirty
            || self.progress_dirty
            || self.basic_dirty
            || self.cosmetic_dirty
            || self.gacha_dirty
            || self.guide_dirty
            || self.inventory_dirty
            || self.mail_dirty
            || self.map_dirty
            || self.motor_dirty
            || self.music_dirty
            || self.quest_dirty
            || self.settings_dirty
            || self.last_scene_dirty
            || self.weapon_all_dirty
            || self.echo_all_dirty
            || self.echo_presets_dirty
            || self.echo_calabash_dirty
            || !self.role_ids.is_empty()
            || !self.weapon_ids.is_empty()
            || !self.echo_ids.is_empty()
            || !self.position_entity_ids.is_empty()
            || !self.buff_entity_ids.is_empty()
            || !self.entity_net_ids.is_empty()
    }

    fn clear_roles_weapons_only(&mut self) {
        self.role_ids.clear();
        self.weapon_ids.clear();
        self.weapon_all_dirty = false;
    }

    fn clear_scene_roles_weapons_only(&mut self) {
        self.clear_roles_weapons_only();
        self.position_entity_ids.clear();
        self.buff_entity_ids.clear();
        self.entity_net_ids.clear();
        self.scene_instance_dirty = false;
        self.scene_persistent_dirty = false;
        self.scene_all_dirty = false;
        self.formation_dirty = false;
        self.explore_tools_dirty = false;
    }

    fn clear_non_scene_retaining_capacity(&mut self) {
        self.clear_roles_weapons_only();
        self.echo_ids.clear();
        self.echo_all_dirty = false;
        self.echo_presets_dirty = false;
        self.echo_calabash_dirty = false;
        self.basic_dirty = false;
        self.cosmetic_dirty = false;
        self.gacha_dirty = false;
        self.guide_dirty = false;
        self.inventory_dirty = false;
        self.mail_dirty = false;
        self.map_dirty = false;
        self.motor_dirty = false;
        self.music_dirty = false;
        self.progress_dirty = false;
        self.quest_dirty = false;
        self.settings_dirty = false;
        self.last_scene_dirty = false;
    }

    pub fn clear_retaining_capacity(&mut self) {
        self.clear_scene_roles_weapons_only();
        self.clear_non_scene_retaining_capacity();
        self.flush_due_ms = None;
    }

    fn arm_if_needed(&mut self, now_ms: i64) {
        if self.flush_due_ms.is_none() && self.has_pending() {
            self.flush_due_ms = Some(deadline_after(now_ms));
        }
    }

    fn schedule_retry(&mut self, now_ms: i64) {
        self.flush_due_ms = Some(deadline_after(now_ms));
    }
}

fn deadline_after(now_ms: i64) -> i64 {
    ((now_ms as i128) + (FLUSH_DELAY_MS as i128)).min(i64::MAX as i128) as i64
}

fn append_unique<T: PartialEq>(list: &mut Vec<T>, value: T) {
    if !list.contains(&value) {
        list.push(value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dirty_save_deadline_starts_on_first_mutation_and_is_not_postponed() {
        let mut queue = DirtySaveQueue::new();
        assert_eq!(queue.next_wake_delay_ms(100), None);
        assert!(!queue.is_due(100));

        queue.mark_role(1, 100);
        assert_eq!(queue.next_wake_delay_ms(100), Some(30_000));
        assert_eq!(queue.next_wake_delay_ms(30_099), Some(1));
        assert_eq!(queue.next_wake_delay_ms(30_100), Some(0));
        assert!(queue.is_due(30_100));

        queue.mark_weapon(2, 10_000);
        assert_eq!(queue.next_wake_delay_ms(10_000), Some(20_100));
    }

    #[test]
    fn all_dirty_paths_arm_one_deadline_and_successful_completion_clears_it() {
        let mut queue = DirtySaveQueue::new();
        queue.mark_movement(
            EntityHandle {
                index: 0,
                net_id: 10,
            },
            1_000,
        );
        queue.mark_buff_change(
            EntityHandle {
                index: 0,
                net_id: 20,
            },
            2_000,
        );
        queue.mark_role(3, 3_000);
        queue.mark_weapon(4, 4_000);

        assert!(queue.has_pending());
        assert_eq!(queue.flush_due_ms, Some(31_000));
        queue.clear_retaining_capacity();
        assert!(!queue.has_pending());
        assert_eq!(queue.flush_due_ms, None);
    }

    #[test]
    fn failed_completion_retains_dirty_state_and_schedules_stable_retry() {
        let mut queue = DirtySaveQueue::new();
        queue.mark_role(1, 100);
        queue.schedule_retry(40_000);
        assert!(queue.has_pending());
        assert_eq!(queue.flush_due_ms, Some(70_000));

        queue.mark_weapon(2, 50_000);
        assert_eq!(queue.flush_due_ms, Some(70_000));
    }

    #[test]
    fn due_dirty_save_enqueues_one_timestamped_event() {
        let mut queue = DirtySaveQueue::new();
        let mut event_queue = EventQueue::new();

        assert!(!queue.enqueue_due(&mut event_queue, 100));
        queue.mark_role(1, 100);
        assert!(!queue.enqueue_due(&mut event_queue, 30_099));
        assert!(queue.enqueue_due(&mut event_queue, 30_100));

        assert!(matches!(
            event_queue.dequeue(),
            Some(Event::DirtySavesDue { now_ms: 30_100 })
        ));
        assert!(event_queue.dequeue().is_none());
    }

    #[test]
    fn dirty_save_deadlines_clamp_without_wrapping() {
        assert_eq!(deadline_after(i64::MAX), i64::MAX);
        let queue = DirtySaveQueue {
            flush_due_ms: Some(i64::MAX),
            ..Default::default()
        };
        assert_eq!(queue.next_wake_delay_ms(i64::MIN), Some(i64::MAX));
    }
}
