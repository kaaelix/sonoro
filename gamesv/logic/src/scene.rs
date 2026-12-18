use std::collections::{HashMap, HashSet};
use std::io;
use std::sync::OnceLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use sonoro_common::fs::FileSystem;
use sonoro_gamesv_data::Assets;
use sonoro_gamesv_data::data_tables::{Table, create_buff_information};
use sonoro_gamesv_data::tables::gameplay_tag_remap::GameplayTagRemap;
use sonoro_gamesv_fs::explore_tools_info::ExploreToolsInfo;
use sonoro_gamesv_fs::file_util::load_or_create_zon;
use sonoro_gamesv_fs::formation_info::FormationInfo;
use sonoro_gamesv_fs::last_scene_info::LastSceneInfo;
use sonoro_gamesv_fs::scene_instance::SceneInstance;
use sonoro_proto::enums::{BtType, ERemoveEntityType, MotionType, TimerSetType};
use sonoro_proto::pb::{
    AiHateEntity, CombatCommon, CombatNotifyData, CombatNotifyDataMessageOneof,
    CombatReceiveData, CombatReceiveDataMessageOneof, CombatReceivePackNotify,
    EntityIsVisibleNotify, EntityRemoveInfo, FightBuffInformation, PlayerBattleStateChangeNotify,
    RemoveCombineRelationNotify, Rotator, TimerInfoPb, TransitionOptionPb, Vector,
    ActorVisibleNotify,
};

use crate::component::comp_util;
use crate::component::entity::attribute::AttributeComponent;
use crate::component::entity::fsm::FsmComponent;
use crate::component::entity::small::{EntityType, StateTagComponent};
use crate::component::entity::{EntityComponentStorage, TagComponent};
use crate::component::player::PlayerSceneComponent;
use crate::events::{BuffAdditionEntry, EntityHandle};
use crate::fsm::types::wake_reason;
use crate::helpers::attributes::{self, AttributeChangeType, AttributeValueType};
use crate::helpers::gameplay_tags;
use crate::scene_time::TimeInfo;
use crate::schedulers::fsm_wake_scheduler::{FsmWakeScheduler, WakeEntry, WakeKind};
use crate::schedulers::quest_timer_queue::QuestTimerQueue;
use crate::sink::PushSink;

pub fn now_millis() -> i64 {
    static EPOCH_ANCHOR: OnceLock<(i64, Instant)> = OnceLock::new();
    let &(base_unix_ms, base_instant) = EPOCH_ANCHOR.get_or_init(|| {
        let unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
        (unix_ms, Instant::now())
    });
    let elapsed_ms = i64::try_from(base_instant.elapsed().as_millis()).unwrap_or(i64::MAX);
    base_unix_ms.saturating_add(elapsed_ms)
}

#[derive(Debug, Clone, Default)]
pub struct DeferredJoinFlow {
    pub inc_id: i32,
    pub namespace: String,
    pub id: i32,
    pub state: i32,
}

