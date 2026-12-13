pub mod buff;
pub mod chat;
pub mod debugger;
pub mod fsm;
pub mod misc;
pub mod phase;
pub mod player;
pub mod role;
pub mod save;
pub mod scene;
pub mod tags;
pub mod weapon;

use std::cell::Cell;
use std::io;

thread_local! {
    static BUFF_CONDITION_EVAL_DEPTH: Cell<u32> = const { Cell::new(0) };
}

struct BuffConditionDepthGuard;

impl Drop for BuffConditionDepthGuard {
    fn drop(&mut self) {
        BUFF_CONDITION_EVAL_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

use sonoro_common::fs::FileSystem;
use sonoro_gamesv_data::Assets;

use crate::component::player::{
    PlayerBasicComponent, PlayerCosmeticComponent, PlayerEchoComponent, PlayerGachaComponent,
    PlayerGuideComponent, PlayerInventoryComponent, PlayerMailComponent, PlayerMapComponent,
    PlayerMotorComponent, PlayerMusicComponent, PlayerProgressComponent, PlayerQuestComponent,
    PlayerRoleComponent, PlayerSaveRefs, PlayerSceneComponent, PlayerSettingsComponent,
    PlayerWeaponComponent,
};
use crate::event_queue::EventQueue;
use crate::events::Event;
use crate::helpers::quest_types::{ActivityNotifyFn, QuestContext};
use crate::scene::{Scene, now_millis};
use crate::schedulers::{BuffTimerScheduler, DirtySaveQueue};
use crate::sink::PushSink;

pub struct PlayerRuntime<'a, S: PushSink + ?Sized> {
    pub fs: &'a FileSystem,
    pub assets: &'a Assets,
    pub sink: &'a mut S,
    pub events: &'a mut EventQueue,
    pub player_id: i32,
    pub scene: &'a mut Option<Scene>,
    pub buff_timers: &'a mut BuffTimerScheduler,
    pub dirty_saves: &'a mut DirtySaveQueue,
    pub gm_output: &'a mut chat::GmCommandOutput,
    pub basic_comp: &'a mut PlayerBasicComponent,
    pub scene_comp: &'a mut PlayerSceneComponent,
    pub role_comp: &'a mut PlayerRoleComponent,
    pub weapon_comp: &'a mut PlayerWeaponComponent,
    pub motor_comp: &'a mut PlayerMotorComponent,
    pub echo_comp: &'a mut PlayerEchoComponent,
    pub cosmetic_comp: &'a mut PlayerCosmeticComponent,
    pub inventory_comp: &'a mut PlayerInventoryComponent,
    pub gacha_comp: &'a mut PlayerGachaComponent,
    pub map_comp: &'a mut PlayerMapComponent,
    pub music_comp: &'a mut PlayerMusicComponent,
    pub quest_comp: &'a mut PlayerQuestComponent,
    pub guide_comp: &'a mut PlayerGuideComponent,
    pub mail_comp: &'a mut PlayerMailComponent,
    pub settings_comp: &'a mut PlayerSettingsComponent,
    pub progress_comp: &'a mut PlayerProgressComponent,
    pub coop_service: Option<&'a crate::coop_service::CoopService>,
    pub activity_notify: Option<ActivityNotifyFn<S>>,
}

impl<'a, S: PushSink + ?Sized> PlayerRuntime<'a, S> {
    pub fn save_refs(&self) -> PlayerSaveRefs<'_> {
        PlayerSaveRefs {
            basic: self.basic_comp,
            role: self.role_comp,
            weapon: self.weapon_comp,
            echo: self.echo_comp,
            cosmetic: self.cosmetic_comp,
            inventory: self.inventory_comp,
            gacha: self.gacha_comp,
            guide: self.guide_comp,
            map: self.map_comp,
            music: self.music_comp,
            quest: self.quest_comp,
            mail: self.mail_comp,
            scene: self.scene_comp,
            motor: self.motor_comp,
            settings: self.settings_comp,
            progress: self.progress_comp,
        }
    }