#[derive(Debug, Clone)]
pub struct PendingConfirmDungeonTeleport {
    pub inc_id: i32,
    pub dungeon_id: i32,
    pub opt_pos: Option<[f32; 3]>,
    pub opt_rot: Option<[f32; 3]>,
    pub transition_option: Option<TransitionOptionPb>,
    pub gravity_dir: Option<[f32; 3]>,
    pub continue_save: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KilledRemovalEntry {
    pub entity_id: i64,
    pub due_ms: i64,
    pub remove_type: ERemoveEntityType,
}

#[derive(Debug, Clone)]
pub struct AsyncFlowEntry {
    pub inc_id: i64,
    pub quest_id: i32,
    pub node_id: i32,
    pub bt_type: BtType,
    pub flow_id: i32,
    pub state_id: i32,
    pub owner_entity_id: i64,
    pub flow_list_name: String,
    pub is_blocking_plot: bool,
    pub executed_action_ids: Vec<i32>,
    pub qte_defer_timed_out: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RangeTriggerState {
    pub in_range: bool,
    pub enter_fired: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DynamicInteractKind {
    #[default]
    None,
    Flow,
    Actions,
}

#[derive(Debug, Clone)]
pub struct DynamicInteractOption {
    pub option_guid: String,
    pub entity_net_id: i64,
    pub entity_config_id: i32,
    pub bt_type: BtType,
    pub quest_id: i32,
    pub node_id: i32,
    pub kind: DynamicInteractKind,
    pub flow_list_name: String,
    pub flow_id: i32,
    pub state_id: i32,
    pub actions_json: String,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct PlayBubbleRecord {
    pub entity_config_id: i32,
    pub action_guid: String,
}

#[derive(Debug, Clone)]
pub struct ActiveBtTimer {
    pub owner_id: i32,
    pub inc_id: i64,
    pub node_id: i32,
    pub timer_type: String,
    pub end_time_ms: i64,
    pub pause_time_ms: i64,
    pub paused: bool,
}

impl ActiveBtTimer {
    pub fn to_proto(&self) -> TimerInfoPb {
        TimerInfoPb {
            TimerType: self.timer_type.as_bytes().to_vec(),
            NodeId: self.node_id,
            EndTime: self.end_time_ms,
            PauseTime: self.pause_time_ms,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StateTagUpdate {
    pub old_tag_id: i32,
    pub new_tag_id: i32,
}

#[derive(Debug, Clone)]
pub struct ScenePendingFlow {
    pub bt_type: BtType,
    pub quest_id: i32,
    pub node_id: i32,
    pub flow_list_name: String,
    pub flow_id: i32,
    pub state_id: i32,
}

#[derive(Debug, Clone)]
pub struct PendingBtLevelEventMeta {
    pub ctx_type: sonoro_proto::enums::GameCtxType,
    pub full_actions: Vec<serde_json::Value>,
    pub start_offset: usize,
    pub condition_index: Option<i32>,
}

impl PendingBtLevelEventMeta {
    pub fn shifted(&self, advance: usize) -> Self {
        Self {
            ctx_type: self.ctx_type,
            full_actions: self.full_actions.clone(),
            start_offset: self.start_offset.saturating_add(advance),
            condition_index: self.condition_index,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PendingDeferredAction {
    pub flow_inc_id: Option<i64>,
    pub wait_due_ms: Option<i64>,
    pub bt_type: BtType,
    pub quest_id: i32,
    pub node_id: i32,
    pub self_entity_config_id: i32,
    pub actions: Vec<serde_json::Value>,
    pub level_event_meta: Option<PendingBtLevelEventMeta>,
    pub wait_for_client_ready: bool,
    pub wait_for_teleport_finish: bool,
}

#[derive(Debug, Clone)]
pub struct BtOccupation {
    pub bt_type: BtType,
    pub owner_id: i32,
    pub inc_id: i64,
    pub node_id: i32,
    pub resource_name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DebugSpawnRoute {
    pub source_map_id: i32,
    pub repeat_boss: bool,
    pub owner_count: usize,
}

impl DebugSpawnRoute {
    pub fn matches(self, source_map_id: i32, repeat_boss: bool) -> bool {
        self.source_map_id == source_map_id && self.repeat_boss == repeat_boss
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CombineRelation {
    pub target_entity_id: i64,
    pub part_index: i32,
    pub position: Vector,
    pub rotation: Rotator,
}

impl CombineRelation {
    pub fn matches(&self, other: &Self) -> bool {
        self.target_entity_id == other.target_entity_id
            && self.part_index == other.part_index
            && self.position == other.position
            && self.rotation == other.rotation
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CombineDetach {
    pub combine_entity_id: i64,
    pub target_entity_id: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CombineRegisterResult {
    Added,
    Existing,
}

#[derive(Debug, Clone)]
pub struct PendingEntityStateChange {
    pub entity_config_id: i64,
    pub expected_from_state: String,
    pub target_state: String,
    pub due_ms: i64,
}

#[derive(Debug, Clone)]
pub struct PendingDelayedActions {
    pub owner_id: i32,
    pub node_id: i32,
    pub self_entity_config_id: i32,
    pub bt_type: sonoro_proto::enums::BtType,
    pub actions: Vec<serde_json::Value>,
    pub due_ms: i64,
}

pub fn is_mobile_platform(platform: &[u8]) -> bool {
    platform.eq_ignore_ascii_case(b"android")
        || platform.eq_ignore_ascii_case(b"ios")
        || platform.eq_ignore_ascii_case(b"openharmony")
        || platform.eq_ignore_ascii_case(b"harmony")
}

#[derive(Debug)]
pub struct Scene {
    pub player_id: i32,
    pub instance_id: i32,
    pub last_passed_portal_id: i32,
    pub instance: SceneInstance,
    pub formation_info: FormationInfo,
    pub explore_tools_info: ExploreToolsInfo,
    pub entities: Vec<EntityComponentStorage>,
    pub net_id_map: HashMap<i64, usize>,
    pub scene_time: TimeInfo,
    pub active_battle_entities: HashSet<i64>,
    pub rewarded_kills: HashSet<i64>,
    pub fsm_hate_states: HashMap<i64, bool>,
    pub combine_relations: HashMap<i64, CombineRelation>,
    pub pending_combine_detaches: Vec<CombineDetach>,
    pub debug_spawn_routes: HashMap<i64, DebugSpawnRoute>,
    pub debug_spawn_route_owners: HashMap<i64, i64>,
    pub fsm_wakes: FsmWakeScheduler,
    pub player_in_battle: bool,
    pub force_in_battle: bool,
    pub battle_state_notified: bool,
    pub battle_state_dirty: bool,
    pub last_spatial_check_loc: [f32; 3],
    pub large_aoi_world_indices: Option<Vec<u32>>,
    pub last_quest_move_loc: [f32; 3],
    pub has_quest_move_loc: bool,
    pub player_movement_mode: i32,
    pub has_player_movement_mode: bool,
    pub player_motion_type: MotionType,
    pub has_player_motion: bool,
    pub active_sneak_id: i32,
    pub active_sneak_owner_id: i32,
    pub active_sneak_inc_id: i64,
    pub active_sneak_due_ms: i64,
    pub finished_sneak_nodes: HashSet<(i32, i32)>,
    pub alert_areas: HashMap<i32, crate::helpers::alert::AlertAreaRuntime>,
    pub roll_block_sessions: HashMap<i32, crate::helpers::roll_block::RollBlockSession>,
    pub next_roll_block_inc_id: i32,
    pub pending_state_changes: Vec<PendingEntityStateChange>,
    pub pending_delayed_actions: Vec<PendingDelayedActions>,
    pub world_controller_next_due_ms: Option<i64>,
    pub failed_dungeons: Vec<i32>,
    pub current_quest_node: i32,
    pub current_quest_id: i32,
    pub prologue_flow_started: bool,
    pub active_flow_inc_id: i64,
    pub active_flow_quest_id: i32,
    pub active_flow_node_id: i32,
    pub active_flow_bt_type: BtType,
    pub active_flow_list_name: String,
    pub active_flow_id: i32,
    pub active_flow_state_id: i32,
    pub active_flow_owner_entity_id: i64,
    pub active_flow_is_blocking_plot: bool,
    pub flow_next_state_id: i32,
    pub executed_flow_action_ids: Vec<i32>,
    pub pending_transition_instance_id: Option<i32>,
    pub operation_restriction_active: bool,
    /// Quest that issued the currently active SetPlayerOperationRestriction (0 = unknown/non-quest).
    pub operation_restriction_owner_quest: i32,
    pub next_action_inc_id: i32,
    pub client_black_screen_open: bool,
    pub client_black_screen_opened_ms: i64,
    pub client_black_screen_auto_clearable: bool,
    pub client_black_screen_keep_after_tree_end: bool,
    pub client_black_screen_keep_after_tree_rollback: bool,
    pub client_black_screen_min_hold_until_ms: i64,
    pub fade_out_pushed_seq: u64,
    pub recently_consumed_interact_entities: Vec<(i64, i64)>,
    pub join_scene_pushed: bool,
    pub scene_loading_finished: bool,
    pub deferred_join_sync_pending: bool,
    pub lp_post_load_sync_pending: bool,
    pub login_world_synced: bool,
    pub initial_login_map_synced: bool,
    pub synced_world_instance_id: Option<i32>,
    pub deferred_spatial_spawns_at_ms: Option<i64>,
    pub deferred_post_load_sync_at_ms: Option<i64>,
    pub deferred_post_load_run_world_sync: bool,
    pub deferred_post_load_skip_initial_map_push: bool,
    pub pending_join_transition_option: Option<sonoro_proto::pb::TransitionOptionPb>,
    pub deferred_join_flow: Option<DeferredJoinFlow>,
    pub deferred_teleport_notify: Option<sonoro_proto::pb::TeleportNotify>,
    pub client_teleport_in_flight_until_ms: Option<i64>,
    pub pending_teleport_origin: Option<([f32; 3], [f32; 3], i64)>,
    pub next_entity_id: i64,
    pub plot_added_rover_slot: Option<usize>,
    pub plot_saved_cur_role: i32,
    pub plot_saved_slot_role_id: i32,
    pub plot_saved_slot_entity_id: i64,
    /// Role entities of the Echo (Phantom) group while ChangePhantomFormation is in effect.
    pub phantom_role_entity_ids: Vec<i64>,
    pub phantom_formation_id: i32,
    /// Role of the Echo group the client switched to (SwitchRoleRequest); 0 = the battle role.
    pub phantom_cur_role: i32,
    pub pending_flows: Vec<ScenePendingFlow>,
    pub pending_deferred_actions: Vec<PendingDeferredAction>,
    pub quest_timers: QuestTimerQueue,
    pub lp_timers: QuestTimerQueue,
    pub fail_timers: QuestTimerQueue,
    pub lp_fail_timers: QuestTimerQueue,
    pub sent_lp_bt_trees: HashSet<i32>,
    pub lp_open_actions_fired: HashSet<i32>,
    pub lp_added_player_buffs: HashMap<i32, Vec<i64>>,
    pub suppressed_auto_enter_lps: HashSet<i32>,
    pub lp_repeater_cooldowns: HashMap<i64, i64>,
    pub repeater_counts: HashMap<i64, i32>,
    pub last_ready_quest_list: Option<Vec<i32>>,
    pub session_destroyed_quests: HashSet<i32>,
    pub last_ended_flow_quest_id: i32,
    pub bt_timers: Vec<ActiveBtTimer>,
    pub bt_occupations: Vec<BtOccupation>,
    pub save_node_keys: Vec<u64>,
    pub lp_save_node_keys: Vec<u64>,
    pub trial_role_ids: Vec<i32>,
    pub pending_killed_removals: Vec<KilledRemovalEntry>,
    pub killed_removal_retry_after_ms: i64,
    pub pending_buff_kills: Vec<i64>,
    pub dynamic_interact_options: Vec<DynamicInteractOption>,
    pub play_bubbles: Vec<PlayBubbleRecord>,
    pub player_range_states: HashMap<i64, RangeTriggerState>,
    pub fired_condition_listeners: HashSet<u64>,
    pub auto_interact_states: HashMap<i64, bool>,
    pub async_flows: Vec<AsyncFlowEntry>,
    pub active_async_blocking_flow_inc_id: i64,
    pub pending_role_exit_grace: HashMap<(i32, i32), (i32, i64, bool)>,
    pub lp_role_exit_grace_wakes: Vec<(i32, i64)>,
    pub recent_phantom_exited_ms: HashMap<i32, i64>,
    pub action_node_next_idx: HashMap<u64, usize>,
    pub lp_action_node_next_idx: HashMap<u64, usize>,
    pub lp_killed_entities: HashSet<u64>,
    pub fired_fix_actions: HashMap<(u8, i32, i32, usize), i64>,
    pub last_server_rollback_quest_id: i32,
    pub last_server_rollback_lp_id: i32,
    pub last_server_rollback_dedupe_quest_id: i32,
    pub rollback_enter_quest_ckpt_id: i32,
    pub rollback_enter_lp_ckpt_id: i32,
    pub last_server_rollback_ms: i64,
    pub last_lp_rollback: (i32, i32, i64),
    pub lp_rollback_history: HashMap<i32, (i32, i64, i64, u32)>,
    pub pre_flow_player_pos: Option<([f32; 3], [f32; 3])>,
    pub pre_flow_player_gravity: Option<[f32; 3]>,
    pub flow_teleported_player: bool,
    pub last_void_respawn_ms: i64,
    pub summoned_entities: HashMap<String, Vec<i64>>,
    pub prefab_entities: HashMap<String, Vec<i64>>,
    pub teleport_fall_immune_until_ms: i64,
    pub movement: crate::schedulers::MovementScheduler,
    pub level_ai_active_states: HashMap<i32, i32>,
    pub voxel_env: i32,
    pub client_tracks_entity_active: bool,
    pub client_is_mobile: bool,
    pub aoi_tracking_active: bool,
    pub client_visible_entities: HashSet<i64>,
    pub player_reported_range_state: HashMap<i32, bool>,
    pub flow_deferred_awake_ids: Vec<i32>,
    pub active_air_passage_cfg_ids: Vec<i32>,
    pub stashed_role_entities: HashMap<i32, i64>,
    pub login_rollback_gravity: Option<[f32; 3]>,
    pub pending_transition_gravity: Option<[f32; 3]>,
    pub login_pos_rolled_back: bool,
    pub login_prepositioned_pos: Option<[f32; 3]>,
    pub login_dismounted_vehicle: bool,
    pub last_waterfall_spline_end: Option<([f32; 3], i64)>,
    pub ban_map_sound_on_join: bool,
    pub ban_input_lift_deadlines: Vec<(BtType, i32, i64)>,
    pub pending_confirm_dungeon_teleport: Option<PendingConfirmDungeonTeleport>,
    pub stuck_check_states: HashMap<(u8, i32, i32, usize), (i64, i32)>,
    pub cheat_god_mode: bool,
    pub cheat_one_hit_kill: bool,
    pub cheat_damage_mult: i32,
    pub cheat_no_cd: bool,
    pub cheat_inf_stamina: bool,
    pub cheat_speed_mult: i32,
    pub cheat_atk_speed: i32,
    pub cheat_stat_boost: u8,
    pub coop_guest_mode: bool,
    pub coop_is_multi: bool,
    pub coop_role_entity_base: i64,
}

impl Scene {
    pub fn from_parts(
        player_id: i32,
        instance_id: i32,
        instance: SceneInstance,
        formation_info: FormationInfo,
        explore_tools_info: ExploreToolsInfo,
    ) -> Self {
        Self {
            player_id,
            instance_id,
            last_passed_portal_id: 0,
            instance,
            formation_info,
            explore_tools_info,
            entities: Vec::new(),
            net_id_map: HashMap::new(),
            scene_time: TimeInfo::default(),
            active_battle_entities: HashSet::new(),
            rewarded_kills: HashSet::new(),
            fsm_hate_states: HashMap::new(),
            combine_relations: HashMap::new(),
            pending_combine_detaches: Vec::new(),
            debug_spawn_routes: HashMap::new(),
            debug_spawn_route_owners: HashMap::new(),
            fsm_wakes: FsmWakeScheduler::new(),
            player_in_battle: false,
            force_in_battle: false,
            battle_state_notified: false,
            battle_state_dirty: false,
            last_spatial_check_loc: [0.0; 3],
            large_aoi_world_indices: None,
            last_quest_move_loc: [0.0; 3],
            has_quest_move_loc: false,
            player_movement_mode: 1,
            has_player_movement_mode: false,
            player_motion_type: MotionType::Spurt,
            has_player_motion: false,
            active_sneak_id: 0,
            active_sneak_owner_id: 0,
            active_sneak_inc_id: 0,
            active_sneak_due_ms: 0,
            finished_sneak_nodes: HashSet::new(),
            alert_areas: HashMap::new(),
            roll_block_sessions: HashMap::new(),
            next_roll_block_inc_id: 1,
            pending_state_changes: Vec::new(),
            pending_delayed_actions: Vec::new(),
            world_controller_next_due_ms: None,
            failed_dungeons: Vec::new(),
            current_quest_node: 19,
            current_quest_id: 139_000_025,
            prologue_flow_started: false,
            active_flow_inc_id: 0,
            active_flow_quest_id: 0,
            active_flow_node_id: 0,
            active_flow_bt_type: BtType::BtTypeQuest,
            active_flow_list_name: String::new(),
            active_flow_id: 0,
            active_flow_state_id: 0,
            active_flow_owner_entity_id: 0,
            active_flow_is_blocking_plot: false,
            flow_next_state_id: 0,
            executed_flow_action_ids: Vec::new(),
            pending_transition_instance_id: None,
            operation_restriction_active: false,
            operation_restriction_owner_quest: 0,
            next_action_inc_id: 1,
            client_black_screen_open: false,
            client_black_screen_opened_ms: 0,
            client_black_screen_auto_clearable: false,
            client_black_screen_keep_after_tree_end: false,
            client_black_screen_keep_after_tree_rollback: false,
            client_black_screen_min_hold_until_ms: 0,
            fade_out_pushed_seq: 0,
            recently_consumed_interact_entities: Vec::new(),
            join_scene_pushed: false,
            scene_loading_finished: false,
            deferred_join_sync_pending: false,
            lp_post_load_sync_pending: false,
            login_world_synced: false,
            initial_login_map_synced: false,
            synced_world_instance_id: None,
            deferred_spatial_spawns_at_ms: None,
            deferred_post_load_sync_at_ms: None,
            deferred_post_load_run_world_sync: false,
            deferred_post_load_skip_initial_map_push: false,
            pending_join_transition_option: None,
            deferred_join_flow: None,
            deferred_teleport_notify: None,
            client_teleport_in_flight_until_ms: None,
            pending_teleport_origin: None,
            next_entity_id: 1,
            plot_added_rover_slot: None,
            plot_saved_cur_role: 0,
            plot_saved_slot_role_id: 0,
            plot_saved_slot_entity_id: -1,
            phantom_role_entity_ids: Vec::new(),
            phantom_formation_id: 0,
            phantom_cur_role: 0,
            pending_flows: Vec::new(),
            pending_deferred_actions: Vec::new(),
            quest_timers: QuestTimerQueue::new(),
            lp_timers: QuestTimerQueue::new(),
            fail_timers: QuestTimerQueue::new(),
            lp_fail_timers: QuestTimerQueue::new(),
            sent_lp_bt_trees: HashSet::new(),
            lp_open_actions_fired: HashSet::new(),
            lp_added_player_buffs: HashMap::new(),
            suppressed_auto_enter_lps: HashSet::new(),
            lp_repeater_cooldowns: HashMap::new(),
            repeater_counts: HashMap::new(),
            last_ready_quest_list: None,
            session_destroyed_quests: HashSet::new(),
            last_ended_flow_quest_id: 0,
            bt_timers: Vec::new(),
            bt_occupations: Vec::new(),
            save_node_keys: Vec::new(),
            lp_save_node_keys: Vec::new(),
            trial_role_ids: Vec::new(),
            pending_killed_removals: Vec::new(),
            killed_removal_retry_after_ms: 0,
            pending_buff_kills: Vec::new(),
            dynamic_interact_options: Vec::new(),
            play_bubbles: Vec::new(),
            player_range_states: HashMap::new(),
            fired_condition_listeners: HashSet::new(),
            auto_interact_states: HashMap::new(),
            async_flows: Vec::new(),
            active_async_blocking_flow_inc_id: 0,
            pending_role_exit_grace: HashMap::new(),
            lp_role_exit_grace_wakes: Vec::new(),
            recent_phantom_exited_ms: HashMap::new(),
            action_node_next_idx: HashMap::new(),
            lp_action_node_next_idx: HashMap::new(),
            lp_killed_entities: HashSet::new(),
            fired_fix_actions: HashMap::new(),
            last_server_rollback_quest_id: 0,
            last_server_rollback_lp_id: 0,
            last_server_rollback_dedupe_quest_id: 0,
            rollback_enter_quest_ckpt_id: 0,
            rollback_enter_lp_ckpt_id: 0,
            last_server_rollback_ms: 0,
            last_lp_rollback: (0, 0, 0),
            lp_rollback_history: HashMap::new(),
            pre_flow_player_pos: None,
            pre_flow_player_gravity: None,
            flow_teleported_player: false,
            last_void_respawn_ms: 0,
            summoned_entities: HashMap::new(),
            prefab_entities: HashMap::new(),
            teleport_fall_immune_until_ms: 0,
            movement: crate::schedulers::MovementScheduler::new(),
            level_ai_active_states: HashMap::new(),
            voxel_env: 0,
            client_tracks_entity_active: false,
            client_is_mobile: false,
            aoi_tracking_active: false,
            client_visible_entities: HashSet::new(),
            player_reported_range_state: HashMap::new(),
            flow_deferred_awake_ids: Vec::new(),
            active_air_passage_cfg_ids: Vec::new(),
            stashed_role_entities: HashMap::new(),
            login_rollback_gravity: None,
            pending_transition_gravity: None,
            login_pos_rolled_back: false,
            login_prepositioned_pos: None,
            login_dismounted_vehicle: false,
            last_waterfall_spline_end: None,
            ban_map_sound_on_join: false,
            ban_input_lift_deadlines: Vec::new(),
            pending_confirm_dungeon_teleport: None,
            stuck_check_states: HashMap::new(),
            cheat_god_mode: false,
            cheat_one_hit_kill: false,
            cheat_damage_mult: 1,
            cheat_no_cd: false,
            cheat_inf_stamina: false,
            cheat_speed_mult: 100,
            cheat_atk_speed: 100,
            cheat_stat_boost: 0,
            coop_guest_mode: false,
            coop_is_multi: false,
            coop_role_entity_base: 0,
        }
    }

    pub fn apply_active_cheat_attrs(&self, attr_comp: &mut AttributeComponent) {
        use sonoro_proto::enums::EAttributeType;
        let set_attr = |ac: &mut AttributeComponent, ty: EAttributeType, val: i32| {
            let _ = attributes::change_attr(
                ac,
                ty,
                AttributeChangeType::Override,
                AttributeValueType::Base,
                val,
            );
            let _ = attributes::change_attr(
                ac,
                ty,
                AttributeChangeType::Override,
                AttributeValueType::Current,
                val,
            );
        };
        if self.cheat_no_cd {
            set_attr(attr_comp, EAttributeType::CdReduse, 0);
        }
        if self.cheat_inf_stamina {
            set_attr(attr_comp, EAttributeType::StrengthMax, 100_000);
            set_attr(attr_comp, EAttributeType::Strength, 100_000);
            set_attr(attr_comp, EAttributeType::StrengthRecover, 100_000);
        }
        if self.cheat_speed_mult != 100 {
            set_attr(
                attr_comp,
                EAttributeType::SpeedRatio,
                self.cheat_speed_mult.clamp(50, 500) * 100,
            );
        }
        if self.cheat_atk_speed != 100 {
            let scaled = self.cheat_atk_speed.clamp(50, 200) * 100;
            set_attr(attr_comp, EAttributeType::AutoAttackSpeed, scaled);
            set_attr(attr_comp, EAttributeType::CastAttackSpeed, scaled);
        }
        if self.cheat_stat_boost > 0 {
            let (bonus_atk, target_cd) = if self.cheat_stat_boost >= 2 {
                (50_000, 50_000)
            } else {
                (10_000, 35_000)
            };
            let cur_atk = attributes::get_attr_value(attr_comp, EAttributeType::Atk);
            set_attr(attr_comp, EAttributeType::Atk, cur_atk.saturating_add(bonus_atk));
            set_attr(attr_comp, EAttributeType::Crit, 10_000);
            let cur_cd = attributes::get_attr_value(attr_comp, EAttributeType::CritDamage);
            set_attr(attr_comp, EAttributeType::CritDamage, cur_cd.max(target_cd));
            let cur_er = attributes::get_attr_value(attr_comp, EAttributeType::EnergyEfficiency);
            set_attr(
                attr_comp,
                EAttributeType::EnergyEfficiency,
                cur_er.max(30_000),
            );
        }
    }

    pub fn apply_active_cheat_attrs_at(&mut self, entity_idx: usize) {
        if let Some(mut attr_comp) = self
            .entities
            .get_mut(entity_idx)
            .and_then(|e| e.attribute.take())
        {
            self.apply_active_cheat_attrs(&mut attr_comp);
            self.entities[entity_idx].attribute = Some(attr_comp);
        }
    }

    pub fn init(fs: &FileSystem, player_id: i32, instance_id: i32) -> io::Result<Self> {
        let mut instance = load_or_create_zon::<SceneInstance>(
            fs,
            &format!("player/{player_id}/scene/{instance_id}/instance"),
        )?;
        if instance.owner_id == 0 {
            instance.owner_id = player_id;
        }
        instance.buff_handle = 0;

        let formation_info =
            load_or_create_zon::<FormationInfo>(fs, &format!("player/{player_id}/formation_info"))?;
        let explore_tools_info = load_or_create_zon::<ExploreToolsInfo>(
            fs,
            &format!("player/{player_id}/explore_tools_info"),
        )?;

        let scene = Self::from_parts(
            player_id,
            instance_id,
            instance,
            formation_info,
            explore_tools_info,
        );
        scene.clear_entities(fs)?;
        Ok(scene)
    }

    pub fn clear_entities(&self, fs: &FileSystem) -> io::Result<()> {
        fs.delete_tree(&format!(
            "player/{}/scene/{}/entity",
            self.player_id, self.instance_id
        ))
    }

    pub fn entity_handle(&self, net_id: i64) -> Option<EntityHandle> {
        let &index = self.net_id_map.get(&net_id)?;
        let storage = self.entities.get(index)?;
        if storage.net_id != net_id {
            return None;
        }
        Some(EntityHandle { index, net_id })
    }

    pub fn entity_mut(&mut self, net_id: i64) -> Option<&mut EntityComponentStorage> {
        let &index = self.net_id_map.get(&net_id)?;
        let storage = self.entities.get_mut(index)?;
        (storage.net_id == net_id).then_some(storage)
    }

    /// Returns true while a scene transition (`LeaveScene` -> `InitialSceneJoin`)
    /// or client scene load (`JoinSceneNotify` -> `SceneLoadingFinishRequest`) is in flight.
    #[inline]
    pub fn is_scene_loading_or_transitioning(&self) -> bool {
        self.pending_transition_instance_id.is_some()
            || self.deferred_join_sync_pending
            || (self.join_scene_pushed && !self.scene_loading_finished)
    }

    pub fn entity(&self, net_id: i64) -> Option<&EntityComponentStorage> {
        let &index = self.net_id_map.get(&net_id)?;
        let storage = self.entities.get(index)?;
        (storage.net_id == net_id).then_some(storage)
    }

    pub fn set_active_flow(
        &mut self,
        inc_id: i64,
        quest_id: i32,
        node_id: i32,
        flow_list_name: &str,
        flow_id: i32,
        state_id: i32,
    ) {
        self.set_active_flow_for_bt(
            inc_id,
            BtType::BtTypeQuest,
            quest_id,
            node_id,
            flow_list_name,
            flow_id,
            state_id,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_active_flow_for_bt(
        &mut self,
        inc_id: i64,
        bt_type: BtType,
        quest_id: i32,
        node_id: i32,
        flow_list_name: &str,
        flow_id: i32,
        state_id: i32,
    ) {
        let name = flow_list_name.to_string();
        let saved_pre_flow = if self.active_flow_inc_id != 0 {
            self.pre_flow_player_pos
        } else {
            self.instance.players.first().map(|p| (p.location, p.rotation))
        };
        let saved_pre_flow_grav = if self.active_flow_inc_id != 0 {
            self.pre_flow_player_gravity
        } else {
            self.current_role_gravity()
        };
        let saved_teleported = if self.active_flow_inc_id != 0 {
            self.flow_teleported_player
        } else {
            false
        };
        self.clear_active_flow();
        self.active_async_blocking_flow_inc_id = 0;
        self.pre_flow_player_pos = saved_pre_flow;
        self.pre_flow_player_gravity = saved_pre_flow_grav;
        self.flow_teleported_player = saved_teleported;
        self.active_flow_inc_id = inc_id;
        self.active_flow_bt_type = bt_type;
        self.active_flow_quest_id = quest_id;
        self.active_flow_node_id = node_id;
        self.active_flow_list_name = name;
        self.active_flow_id = flow_id;
        self.active_flow_state_id = state_id;
        self.active_flow_is_blocking_plot = true;
        for entry in &mut self.pending_deferred_actions {
            if entry.wait_due_ms.is_none()
                && entry.flow_inc_id.is_none()
                && entry.bt_type == bt_type
                && entry.quest_id == quest_id
                && entry.node_id == node_id
            {
                entry.flow_inc_id = Some(inc_id);
            }
        }
    }

    pub fn is_flow_active_for_node(&self, bt_type: BtType, owner_id: i32, node_id: i32) -> bool {
        self.active_flow_inc_id != 0
            && self.active_flow_bt_type == bt_type
            && self.active_flow_quest_id == owner_id
            && self.active_flow_node_id == node_id
    }

    pub fn clear_active_flow(&mut self) {
        self.active_flow_list_name.clear();
        self.active_flow_inc_id = 0;
        self.active_flow_quest_id = 0;
        self.active_flow_node_id = 0;
        self.active_flow_bt_type = BtType::BtTypeQuest;
        self.active_flow_id = 0;
        self.active_flow_state_id = 0;
        self.active_flow_owner_entity_id = 0;
        self.active_flow_is_blocking_plot = false;
        self.flow_next_state_id = 0;
        self.pre_flow_player_pos = None;
        self.pre_flow_player_gravity = None;
        self.flow_teleported_player = false;
        self.executed_flow_action_ids.clear();
        self.flow_deferred_awake_ids.clear();
    }

    pub fn mark_flow_action_executed(&mut self, action_id: i32) {
        if action_id > 0 && !self.has_flow_action_executed(action_id) {
            self.executed_flow_action_ids.push(action_id);
        }
    }

    pub fn has_flow_action_executed(&self, action_id: i32) -> bool {
        action_id > 0 && self.executed_flow_action_ids.contains(&action_id)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_async_flow(
        &mut self,
        inc_id: i64,
        quest_id: i32,
        node_id: i32,
        bt_type: BtType,
        flow_list_name: &str,
        flow_id: i32,
        state_id: i32,
        owner_entity_id: i64,
        is_blocking_plot: bool,
    ) {
        if inc_id == 0 {
            return;
        }
        while self.async_flows.len() >= 32 {
            let removed = self.async_flows.remove(0);
            if removed.inc_id == self.active_async_blocking_flow_inc_id {
                self.active_async_blocking_flow_inc_id = 0;
            }
        }
        if is_blocking_plot {
            self.active_async_blocking_flow_inc_id = inc_id;
        }
        self.async_flows.push(AsyncFlowEntry {
            inc_id,
            quest_id,
            node_id,
            bt_type,
            flow_id,
            state_id,
            owner_entity_id,
            flow_list_name: flow_list_name.to_string(),
            is_blocking_plot,
            executed_action_ids: Vec::new(),
            qte_defer_timed_out: false,
        });
    }

    pub fn find_async_flow(&mut self, inc_id: i64) -> Option<&mut AsyncFlowEntry> {
        if inc_id == 0 {
            return None;
        }
        self.async_flows.iter_mut().find(|af| af.inc_id == inc_id)
    }

    pub fn take_async_flow(&mut self, inc_id: i64) -> Option<AsyncFlowEntry> {
        if inc_id == 0 {
            return None;
        }
        let pos = self.async_flows.iter().position(|af| af.inc_id == inc_id)?;
        let entry = self.async_flows.swap_remove(pos);
        if entry.inc_id == self.active_async_blocking_flow_inc_id {
            self.active_async_blocking_flow_inc_id = 0;
        }
        Some(entry)
    }

    pub fn mark_async_flow_action_executed(&mut self, inc_id: i64, action_id: i32) {
        if action_id > 0
            && let Some(af) = self.find_async_flow(inc_id)
            && !af.executed_action_ids.contains(&action_id)
        {
            af.executed_action_ids.push(action_id);
        }
    }

    pub fn has_any_active_blocking_flow(&self) -> bool {
        (self.active_flow_inc_id != 0 && self.active_flow_is_blocking_plot)
            || self.active_async_blocking_flow_inc_id != 0
    }

    pub fn has_active_blocking_flow_for_bt(&self, bt_type: BtType, owner_id: i32) -> bool {
        (self.active_flow_inc_id != 0
            && self.active_flow_is_blocking_plot
            && self.active_flow_bt_type == bt_type
            && self.active_flow_quest_id == owner_id)
            || self.async_flows.iter().any(|af| {
                af.is_blocking_plot && af.bt_type == bt_type && af.quest_id == owner_id
            })
    }

    pub fn set_phantom_cur_role(
        &mut self,
        next_role: i32,
        assets: Option<&sonoro_gamesv_data::Assets>,
        now_ms: i64,
    ) {
        let prev = self.phantom_cur_role;
        if prev > 0 && prev != next_role {
            let prev_base = crate::helpers::condition::resolve_role_base_id(assets, prev);
            self.recent_phantom_exited_ms.insert(prev, now_ms);
            self.recent_phantom_exited_ms.insert(prev_base, now_ms);
            self.mark_role_exit_grace_entered(|rid| rid == prev || rid == prev_base);
        }
        if next_role > 0 {
            let next_base = crate::helpers::condition::resolve_role_base_id(assets, next_role);
            self.recent_phantom_exited_ms.remove(&next_role);
            self.recent_phantom_exited_ms.remove(&next_base);
            self.mark_role_exit_grace_entered(|rid| rid == next_role || rid == next_base);
        }
        self.phantom_cur_role = next_role;
    }

    /// Prevents `CheckCurrentRole Ne <phantom>` listeners from completing in 0ms before the client
    /// finishes activating the phantom entity and reporting the role switch.
    pub fn arm_or_check_role_exit_grace(
        &mut self,
        owner_id: i32,
        node_id: i32,
        role_id: i32,
        now_ms: i64,
    ) -> bool {
        const RECENT_PHANTOM_EXIT_WINDOW_MS: i64 = 5_000;
        if self
            .recent_phantom_exited_ms
            .get(&role_id)
            .is_some_and(|&exited_ms| now_ms.saturating_sub(exited_ms) <= RECENT_PHANTOM_EXIT_WINDOW_MS)
        {
            return true;
        }
        let key = (owner_id, node_id);
        match self.pending_role_exit_grace.get_mut(&key) {
            None => {
                self.pending_role_exit_grace
                    .insert(key, (role_id, now_ms, false));
                false
            }
            Some(entry) if entry.0 != role_id => {
                *entry = (role_id, now_ms, false);
                false
            }
            // Wait until the phantom transformation was actually entered and exited;
            // never auto-expire after a fixed timer while camera/QTE is still playing.
            Some(entry) => entry.2,
        }
    }

    pub fn mark_role_exit_grace_entered(&mut self, mut matches_role: impl FnMut(i32) -> bool) {
        for (_, (role_id, _, entered)) in &mut self.pending_role_exit_grace {
            if !*entered && matches_role(*role_id) {
                *entered = true;
            }
        }
    }

    pub fn clear_role_exit_grace_for_node(&mut self, owner_id: i32, node_id: i32) {
        self.pending_role_exit_grace.remove(&(owner_id, node_id));
    }

    pub fn clear_role_exit_grace_for_owner(&mut self, owner_id: i32) {
        self.pending_role_exit_grace
            .retain(|&(oid, _), _| oid != owner_id);
        self.lp_role_exit_grace_wakes
            .retain(|&(oid, _)| oid != owner_id);
    }

    pub fn pop_due_lp_role_exit_grace_owners(&mut self, now_ms: i64) -> Vec<i32> {
        let mut owners = Vec::new();
        let mut i = self.lp_role_exit_grace_wakes.len();
        while i > 0 {
            i -= 1;
            if self.lp_role_exit_grace_wakes[i].1 <= now_ms {
                let (oid, _) = self.lp_role_exit_grace_wakes.swap_remove(i);
                if !owners.contains(&oid) {
                    owners.push(oid);
                }
            }
        }
        owners
    }

    pub fn has_pending_black_screen_transition(&self) -> bool {
        !self.pending_flows.is_empty() || !self.pending_deferred_actions.is_empty()
    }

    pub fn clear_active_async_blocking_flow(&mut self) {
        self.active_async_blocking_flow_inc_id = 0;
    }

    pub fn mark_client_black_screen_open(&mut self, now_ms: i64, auto_clearable: bool) {
        self.mark_client_black_screen_with_policy(now_ms, now_ms, auto_clearable, false, false);
    }

    pub fn mark_client_black_screen_with_policy(
        &mut self,
        now_ms: i64,
        min_hold_until_ms: i64,
        auto_clearable: bool,
        keep_after_tree_end: bool,
        keep_after_tree_rollback: bool,
    ) {
        let was_open = self.client_black_screen_open;
        self.client_black_screen_open = true;
        if !was_open || self.client_black_screen_opened_ms == 0 {
            self.client_black_screen_opened_ms = now_ms;
        }
        self.client_black_screen_min_hold_until_ms = self
            .client_black_screen_min_hold_until_ms
            .max(min_hold_until_ms);
        if keep_after_tree_end {
            self.client_black_screen_keep_after_tree_end = true;
            self.client_black_screen_auto_clearable = false;
        } else {
            self.client_black_screen_auto_clearable |= auto_clearable;
        }
        if keep_after_tree_rollback {
            self.client_black_screen_keep_after_tree_rollback = true;
        }
    }

    pub fn clear_client_black_screen_flags(&mut self) {
        self.client_black_screen_open = false;
        self.client_black_screen_opened_ms = 0;
        self.client_black_screen_auto_clearable = false;
        self.client_black_screen_keep_after_tree_end = false;
        self.client_black_screen_keep_after_tree_rollback = false;
        self.client_black_screen_min_hold_until_ms = 0;
    }

    pub fn record_fade_out_pushed(&mut self) {
        self.fade_out_pushed_seq = self.fade_out_pushed_seq.wrapping_add(1);
    }

    pub fn record_consumed_interact_entity(&mut self, net_id: i64, now_ms: i64) {
        self.recently_consumed_interact_entities
            .retain(|(id, ts)| *id != net_id && now_ms.saturating_sub(*ts) <= 3_000);
        if self.recently_consumed_interact_entities.len() >= 32 {
            let drain = self.recently_consumed_interact_entities.len() - 31;
            self.recently_consumed_interact_entities.drain(0..drain);
        }
        self.recently_consumed_interact_entities
            .push((net_id, now_ms));
    }

    pub fn was_recently_consumed_interact_entity(&self, net_id: i64, now_ms: i64) -> bool {
        self.recently_consumed_interact_entities
            .iter()
            .any(|(id, ts)| *id == net_id && now_ms.saturating_sub(*ts) <= 3_000)
    }

    fn action_node_progress_map(&self, bt_type: BtType) -> &HashMap<u64, usize> {
        if bt_type == BtType::BtTypeLevelPlay {
            &self.lp_action_node_next_idx
        } else {
            &self.action_node_next_idx
        }
    }

    fn action_node_progress_map_mut(&mut self, bt_type: BtType) -> &mut HashMap<u64, usize> {
        if bt_type == BtType::BtTypeLevelPlay {
            &mut self.lp_action_node_next_idx
        } else {
            &mut self.action_node_next_idx
        }
    }

    pub fn get_action_node_next_idx(&self, bt_type: BtType, owner_id: i32, node_id: i32) -> Option<usize> {
        let k = save_node_key(owner_id, node_id);
        self.action_node_progress_map(bt_type).get(&k).copied()
    }

    pub fn set_action_node_next_idx(&mut self, bt_type: BtType, owner_id: i32, node_id: i32, idx: usize) {
        let k = save_node_key(owner_id, node_id);
        self.action_node_progress_map_mut(bt_type).insert(k, idx);
    }

    pub fn remove_action_node_next_idx(&mut self, bt_type: BtType, owner_id: i32, node_id: i32) {
        let k = save_node_key(owner_id, node_id);
        self.action_node_progress_map_mut(bt_type).remove(&k);
    }

    pub fn paused_action_node_ids_for_bt(&self, bt_type: BtType, owner_id: i32) -> Vec<i32> {
        let prefix = ((owner_id as u32) as u64) << 32;
        let mask = 0xFFFF_FFFF_0000_0000u64;
        self.action_node_progress_map(bt_type)
            .keys()
            .filter_map(|&k| ((k & mask) == prefix).then_some((k & 0xFFFF_FFFF) as i32))
            .collect()
    }

    pub fn has_any_action_node_progress_for_bt(&self, bt_type: BtType, owner_id: i32) -> bool {
        let prefix = ((owner_id as u32) as u64) << 32;
        let mask = 0xFFFF_FFFF_0000_0000u64;
        self.action_node_progress_map(bt_type)
            .keys()
            .any(|&k| (k & mask) == prefix)
    }

    pub fn has_any_paused_action_node(&self) -> bool {
        !self.action_node_next_idx.is_empty() || !self.lp_action_node_next_idx.is_empty()
    }

    pub fn clear_action_node_progress_for_bt(&mut self, bt_type: BtType, owner_id: i32) {
        let prefix = ((owner_id as u32) as u64) << 32;
        let mask = 0xFFFF_FFFF_0000_0000u64;
        self.action_node_progress_map_mut(bt_type)
            .retain(|&k, _| (k & mask) != prefix);
    }

    pub fn clear_action_node_progress_for_owner(&mut self, owner_id: i32) {
        self.clear_action_node_progress_for_bt(BtType::BtTypeQuest, owner_id);
    }

    pub fn clear_stuck_checks_for_node(&mut self, bt_type: BtType, owner_id: i32, node_id: i32) {
        let bt = bt_type as u8;
        self.stuck_check_states
            .retain(|&(k_bt, k_oid, k_nid, _), _| !(k_bt == bt && k_oid == owner_id && k_nid == node_id));
    }

    pub fn clear_stuck_checks_for_bt(&mut self, bt_type: BtType, owner_id: i32) {
        let bt = bt_type as u8;
        self.stuck_check_states
            .retain(|&(k_bt, k_oid, _, _), _| !(k_bt == bt && k_oid == owner_id));
    }

    pub fn set_pending_confirm_dungeon_teleport(
        &mut self,
        pending: PendingConfirmDungeonTeleport,
    ) {
        self.pending_confirm_dungeon_teleport = Some(pending);
    }

    pub fn take_pending_confirm_dungeon_teleport(
        &mut self,
        inc_id: i32,
    ) -> Option<PendingConfirmDungeonTeleport> {
        let matches = self
            .pending_confirm_dungeon_teleport
            .as_ref()
            .is_some_and(|p| inc_id == 0 || p.inc_id == inc_id);
        if matches {
            self.pending_confirm_dungeon_teleport.take()
        } else {
            None
        }
    }

    pub fn clear_server_rollback_enter_state(&mut self, bt_type: BtType, owner_id: i32) {
        match bt_type {
            BtType::BtTypeLevelPlay => {
                if owner_id == 0 || self.last_server_rollback_lp_id == owner_id {
                    self.last_server_rollback_lp_id = 0;
                    self.rollback_enter_lp_ckpt_id = 0;
                }
            }
            _ => {
                if owner_id == 0 || self.last_server_rollback_quest_id == owner_id {
                    self.last_server_rollback_quest_id = 0;
                    self.rollback_enter_quest_ckpt_id = 0;
                }
            }
        }
    }

    pub fn arm_ban_input_lift(&mut self, bt_type: BtType, owner_id: i32, due_ms: i64) {
        self.ban_input_lift_deadlines.push((bt_type, owner_id, due_ms));
    }

    pub fn arm_stuck_checks_for_node(
        &mut self,
        bt_type: BtType,
        owner_id: i32,
        node_id: i32,
        node_data: &serde_json::Value,
        now_ms: i64,
    ) {
        let Some(checks) = node_data.get("StuckCheck").and_then(serde_json::Value::as_array)
        else {
            return;
        };
        let bt_key = bt_type as u8;
        for (idx, entry) in checks.iter().enumerate() {
            let Some(obj) = entry.as_object() else {
                continue;
            };
            let interval_ms = obj
                .get("TriggerInterval")
                .and_then(|v| v.as_f64())
                .map(|s| (s * 1000.0).round().max(1_000.0) as i64)
                .unwrap_or(10_000);
            self.stuck_check_states
                .entry((bt_key, owner_id, node_id, idx))
                .or_insert((now_ms + interval_ms, 0));
        }
    }

    pub fn pop_due_ban_input_lifts(&mut self, now_ms: i64) -> Vec<(BtType, i32)> {
        let mut popped = Vec::new();
        let mut i = self.ban_input_lift_deadlines.len();
        while i > 0 {
            i -= 1;
            if self.ban_input_lift_deadlines[i].2 <= now_ms {
                let (bt_type, owner_id, _) = self.ban_input_lift_deadlines.swap_remove(i);
                popped.push((bt_type, owner_id));
            }
        }
        popped
    }

    pub fn has_pending_flow_for_bt_node(&self, bt_type: BtType, quest_id: i32, node_id: i32) -> bool {
        self.pending_flows
            .iter()
            .any(|q| q.bt_type == bt_type && q.quest_id == quest_id && q.node_id == node_id)
    }

    pub fn has_pending_or_deferred_flow_for_bt_node(
        &self,
        bt_type: BtType,
        quest_id: i32,
        node_id: i32,
    ) -> bool {
        self.is_flow_active_for_node(bt_type, quest_id, node_id)
            || self.has_pending_flow_for_bt_node(bt_type, quest_id, node_id)
            || self.pending_deferred_actions.iter().any(|e| {
                e.bt_type == bt_type
                    && e.quest_id == quest_id
                    && e.node_id == node_id
                    && e.actions
                        .iter()
                        .any(crate::helpers::quest_engine::triggers::is_sync_play_flow_action)
            })
    }

    pub fn has_pending_flow_for_node(&self, quest_id: i32, node_id: i32) -> bool {
        self.has_pending_flow_for_bt_node(BtType::BtTypeQuest, quest_id, node_id)
    }

    pub fn enqueue_pending_flow(
        &mut self,
        quest_id: i32,
        node_id: i32,
        flow_list_name: &str,
        flow_id: i32,
        state_id: i32,
    ) {
        self.enqueue_pending_flow_with_bt(
            BtType::BtTypeQuest,
            quest_id,
            node_id,
            flow_list_name,
            flow_id,
            state_id,
        );
    }

    pub fn enqueue_pending_flow_with_bt(
        &mut self,
        bt_type: BtType,
        quest_id: i32,
        node_id: i32,
        flow_list_name: &str,
        flow_id: i32,
        state_id: i32,
    ) {
        if self.active_flow_inc_id != 0
            && self.active_flow_bt_type == bt_type
            && self.active_flow_quest_id == quest_id
            && self.active_flow_node_id == node_id
            && self.active_flow_id == flow_id
            && self.active_flow_state_id == state_id
            && self.active_flow_list_name == flow_list_name
        {
            return;
        }
        if self.pending_flows.iter().any(|q| {
            q.bt_type == bt_type
                && q.quest_id == quest_id
                && q.node_id == node_id
                && q.flow_id == flow_id
                && q.state_id == state_id
                && q.flow_list_name == flow_list_name
        }) {
            return;
        }
        self.pending_flows.push(ScenePendingFlow {
            bt_type,
            quest_id,
            node_id,
            flow_list_name: flow_list_name.to_string(),
            flow_id,
            state_id,
        });
    }

    pub fn pop_pending_flow(&mut self) -> Option<ScenePendingFlow> {
        if self.pending_flows.is_empty() {
            None
        } else {
            Some(self.pending_flows.remove(0))
        }
    }

    pub fn clear_pending_flows(&mut self) {
        self.pending_flows.clear();
    }

    pub fn enqueue_post_flow_actions(
        &mut self,
        flow_inc_id: Option<i64>,
        bt_type: BtType,
        quest_id: i32,
        node_id: i32,
        self_entity_config_id: i32,
        actions: Vec<serde_json::Value>,
    ) {
        self.enqueue_post_flow_actions_with_meta(
            flow_inc_id,
            bt_type,
            quest_id,
            node_id,
            self_entity_config_id,
            actions,
            None,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn enqueue_post_flow_actions_with_meta(
        &mut self,
        flow_inc_id: Option<i64>,
        bt_type: BtType,
        quest_id: i32,
        node_id: i32,
        self_entity_config_id: i32,
        actions: Vec<serde_json::Value>,
        level_event_meta: Option<PendingBtLevelEventMeta>,
    ) {
        if actions.is_empty() {
            return;
        }
        self.pending_deferred_actions.push(PendingDeferredAction {
            flow_inc_id,
            wait_due_ms: None,
            bt_type,
            quest_id,
            node_id,
            self_entity_config_id,
            actions,
            level_event_meta,
            wait_for_client_ready: false,
            wait_for_teleport_finish: false,
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn enqueue_post_flow_or_timeout_actions_with_meta(
        &mut self,
        flow_inc_id: i64,
        due_ms: i64,
        bt_type: BtType,
        quest_id: i32,
        node_id: i32,
        self_entity_config_id: i32,
        actions: Vec<serde_json::Value>,
        level_event_meta: Option<PendingBtLevelEventMeta>,
    ) {
        if actions.is_empty() {
            return;
        }
        self.pending_deferred_actions.push(PendingDeferredAction {
            flow_inc_id: Some(flow_inc_id),
            wait_due_ms: Some(due_ms),
            bt_type,
            quest_id,
            node_id,
            self_entity_config_id,
            actions,
            level_event_meta,
            wait_for_client_ready: false,
            wait_for_teleport_finish: false,
        });
    }

    pub fn enqueue_wait_actions(
        &mut self,
        due_ms: i64,
        bt_type: BtType,
        quest_id: i32,
        node_id: i32,
        self_entity_config_id: i32,
        actions: Vec<serde_json::Value>,
    ) {
        self.enqueue_wait_actions_with_meta(
            due_ms,
            bt_type,
            quest_id,
            node_id,
            self_entity_config_id,
            actions,
            None,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn enqueue_wait_actions_with_meta(
        &mut self,
        due_ms: i64,
        bt_type: BtType,
        quest_id: i32,
        node_id: i32,
        self_entity_config_id: i32,
        actions: Vec<serde_json::Value>,
        level_event_meta: Option<PendingBtLevelEventMeta>,
    ) {
        if actions.is_empty() {
            return;
        }
        self.pending_deferred_actions.push(PendingDeferredAction {
            flow_inc_id: None,
            wait_due_ms: Some(due_ms),
            bt_type,
            quest_id,
            node_id,
            self_entity_config_id,
            actions,
            level_event_meta,
            wait_for_client_ready: false,
            wait_for_teleport_finish: false,
        });
    }

    pub fn enqueue_bt_node_wait(
        &mut self,
        due_ms: i64,
        bt_type: BtType,
        quest_id: i32,
        node_id: i32,
    ) {
        self.pending_deferred_actions.push(PendingDeferredAction {
            flow_inc_id: None,
            wait_due_ms: Some(due_ms),
            bt_type,
            quest_id,
            node_id,
            self_entity_config_id: 0,
            actions: Vec::new(),
            level_event_meta: None,
            wait_for_client_ready: false,
            wait_for_teleport_finish: false,
        });
    }

    pub fn enqueue_bt_client_ready_wait(
        &mut self,
        due_ms: i64,
        bt_type: BtType,
        quest_id: i32,
        node_id: i32,
    ) {
        self.pending_deferred_actions.push(PendingDeferredAction {
            flow_inc_id: None,
            wait_due_ms: Some(due_ms),
            bt_type,
            quest_id,
            node_id,
            self_entity_config_id: 0,
            actions: Vec::new(),
            level_event_meta: None,
            wait_for_client_ready: true,
            wait_for_teleport_finish: false,
        });
    }

    pub fn mark_client_teleport_in_flight(&mut self, now_ms: i64) {
        self.client_teleport_in_flight_until_ms = Some(now_ms.saturating_add(25_000));
    }

    pub fn clear_client_teleport_in_flight(&mut self) {
        self.client_teleport_in_flight_until_ms = None;
    }

    pub fn record_teleport_origin(
        &mut self,
        origin_pos: [f32; 3],
        target_pos: [f32; 3],
        now_ms: i64,
    ) {
        let dx = target_pos[0] - origin_pos[0];
        let dy = target_pos[1] - origin_pos[1];
        let dz = target_pos[2] - origin_pos[2];
        if dx * dx + dy * dy + dz * dz > 500.0 * 500.0 {
            self.pending_teleport_origin = Some((
                origin_pos,
                target_pos,
                now_ms.saturating_add(30_000),
            ));
        }
    }

    /// Rejects delayed pre-teleport movement packets while a same-map TeleportNotify is in flight
    /// (or shortly after TeleportFinishRequest for out-of-order UDP samples from the origin).
    pub fn is_stale_pre_teleport_move(
        &self,
        entity_idx: usize,
        player_id: i32,
        next_location: [f32; 3],
        now_ms: i64,
    ) -> bool {
        let auth_pos = self
            .entities
            .get(entity_idx)
            .and_then(|e| e.position.map(|p| p.location))
            .or_else(|| {
                self.instance
                    .players
                    .iter()
                    .find(|p| p.id == player_id)
                    .map(|p| p.location)
            });
        let Some(ap) = auth_pos else {
            return false;
        };
        let dx = next_location[0] - ap[0];
        let dy = next_location[1] - ap[1];
        let dz = next_location[2] - ap[2];
        let dist_auth_sq = dx * dx + dy * dy + dz * dz;
        if self.is_client_teleport_in_flight(now_ms) {
            return dist_auth_sq > 500.0 * 500.0;
        }
        if let Some((origin, target, until)) = self.pending_teleport_origin
            && now_ms < until
        {
            let odx = next_location[0] - origin[0];
            let ody = next_location[1] - origin[1];
            let odz = next_location[2] - origin[2];
            let tdx = ap[0] - target[0];
            let tdy = ap[1] - target[1];
            let tdz = ap[2] - target[2];
            return dist_auth_sq > 2000.0 * 2000.0
                && (odx * odx + ody * ody + odz * odz) <= 2000.0 * 2000.0
                && (tdx * tdx + tdy * tdy + tdz * tdz) <= 2000.0 * 2000.0;
        }
        false
    }

    pub fn is_client_teleport_in_flight(&self, now_ms: i64) -> bool {
        self.client_teleport_in_flight_until_ms
            .is_some_and(|until| now_ms < until)
    }

    pub fn enqueue_post_teleport_actions(
        &mut self,
        due_ms: i64,
        bt_type: BtType,
        quest_id: i32,
        node_id: i32,
        self_entity_config_id: i32,
        actions: Vec<serde_json::Value>,
    ) {
        self.enqueue_post_teleport_actions_with_meta(
            due_ms,
            bt_type,
            quest_id,
            node_id,
            self_entity_config_id,
            actions,
            None,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn enqueue_post_teleport_actions_with_meta(
        &mut self,
        due_ms: i64,
        bt_type: BtType,
        quest_id: i32,
        node_id: i32,
        self_entity_config_id: i32,
        actions: Vec<serde_json::Value>,
        level_event_meta: Option<PendingBtLevelEventMeta>,
    ) {
        if actions.is_empty() {
            return;
        }
        self.pending_deferred_actions.push(PendingDeferredAction {
            flow_inc_id: None,
            wait_due_ms: Some(due_ms),
            bt_type,
            quest_id,
            node_id,
            self_entity_config_id,
            actions,
            level_event_meta,
            wait_for_client_ready: false,
            wait_for_teleport_finish: true,
        });
    }

    pub fn mark_due_teleport_actions(&mut self) -> bool {
        self.clear_client_teleport_in_flight();
        if let Some((_, _, ref mut until)) = self.pending_teleport_origin {
            let grace_until = now_millis().saturating_add(3_000);
            if *until > grace_until {
                *until = grace_until;
            }
        }
        let mut any = false;
        for entry in &mut self.pending_deferred_actions {
            if entry.wait_for_teleport_finish {
                entry.wait_due_ms = Some(0);
                any = true;
            }
        }
        any
    }

    pub fn has_pending_bt_wait_for_node(
        &self,
        bt_type: BtType,
        owner_id: i32,
        node_id: i32,
    ) -> bool {
        self.pending_deferred_actions.iter().any(|e| {
            e.bt_type == bt_type
                && e.quest_id == owner_id
                && e.node_id == node_id
                && (e.wait_due_ms.is_some() || e.flow_inc_id.is_some())
        })
    }

    pub fn clear_empty_bt_node_waits_for_owner(&mut self, bt_type: BtType, owner_id: i32) -> bool {
        let before = self.pending_deferred_actions.len();
        self.pending_deferred_actions.retain(|e| {
            !(e.wait_for_client_ready
                && e.wait_due_ms.is_some()
                && e.actions.is_empty()
                && e.bt_type == bt_type
                && e.quest_id == owner_id)
        });
        self.pending_deferred_actions.len() != before
    }

    pub fn rebind_post_flow_actions(&mut self, old_inc_id: i64, new_inc_id: i64) {
        if old_inc_id == 0 || new_inc_id == 0 {
            return;
        }
        for entry in &mut self.pending_deferred_actions {
            if entry.wait_due_ms.is_none() && entry.flow_inc_id == Some(old_inc_id) {
                entry.flow_inc_id = Some(new_inc_id);
            }
        }
    }

    pub fn take_post_flow_actions(&mut self, flow_inc_id: i64) -> Vec<PendingDeferredAction> {
        if flow_inc_id == 0 || self.pending_deferred_actions.is_empty() {
            return Vec::new();
        }
        let mut taken = Vec::new();
        let mut i = 0;
        while i < self.pending_deferred_actions.len() {
            let entry = &self.pending_deferred_actions[i];
            if entry.flow_inc_id == Some(flow_inc_id) {
                taken.push(self.pending_deferred_actions.remove(i));
            } else {
                i += 1;
            }
        }
        taken
    }

    pub fn pop_due_wait_actions(&mut self, now_ms: i64) -> Vec<PendingDeferredAction> {
        self.pop_due_wait_actions_with_filter(now_ms, true)
    }

    pub fn pop_due_wait_actions_with_filter(
        &mut self,
        now_ms: i64,
        include_empty: bool,
    ) -> Vec<PendingDeferredAction> {
        let mut due = Vec::new();
        let mut timed_out_flow_ids = Vec::new();
        let mut i = 0;
        while i < self.pending_deferred_actions.len() {
            let entry = &self.pending_deferred_actions[i];
            if entry.wait_due_ms.is_some_and(|t| t <= now_ms)
                && (include_empty || !entry.actions.is_empty())
            {
                let removed = self.pending_deferred_actions.remove(i);
                if let Some(fid) = removed.flow_inc_id
                    && fid != 0
                {
                    timed_out_flow_ids.push(fid);
                }
                due.push(removed);
            } else {
                i += 1;
            }
        }
        for fid in timed_out_flow_ids {
            if let Some(af) = self.find_async_flow(fid) {
                af.qte_defer_timed_out = true;
            }
        }
        due
    }

    pub fn next_deferred_wait_delay_ms(&self, now_ms: i64) -> Option<i64> {
        self.pending_deferred_actions
            .iter()
            .filter_map(|e| e.wait_due_ms.map(|due| (due - now_ms).max(0)))
            .min()
    }

    pub fn clear_deferred_actions_for_bt(&mut self, bt_type: BtType, owner_id: i32) {
        self.pending_deferred_actions
            .retain(|e| !(e.bt_type == bt_type && e.quest_id == owner_id));
        self.ban_input_lift_deadlines
            .retain(|&(bt, oid, _)| !(bt == bt_type && oid == owner_id));
    }

    pub fn clear_deferred_actions_for_owner(&mut self, owner_id: i32) {
        self.clear_deferred_actions_for_bt(BtType::BtTypeQuest, owner_id);
    }

    pub fn set_deferred_join_flow(
        &mut self,
        inc_id: i32,
        namespace: &str,
        id: i32,
        state: i32,
    ) {
        self.deferred_join_flow = Some(DeferredJoinFlow {
            inc_id,
            namespace: namespace.to_string(),
            id,
            state,
        });
    }

    pub fn clear_deferred_join_flow(&mut self) {
        self.deferred_join_flow = None;
    }

    pub fn spawn(&mut self, storage: EntityComponentStorage) -> EntityHandle {
        self.spawn_with_optional_net_id(storage, None)
            .expect("auto net_id allocation cannot conflict")
    }

    pub fn spawn_with_net_id(
        &mut self,
        net_id: i64,
        storage: EntityComponentStorage,
    ) -> Result<EntityHandle, &'static str> {
        if net_id <= 0 {
            return Err("InvalidEntityId");
        }
        if self.net_id_map.contains_key(&net_id) {
            return Err("EntityIdAlreadyExists");
        }
        self.spawn_with_optional_net_id(storage, Some(net_id))
    }

    fn spawn_with_optional_net_id(
        &mut self,
        mut storage: EntityComponentStorage,
        requested_net_id: Option<i64>,
    ) -> Result<EntityHandle, &'static str> {
        let id = match requested_net_id {
            Some(nid) => {
                self.ensure_next_entity_id_at_least(nid + 1);
                nid
            }
            None => self.alloc_next_entity_id(),
        };

        storage.net_id = id;
        if storage.source_map_id == 0 && self.instance_id > 0 {
            storage.source_map_id = self.instance_id;
        }
        if let Some(ctx) = &mut storage.motor_da_ctx
            && ctx.context_id == 0
        {
            ctx.context_id = id;
        }
        let mut has_fsm = false;
        if let Some(fsm) = &mut storage.fsm {
            match fsm.init_runtime(now_millis()) {
                Ok(()) => has_fsm = true,
                Err(err) => {
                    tracing::warn!(
                        entity_id = id,
                        config_id = storage.config.config_id,
                        error = err,
                        "Scene::spawn failed to initialize FSM runtime; spawning entity without active FSM"
                    );
                }
            }
        }
        let index = self.entities.len();
        self.net_id_map.insert(id, index);
        self.entities.push(storage);
        let _ = self.refresh_fsm_hate_at_index(index, false);
        self.refresh_summoned_fsm_hate(id);
        if has_fsm {
            self.fsm_wakes.mark_dirty(id);
        }
        Ok(EntityHandle { index, net_id: id })
    }

    pub fn alloc_next_entity_id(&mut self) -> i64 {
        let id = self.next_entity_id;
        self.next_entity_id += 1;
        id
    }

    pub fn ensure_next_entity_id_at_least(&mut self, next_id: i64) {
        if next_id > self.next_entity_id {
            self.next_entity_id = next_id;
        }
    }

    pub fn set_fsm_encounter_target(
        &mut self,
        fsm_entity_id: i64,
        target_entity_id: Option<i64>,
    ) -> Result<bool, &'static str> {
        let index = *self
            .net_id_map
            .get(&fsm_entity_id)
            .ok_or("EntityNotFound")?;
        if self.entities[index].fsm.is_none() {
            return Err("EntityFsmNotFound");
        }
        if let Some(target_id) = target_entity_id {
            if !self.net_id_map.contains_key(&target_id) {
                return Err("TargetEntityNotFound");
            }
            if i32::try_from(target_id).is_err() {
                return Err("FsmBlackboardTargetOutOfRange");
            }
        }
        let fsm = self.entities[index]
            .fsm
            .as_mut()
            .ok_or("EntityFsmNotFound")?;

        let target = target_entity_id.map(|id| id as i32);
        let changed = fsm.set_encounter_target(target);
        if changed {
            fsm.mark_dirty(wake_reason::BLACKBOARD);
            self.fsm_wakes.mark_dirty(fsm_entity_id);
        }
        Ok(changed)
    }

    pub fn mark_fsm_dirty(&mut self, entity_id: i64, reason: u16) {
        let Some(&index) = self.net_id_map.get(&entity_id) else {
            return;
        };
        let Some(fsm) = self.entities[index].fsm.as_mut() else {
            return;
        };
        if fsm.mark_dirty(reason) {
            self.fsm_wakes.mark_dirty(entity_id);
        }
    }

    pub fn update_fsm_hate_target(&mut self, entity_id: i64, has_target: bool) -> bool {
        let Some(&index) = self.net_id_map.get(&entity_id) else {
            return false;
        };
        let previous = self.fsm_hate_states.insert(entity_id, has_target);
        if previous == Some(has_target) {
            return false;
        }
        let changed = self.refresh_fsm_hate_at_index(index, false);
        self.refresh_summoned_fsm_hate(entity_id);
        changed
    }

    fn refresh_fsm_hate_at_index(&mut self, index: usize, enqueue: bool) -> bool {
        let entity_id = self.entities[index].net_id;
        let mut in_hate = self.fsm_hate_states.get(&entity_id).copied().unwrap_or(false);
        if in_hate
            && let Some(summoner) = self.entities[index].summoner
            && self.net_id_map.contains_key(&summoner.summoner_id)
        {
            in_hate = self
                .fsm_hate_states
                .get(&summoner.summoner_id)
                .copied()
                .unwrap_or(false);
        }
        let Some(fsm) = self.entities[index].fsm.as_mut() else {
            return false;
        };
        if !fsm.set_in_hate_at(in_hate, now_millis()) {
            return false;
        }
        let should_wake = fsm.mark_dirty(wake_reason::HATE);
        if enqueue && should_wake {
            self.fsm_wakes.mark_dirty(entity_id);
        }
        true
    }

    fn refresh_summoned_fsm_hate(&mut self, summoner_id: i64) {
        let indices: Vec<usize> = self
            .entities
            .iter()
            .enumerate()
            .filter_map(|(idx, e)| {
                e.summoner
                    .filter(|s| s.summoner_id == summoner_id)
                    .map(|_| idx)
            })
            .collect();
        for idx in indices {
            let _ = self.refresh_fsm_hate_at_index(idx, true);
        }
    }

    pub fn mark_fsm_root_dirty(&mut self, entity_id: i64, fsm_id: i32, reason: u16) {
        let Some(&index) = self.net_id_map.get(&entity_id) else {
            return;
        };
        let Some(fsm) = self.entities[index].fsm.as_mut() else {
            return;
        };
        if crate::fsm::transition_engine::mark_root_dirty(fsm, fsm_id, reason) {
            self.fsm_wakes.mark_dirty(entity_id);
        }
    }

    pub fn queue_fsm_sync(&mut self, entity_id: i64) {
        let Some(&index) = self.net_id_map.get(&entity_id) else {
            return;
        };
        if self.entities[index].fsm.is_some() {
            self.fsm_wakes.mark_dirty(entity_id);
        }
    }

    pub fn init_fsm_runtimes(&mut self, now_ms: i64) -> Result<(), &'static str> {
        let mut wake_ids = Vec::new();
        for entity in &mut self.entities {
            if let Some(fsm) = entity.fsm.as_mut() {
                fsm.init_runtime(now_ms)?;
                wake_ids.push(entity.net_id);
            }
        }
        for net_id in wake_ids {
            self.fsm_wakes.mark_dirty(net_id);
        }
        Ok(())
    }

    pub fn sync_fsm_deadlines_for_entity(&mut self, entity_id: i64) {
        let Some(&index) = self.net_id_map.get(&entity_id) else {
            return;
        };
        let Some(fsm) = self.entities[index].fsm.as_ref() else {
            return;
        };
        sync_fsm_deadlines_with(&mut self.fsm_wakes, entity_id, fsm);
    }

    pub fn reset_client_aoi(&mut self, entity_ids: impl IntoIterator<Item = i64>) {
        self.aoi_tracking_active = true;
        self.client_visible_entities.clear();
        self.client_visible_entities
            .extend(entity_ids.into_iter().filter(|&id| id > 0));
    }

    pub fn note_client_entities_added(&mut self, pbs: &[sonoro_proto::pb::EntityPb]) {
        for pb in pbs {
            if pb.Id > 0 {
                self.client_visible_entities.insert(pb.Id);
            }
        }
    }

    pub fn filter_client_entity_removes(
        &mut self,
        mut remove_infos: Vec<sonoro_proto::pb::EntityRemoveInfo>,
    ) -> Vec<sonoro_proto::pb::EntityRemoveInfo> {
        if self.aoi_tracking_active {
            remove_infos.retain(|info| self.client_visible_entities.remove(&info.EntityId));
        } else {
            for info in &remove_infos {
                self.client_visible_entities.remove(&info.EntityId);
            }
        }
        remove_infos
    }

    pub fn push_entity_add<S: PushSink + ?Sized>(
        &mut self,
        sink: &mut S,
        mut entity_pbs: Vec<sonoro_proto::pb::EntityPb>,
        remove_tag_ids: bool,
    ) {
        if self.client_is_mobile {
            entity_pbs.retain(|pb| {
                !self
                    .entity(pb.Id)
                    .is_some_and(|s| s.pc_only && s.player_id.is_none())
            });
        }
        if entity_pbs.is_empty() {
            return;
        }
        self.note_client_entities_added(&entity_pbs);
        sink.push(
            sonoro_proto::pb::EntityAddNotify::MSG_ID,
            &sonoro_proto::pb::EntityAddNotify {
                EntityPbs: entity_pbs,
                RemoveTagIds: remove_tag_ids,
            },
        );
    }

    pub fn push_entity_remove<S: PushSink + ?Sized>(
        &mut self,
        sink: &mut S,
        remove_infos: Vec<sonoro_proto::pb::EntityRemoveInfo>,
        is_remove: bool,
    ) {
        let filtered = self.filter_client_entity_removes(remove_infos);
        if filtered.is_empty() {
            return;
        }
        sink.push(
            sonoro_proto::pb::EntityRemoveNotify::MSG_ID,
            &sonoro_proto::pb::EntityRemoveNotify {
                RemoveInfos: filtered,
                IsRemove: is_remove,
            },
        );
    }

    pub fn entity_requires_client_active(entity_type: EntityType) -> bool {
        !matches!(
            entity_type,
            EntityType::SceneItem | EntityType::Custom | EntityType::Animal
        )
    }

    pub fn mark_entity_client_activated(&mut self, entity_id: i64) {
        self.client_tracks_entity_active = true;
        if let Some(storage) = self.entity_mut(entity_id) {
            storage.client_activated = true;
        }
    }

    pub fn is_entity_client_ready(&self, entity_id: i64) -> bool {
        if !self.client_tracks_entity_active || entity_id <= 0 {
            return true;
        }
        match self.entity(entity_id) {
            Some(storage) => {
                storage.client_activated
                    || !Self::entity_requires_client_active(storage.config.entity_type)
            }
            None => false,
        }
    }

    pub fn has_unactivated_current_role(&self) -> bool {
        self.client_tracks_entity_active
            && self.current_role_entity_id() > 0
            && !self.is_entity_client_ready(self.current_role_entity_id())
    }

    fn combat_receive_data_entity_id(item: &CombatReceiveData) -> i64 {
        match item.Message.as_ref() {
            Some(CombatReceiveDataMessageOneof::CombatNotifyData(notify)) => {
                notify.CombatCommon.as_ref().map_or(0, |c| c.EntityId)
            }
            Some(CombatReceiveDataMessageOneof::CombatResponseData(resp)) => {
                resp.CombatCommon.as_ref().map_or(0, |c| c.EntityId)
            }
            None => 0,
        }
    }

    fn combat_receive_data_requires_client_active(item: &CombatReceiveData) -> bool {
        match item.Message.as_ref() {
            Some(CombatReceiveDataMessageOneof::CombatResponseData(_)) => false,
            Some(CombatReceiveDataMessageOneof::CombatNotifyData(notify)) => !matches!(
                notify.Message.as_ref(),
                Some(
                    CombatNotifyDataMessageOneof::PlayerBattleStateChangeNotify(_)
                        | CombatNotifyDataMessageOneof::EntityIsVisibleNotify(_)
                        | CombatNotifyDataMessageOneof::ActorVisibleNotify(_)
                )
            ),
            None => true,
        }
    }

    pub fn push_combat_receive_pack<S: PushSink + ?Sized>(
        &self,
        sink: &mut S,
        mut data: Vec<CombatReceiveData>,
    ) {
        if data.is_empty() {
            return;
        }
        if self.client_tracks_entity_active {
            data.retain(|item| {
                !Self::combat_receive_data_requires_client_active(item)
                    || self.is_entity_client_ready(Self::combat_receive_data_entity_id(item))
            });
        }
        if !data.is_empty() {
            sink.push(
                CombatReceivePackNotify::MSG_ID,
                &CombatReceivePackNotify { Data: data },
            );
        }
    }

    pub fn push_combat_receive_pack_opt<S: PushSink + ?Sized>(
        scene: Option<&Self>,
        sink: &mut S,
        data: Vec<CombatReceiveData>,
    ) {
        if let Some(sc) = scene {
            sc.push_combat_receive_pack(sink, data);
        } else if !data.is_empty() {
            sink.push(
                CombatReceivePackNotify::MSG_ID,
                &CombatReceivePackNotify { Data: data },
            );
        }
    }

    pub fn hate_targets_formation(&self, hate_list: &[AiHateEntity]) -> bool {
        let Ok(formation_index) = usize::try_from(self.formation_info.cur_formation) else {
            return false;
        };
        let Some(formation) = self.formation_info.formations.get(formation_index) else {
            return false;
        };
        for hate in hate_list {
            if hate.HatredValue < 1 {
                continue;
            }
            if self.phantom_role_entity_ids.contains(&hate.EntityId) {
                return true;
            }
            for maybe_role in &formation.roles {
                let Some(role) = maybe_role else {
                    continue;
                };
                if role.entity_id == hate.EntityId {
                    return true;
                }
            }
        }
        false
    }

    pub fn set_battle_entity_active(&mut self, entity_id: i64, active: bool) {
        if active {
            self.active_battle_entities.insert(entity_id);
        } else {
            self.active_battle_entities.remove(&entity_id);
        }
        self.update_battle_state();
    }

    pub fn update_battle_entity_from_hate(&mut self, entity_id: i64, hate_list: &[AiHateEntity]) {
        let active = self.hate_targets_formation(hate_list);
        self.set_battle_entity_active(entity_id, active);
    }

    pub fn force_battle_state(&mut self, mode: bool) {
        self.active_battle_entities.clear();
        self.force_in_battle = mode;
        self.player_in_battle = mode;
        self.battle_state_dirty = self.player_in_battle != self.battle_state_notified;
    }

    pub fn combine_relation(&self, combine_entity_id: i64) -> Option<CombineRelation> {
        self.combine_relations.get(&combine_entity_id).cloned()
    }

    pub fn register_combine_relation(
        &mut self,
        combine_entity_id: i64,
        relation: CombineRelation,
    ) -> Result<CombineRegisterResult, &'static str> {
        if let Some(existing) = self.combine_relations.get(&combine_entity_id) {
            return if existing.matches(&relation) {
                Ok(CombineRegisterResult::Existing)
            } else {
                Err("CombineRelationConflict")
            };
        }
        self.combine_relations.insert(combine_entity_id, relation);
        Ok(CombineRegisterResult::Added)
    }

    pub fn detach_combine_relation(
        &mut self,
        combine_entity_id: i64,
        target_entity_id: i64,
    ) -> Option<CombineRelation> {
        let relation = self.combine_relations.get(&combine_entity_id).cloned()?;
        if relation.target_entity_id != target_entity_id {
            return None;
        }
        self.combine_relations.remove(&combine_entity_id);
        Some(relation)
    }

    pub fn remove_combine_relations_for_entity(&mut self, entity_id: i64) {
        let affected: Vec<i64> = self
            .combine_relations
            .iter()
            .filter_map(|(&k, rel)| {
                (k == entity_id || rel.target_entity_id == entity_id).then_some(k)
            })
            .collect();
        for combine_entity_id in affected {
            if let Some(relation) = self.combine_relations.remove(&combine_entity_id) {
                if let Some(ent) = self.entity_mut(combine_entity_id)
                    && let Some(ca) = ent.character_attach.as_mut()
                {
                    ca.pb_combine_target_server_id = 0;
                }
                if let Some(target) = self.entity_mut(relation.target_entity_id)
                    && let Some(ca) = target.character_attach.as_mut()
                {
                    ca.pb_combine_part_info_list
                        .retain(|info| info.EntityId != combine_entity_id);
                }
                if relation.target_entity_id == entity_id && combine_entity_id != entity_id {
                    self.pending_combine_detaches.push(CombineDetach {
                        combine_entity_id,
                        target_entity_id: relation.target_entity_id,
                    });
                }
            }
        }
    }

    pub fn clear_pending_combine_detaches(&mut self) {
        self.pending_combine_detaches.clear();
    }

    pub fn queue_entity_removal_at(
        &mut self,
        eid: i64,
        due_ms: i64,
        remove_type: ERemoveEntityType,
    ) {
        if !self.net_id_map.contains_key(&eid) {
            return;
        }
        if let Some(existing) = self
            .pending_killed_removals
            .iter_mut()
            .find(|e| e.entity_id == eid)
        {
            if due_ms <= existing.due_ms {
                existing.due_ms = due_ms;
                existing.remove_type = remove_type;
            }
            return;
        }
        self.pending_killed_removals.push(KilledRemovalEntry {
            entity_id: eid,
            due_ms,
            remove_type,
        });
    }

    pub fn record_buff_kill(&mut self, eid: i64) {
        if self.entity(eid).is_some() && !self.pending_buff_kills.contains(&eid) {
            self.pending_buff_kills.push(eid);
        }
    }

    pub fn take_pending_buff_kills(&mut self) -> Vec<i64> {
        std::mem::take(&mut self.pending_buff_kills)
    }

    pub fn queue_killed_monster_removal_at(&mut self, eid: i64, due_ms: i64) {
        let Some(&idx) = self.net_id_map.get(&eid) else {
            return;
        };
        if self.entities[idx].config.entity_type != EntityType::Monster {
            return;
        }
        self.queue_entity_removal_at(eid, due_ms, ERemoveEntityType::HpIsZero);
    }

    pub fn next_killed_removal_wake_delay_ms(&self, now_ms: i64) -> Option<i64> {
        let min_delay = self
            .pending_killed_removals
            .iter()
            .map(|e| if e.due_ms <= now_ms { 0 } else { e.due_ms - now_ms })
            .min()?;
        if self.killed_removal_retry_after_ms > now_ms {
            Some(min_delay.max(self.killed_removal_retry_after_ms - now_ms))
        } else {
            Some(min_delay)
        }
    }

    pub fn flush_due_killed_removals(
        &mut self,
        fs: &FileSystem,
        now_ms: i64,
        remove_infos: &mut Vec<EntityRemoveInfo>,
    ) {
        if self.pending_killed_removals.is_empty() {
            self.killed_removal_retry_after_ms = 0;
            return;
        }
        let entries = std::mem::take(&mut self.pending_killed_removals);
        let mut had_retry_err = false;
        for entry in entries {
            if entry.due_ms > now_ms {
                self.pending_killed_removals.push(entry);
                continue;
            }
            if !self.net_id_map.contains_key(&entry.entity_id) {
                continue;
            }
            if self.remove(fs, entry.entity_id).is_err() {
                self.pending_killed_removals.push(entry);
                had_retry_err = true;
                continue;
            }
            remove_infos.push(EntityRemoveInfo {
                EntityId: entry.entity_id,
                Type: Some(entry.remove_type),
            });
        }
        self.killed_removal_retry_after_ms = if had_retry_err {
            now_ms.saturating_add(1_000)
        } else {
            0
        };
    }

    pub fn schedule_deferred_spatial_spawns(&mut self, due_ms: i64) {
        self.deferred_spatial_spawns_at_ms = Some(match self.deferred_spatial_spawns_at_ms {
            Some(cur) => cur.min(due_ms),
            None => due_ms,
        });
    }

    pub fn next_deferred_spatial_spawns_delay_ms(&self, now_ms: i64) -> Option<i64> {
        self.deferred_spatial_spawns_at_ms
            .map(|due| (due - now_ms).max(0))
    }

    pub fn take_due_deferred_spatial_spawns(&mut self, now_ms: i64) -> bool {
        if self
            .deferred_spatial_spawns_at_ms
            .is_some_and(|due| due <= now_ms)
        {
            self.deferred_spatial_spawns_at_ms = None;
            true
        } else {
            false
        }
    }

    pub fn schedule_deferred_post_load_sync(
        &mut self,
        due_ms: i64,
        run_world_sync: bool,
        skip_initial_map_push: bool,
    ) {
        self.deferred_post_load_sync_at_ms = Some(match self.deferred_post_load_sync_at_ms {
            Some(cur) => cur.min(due_ms),
            None => due_ms,
        });
        self.deferred_post_load_run_world_sync |= run_world_sync;
        self.deferred_post_load_skip_initial_map_push = skip_initial_map_push;
    }

    pub fn is_post_load_sync_pending(&self, now_ms: i64) -> bool {
        self.deferred_post_load_sync_at_ms
            .is_some_and(|due| due > now_ms)
    }

    pub fn next_deferred_post_load_sync_delay_ms(&self, now_ms: i64) -> Option<i64> {
        self.deferred_post_load_sync_at_ms
            .map(|due| (due - now_ms).max(0))
    }

    pub fn take_due_deferred_post_load_sync(&mut self, now_ms: i64) -> Option<(bool, bool)> {
        if self
            .deferred_post_load_sync_at_ms
            .is_some_and(|due| due <= now_ms)
        {
            self.deferred_post_load_sync_at_ms = None;
            let run_world_sync = std::mem::take(&mut self.deferred_post_load_run_world_sync);
            let skip_initial_map_push =
                std::mem::take(&mut self.deferred_post_load_skip_initial_map_push);
            Some((run_world_sync, skip_initial_map_push))
        } else {
            None
        }
    }

    pub fn pending_update_wake_delay_ms(&self, now_ms: i64) -> Option<i64> {
        pending_update_wake_delay(
            self.battle_state_dirty,
            self.pending_combine_detaches.len(),
            self.next_killed_removal_wake_delay_ms(now_ms),
        )
    }

    pub fn signal_fsm_dissolve_combine(&mut self, entity_id: i64) {
        let Some(&index) = self.net_id_map.get(&entity_id) else {
            return;
        };
        if let Some(fsm) = self.entities[index].fsm.as_mut() {
            fsm.signal_dissolve_combine();
            fsm.mark_dirty(wake_reason::DISSOLVE_COMBINE);
            self.fsm_wakes.mark_dirty(entity_id);
        }
    }

    pub fn note_fsm_skill_start(&mut self, entity_id: i64, skill_id: i32, now_ms: i64) {
        let Some(&index) = self.net_id_map.get(&entity_id) else {
            return;
        };
        if let Some(fsm) = self.entities[index].fsm.as_mut() {
            let _ = fsm.init_runtime(now_ms);
            fsm.note_skill_start(skill_id);
        }
    }

    pub fn signal_fsm_skill_end(&mut self, entity_id: i64, skill_id: i32, now_ms: i64) {
        let Some(&index) = self.net_id_map.get(&entity_id) else {
            return;
        };
        if let Some(fsm) = self.entities[index].fsm.as_mut() {
            let _ = fsm.init_runtime(now_ms);
            if fsm.signal_skill_end(skill_id) {
                self.fsm_wakes.mark_dirty(entity_id);
            }
        }
    }

    pub fn remove_combine_notify(detach: CombineDetach) -> CombatReceiveData {
        CombatReceiveData {
            Message: Some(CombatReceiveDataMessageOneof::CombatNotifyData(
                CombatNotifyData {
                    CombatCommon: Some(CombatCommon {
                        EntityId: detach.combine_entity_id,
                        ..Default::default()
                    }),
                    Message: Some(CombatNotifyDataMessageOneof::RemoveCombineRelationNotify(
                        RemoveCombineRelationNotify {
                            CombineEntity: detach.combine_entity_id,
                            TargetEntity: detach.target_entity_id,
                        },
                    )),
                },
            )),
        }
    }

    pub fn find_entity_net_id_by_config_id(&self, config_id: i32) -> Option<i64> {
        for e in &self.entities {
            if e.config.config_id == config_id && e.config.entity_type != EntityType::Player {
                return Some(e.net_id);
            }
        }
        for e in &self.entities {
            if e.config.config_id == config_id {
                return Some(e.net_id);
            }
        }
        None
    }

    pub fn find_config_id_by_net_id(&self, net_id: i64) -> Option<i32> {
        let &idx = self.net_id_map.get(&net_id)?;
        Some(self.entities[idx].config.config_id)
    }

    pub fn is_hide_exempt_entity(e: &EntityComponentStorage) -> bool {
        matches!(
            e.config.entity_type,
            EntityType::Player | EntityType::PlayerEntity | EntityType::Vision
        ) || e.player_id.is_some()
            || (e.config.entity_type == EntityType::Vehicle
                && e.vehicle.as_ref().is_some_and(|v| v.occupied))
    }

    pub fn collect_entities_in_radius(
        &self,
        center: [f32; 3],
        radius: f32,
        only_monsters_and_chests: bool,
        out_net_ids: &mut Vec<i64>,
    ) {
        let r2 = radius * radius;
        for e in &self.entities {
            if Self::is_hide_exempt_entity(e) {
                continue;
            }
            if only_monsters_and_chests
                && e.config.entity_type != EntityType::Monster
                && e.config.entity_type != EntityType::SceneItem
            {
                continue;
            }
            let Some(pos) = e.position else {
                continue;
            };
            let dx = pos.location[0] - center[0];
            let dy = pos.location[1] - center[1];
            let dz = pos.location[2] - center[2];
            if dx * dx + dy * dy + dz * dz <= r2 {
                out_net_ids.push(e.net_id);
            }
        }
    }

    pub fn alloc_action_inc_id(&mut self) -> i32 {
        let id = self.next_action_inc_id;
        self.next_action_inc_id = if id == i32::MAX { 1 } else { id + 1 };
        id
    }

    pub fn take_matching_login_prepositioned_pos(&mut self, target: [f32; 3]) -> bool {
        let Some(p) = self.login_prepositioned_pos else {
            return false;
        };
        let dx = p[0] - target[0];
        let dy = p[1] - target[1];
        let dz = p[2] - target[2];
        if dx * dx + dy * dy + dz * dz <= 50.0 * 50.0 {
            self.login_prepositioned_pos = None;
            return true;
        }
        false
    }

    pub fn arm_teleport_fall_immunity(&mut self, now_ms: i64, duration_ms: i64) {
        let until = now_ms.saturating_add(duration_ms.max(0));
        if until > self.teleport_fall_immune_until_ms {
            self.teleport_fall_immune_until_ms = until;
        }
    }

    pub fn is_teleport_fall_immune(&self, now_ms: i64) -> bool {
        now_ms <= self.teleport_fall_immune_until_ms
    }

    pub fn set_entity_visibility(
        &mut self,
        net_id: i64,
        visible: bool,
        combat_pack: &mut Vec<CombatReceiveData>,
    ) -> bool {
        let Some(&idx) = self.net_id_map.get(&net_id) else {
            return false;
        };
        self.entities[idx].visible = visible;
        self.entities[idx].actor_visible = visible;
        combat_pack.push(CombatReceiveData {
            Message: Some(CombatReceiveDataMessageOneof::CombatNotifyData(
                CombatNotifyData {
                    CombatCommon: Some(CombatCommon {
                        EntityId: net_id,
                        MessageId: -1,
                        PreMessageId: -1,
                        ..Default::default()
                    }),
                    Message: Some(CombatNotifyDataMessageOneof::EntityIsVisibleNotify(
                        EntityIsVisibleNotify {
                            Id: net_id,
                            IsVisible: visible,
                            CombatCommon: None,
                        },
                    )),
                },
            )),
        });
        if !matches!(
            self.entities[idx].config.entity_type,
            EntityType::PlayerEntity | EntityType::Custom | EntityType::ClientOnly
        ) {
            combat_pack.push(CombatReceiveData {
                Message: Some(CombatReceiveDataMessageOneof::CombatNotifyData(
                    CombatNotifyData {
                        CombatCommon: Some(CombatCommon {
                            EntityId: net_id,
                            MessageId: -1,
                            PreMessageId: -1,
                            ..Default::default()
                        }),
                        Message: Some(CombatNotifyDataMessageOneof::ActorVisibleNotify(
                            ActorVisibleNotify {
                                Id: net_id,
                                IsActorVisible: visible,
                            },
                        )),
                    },
                )),
            });
        }
        true
    }

    pub fn update_entity_state_tag(
        &mut self,
        remaps: &Table<GameplayTagRemap, i32>,
        net_id: i64,
        state_name: &str,
    ) -> Option<StateTagUpdate> {
        const COMMON_STATE_TAGS: &[&str] = &[
            "关卡.Common.状态.常态",
            "关卡.Common.状态.激活",
            "关卡.Common.状态.完成",
            "关卡.Common.状态.待机",
            "关卡.Common.状态.关闭",
            "关卡.Common.状态.开启",
            "关卡.Common.状态.锁定",
            "关卡.Common.状态.封锁",
            "关卡.Common.状态.销毁",
            "关卡.Common.状态.已破坏",
            "关卡.Common.状态.未激活",
            "关卡.Common.状态.交互中",
            "关卡.Common.状态.低压",
            "关卡.Common.状态.准备中",
            "关卡.Common.状态.场景物件交互中",
            "关卡.Common.状态.失败",
            "关卡.Common.状态.死眼命中",
            "关卡.Common.状态.解锁",
            "关卡.Common.状态.高压",
        ];
        const MULTI_SEAL_STATE_TAGS: &[&str] = &[
            "关卡.Common.状态.常态",
            "关卡.多层封锁.一层",
            "关卡.多层封锁.二层",
            "关卡.多层封锁.三层",
            "关卡.多层封锁.四层",
            "关卡.多层封锁.五层",
        ];
        let new_tag_id = if state_name.is_empty() {
            0
        } else {
            gameplay_tags::id_from_name(remaps, state_name)?
        };
        let sibling_list: Option<&[&str]> = if state_name.starts_with("关卡.Common.状态.") {
            Some(COMMON_STATE_TAGS)
        } else if state_name.starts_with("关卡.多层封锁.") {
            Some(MULTI_SEAL_STATE_TAGS)
        } else {
            None
        };
        let mut removed_sibling_id = 0i32;
        if let Some(siblings) = sibling_list
            && let Some(&idx) = self.net_id_map.get(&net_id)
            && let Some(tags) = self.entities[idx].tag.as_mut()
        {
            for &sibling in siblings {
                let Some(sib_id) = gameplay_tags::id_from_name(remaps, sibling) else {
                    continue;
                };
                if sib_id != 0 && sib_id != new_tag_id {
                    let had = tags.entity_common_tags.contains(&sib_id)
                        || tags.tag_count(sib_id) > 0;
                    if had {
                        if removed_sibling_id == 0 {
                            removed_sibling_id = sib_id;
                        }
                        tags.entity_common_tags.retain(|&t| t != sib_id);
                        tags.remove_tag(sib_id);
                    }
                }
            }
            if state_name == "关卡.Common.状态.常态" {
                for &sibling in MULTI_SEAL_STATE_TAGS {
                    let Some(sib_id) = gameplay_tags::id_from_name(remaps, sibling) else {
                        continue;
                    };
                    if sib_id != 0 && sib_id != new_tag_id {
                        let had = tags.entity_common_tags.contains(&sib_id)
                            || tags.tag_count(sib_id) > 0;
                        if had {
                            if removed_sibling_id == 0 {
                                removed_sibling_id = sib_id;
                            }
                            tags.entity_common_tags.retain(|&t| t != sib_id);
                            tags.remove_tag(sib_id);
                        }
                    }
                }
            }
        }
        let mut upd = self.update_entity_state_tag_id(net_id, new_tag_id)?;
        if (upd.old_tag_id == 0 || upd.old_tag_id == new_tag_id) && removed_sibling_id != 0 {
            upd.old_tag_id = removed_sibling_id;
        }
        Some(upd)
    }

    pub fn update_entity_state_tag_id(
        &mut self,
        net_id: i64,
        new_tag_id: i32,
    ) -> Option<StateTagUpdate> {
        let &idx = self.net_id_map.get(&net_id)?;
        let storage = &mut self.entities[idx];
        let old_tag_id = storage.state_tag.map_or(0, |st| st.state_tag_id);
        storage.state_tag = if new_tag_id != 0 {
            Some(StateTagComponent {
                state_tag_id: new_tag_id,
            })
        } else {
            None
        };

        if old_tag_id != 0 && old_tag_id != new_tag_id && let Some(tags) = storage.tag.as_mut() {
            tags.entity_common_tags.retain(|&t| t != old_tag_id);
            tags.remove_tag(old_tag_id);
        }
        if new_tag_id != 0 {
            let tags = storage.tag.get_or_insert_with(TagComponent::default);
            if !tags.entity_common_tags.contains(&new_tag_id) {
                tags.entity_common_tags.push(new_tag_id);
            }
            tags.set_tag_count(new_tag_id, 1);
        }
        Some(StateTagUpdate {
            old_tag_id,
            new_tag_id,
        })
    }

    pub fn set_trial_roles(&mut self, role_ids: &[i32]) {
        self.trial_role_ids.clear();
        self.trial_role_ids.extend_from_slice(role_ids);
    }

    /// Returns the highest configured `TrialRoleInfo.Level` among currently active trial roles
    /// (`trial_role_ids` or active formation slots), or `None` if no trial role is active.
    pub fn active_trial_max_level(&self, assets: &Assets) -> Option<i32> {
        let mut max_lv: Option<i32> = None;
        for &rid in &self.trial_role_ids {
            if let Some(trial) = assets.tables.trial_role_info.get_data_by_id(&rid) {
                let lv = trial.Level.max(1);
                max_lv = Some(max_lv.map_or(lv, |m| m.max(lv)));
            }
        }
        if let Some(formation) = self
            .formation_info
            .formations
            .get(usize::try_from(self.formation_info.cur_formation).unwrap_or(usize::MAX))
        {
            for slot in formation.roles.iter().flatten() {
                if let Some(trial) = assets.tables.trial_role_info.get_data_by_id(&slot.role_id) {
                    let lv = trial.Level.max(1);
                    max_lv = Some(max_lv.map_or(lv, |m| m.max(lv)));
                }
            }
        }
        max_lv
    }

    pub fn wall_to_flow_timestamp(&self, wall_ms: i64, now_ms: i64) -> i64 {
        let flow_now = self.scene_time.current_flow_timestamp(now_ms);
        flow_now.saturating_add(wall_ms.saturating_sub(now_ms))
    }

    pub fn upsert_bt_timer(
        &mut self,
        owner_id: i32,
        inc_id: i64,
        node_id: i32,
        timer_type: &str,
        end_time_ms: i64,
    ) -> ActiveBtTimer {
        if let Some(t) = self
            .bt_timers
            .iter_mut()
            .find(|t| t.owner_id == owner_id && t.inc_id == inc_id && t.timer_type == timer_type)
        {
            t.node_id = node_id;
            t.end_time_ms = end_time_ms;
            t.paused = false;
            t.pause_time_ms = 0;
            return t.clone();
        }
        let timer = ActiveBtTimer {
            owner_id,
            inc_id,
            node_id,
            timer_type: timer_type.to_string(),
            end_time_ms,
            pause_time_ms: 0,
            paused: false,
        };
        self.bt_timers.push(timer.clone());
        timer
    }

    #[allow(clippy::too_many_arguments)]
    pub fn adjust_bt_timer(
        &mut self,
        owner_id: i32,
        inc_id: i64,
        node_id: i32,
        timer_type: &str,
        now_ms: i64,
        seconds: i32,
        mode: TimerSetType,
    ) -> ActiveBtTimer {
        let delta_ms = i64::from(seconds) * 1000;
        if let Some(t) = self
            .bt_timers
            .iter_mut()
            .find(|t| t.owner_id == owner_id && t.inc_id == inc_id && t.timer_type == timer_type)
        {
            t.node_id = node_id;
            t.end_time_ms = match mode {
                TimerSetType::Add => t.end_time_ms + delta_ms,
                TimerSetType::Sub => now_ms.max(t.end_time_ms - delta_ms),
                TimerSetType::Set => now_ms + delta_ms,
            };
            return t.clone();
        }
        self.upsert_bt_timer(owner_id, inc_id, node_id, timer_type, now_ms + delta_ms.max(0))
    }

    pub fn remove_bt_timer(&mut self, owner_id: i32, inc_id: i64, timer_type: &str) -> bool {
        let before = self.bt_timers.len();
        self.bt_timers.retain(|t| {
            !(t.owner_id == owner_id
                && t.inc_id == inc_id
                && (timer_type.is_empty() || t.timer_type == timer_type))
        });
        self.bt_timers.len() != before
    }

    pub fn clear_bt_timers(&mut self) {
        self.bt_timers.clear();
    }

    pub fn remove_bt_timers_for_bt(&mut self, bt_type: BtType, owner_id: i32) {
        let want_lp = bt_type == BtType::BtTypeLevelPlay;
        self.bt_timers.retain(|t| {
            if t.owner_id != owner_id {
                return true;
            }
            if t.inc_id == 0 {
                return false;
            }
            let (is_lp, _) = crate::helpers::quest_types::decode_tree_inc_id(t.inc_id);
            is_lp != want_lp
        });
    }

    pub fn clear_repeater_state_for_bt(&mut self, bt_type: BtType, owner_id: i32) {
        let tree_key_hi = if bt_type == BtType::BtTypeLevelPlay {
            owner_id
        } else {
            -owner_id
        };
        self.lp_repeater_cooldowns
            .retain(|&k, _| ((k >> 32) as i32) != tree_key_hi);
        self.repeater_counts
            .retain(|&k, _| ((k >> 32) as i32) != tree_key_hi);
    }

    pub fn clear_fix_actions_for_bt(&mut self, bt_type: BtType, owner_id: i32) {
        let tag = u8::from(bt_type == BtType::BtTypeLevelPlay);
        self.fired_fix_actions
            .retain(|&(t, oid, _, _), _| !(t == tag && oid == owner_id));
    }

    pub fn clear_fix_actions_for_node(&mut self, bt_type: BtType, owner_id: i32, node_id: i32) {
        let tag = u8::from(bt_type == BtType::BtTypeLevelPlay);
        self.fired_fix_actions
            .retain(|&(t, oid, nid, _), _| !(t == tag && oid == owner_id && nid == node_id));
    }

    pub fn find_bt_timer_node_id(&self, owner_id: i32, inc_id: i64, timer_type: &str) -> Option<i32> {
        self.bt_timers
            .iter()
            .find(|t| {
                t.owner_id == owner_id
                    && (inc_id == 0 || t.inc_id == inc_id)
                    && (timer_type.is_empty() || t.timer_type == timer_type)
            })
            .map(|t| t.node_id)
    }

    pub fn is_bt_timer_paused(&self, bt_type: BtType, owner_id: i32, node_id: i32) -> bool {
        Self::slice_has_paused_bt_timer(&self.bt_timers, bt_type, owner_id, node_id)
    }

    pub fn slice_has_paused_bt_timer(
        bt_timers: &[ActiveBtTimer],
        bt_type: BtType,
        owner_id: i32,
        node_id: i32,
    ) -> bool {
        let want_lp = bt_type == BtType::BtTypeLevelPlay;
        bt_timers.iter().any(|t| {
            t.paused
                && t.owner_id == owner_id
                && t.node_id == node_id
                && (t.inc_id == 0
                    || crate::helpers::quest_types::decode_tree_inc_id(t.inc_id).0 == want_lp)
        })
    }

    pub fn remove_bt_timers_for_owner(&mut self, owner_id: i32) {
        self.bt_timers.retain(|t| t.owner_id != owner_id);
    }

    pub fn remove_bt_timers_for_bt_owner(&mut self, bt_type: BtType, owner_id: i32) {
        self.remove_bt_timers_for_bt(bt_type, owner_id);
    }

    pub fn next_quest_wake_delay_ms(&self, now_ms: i64) -> Option<i64> {
        let bt_timers = &self.bt_timers;
        [
            self.quest_timers.next_wake_delay_ms_unless(now_ms, |e| {
                Self::slice_has_paused_bt_timer(
                    bt_timers,
                    BtType::BtTypeQuest,
                    e.quest_id,
                    e.node_id,
                )
            }),
            self.lp_timers.next_wake_delay_ms_unless(now_ms, |e| {
                Self::slice_has_paused_bt_timer(
                    bt_timers,
                    BtType::BtTypeLevelPlay,
                    e.quest_id,
                    e.node_id,
                )
            }),
            self.fail_timers.next_wake_delay_ms_unless(now_ms, |e| {
                let (real_node_id, _) =
                    crate::helpers::quest_engine::tree::decode_fail_timer_key(e.node_id);
                Self::slice_has_paused_bt_timer(
                    bt_timers,
                    BtType::BtTypeQuest,
                    e.quest_id,
                    real_node_id,
                )
            }),
            crate::helpers::alert::next_alert_wake_delay_ms(&self.alert_areas, now_ms),
            self.pending_state_changes
                .iter()
                .map(|p| (p.due_ms - now_ms).max(0))
                .min(),
            self.pending_delayed_actions
                .iter()
                .map(|p| (p.due_ms - now_ms).max(0))
                .min(),
            self.lp_fail_timers.next_wake_delay_ms_unless(now_ms, |e| {
                let (real_node_id, _) =
                    crate::helpers::quest_engine::tree::decode_fail_timer_key(e.node_id);
                Self::slice_has_paused_bt_timer(
                    bt_timers,
                    BtType::BtTypeLevelPlay,
                    e.quest_id,
                    real_node_id,
                )
            }),
            self.next_deferred_wait_delay_ms(now_ms),
            self.lp_repeater_cooldowns
                .values()
                .map(|&ready_ms| (ready_ms - now_ms).max(0))
                .min(),
            self.lp_role_exit_grace_wakes
                .iter()
                .map(|&(_, due_ms)| (due_ms - now_ms).max(0))
                .min(),
            self.world_controller_next_due_ms
                .map(|due| (due - now_ms).max(0)),
            self.ban_input_lift_deadlines
                .iter()
                .map(|&(_, _, due_ms)| (due_ms - now_ms).max(0))
                .min(),
            self.stuck_check_states
                .values()
                .map(|&(due_ms, _)| (due_ms - now_ms).max(0))
                .min(),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    pub fn next_movement_wake_delay_ms(&self, now_ms: i64) -> Option<i64> {
        self.movement.next_wake_delay_ms(now_ms)
    }

    pub fn upsert_pending_state_change(
        &mut self,
        entity_config_id: i64,
        expected_from_state: String,
        target_state: String,
        due_ms: i64,
    ) {
        if let Some(entry) = self
            .pending_state_changes
            .iter_mut()
            .find(|p| p.entity_config_id == entity_config_id)
        {
            entry.expected_from_state = expected_from_state;
            entry.target_state = target_state;
            entry.due_ms = due_ms;
            return;
        }
        self.pending_state_changes.push(PendingEntityStateChange {
            entity_config_id,
            expected_from_state,
            target_state,
            due_ms,
        });
    }

    pub fn drain_due_state_changes(&mut self, now_ms: i64) -> Vec<PendingEntityStateChange> {
        let mut due = Vec::new();
        let mut i = 0;
        while i < self.pending_state_changes.len() {
            if self.pending_state_changes[i].due_ms <= now_ms {
                due.push(self.pending_state_changes.swap_remove(i));
            } else {
                i += 1;
            }
        }
        due
    }

    pub fn drain_due_delayed_actions(&mut self, now_ms: i64) -> Vec<PendingDelayedActions> {
        let mut due = Vec::new();
        let mut i = 0;
        while i < self.pending_delayed_actions.len() {
            if self.pending_delayed_actions[i].due_ms <= now_ms {
                due.push(self.pending_delayed_actions.swap_remove(i));
            } else {
                i += 1;
            }
        }
        due
    }

    pub fn clear_bt_occupations(&mut self) {
        self.bt_occupations.clear();
    }

    pub fn find_occupation_conflict(
        &self,
        resource_name: &str,
        owner_id: i32,
        inc_id: i64,
    ) -> Option<&BtOccupation> {
        self.find_occupation_conflict_for_bt(resource_name, BtType::BtTypeQuest, owner_id, inc_id)
    }

    pub fn find_occupation_conflict_for_bt(
        &self,
        resource_name: &str,
        bt_type: BtType,
        owner_id: i32,
        inc_id: i64,
    ) -> Option<&BtOccupation> {
        self.bt_occupations.iter().find(|occ| {
            occ.resource_name == resource_name
                && !(occ.bt_type == bt_type && occ.owner_id == owner_id && occ.inc_id == inc_id)
        })
    }

    pub fn upsert_occupation(
        &mut self,
        bt_type: BtType,
        owner_id: i32,
        inc_id: i64,
        node_id: i32,
        resource_name: &str,
    ) {
        if let Some(occ) = self
            .bt_occupations
            .iter_mut()
            .find(|o| o.resource_name == resource_name)
        {
            occ.bt_type = bt_type;
            occ.owner_id = owner_id;
            occ.inc_id = inc_id;
            occ.node_id = node_id;
            return;
        }
        self.bt_occupations.push(BtOccupation {
            bt_type,
            owner_id,
            inc_id,
            node_id,
            resource_name: resource_name.to_string(),
        });
    }

    pub fn release_occupations_for_tree(&mut self, owner_id: i32, inc_id: i64) {
        self.bt_occupations
            .retain(|o| !(o.owner_id == owner_id && o.inc_id == inc_id));
    }

    pub fn release_occupations_for_tree_bt(&mut self, bt_type: BtType, owner_id: i32, inc_id: i64) {
        self.bt_occupations.retain(|o| {
            !(o.bt_type == bt_type && o.owner_id == owner_id && (inc_id == 0 || o.inc_id == inc_id))
        });
    }

    pub fn release_occupations_for_node_bt(&mut self, bt_type: BtType, owner_id: i32, node_id: i32) {
        self.bt_occupations
            .retain(|o| !(o.bt_type == bt_type && o.owner_id == owner_id && o.node_id == node_id));
    }

    pub fn release_occupations_for_node(&mut self, owner_id: i32, node_id: i32) {
        self.release_occupations_for_node_bt(BtType::BtTypeQuest, owner_id, node_id);
    }

    fn save_nodes_vec(&self, bt_type: BtType) -> &Vec<u64> {
        if bt_type == BtType::BtTypeLevelPlay {
            &self.lp_save_node_keys
        } else {
            &self.save_node_keys
        }
    }

    fn save_nodes_vec_mut(&mut self, bt_type: BtType) -> &mut Vec<u64> {
        if bt_type == BtType::BtTypeLevelPlay {
            &mut self.lp_save_node_keys
        } else {
            &mut self.save_node_keys
        }
    }

    pub fn has_save_node_entered_for_bt(&self, bt_type: BtType, owner_id: i32, node_id: i32) -> bool {
        let k = save_node_key(owner_id, node_id);
        self.save_nodes_vec(bt_type).contains(&k)
    }

    pub fn mark_save_node_entered_for_bt(&mut self, bt_type: BtType, owner_id: i32, node_id: i32) -> bool {
        if self.has_save_node_entered_for_bt(bt_type, owner_id, node_id) {
            return false;
        }
        self.save_nodes_vec_mut(bt_type).push(save_node_key(owner_id, node_id));
        true
    }

    pub fn clear_save_nodes_for_bt(&mut self, bt_type: BtType, owner_id: i32) {
        let prefix = ((owner_id as u32) as u64) << 32;
        let mask = 0xFFFF_FFFF_0000_0000u64;
        self.save_nodes_vec_mut(bt_type).retain(|&k| (k & mask) != prefix);
    }

    pub fn clear_save_node_entered_for_bt(&mut self, bt_type: BtType, owner_id: i32, node_id: i32) {
        let target = save_node_key(owner_id, node_id);
        self.save_nodes_vec_mut(bt_type).retain(|&k| k != target);
    }

    pub fn has_save_node_entered(&self, owner_id: i32, node_id: i32) -> bool {
        self.has_save_node_entered_for_bt(BtType::BtTypeQuest, owner_id, node_id)
    }

    pub fn mark_save_node_entered(&mut self, owner_id: i32, node_id: i32) -> bool {
        self.mark_save_node_entered_for_bt(BtType::BtTypeQuest, owner_id, node_id)
    }

    pub fn clear_save_nodes_for_owner(&mut self, owner_id: i32) {
        self.clear_save_nodes_for_bt(BtType::BtTypeQuest, owner_id);
    }

    pub fn record_lp_killed_entity(&mut self, lp_id: i32, entity_cfg_id: i32) {
        if lp_id > 0 && entity_cfg_id > 0 {
            self.lp_killed_entities.insert(save_node_key(lp_id, entity_cfg_id));
        }
    }

    pub fn has_lp_killed_entity(&self, lp_id: i32, entity_cfg_id: i32) -> bool {
        lp_id > 0
            && entity_cfg_id > 0
            && self.lp_killed_entities.contains(&save_node_key(lp_id, entity_cfg_id))
    }

    pub fn is_any_lp_entity_killed(&self, entity_cfg_id: i32) -> bool {
        if entity_cfg_id <= 0 {
            return false;
        }
        let target_lo = u64::from(entity_cfg_id as u32);
        self.lp_killed_entities
            .iter()
            .any(|&k| (k & 0xFFFF_FFFF) == target_lo)
    }

    pub fn clear_lp_killed_entities(&mut self, lp_id: i32) {
        if lp_id <= 0 {
            return;
        }
        let prefix = ((lp_id as u32) as u64) << 32;
        let mask = 0xFFFF_FFFF_0000_0000u64;
        self.lp_killed_entities.retain(|&k| (k & mask) != prefix);
    }

    pub fn set_entity_position(
        &mut self,
        net_id: i64,
        pos: [f32; 3],
        yaw_opt: Option<f32>,
    ) -> bool {
        let Some(&idx) = self.net_id_map.get(&net_id) else {
            return false;
        };
        let slot = &mut self.entities[idx].position;
        if let Some(p) = slot {
            p.location = pos;
            if let Some(yaw) = yaw_opt {
                p.rotation[2] = yaw;
            }
        } else {
            *slot = Some(crate::component::entity::PositionComponent {
                location: pos,
                rotation: [0.0, 0.0, yaw_opt.unwrap_or(0.0)],
            });
        }
        true
    }

    pub fn current_role_gravity(&self) -> Option<[f32; 3]> {
        let role_eid = self.current_role_entity_id();
        if role_eid <= 0 {
            return None;
        }
        let &idx = self.net_id_map.get(&role_eid)?;
        self.entities[idx].world_item.gravity.map(|g| g.location)
    }

    pub fn set_current_role_gravity(&mut self, gravity_dir: [f32; 3]) {
        let role_eid = self.current_role_entity_id();
        if role_eid <= 0 {
            return;
        }
        let Some(&idx) = self.net_id_map.get(&role_eid) else {
            return;
        };
        self.entities[idx].world_item.gravity =
            Some(crate::component::entity::GravityComponent {
                location: gravity_dir,
            });
    }

    pub fn has_failed_dungeon(&self, inst_id: i32) -> bool {
        self.failed_dungeons.contains(&inst_id)
    }

    pub fn record_failed_dungeon(&mut self, inst_id: i32) {
        if inst_id > 0 && !self.has_failed_dungeon(inst_id) {
            self.failed_dungeons.push(inst_id);
        }
    }

    pub fn clear_failed_dungeon(&mut self, inst_id: i32) {
        self.failed_dungeons.retain(|&id| id != inst_id);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn upsert_dynamic_interact_option(
        &mut self,
        guid: &str,
        entity_net_id: i64,
        entity_config_id: i32,
        quest_id: i32,
        node_id: i32,
        kind: DynamicInteractKind,
        flow_list_name: &str,
        flow_id: i32,
        state_id: i32,
        actions_json: &str,
        text: &str,
    ) {
        self.upsert_dynamic_interact_option_with_bt(
            guid,
            entity_net_id,
            entity_config_id,
            BtType::BtTypeQuest,
            quest_id,
            node_id,
            kind,
            flow_list_name,
            flow_id,
            state_id,
            actions_json,
            text,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn upsert_dynamic_interact_option_with_bt(
        &mut self,
        guid: &str,
        entity_net_id: i64,
        entity_config_id: i32,
        bt_type: BtType,
        quest_id: i32,
        node_id: i32,
        kind: DynamicInteractKind,
        flow_list_name: &str,
        flow_id: i32,
        state_id: i32,
        actions_json: &str,
        text: &str,
    ) {
        if let Some(pos) = self
            .dynamic_interact_options
            .iter()
            .position(|o| o.option_guid == guid)
        {
            self.dynamic_interact_options.swap_remove(pos);
        }
        self.dynamic_interact_options.push(DynamicInteractOption {
            option_guid: guid.to_string(),
            entity_net_id,
            entity_config_id,
            bt_type,
            quest_id,
            node_id,
            kind,
            flow_list_name: flow_list_name.to_string(),
            flow_id,
            state_id,
            actions_json: actions_json.to_string(),
            text: text.to_string(),
        });
    }

    pub fn find_dynamic_interact_option(&self, guid: &str) -> Option<&DynamicInteractOption> {
        self.dynamic_interact_options
            .iter()
            .find(|o| o.option_guid == guid)
    }

    pub fn take_matching_dynamic_interact_options(
        &mut self,
        entity_config_id: i32,
        flow_list_name_opt: Option<&str>,
        flow_id_opt: Option<i32>,
    ) -> Vec<DynamicInteractOption> {
        let mut removed = Vec::new();
        let mut i = self.dynamic_interact_options.len();
        while i > 0 {
            i -= 1;
            let matches = {
                let opt = &self.dynamic_interact_options[i];
                (entity_config_id <= 0 || opt.entity_config_id == entity_config_id)
                    && flow_list_name_opt.is_none_or(|fname| opt.flow_list_name == fname)
                    && flow_id_opt.is_none_or(|fid| fid <= 0 || opt.flow_id == fid)
            };
            if matches {
                removed.push(self.dynamic_interact_options.swap_remove(i));
            }
        }
        removed
    }

    pub fn take_dynamic_interact_options_for_quest_node(
        &mut self,
        quest_id: i32,
        node_id: i32,
    ) -> Vec<DynamicInteractOption> {
        self.take_dynamic_interact_options_for_bt_node(BtType::BtTypeQuest, quest_id, node_id)
    }

    pub fn take_dynamic_interact_options_for_bt(
        &mut self,
        bt_type: BtType,
        owner_id: i32,
    ) -> Vec<DynamicInteractOption> {
        let mut removed = Vec::new();
        let mut i = self.dynamic_interact_options.len();
        while i > 0 {
            i -= 1;
            let opt = &self.dynamic_interact_options[i];
            if opt.bt_type == bt_type && opt.quest_id == owner_id {
                removed.push(self.dynamic_interact_options.swap_remove(i));
            }
        }
        removed
    }

    pub fn take_dynamic_interact_options_for_bt_node(
        &mut self,
        bt_type: BtType,
        owner_id: i32,
        node_id: i32,
    ) -> Vec<DynamicInteractOption> {
        let mut removed = Vec::new();
        let mut i = self.dynamic_interact_options.len();
        while i > 0 {
            i -= 1;
            let opt = &self.dynamic_interact_options[i];
            if opt.bt_type == bt_type && opt.quest_id == owner_id && opt.node_id == node_id {
                removed.push(self.dynamic_interact_options.swap_remove(i));
            }
        }
        removed
    }

    pub fn add_play_bubble(&mut self, entity_config_id: i32, action_guid: &str) {
        if entity_config_id <= 0 || action_guid.is_empty() {
            return;
        }
        if self
            .play_bubbles
            .iter()
            .any(|r| r.entity_config_id == entity_config_id && r.action_guid == action_guid)
        {
            return;
        }
        self.play_bubbles.push(PlayBubbleRecord {
            entity_config_id,
            action_guid: action_guid.to_string(),
        });
    }

    pub fn play_bubble_guids_for_entity(&self, entity_config_id: i32) -> Vec<String> {
        if entity_config_id <= 0 {
            return Vec::new();
        }
        self.play_bubbles
            .iter()
            .filter(|r| r.entity_config_id == entity_config_id)
            .map(|r| r.action_guid.clone())
            .collect()
    }

    pub fn take_play_bubbles_for_entity(
        &mut self,
        entity_config_id: i32,
    ) -> Vec<PlayBubbleRecord> {
        let mut removed = Vec::new();
        let mut i = self.play_bubbles.len();
        while i > 0 {
            i -= 1;
            if self.play_bubbles[i].entity_config_id == entity_config_id {
                removed.push(self.play_bubbles.swap_remove(i));
            }
        }
        removed
    }

    pub fn debug_spawn_route(&self, config_id: i64) -> Option<DebugSpawnRoute> {
        self.debug_spawn_routes.get(&config_id).copied()
    }

    pub fn register_debug_spawn_route(
        &mut self,
        net_id: i64,
        config_id: i64,
        source_map_id: i32,
        repeat_boss: bool,
    ) -> Result<(), &'static str> {
        if self.debug_spawn_route_owners.contains_key(&net_id) {
            return Err("DebugSpawnRouteOwnerExists");
        }
        if let Some(route) = self.debug_spawn_routes.get_mut(&config_id) {
            if !route.matches(source_map_id, repeat_boss) {
                return Err("DebugSpawnRouteConflict");
            }
            self.debug_spawn_route_owners.insert(net_id, config_id);
            route.owner_count += 1;
            return Ok(());
        }
        self.debug_spawn_routes.insert(
            config_id,
            DebugSpawnRoute {
                source_map_id,
                repeat_boss,
                owner_count: 1,
            },
        );
        self.debug_spawn_route_owners.insert(net_id, config_id);
        Ok(())
    }

    pub fn unregister_debug_spawn_route(&mut self, net_id: i64) {
        let Some(config_id) = self.debug_spawn_route_owners.remove(&net_id) else {
            return;
        };
        if let Some(route) = self.debug_spawn_routes.get_mut(&config_id) {
            if route.owner_count > 1 {
                route.owner_count -= 1;
            } else {
                self.debug_spawn_routes.remove(&config_id);
            }
        }
    }

    pub fn append_battle_state_notify(&mut self, data: &mut Vec<CombatReceiveData>) -> bool {
        if !self.battle_state_dirty {
            return false;
        }
        let entity_id = self.current_role_entity_id();
        data.push(CombatReceiveData {
            Message: Some(CombatReceiveDataMessageOneof::CombatNotifyData(
                CombatNotifyData {
                    CombatCommon: Some(CombatCommon {
                        EntityId: entity_id,
                        ..Default::default()
                    }),
                    Message: Some(CombatNotifyDataMessageOneof::PlayerBattleStateChangeNotify(
                        PlayerBattleStateChangeNotify {
                            PlayerId: self.player_id,
                            InBattle: self.player_in_battle,
                        },
                    )),
                },
            )),
        });
        self.battle_state_notified = self.player_in_battle;
        self.battle_state_dirty = false;
        true
    }

    /// Echo (Phantom) group role entity of `role_id`, while ChangePhantomFormation is in effect.
    pub fn phantom_role_entity_id(&self, role_id: i32) -> Option<i64> {
        self.phantom_role_entity_ids
            .iter()
            .copied()
            .find(|&eid| self.entity(eid).is_some_and(|s| s.config.config_id == role_id))
    }

    pub fn current_role_entity_id(&self) -> i64 {
        if self.phantom_cur_role > 0
            && let Some(eid) = self.phantom_role_entity_id(self.phantom_cur_role)
        {
            return eid;
        }
        let Ok(idx) = usize::try_from(self.formation_info.cur_formation) else {
            return -1;
        };
        let Some(formation) = self.formation_info.formations.get(idx) else {
            return -1;
        };
        for maybe_role in &formation.roles {
            let Some(role) = maybe_role else {
                continue;
            };
            if role.role_id == formation.cur_role {
                return role.entity_id;
            }
        }
        -1
    }

    fn update_battle_state(&mut self) {
        self.player_in_battle = self.force_in_battle || !self.active_battle_entities.is_empty();
        self.battle_state_dirty = self.player_in_battle != self.battle_state_notified;
    }

    pub fn delete_entity_files(
        fs: &FileSystem,
        player_id: i32,
        scene_id: i32,
        net_id: i64,
    ) -> io::Result<()> {
        fs.delete_tree(&format!("player/{player_id}/scene/{scene_id}/entity/{net_id}"))
    }

    pub fn remove(&mut self, fs: &FileSystem, net_id: i64) -> io::Result<()> {
        let Some(&index) = self.net_id_map.get(&net_id) else {
            return Ok(());
        };
        Self::delete_entity_files(fs, self.player_id, self.instance_id, net_id)?;
        self.remove_entity_state(index, net_id);
        Ok(())
    }

    pub fn rollback_spawn(&mut self, net_id: i64) {
        let Some(&index) = self.net_id_map.get(&net_id) else {
            return;
        };
        self.remove_entity_state(index, net_id);
    }

    fn remove_entity_state(&mut self, index: usize, net_id: i64) {
        self.movement.cancel(net_id);
        self.clear_fsm_encounter_target_references(net_id);
        self.remove_combine_relations_for_entity(net_id);
        self.dynamic_interact_options
            .retain(|o| o.entity_net_id != net_id);
        self.fsm_wakes.cancel_entity(net_id);
        self.unregister_debug_spawn_route(net_id);
        self.active_battle_entities.remove(&net_id);
        self.rewarded_kills.remove(&net_id);
        self.update_battle_state();
        self.entities.swap_remove(index);
        self.net_id_map.remove(&net_id);
        self.fsm_hate_states.remove(&net_id);
        self.player_range_states.remove(&net_id);
        if index < self.entities.len() {
            let swapped_id = self.entities[index].net_id;
            self.net_id_map.insert(swapped_id, index);
        }
        self.refresh_summoned_fsm_hate(net_id);
    }

    fn clear_fsm_encounter_target_references(&mut self, target_entity_id: i64) {
        let Ok(target_id) = i32::try_from(target_entity_id) else {
            return;
        };
        let mut dirty_ids = Vec::new();
        for entity in &mut self.entities {
            if let Some(fsm) = entity.fsm.as_mut()
                && fsm.clear_encounter_target_reference(target_id)
            {
                fsm.mark_dirty(wake_reason::BLACKBOARD);
                dirty_ids.push(entity.net_id);
            }
        }
        for id in dirty_ids {
            self.fsm_wakes.mark_dirty(id);
        }
    }

    pub fn save_persistent(&self, fs: &FileSystem) -> io::Result<()> {
        self.save_instance(fs)?;
        comp_util::save_struct(
            fs,
            &self.formation_info,
            &format!("player/{}/formation_info", self.player_id),
        )?;
        comp_util::save_struct(
            fs,
            &self.explore_tools_info,
            &format!("player/{}/explore_tools_info", self.player_id),
        )
    }

    pub fn save(&self, fs: &FileSystem) -> io::Result<()> {
        self.save_persistent(fs)?;
        for entity in &self.entities {
            entity.save(fs, self.player_id, self.instance_id)?;
        }
        Ok(())
    }

    pub fn save_last_scene(
        &self,
        scene_comp: &PlayerSceneComponent,
        fs: &FileSystem,
    ) -> io::Result<()> {
        comp_util::save_struct::<LastSceneInfo>(
            fs,
            &scene_comp.last_scene_info,
            &format!("player/{}/last_scene", self.player_id),
        )
    }

    pub fn save_entity(&self, fs: &FileSystem, entity: EntityHandle) -> io::Result<()> {
        if let Some(storage) = self.entities.get(entity.index) {
            storage.save(fs, self.player_id, self.instance_id)?;
        }
        Ok(())
    }

    pub fn save_entity_by_net_id(&self, fs: &FileSystem, net_id: i64) -> io::Result<()> {
        if let Some(storage) = self.entity(net_id) {
            storage.save(fs, self.player_id, self.instance_id)?;
        }
        Ok(())
    }

    pub fn save_instance(&self, fs: &FileSystem) -> io::Result<()> {
        comp_util::save_struct(
            fs,
            &self.instance,
            &format!("player/{}/scene/{}/instance", self.player_id, self.instance_id),
        )
    }

    pub fn build_fight_buff_infos(
        &mut self,
        role_buffs: &[BuffAdditionEntry],
        net_id: i64,
    ) -> Vec<FightBuffInformation> {
        let mut infos = Vec::with_capacity(role_buffs.len());
        for entry in role_buffs {
            self.instance.buff_handle += 1;
            infos.push(create_buff_information(
                self.instance.buff_handle,
                entry.id,
                net_id,
                net_id,
                entry.is_active,
            ));
        }
        infos
    }

    pub fn next_wake_delay_ms(&self, now_ms: i64) -> Option<i64> {
        let fsm = self.fsm_wakes.next_wake_delay_ms(now_ms);
        let quest = self.next_quest_wake_delay_ms(now_ms);
        let pending = self.pending_update_wake_delay_ms(now_ms);
        let spatial = self.next_deferred_spatial_spawns_delay_ms(now_ms);
        [fsm, quest, pending, spatial].into_iter().flatten().min()
    }

    pub fn entity_attribute_and_tags(&self, net_id: i64) -> Option<(Option<&crate::component::entity::AttributeComponent>, Option<&TagComponent>)> {
        let storage = self.entity(net_id)?;
        Some((storage.attribute.as_ref(), storage.tag.as_ref()))
    }
}

pub fn sync_fsm_deadlines_with(wakes: &mut FsmWakeScheduler, entity_id: i64, fsm: &FsmComponent) {
    for runtime in &fsm.runtime_nodes {
        if let Some(due_ms) = runtime.next_timer_due_ms {
            wakes.upsert(WakeEntry {
                entity_id,
                fsm_id: runtime.fsm_id,
                kind: WakeKind::RootTimer,
                due_ms,
            });
        } else {
            wakes.cancel(entity_id, runtime.fsm_id, WakeKind::RootTimer);
        }

        if let Some(due_ms) = runtime.delayed_suicide_due_ms {
            wakes.upsert(WakeEntry {
                entity_id,
                fsm_id: runtime.fsm_id,
                kind: WakeKind::DelayedSuicide,
                due_ms,
            });
        } else {
            wakes.cancel(entity_id, runtime.fsm_id, WakeKind::DelayedSuicide);
        }

        if let Some(due_ms) = runtime.delayed_destroy_due_ms {
            wakes.upsert(WakeEntry {
                entity_id,
                fsm_id: runtime.fsm_id,
                kind: WakeKind::DelayedDestroy,
                due_ms,
            });
        } else {
            wakes.cancel(entity_id, runtime.fsm_id, WakeKind::DelayedDestroy);
        }
    }

    if let Some(due_ms) = fsm.pending_deadline() {
        wakes.upsert(WakeEntry {
            entity_id,
            fsm_id: 0,
            kind: WakeKind::PendingTimeout,
            due_ms,
        });
    } else {
        wakes.cancel(entity_id, 0, WakeKind::PendingTimeout);
    }

    if fsm.paralysis_active
        && let Some(due_ms) = fsm.paralysis_next_ms
    {
        wakes.upsert(WakeEntry {
            entity_id,
            fsm_id: 0,
            kind: WakeKind::Paralysis,
            due_ms,
        });
    } else {
        wakes.cancel(entity_id, 0, WakeKind::Paralysis);
    }
}

pub fn save_struct_generic<T: serde::Serialize>(
    fs: &FileSystem,
    data: &T,
    path: &str,
) -> io::Result<()> {
    comp_util::save_struct(fs, data, path)
}

pub fn asset_tables_have_role(assets: &Assets, role_id: i32) -> bool {
    assets.tables.resolve_base_role_info(role_id).is_some()
}

fn save_node_key(owner_id: i32, node_id: i32) -> u64 {
    (((owner_id as u32) as u64) << 32) | ((node_id as u32) as u64)
}

fn pending_update_wake_delay(
    battle_state_dirty: bool,
    pending_detach_count: usize,
    killed_removal_delay_ms: Option<i64>,
) -> Option<i64> {
    if battle_state_dirty || pending_detach_count != 0 {
        return Some(0);
    }
    killed_removal_delay_ms
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_pending_updates_wake_only_for_pending_work() {
        assert_eq!(pending_update_wake_delay(false, 0, None), None);
        assert_eq!(pending_update_wake_delay(true, 0, None), Some(0));
        assert_eq!(pending_update_wake_delay(false, 1, None), Some(0));
        assert_eq!(pending_update_wake_delay(true, 1, Some(250)), Some(0));
        assert_eq!(pending_update_wake_delay(false, 0, Some(250)), Some(250));
    }

    #[test]
    fn scene_active_flow_replaces_and_clears_owned_flow_name() {
        let mut scene = Scene::from_parts(
            1,
            8,
            SceneInstance::default(),
            FormationInfo::default(),
            ExploreToolsInfo::default(),
        );
        scene.set_active_flow(10, 139_000_025, 21, "剧情_新主线_CE版_序章", 1, 12);
        assert_eq!(scene.active_flow_inc_id, 10);
        assert_eq!(scene.active_flow_id, 1);
        assert_eq!(scene.active_flow_state_id, 12);
        assert_eq!(scene.active_flow_list_name, "剧情_新主线_CE版_序章");

        scene.set_active_flow(11, 139_000_025, 22, "next_flow", 2, 14);
        assert_eq!(scene.active_flow_inc_id, 11);
        assert_eq!(scene.active_flow_list_name, "next_flow");

        scene.clear_active_flow();
        assert_eq!(scene.active_flow_inc_id, 0);
        assert!(scene.active_flow_list_name.is_empty());
    }

    #[test]
    fn now_millis_is_monotonic() {
        let t1 = now_millis();
        let t2 = now_millis();
        assert!(t1 > 0);
        assert!(t2 >= t1);
    }

    #[test]
    fn queue_entity_removal_at_preserves_capture_type_and_waits_until_due() {
        let dir = std::env::temp_dir().join(format!("sonoro_scene_capture_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fs = FileSystem::open(&dir).unwrap();

        let mut scene = Scene::from_parts(
            1,
            8,
            SceneInstance::default(),
            FormationInfo::default(),
            ExploreToolsInfo::default(),
        );
        let handle = scene.spawn(EntityComponentStorage::new(
            0,
            crate::component::entity::small::ConfigComponent {
                camp: 0,
                config_id: 1001,
                config_type: crate::component::entity::small::ConfigType::Level,
                entity_type: EntityType::SceneItem,
                state: crate::component::entity::small::EntityState::Default,
            },
        ));
        let now = 10_000;
        scene.queue_entity_removal_at(handle.net_id, now + 3500, ERemoveEntityType::RemoveTypeCapture);
        assert_eq!(scene.next_killed_removal_wake_delay_ms(now + 1000), Some(2500));

        let mut removed = Vec::new();
        scene.flush_due_killed_removals(&fs, now + 1000, &mut removed);
        assert!(removed.is_empty());
        assert!(scene.entity_handle(handle.net_id).is_some());

        scene.flush_due_killed_removals(&fs, now + 3500, &mut removed);
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].EntityId, handle.net_id);
        assert_eq!(removed[0].Type, Some(ERemoveEntityType::RemoveTypeCapture));
        assert!(scene.entity_handle(handle.net_id).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn queue_killed_monster_removal_only_queues_monsters_with_hp_is_zero() {
        let dir = std::env::temp_dir().join(format!("sonoro_scene_monster_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fs = FileSystem::open(&dir).unwrap();

        let mut scene = Scene::from_parts(
            1,
            8,
            SceneInstance::default(),
            FormationInfo::default(),
            ExploreToolsInfo::default(),
        );
        let npc = scene.spawn(EntityComponentStorage::new(
            0,
            crate::component::entity::small::ConfigComponent {
                camp: 0,
                config_id: 2001,
                config_type: crate::component::entity::small::ConfigType::Level,
                entity_type: EntityType::Npc,
                state: crate::component::entity::small::EntityState::Default,
            },
        ));
        let monster = scene.spawn(EntityComponentStorage::new(
            0,
            crate::component::entity::small::ConfigComponent {
                camp: 1,
                config_id: 2002,
                config_type: crate::component::entity::small::ConfigType::Level,
                entity_type: EntityType::Monster,
                state: crate::component::entity::small::EntityState::Default,
            },
        ));

        let now = 20_000;
        scene.queue_killed_monster_removal_at(npc.net_id, now + 1800);
        scene.queue_killed_monster_removal_at(monster.net_id, now + 1800);
        assert_eq!(scene.next_killed_removal_wake_delay_ms(now), Some(1800));

        let mut removed = Vec::new();
        scene.flush_due_killed_removals(&fs, now + 1800, &mut removed);
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].EntityId, monster.net_id);
        assert_eq!(removed[0].Type, Some(ERemoveEntityType::HpIsZero));
        assert!(scene.entity_handle(npc.net_id).is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_entity_state_tag_strips_sibling_common_tags_and_clear_active_flow_resets_deferred_awake() {
        let mut scene = Scene::from_parts(
            1,
            8,
            SceneInstance::default(),
            FormationInfo::default(),
            ExploreToolsInfo::default(),
        );
        let remaps = Table::<GameplayTagRemap, i32>::default();
        let active_id = gameplay_tags::id_from_name(&remaps, "关卡.Common.状态.激活").unwrap();
        let normal_id = gameplay_tags::id_from_name(&remaps, "关卡.Common.状态.常态").unwrap();
        assert_ne!(active_id, normal_id);

        let mut tags = TagComponent::default();
        tags.entity_common_tags.push(active_id);
        tags.set_tag_count(active_id, 1);
        let mut storage = EntityComponentStorage::new(
            0,
            crate::component::entity::small::ConfigComponent {
                camp: 0,
                config_id: 145_750_026,
                config_type: crate::component::entity::small::ConfigType::Level,
                entity_type: EntityType::SceneItem,
                state: crate::component::entity::small::EntityState::Default,
            },
        );
        storage.tag = Some(tags);
        let handle = scene.spawn(storage);

        let upd = scene
            .update_entity_state_tag(&remaps, handle.net_id, "关卡.Common.状态.常态")
            .expect("state tag update");
        assert_eq!(upd.old_tag_id, active_id);
        assert_eq!(upd.new_tag_id, normal_id);

        let ent_tags = scene.entity(handle.net_id).unwrap().tag.as_ref().unwrap();
        assert!(!ent_tags.entity_common_tags.contains(&active_id));
        assert!(ent_tags.entity_common_tags.contains(&normal_id));
        assert_eq!(ent_tags.tag_count(active_id), 0);
        assert_eq!(ent_tags.tag_count(normal_id), 1);

        scene.flow_deferred_awake_ids.push(145_750_026);
        scene.clear_active_flow();
        assert!(scene.flow_deferred_awake_ids.is_empty());
    }

    #[test]
    fn client_aoi_guards_unpushed_entity_removes() {
        let mut scene = Scene::from_parts(
            1,
            8,
            SceneInstance::default(),
            FormationInfo::default(),
            ExploreToolsInfo::default(),
        );
        // Before JoinSceneNotify resets AOI tracking, unit helpers calling filter still pass.
        let pre = scene.filter_client_entity_removes(vec![EntityRemoveInfo {
            EntityId: 181,
            Type: None,
        }]);
        assert_eq!(pre.len(), 1);

        // Once JoinSceneNotify activates AOI tracking with [10, 20], unpushed 181 is dropped.
        scene.reset_client_aoi([10, 20]);
        let dropped = scene.filter_client_entity_removes(vec![EntityRemoveInfo {
            EntityId: 181,
            Type: None,
        }]);
        assert!(dropped.is_empty());

        // Visible 10 passes once and is evicted from client_visible_entities.
        let first = scene.filter_client_entity_removes(vec![
            EntityRemoveInfo {
                EntityId: 10,
                Type: None,
            },
            EntityRemoveInfo {
                EntityId: 181,
                Type: None,
            },
        ]);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].EntityId, 10);
        assert!(scene
            .filter_client_entity_removes(vec![EntityRemoveInfo {
                EntityId: 10,
                Type: None,
            }])
            .is_empty());

        // Subsequent EntityAddNotify registers new entities into client AOI.
        let pb = sonoro_proto::pb::EntityPb {
            Id: 30,
            ..Default::default()
        };
        scene.note_client_entities_added(&[pb]);
        let after_add = scene.filter_client_entity_removes(vec![EntityRemoveInfo {
            EntityId: 30,
            Type: None,
        }]);
        assert_eq!(after_add.len(), 1);
        assert_eq!(after_add[0].EntityId, 30);
    }

    #[test]
    fn push_entity_add_skips_pc_only_on_mobile_and_prevents_stale_remove() {
        assert!(super::is_mobile_platform(b"Android"));
        assert!(super::is_mobile_platform(b"iOS"));
        assert!(!super::is_mobile_platform(b"Windows"));

        let mut scene = Scene::from_parts(
            1,
            8,
            SceneInstance::default(),
            FormationInfo::default(),
            ExploreToolsInfo::default(),
        );
        scene.client_is_mobile = true;
        scene.reset_client_aoi([]);

        let mut pc_only = EntityComponentStorage::new(
            0,
            crate::component::entity::small::ConfigComponent {
                camp: 0,
                config_id: 125_850_111,
                config_type: crate::component::entity::small::ConfigType::Level,
                entity_type: EntityType::Npc,
                state: crate::component::entity::small::EntityState::Default,
            },
        );
        pc_only.pc_only = true;
        let pc_only_h = scene.spawn(pc_only);

        let normal = EntityComponentStorage::new(
            0,
            crate::component::entity::small::ConfigComponent {
                camp: 0,
                config_id: 125_850_112,
                config_type: crate::component::entity::small::ConfigType::Level,
                entity_type: EntityType::Npc,
                state: crate::component::entity::small::EntityState::Default,
            },
        );
        let normal_h = scene.spawn(normal);

        let mut sink = crate::sink::VecPushSink::default();
        scene.push_entity_add(
            &mut sink,
            vec![
                sonoro_proto::pb::EntityPb {
                    Id: pc_only_h.net_id,
                    ..Default::default()
                },
                sonoro_proto::pb::EntityPb {
                    Id: normal_h.net_id,
                    ..Default::default()
                },
            ],
            false,
        );
        assert_eq!(sink.packets.len(), 1);
        use sonoro_proto::PbMessage as _;
        let add = sonoro_proto::pb::EntityAddNotify::decode(sink.packets[0].payload.as_slice())
            .expect("EntityAddNotify");
        assert_eq!(add.EntityPbs.len(), 1);
        assert_eq!(add.EntityPbs[0].Id, normal_h.net_id);

        let rem = scene.filter_client_entity_removes(vec![
            EntityRemoveInfo {
                EntityId: pc_only_h.net_id,
                Type: None,
            },
            EntityRemoveInfo {
                EntityId: normal_h.net_id,
                Type: None,
            },
        ]);
        assert_eq!(rem.len(), 1);
        assert_eq!(rem[0].EntityId, normal_h.net_id);
    }
}