    pub fn as_quest_ctx(&mut self) -> QuestContext<'_, S> {
        QuestContext {
            assets: self.assets,
            fs: self.fs,
            sink: self.sink,
            scene: self.scene.as_mut(),
            scene_comp: Some(self.scene_comp),
            events: self.events,
            basic_comp: self.basic_comp,
            inventory_comp: self.inventory_comp,
            weapon_comp: self.weapon_comp,
            echo_comp: self.echo_comp,
            map_comp: self.map_comp,
            quest_comp: self.quest_comp,
            role_comp: Some(self.role_comp),
            guide_comp: Some(self.guide_comp),
            mail_comp: Some(self.mail_comp),
            progress_comp: Some(self.progress_comp),
            dirty_saves: Some(self.dirty_saves),
            activity_notify: self.activity_notify,
        }
    }
}

pub fn dispatch_event<S: PushSink + ?Sized>(
    rt: &mut PlayerRuntime<'_, S>,
    event: Event,
) -> io::Result<()> {
    match event {
        Event::EnterGame { .. } => {
            role::ensure_role_attributes(rt.events, rt.assets, rt.role_comp);
            weapon::ensure_role_weapons(
                rt.events,
                rt.fs,
                rt.assets,
                rt.role_comp,
                rt.weapon_comp,
            )?;
            let def_inst = rt.scene_comp.last_scene_info.instance_id;
            phase::run_enter_game_phase(
                rt.events,
                rt.player_id,
                0,
                def_inst,
                0.0,
                0.0,
                0.0,
                0.0,
                true,
                None,
            );
        }
        Event::PushData { .. } => {
            player::push_data(
                rt.sink,
                rt.player_id,
                rt.assets,
                rt.basic_comp,
                rt.role_comp,
            );
            role::push_data(
                rt.sink,
                rt.assets,
                rt.basic_comp,
                rt.role_comp,
                rt.weapon_comp,
                rt.echo_comp,
                rt.cosmetic_comp,
                rt.inventory_comp,
                rt.map_comp,
                rt.quest_comp,
                rt.progress_comp,
            );
            misc::push_data(
                rt.sink,
                rt.fs,
                rt.assets,
                rt.role_comp,
                rt.echo_comp,
                rt.cosmetic_comp,
                rt.map_comp,
                rt.basic_comp,
                rt.inventory_comp,
                rt.quest_comp,
                rt.mail_comp,
                rt.progress_comp,
                rt.scene_comp.last_scene_info.instance_id,
                rt.dirty_saves,
                rt.activity_notify,
            )?;
        }
        Event::PushDataComplete { .. } => {
            let mut qctx = rt.as_quest_ctx();
            phase::notify_push_data_complete(&mut qctx)?;
        }
        Event::ReconnectResync { .. } => {
            let mut qctx = rt.as_quest_ctx();
            misc::handle_reconnect_resync(&mut qctx)?;
        }
        Event::ConditionStateRefresh { .. } => {
            let mut qctx = rt.as_quest_ctx();
            misc::handle_condition_state_refresh(&mut qctx)?;
        }
        Event::InitialSceneJoin {
            instance_id,
            player_id,
            location,
            rotation,
            pending_flow,
            transition_option,
            ..
        } => {
            scene::on_initial_scene_join_with_transition(
                (instance_id != 0).then_some(instance_id),
                location,
                rotation,
                pending_flow,
                transition_option,
                rt.events,
                rt.fs,
                player_id,
                rt.assets,
                rt.scene_comp,
                rt.basic_comp,
                rt.role_comp,
                rt.weapon_comp,
                rt.echo_comp,
                rt.quest_comp,
                rt.scene,
                rt.buff_timers,
                rt.dirty_saves,
            )?;
            if rt.scene.as_ref().is_some_and(|s| s.login_pos_rolled_back)
                && rt.progress_comp.info.get_key_int("vehicle:cur") > 0
            {
                rt.progress_comp.info.set_key_int("vehicle:cur", 0);
                rt.progress_comp.info.set_key_int("vehicle:seat", -1);
                rt.progress_comp.info.set_key_int("motor:riding", 0);
                rt.progress_comp.info.set_key_int("motor:entity_id", 0);
                rt.dirty_saves.mark_progress_dirty();
            }
        }
        Event::SceneSwitch {
            player_id,
            pending_flow,
            ..
        } => {
            if let Some(active_scene) = rt.scene.as_mut() {
                scene::notify_join_scene_with_coop(
                    pending_flow,
                    rt.events,
                    rt.fs,
                    rt.assets,
                    rt.sink,
                    player_id,
                    rt.scene_comp,
                    rt.basic_comp,
                    rt.role_comp,
                    rt.weapon_comp,
                    rt.motor_comp,
                    rt.echo_comp,
                    rt.inventory_comp,
                    rt.map_comp,
                    rt.quest_comp,
                    rt.progress_comp,
                    active_scene,
                    rt.buff_timers,
                    Some(rt.dirty_saves),
                    rt.coop_service,
                )?;
            }
        }
        Event::AfterSceneJoin {
            player_id,
            pending_flow,
            ..
        } => {
            let fs = rt.fs;
            let events = std::mem::take(rt.events);
            let mut qctx = QuestContext {
                assets: rt.assets,
                fs: rt.fs,
                sink: rt.sink,
                scene: rt.scene.as_mut(),
                scene_comp: Some(rt.scene_comp),
                events: rt.events,
                basic_comp: rt.basic_comp,
                inventory_comp: rt.inventory_comp,
                weapon_comp: rt.weapon_comp,
                echo_comp: rt.echo_comp,
                map_comp: rt.map_comp,
                quest_comp: rt.quest_comp,
                role_comp: Some(rt.role_comp),
                guide_comp: Some(rt.guide_comp),
                mail_comp: Some(rt.mail_comp),
                progress_comp: Some(rt.progress_comp),
                dirty_saves: Some(rt.dirty_saves),
                activity_notify: rt.activity_notify,
            };
            *qctx.events = events;
            let mut local_events = EventQueue::new();
            std::mem::swap(qctx.events, &mut local_events);
            scene::after_scene_join(
                pending_flow.as_ref(),
                &mut local_events,
                fs,
                &mut qctx,
                player_id,
            )?;
            while let Some(ev) = rt.events.dequeue() {
                local_events.enqueue(ev);
            }
            *rt.events = local_events;
        }
        Event::UpdateFormations { .. } => {
            if let Some(active_scene) = rt.scene.as_ref() {
                scene::formation_update_notify(rt.sink, active_scene, rt.role_comp, rt.weapon_comp);
            }
        }
        Event::RoleInfoModified { role_id, .. } => {
            save::on_role_info_modified(rt.dirty_saves, role_id);
        }
        Event::WeaponInfoModified { incr_id, .. } => {
            save::on_weapon_info_modified(rt.dirty_saves, incr_id);
        }
        Event::EntityMovement { entity_net_id, .. } => {
            if let Some(active_scene) = rt.scene.as_ref()
                && let Some(handle) = active_scene.entity_handle(entity_net_id)
            {
                debugger::log_entity_movement(active_scene, handle);
                save::on_entity_movement(rt.dirty_saves, handle);
            }
        }
        Event::BuffRemovalByFsmBind { entity, source } => {
            if let Some(active_scene) = rt.scene.as_mut() {
                buff::remove_buff_from_entity_by_fsm_bind(
                    rt.sink,
                    rt.events,
                    active_scene,
                    rt.assets,
                    rt.buff_timers,
                    entity,
                    source,
                );
            }
        }
        Event::BuffRemoval {
            entity,
            handle_ids,
            natural_expiration,
        } => {
            if let Some(active_scene) = rt.scene.as_mut() {
                buff::remove_buff_from_entity(
                    rt.sink,
                    rt.events,
                    active_scene,
                    rt.assets,
                    rt.buff_timers,
                    entity,
                    &handle_ids,
                    natural_expiration.as_ref(),
                );
            }
        }
        Event::BuffRemovalById { entity, buff_id } => {
            if let Some(active_scene) = rt.scene.as_mut() {
                buff::remove_buff_from_entity_by_id(
                    rt.sink,
                    rt.events,
                    active_scene,
                    rt.assets,
                    rt.buff_timers,
                    entity,
                    buff_id,
                );
            }
        }
        Event::BuffHandleTimersCancel { entity, handle_ids } => {
            for handle_id in handle_ids {
                rt.buff_timers.cancel_handle(entity.net_id, handle_id);
            }
        }
        Event::BuffAddition {
            target,
            instigator,
            buffs,
        } => {
            if let Some(active_scene) = rt.scene.as_mut() {
                buff::add_buff_to_entity(
                    rt.sink,
                    rt.events,
                    active_scene,
                    rt.buff_timers,
                    rt.assets,
                    target,
                    instigator,
                    &buffs,
                );
            }
        }
        Event::BuffChange { entity, .. } => {
            if let Some(active_scene) = rt.scene.as_mut() {
                fsm::handle_fsm_buff_change(active_scene, entity);
            }
            save::on_buff_change(rt.dirty_saves, entity);
            let should_eval_conditions = rt.scene.is_some()
                && (!rt.quest_comp.info.active_quests.is_empty()
                    || !rt.quest_comp.info.progress.entered_level_plays.is_empty())
                && BUFF_CONDITION_EVAL_DEPTH.with(|d| d.get()) == 0
                && crate::helpers::quest_engine::events::has_active_buff_or_tag_listener(
                    rt.assets,
                    &rt.quest_comp.info,
                    Some(&rt.progress_comp.info),
                );
            if should_eval_conditions {
                BUFF_CONDITION_EVAL_DEPTH.with(|d| d.set(d.get() + 1));
                let _guard = BuffConditionDepthGuard;
                let mut qctx = rt.as_quest_ctx();
                if let Err(err) =
                    crate::helpers::quest_engine::events::on_buff_or_tag_condition_changed(
                        &mut qctx,
                    )
                {
                    tracing::warn!(
                        target: "buff",
                        "on_buff_or_tag_condition_changed after BuffChange failed: {err}"
                    );
                }
            }
        }
        Event::BuffTimersDue { now_ms } => {
            if let Some(active_scene) = rt.scene.as_mut() {
                buff::handle_buff_timers_due(
                    rt.sink,
                    rt.events,
                    rt.buff_timers,
                    active_scene,
                    rt.assets,
                    now_ms,
                )
                .map_err(io::Error::other)?;
            }
        }
        Event::FsmWake { now_ms, .. } => {
            let buff_timers = &mut *rt.buff_timers;
            let mut qctx = QuestContext {
                assets: rt.assets,
                fs: rt.fs,
                sink: rt.sink,
                scene: rt.scene.as_mut(),
                scene_comp: Some(rt.scene_comp),
                events: rt.events,
                basic_comp: rt.basic_comp,
                inventory_comp: rt.inventory_comp,
                weapon_comp: rt.weapon_comp,
                echo_comp: rt.echo_comp,
                map_comp: rt.map_comp,
                quest_comp: rt.quest_comp,
                role_comp: Some(rt.role_comp),
                guide_comp: Some(rt.guide_comp),
                mail_comp: Some(rt.mail_comp),
                progress_comp: Some(rt.progress_comp),
                dirty_saves: Some(rt.dirty_saves),
                activity_notify: rt.activity_notify,
            };
            fsm::handle_fsm_wake_qctx(now_ms, &mut qctx, buff_timers);
        }
        Event::FsmServerAction { entity, kind } => {
            if let Some(active_scene) = rt.scene.as_mut() {
                fsm::handle_fsm_server_action(
                    entity,
                    &kind,
                    active_scene,
                    rt.assets,
                    rt.sink,
                    rt.events,
                    rt.buff_timers,
                );
            }
        }
        Event::FsmLifecycleComplete {
            entity,
            now_ms,
            recheck,
        } => {
            if let Some(active_scene) = rt.scene.as_mut() {
                fsm::handle_fsm_lifecycle_complete(
                    entity,
                    now_ms,
                    recheck,
                    active_scene,
                    rt.assets,
                    rt.sink,
                    rt.events,
                );
            }
        }
        Event::LevelPlayTimersDue { now_ms } => {
            let mut qctx = rt.as_quest_ctx();
            phase::on_level_play_timers_due(&mut qctx, now_ms)?;
        }
        Event::QuestTimersDue { now_ms } => {
            let mut qctx = rt.as_quest_ctx();
            phase::on_quest_timers_due(&mut qctx, now_ms)?;
        }
        Event::EntityMotionDue { now_ms } => {
            let mut qctx = rt.as_quest_ctx();
            crate::helpers::entity_motion::step_due_motions(&mut qctx, now_ms)?;
        }
        Event::ScenePendingUpdates => {
            if let Some(active_scene) = rt.scene.as_mut() {
                scene::handle_scene_pending_updates(now_millis(), active_scene, rt.fs, rt.sink);
            }
        }
        Event::DirtySavesDue { now_ms } => {
            let comps = PlayerSaveRefs {
                basic: rt.basic_comp,
                role: rt.role_comp,
                weapon: rt.weapon_comp,
                echo: rt.echo_comp,
                cosmetic: rt.cosmetic_comp,
                inventory: rt.inventory_comp,
                gacha: rt.gacha_comp,
                guide: rt.guide_comp,
                map: rt.map_comp,
                music: rt.music_comp,
                quest: rt.quest_comp,
                mail: rt.mail_comp,
                scene: rt.scene_comp,
                motor: rt.motor_comp,
                settings: rt.settings_comp,
                progress: rt.progress_comp,
            };
            save::on_dirty_saves_due(
                now_ms,
                rt.fs,
                rt.dirty_saves,
                comps,
                rt.scene.as_mut(),
                rt.buff_timers,
                rt.assets,
            )?;
        }
        Event::GameplayTagChange {
            entity,
            add_tag_ids,
            remove_tag_ids,
            remove_before_add,
        } => {
            if let Some(active_scene) = rt.scene.as_ref() {
                tags::update_gameplay_tags(
                    rt.sink,
                    active_scene,
                    rt.assets,
                    entity,
                    &add_tag_ids,
                    &remove_tag_ids,
                    remove_before_add,
                );
            }
            let mut qctx = rt.as_quest_ctx();
            fsm::handle_fsm_gameplay_tag_change(&mut qctx, entity, &add_tag_ids, &remove_tag_ids);
        }
        Event::ChatCommandResponse { message, .. } => {
            chat::chat_command_response(rt.gm_output, &message);
        }
        Event::SpatialSpawnsCheck { .. } => {
            if let Some(active_scene) = rt.scene.as_mut() {
                let loc = active_scene
                    .instance
                    .players
                    .first()
                    .map_or(active_scene.last_spatial_check_loc, |p| p.location);
                scene::handle_spatial_spawns_check(
                    loc,
                    rt.events,
                    active_scene,
                    Some(rt.scene_comp),
                    rt.fs,
                    rt.assets,
                    rt.sink,
                    rt.basic_comp,
                    rt.inventory_comp,
                    rt.weapon_comp,
                    rt.echo_comp,
                    rt.map_comp,
                    rt.quest_comp,
                    Some(rt.guide_comp),
                    Some(rt.mail_comp),
                    rt.progress_comp,
                    rt.role_comp,
                    rt.dirty_saves,
                    rt.activity_notify,
                )?;
                let mut qctx = rt.as_quest_ctx();
                crate::helpers::quest_engine::triggers::evaluate_preload_range_triggers(&mut qctx, loc)?;
            }
        }
        Event::NonPlayerEntityKilled { entity_id } => {
            let mut qctx = rt.as_quest_ctx();
            if let Err(err) =
                crate::helpers::quest_engine::events::on_entity_killed(&mut qctx, entity_id, None)
            {
                tracing::warn!(
                    target: "buff",
                    "on_entity_killed({entity_id}) after buff death failed: {err}"
                );
            }
            if let Some(mut lp_ctx) =
                crate::helpers::level_play::LevelPlayContext::from_quest_ctx(&mut qctx)
                && let Err(err) = crate::helpers::level_play::on_entity_killed_with_conditions(
                    &mut lp_ctx,
                    entity_id,
                    None,
                )
            {
                tracing::warn!(
                    target: "level_play",
                    "on_entity_killed_with_conditions({entity_id}) after buff death failed: {err}"
                );
            }
        }
        Event::CombatEntityKilled { entity_id } => {
            let mut qctx = rt.as_quest_ctx();
            if let Err(err) =
                crate::helpers::quest_engine::events::on_entity_killed(&mut qctx, entity_id, None)
            {
                tracing::warn!(target: "damage", "on_entity_killed failed: {err}");
            }
            if let Some(mut lp_ctx) =
                crate::helpers::level_play::LevelPlayContext::from_quest_ctx(&mut qctx)
                && let Err(err) = crate::helpers::level_play::on_entity_killed_with_conditions(
                    &mut lp_ctx,
                    entity_id,
                    None,
                )
            {
                tracing::warn!(target: "level_play", "on_entity_killed failed: {err}");
            }
        }
        Event::CombatEntityHit {
            entity_id,
            hp_ratio,
        } => {
            let mut qctx = rt.as_quest_ctx();
            if let Err(err) =
                crate::helpers::quest_engine::events::on_entity_hit(&mut qctx, entity_id, hp_ratio)
            {
                tracing::warn!(target: "damage", "on_entity_hit failed: {err}");
            }
        }
        Event::QuestConditionStateChanged => {
            let mut qctx = rt.as_quest_ctx();
            if let Err(err) = crate::helpers::quest_engine::events::on_condition_state_changed(&mut qctx) {
                tracing::warn!(target: "quest", "onConditionStateChanged failed: {err}");
            }
        }
        Event::QuestFsmEntityStateChanged {
            config_id,
            state_name,
        } => {
            let mut qctx = rt.as_quest_ctx();
            if let Err(err) =
                crate::helpers::quest_engine::on_entity_state_changed(&mut qctx, config_id, &state_name)
            {
                tracing::warn!(target: "fsm", "onEntityStateChanged failed: {err}");
            }
        }
        Event::PlayerCharacterKilled { entity_id } => {
            if let Some(active_scene) = rt.scene.as_ref()
                && let Some(ent) = active_scene.entity(entity_id)
                && ent.config.entity_type
                    == crate::component::entity::small::EntityType::Player
                && ent.config.config_type
                    == crate::component::entity::small::ConfigType::Character
            {
                let cfg_id = ent.config.config_id;
                let cur_hp = ent.attribute.as_ref().map_or(0, |a| {
                    crate::helpers::attributes::get_attr_value(
                        a,
                        sonoro_proto::enums::EAttributeType::Life,
                    )
                    .max(0)
                });
                if let Some(ri) = rt.role_comp.role_map.get_mut(&cfg_id)
                    && ri.current_hp != Some(cur_hp)
                {
                    ri.current_hp = Some(cur_hp);
                    rt.events.enqueue(Event::RoleInfoModified {
                        player_id: active_scene.player_id,
                        role_id: cfg_id,
                    });
                    if !rt.role_comp.is_trial_role(cfg_id) {
                        rt.dirty_saves.mark_role_dirty(cfg_id);
                    }
                }
                rt.events.enqueue(Event::UpdateFormations {
                    player_id: active_scene.player_id,
                    formation_id: active_scene.formation_info.cur_formation,
                    role_ids: Vec::new(),
                });
            }
            {
                let mut qctx = rt.as_quest_ctx();
                if let Err(err) =
                    crate::helpers::quest_engine::events::on_condition_state_changed(&mut qctx)
                {
                    tracing::warn!(
                        target: "damage",
                        "on_condition_state_changed after player death failed: {err}"
                    );
                }
            }
            if let Some(active_scene) = rt.scene.as_ref()
                && crate::helpers::role::is_cur_formation_wiped(active_scene)
            {
                crate::helpers::role::maybe_push_party_wipe_notify(rt.sink, active_scene);
            }
        }
    }
    Ok(())
}
