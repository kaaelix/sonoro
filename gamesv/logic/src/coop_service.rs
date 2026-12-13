use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use serde::{Deserialize, Serialize};
use sonoro_common::fs::FileSystem;
use sonoro_gamesv_fs::basic_info::{
    BasicInfo, DEFAULT_BACKGROUND_CARD_ID, normalize_birthday_mmdd,
};
use sonoro_gamesv_fs::file_util::{load_or_create_zon, parse_zon, serialize_zon};
use sonoro_gamesv_fs::formation_info::FormationInfo;
use sonoro_gamesv_fs::progress_info::ProgressInfo;
use sonoro_gamesv_fs::role_info::RoleInfo;
use sonoro_proto::enums::{
    EMatchAcceptInviteResult, EMatchPlayerUiState, EPlayerTeleportState, ERemoveEntityType,
    ErrorCode, LivingStatus, MatchFailReason, MatchPlayerLeaveReason, MatchTeamState,
    WorldEnterPermission, WorldTeamLeaveReason, WorldTeamPlayerChangeType,
};
use sonoro_proto::pb::{
    AgreeJoinResultNotify, ApplyJoinWorldNotify, ApplyerEnterSceneNotify, CancelMatchNotify,
    ChatContentProto, ChatNotify, EntityPb, EntityRemoveInfo, EntityRemoveNotify,
    EntitySimplyMoveInfo, FightRoleInfo, FightRoleInfos, FriendAddedNotify, FriendApply,
    FriendApplyDeletedNotify, FriendApplyReceivedNotify, FriendDeletedNotify, FriendInfo,
    JoinWorldTeamNotify, LeaveMatchTeamNotify, MatchConfirmNotify, MatchFailNotify, MatchPlayerInfo,
    MatchTeamInfo,
    MatchTeamNotify, MatchTeamStateNotify, MovePackageNotify, MovingEntityData, PlayerDetails,
    PlayerEnterWorldTeamNotify, PlayerLeaveWorldTeamNotify, PlayerLocation, PlayerSceneGroupData,
    PlayerSceneGroupDataList, PlayerTeleportStateNotify, PrivateChatHistoryContentProto,
    PrivateMessageNotify, RoleShowEntry, Rotator, ScenePlayerInformation, SceneRoleInformation,
    StartMatchNotify, SyncPlayerLocationNotify, TeamMatchAcceptInviteNotify, TeamMatchInviteNotify,
    TeamMatchInviteRetToHostNotify, TeamTeleportStartNotify, Vector, VehiclePlayerData,
    WorldTeamPlayerFightInfo, WorldTeamPlayerInfo, WorldTeamPlayerInfoChangeNotify,
    WorldTeamRoleInfo,
};
use sonoro_proto::wire::PbMessage;

pub const COOP_ENTITY_SLOT_STRIDE: i64 = 10_000_000;
const PENDING_JOIN_REQUEST_TTL_SECS: i64 = 120;

pub trait CoopSender: Send + Sync {
    fn send_raw(&self, msg_id: u16, payload: Vec<u8>) -> bool;
    fn wake_gameplay(&self) {}
}

#[derive(Debug, Clone)]
pub struct CoopSceneRoleSnapshot {
    pub role_id: i32,
    pub role_level: i32,
    pub role_skin_id: i32,
    pub entity_id: i64,
    pub on_stage_without_control: bool,
    pub entity_pb: Option<EntityPb>,
}

#[derive(Debug, Clone)]
pub struct CoopScenePlayerSnapshot {
    pub player_id: i32,
    pub player_name: String,
    pub head_id: i32,
    pub level: i32,
    pub instance_id: i32,
    pub map_id: i32,
    pub area_id: i32,
    pub location: [f32; 3],
    pub rotation: [f32; 3],
    pub gravity: [f32; 3],
    pub group_type: i32,
    pub cur_role_id: i32,
    pub player_entity_pb: Option<EntityPb>,
    pub roles: Vec<CoopSceneRoleSnapshot>,
    pub scene_id_bytes: Vec<u8>,
    pub scene_loading_finished: bool,
}

#[derive(Debug, Clone)]
pub enum CoopSceneEvent {
    EnterHostWorld {
        host_id: i32,
    },
    LeaveHostWorld {
        old_host_id: i32,
    },
    PeerEnteredScene {
        peer_id: i32,
    },
    PeerLoadingFinished {
        peer_id: i32,
    },
    PeerLeftScene {
        peer_id: i32,
        peer_entity_ids: Vec<i64>,
        now_solo: bool,
    },
}

#[derive(Default)]
pub struct VecCoopSender {
    pub packets: Mutex<Vec<(u16, Vec<u8>)>>,
}

impl CoopSender for VecCoopSender {
    fn send_raw(&self, msg_id: u16, payload: Vec<u8>) -> bool {
        if let Ok(mut guard) = self.packets.lock() {
            guard.push((msg_id, payload));
            true
        } else {
            false
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct FriendRecord {
    pub id: i32,
    pub remark: String,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct RecentTeamRecord {
    pub id: i32,
    pub team_time: i64,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct RoleShowRecord {
    pub role_id: i32,
    pub level: i32,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct FriendApplyTimeRecord {
    pub id: i32,
    pub created_time: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct SocialRecord {
    pub name: String,
    pub level: i32,
    pub origin_world_level: i32,
    pub cur_world_level: i32,
    pub head_id: i32,
    pub head_frame_id: i32,
    pub signature: String,
    pub sex: i32,
    pub cur_card: i32,
    pub card_show_list: Vec<i32>,
    pub role_show_list: Vec<RoleShowRecord>,
    pub birthday: i32,
    pub display_birthday: bool,
    pub player_title_id: i32,
    pub last_offline_time: i64,
    pub friends: Vec<FriendRecord>,
    pub pending_applies: Vec<i32>,
    pub pending_apply_times: Vec<FriendApplyTimeRecord>,
    pub blocked: Vec<i32>,
    pub recent_teams: Vec<RecentTeamRecord>,
}

impl Default for SocialRecord {
    fn default() -> Self {
        Self {
            name: String::new(),
            level: 1,
            origin_world_level: 1,
            cur_world_level: 1,
            head_id: 82_001_209,
            head_frame_id: 0,
            signature: String::new(),
            sex: 0,
            cur_card: DEFAULT_BACKGROUND_CARD_ID,
            card_show_list: Vec::new(),
            role_show_list: Vec::new(),
            birthday: 0,
            display_birthday: true,
            player_title_id: 0,
            last_offline_time: 0,
            friends: Vec::new(),
            pending_applies: Vec::new(),
            pending_apply_times: Vec::new(),
            blocked: Vec::new(),
            recent_teams: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AdviceContentEntry {
    pub content_type: i32,
    pub id: i32,
    pub word: i32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AdviceRecord {
    pub id: i64,
    pub area_id: i32,
    pub owner_id: i32,
    pub up_vote: i32,
    pub pos_x: f32,
    pub pos_y: f32,
    pub pos_z: f32,
    pub rot_pitch: f32,
    pub rot_yaw: f32,
    pub rot_roll: f32,
    pub voter_ids: Vec<i32>,
    pub contents: Vec<AdviceContentEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AdviceStore {
    pub next_id: i64,
    pub advices: Vec<AdviceRecord>,
}

impl Default for AdviceStore {
    fn default() -> Self {
        Self {
            next_id: 1,
            advices: Vec::new(),
        }
    }
}

static SOCIAL_FILE_MUTEX: Mutex<()> = Mutex::new(());
static ADVICE_FILE_MUTEX: Mutex<()> = Mutex::new(());

fn now_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

#[derive(Clone)]
pub struct OnlinePlayer {
    pub player_id: i32,
    pub sender: Arc<dyn CoopSender>,
    pub name: String,
    pub level: i32,
    pub origin_world_level: i32,
    pub cur_world_level: i32,
    pub head_id: i32,
    pub head_frame_id: i32,
    pub signature: String,
    pub sex: i32,
    pub cur_card: i32,
    pub card_show_list: Vec<i32>,
    pub role_show_list: Vec<RoleShowRecord>,
    pub birthday: i32,
    pub display_birthday: bool,
    pub player_title_id: i32,
    pub cur_role_id: i32,
    pub enter_permission: WorldEnterPermission,
    pub is_can_lobby_online: bool,
    pub room_host_id: i32,
    pub room_slot: i32,
    pub scene_snap: Option<CoopScenePlayerSnapshot>,
    pub match_inst_id: i32,
    pub match_host_id: i32,
    pub match_ready: bool,
    pub match_confirm: bool,
    pub match_flag: bool,
    pub match_ui_state: EMatchPlayerUiState,
    pub match_roles: [i32; 4],
    pub area_id: i32,
}

impl OnlinePlayer {
    pub fn new(player_id: i32, sender: Arc<dyn CoopSender>, name: impl Into<String>) -> Self {
        Self {
            player_id,
            sender,
            name: name.into(),
            level: 1,
            origin_world_level: 1,
            cur_world_level: 1,
            head_id: 82_001_209,
            head_frame_id: 0,
            signature: String::new(),
            sex: 0,
            cur_card: DEFAULT_BACKGROUND_CARD_ID,
            card_show_list: Vec::new(),
            role_show_list: Vec::new(),
            birthday: 0,
            display_birthday: true,
            player_title_id: 0,
            cur_role_id: 1104,
            enter_permission: WorldEnterPermission::ConfirmJoin,
            is_can_lobby_online: true,
            room_host_id: 0,
            room_slot: 0,
            scene_snap: None,
            match_inst_id: 0,
            match_host_id: 0,
            match_ready: false,
            match_confirm: false,
            match_flag: false,
            match_ui_state: EMatchPlayerUiState::Wait,
            match_roles: [0; 4],
            area_id: 1,
        }
    }
}

#[derive(Default)]
pub struct CoopService {
    mutex: Mutex<()>,
    social_mutex: Mutex<()>,
    advices_mutex: Mutex<()>,
    online: Mutex<HashMap<i32, OnlinePlayer>>,
    live_sessions: Mutex<std::collections::HashSet<i32>>,
    pending_private_chats: Mutex<HashMap<i32, Vec<(i32, ChatContentProto)>>>,
    pending_scene_events: Mutex<HashMap<i32, Vec<CoopSceneEvent>>>,
    pending_join_requests: Mutex<HashMap<(i32, i32), i64>>,
}

impl CoopService {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn mark_live_session(&self, player_id: i32) {
        self.live_sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(player_id);
    }

    pub fn clear_live_session(&self, player_id: i32) {
        self.live_sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&player_id);
    }

    pub fn is_live_session(&self, player_id: i32) -> bool {
        self.live_sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains(&player_id)
    }

    pub fn enqueue_pending_private_chat(
        &self,
        target_id: i32,
        sender_id: i32,
        msg: ChatContentProto,
    ) {
        let mut guard = self
            .pending_private_chats
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let list = guard.entry(target_id).or_default();
        list.push((sender_id, msg));
        if list.len() > 200 {
            let drain = list.len() - 200;
            list.drain(..drain);
        }
    }

    pub fn take_pending_private_chats(&self, target_id: i32) -> Vec<(i32, ChatContentProto)> {
        self.pending_private_chats
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&target_id)
            .unwrap_or_default()
    }

    pub fn enqueue_scene_event(&self, target_id: i32, ev: CoopSceneEvent) {
        if target_id <= 0 {
            return;
        }
        {
            let mut guard = self
                .pending_scene_events
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let list = guard.entry(target_id).or_default();
            list.push(ev);
            if list.len() > 64 {
                let drain = list.len() - 64;
                list.drain(..drain);
            }
        }
        let sender = {
            let online = self.online.lock().unwrap_or_else(|p| p.into_inner());
            online.get(&target_id).map(|p| Arc::clone(&p.sender))
        };
        if let Some(s) = sender {
            s.wake_gameplay();
        }
    }

    pub fn take_pending_scene_events(&self, target_id: i32) -> Vec<CoopSceneEvent> {
        self.pending_scene_events
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&target_id)
            .unwrap_or_default()
    }

    pub fn has_pending_scene_events(&self, target_id: i32) -> bool {
        self.pending_scene_events
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&target_id)
            .is_some_and(|v| !v.is_empty())
    }

    pub fn get_room_host_and_slot(&self, player_id: i32) -> (i32, i32) {
        let online = self.online.lock().unwrap_or_else(|p| p.into_inner());
        online
            .get(&player_id)
            .map_or((0, 0), |p| (p.room_host_id, p.room_slot))
    }

    pub fn get_room_peer_ids(&self, host_id: i32, exclude_id: i32) -> Vec<i32> {
        if host_id <= 0 {
            return Vec::new();
        }
        let online = self.online.lock().unwrap_or_else(|p| p.into_inner());
        online
            .values()
            .filter(|p| p.room_host_id == host_id && p.player_id != exclude_id)
            .map(|p| p.player_id)
            .collect()
    }

    pub fn update_scene_snapshot(&self, mut snap: CoopScenePlayerSnapshot) {
        let mut online = self.online.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(p) = online.get_mut(&snap.player_id) {
            if snap.cur_role_id > 0 {
                p.cur_role_id = snap.cur_role_id;
            }
            if snap.area_id > 0 {
                p.area_id = snap.area_id;
            }
            if snap.player_name.is_empty() {
                snap.player_name = p.name.clone();
            }
            if snap.head_id <= 0 {
                snap.head_id = p.head_id;
            }
            if snap.level <= 0 {
                snap.level = p.level;
            }
            p.scene_snap = Some(snap);
        }
    }

    pub fn update_player_scene_location(
        &self,
        player_id: i32,
        location: [f32; 3],
        rotation: [f32; 3],
        cur_role_id: Option<i32>,
    ) {
        let mut online = self.online.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(p) = online.get_mut(&player_id) {
            if let Some(rid) = cur_role_id
                && rid > 0
            {
                p.cur_role_id = rid;
            }
            if let Some(snap) = p.scene_snap.as_mut() {
                snap.location = location;
                snap.rotation = rotation;
                if let Some(rid) = cur_role_id
                    && rid > 0
                {
                    snap.cur_role_id = rid;
                }
                for role in &mut snap.roles {
                    if let Some(epb) = role.entity_pb.as_mut() {
                        epb.Pos = Some(Vector {
                            X: location[0],
                            Y: location[1],
                            Z: location[2],
                        });
                        epb.Rot = Some(Rotator {
                            Roll: rotation[0],
                            Pitch: rotation[1],
                            Yaw: rotation[2],
                        });
                        if let Some(rid) = cur_role_id
                            && rid > 0
                        {
                            let is_cur = role.role_id == rid;
                            epb.IsVisible = is_cur;
                            epb.IsActorVisible = is_cur;
                        }
                    }
                }
            }
        }
    }

    pub fn mark_scene_loading_finished(&self, player_id: i32) -> (i32, Vec<i32>) {
        let mut online = self.online.lock().unwrap_or_else(|p| p.into_inner());
        let host_id = if let Some(p) = online.get_mut(&player_id) {
            if let Some(snap) = p.scene_snap.as_mut() {
                snap.scene_loading_finished = true;
            }
            p.room_host_id
        } else {
            0
        };
        if host_id <= 0 {
            return (0, Vec::new());
        }
        let peers = online
            .values()
            .filter(|p| p.room_host_id == host_id && p.player_id != player_id)
            .map(|p| p.player_id)
            .collect();
        (host_id, peers)
    }

    pub fn get_player_snapshot(&self, player_id: i32) -> Option<CoopScenePlayerSnapshot> {
        let online = self.online.lock().unwrap_or_else(|p| p.into_inner());
        online.get(&player_id).and_then(|p| p.scene_snap.clone())
    }

    pub fn find_room_peer_entity(
        &self,
        caller_id: i32,
        entity_id: i64,
    ) -> Option<(CoopScenePlayerSnapshot, Option<CoopSceneRoleSnapshot>)> {
        if entity_id <= 0 {
            return None;
        }
        let online = self.online.lock().unwrap_or_else(|p| p.into_inner());
        let host_id = online.get(&caller_id).map_or(0, |p| p.room_host_id);
        if host_id <= 0 {
            return None;
        }
        for p in online.values() {
            if p.room_host_id != host_id || p.player_id == caller_id {
                continue;
            }
            if let Some(snap) = p.scene_snap.as_ref() {
                if snap
                    .player_entity_pb
                    .as_ref()
                    .is_some_and(|e| e.Id == entity_id)
                {
                    return Some((snap.clone(), None));
                }
                if let Some(role) = snap.roles.iter().find(|r| r.entity_id == entity_id) {
                    return Some((snap.clone(), Some(role.clone())));
                }
            }
        }
        None
    }

    pub fn effective_roles_for_room<'a>(
        snap: &'a CoopScenePlayerSnapshot,
        host_id: i32,
        member_count: usize,
    ) -> Vec<&'a CoopSceneRoleSnapshot> {
        if member_count <= 1 || snap.roles.is_empty() {
            return snap.roles.iter().collect();
        }
        let limit = if member_count == 2 || snap.player_id == host_id {
            2
        } else {
            1
        };
        let mut out: Vec<&'a CoopSceneRoleSnapshot> = Vec::with_capacity(limit);
        if let Some(cur) = snap.roles.iter().find(|r| r.role_id == snap.cur_role_id) {
            out.push(cur);
        }
        for r in &snap.roles {
            if out.len() >= limit {
                break;
            }
            if !out.iter().any(|x| x.role_id == r.role_id) {
                out.push(r);
            }
        }
        out
    }

    pub fn get_room_member_snapshots(
        &self,
        host_id: i32,
        exclude_id: i32,
    ) -> Vec<CoopScenePlayerSnapshot> {
        if host_id <= 0 {
            return Vec::new();
        }
        let online = self.online.lock().unwrap_or_else(|p| p.into_inner());
        online
            .values()
            .filter(|p| p.room_host_id == host_id && p.player_id != exclude_id)
            .filter_map(|p| p.scene_snap.clone())
            .collect()
    }

    pub fn build_player_scene_group_list(&self, host_id: i32) -> Vec<PlayerSceneGroupDataList> {
        if host_id <= 0 {
            return Vec::new();
        }
        let online = self.online.lock().unwrap_or_else(|p| p.into_inner());
        let mut members: Vec<(&OnlinePlayer, &CoopScenePlayerSnapshot)> = online
            .values()
            .filter(|p| p.room_host_id == host_id)
            .filter_map(|p| p.scene_snap.as_ref().map(|s| (p, s)))
            .collect();
        members.sort_by_key(|(p, _)| {
            if p.player_id == host_id {
                (0, 0)
            } else {
                (1, p.room_slot)
            }
        });
        let member_count = members.len();
        members
            .into_iter()
            .map(|(_, snap)| snapshot_to_scene_group_data_list(snap, host_id, member_count))
            .collect()
    }

    pub fn to_scene_player_information(snap: &CoopScenePlayerSnapshot) -> ScenePlayerInformation {
        Self::to_scene_player_information_with_cap(snap, snap.player_id, 1)
    }

    pub fn to_scene_player_information_with_cap(
        snap: &CoopScenePlayerSnapshot,
        host_id: i32,
        member_count: usize,
    ) -> ScenePlayerInformation {
        let effective = Self::effective_roles_for_room(snap, host_id, member_count);
        let cur_role = if effective.iter().any(|r| r.role_id == snap.cur_role_id) {
            snap.cur_role_id
        } else {
            effective.first().map_or(snap.cur_role_id, |r| r.role_id)
        };
        let fight_roles = effective
            .into_iter()
            .map(|r| FightRoleInfo {
                RoleId: r.role_id,
                EntityId: r.entity_id,
                OnStageWithoutControl: r.on_stage_without_control,
            })
            .collect();
        ScenePlayerInformation {
            PlayerId: snap.player_id,
            PlayerName: snap.player_name.as_bytes().to_vec(),
            PlayerIcon: snap.head_id,
            Level: snap.level.max(1),
            GroupType: snap.group_type.max(1),
            Location: Some(Vector {
                X: snap.location[0],
                Y: snap.location[1],
                Z: snap.location[2],
            }),
            Rotation: Some(Rotator {
                Roll: snap.rotation[0],
                Pitch: snap.rotation[1],
                Yaw: snap.rotation[2],
            }),
            FightRoleInfos: vec![FightRoleInfos {
                GroupType: snap.group_type.max(1),
                CurRole: cur_role,
                LivingStatus: Some(LivingStatus::Alive),
                FightRoleInfos: fight_roles,
                IsFixedLocation: false,
            }],
            CurRole: cur_role,
            VehiclePlayerData: Some(VehiclePlayerData::default()),
            PlayerPrefix: 1,
            PlayerGEIncHandle: 0,
            Gravity: Some(Vector {
                X: snap.gravity[0],
                Y: snap.gravity[1],
                Z: snap.gravity[2],
            }),
            AreaId: snap.area_id,
            ..Default::default()
        }
    }

    pub fn advices_lock(&self) -> std::sync::MutexGuard<'_, ()> {
        self.advices_mutex.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn social_lock(&self) -> std::sync::MutexGuard<'_, ()> {
        self.social_mutex.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn state_lock(&self) -> std::sync::MutexGuard<'_, ()> {
        self.mutex.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn register_online(&self, mut entry: OnlinePlayer) {
        let mut online = self.online.lock().unwrap_or_else(|p| p.into_inner());
        if entry.room_host_id <= 0 {
            entry.room_host_id = entry.player_id;
        }
        if let Some(prev) = online.get(&entry.player_id) {
            if prev.room_host_id > 0 {
                entry.room_host_id = prev.room_host_id;
                entry.room_slot = prev.room_slot;
            }
            if entry.scene_snap.is_none() {
                entry.scene_snap = prev.scene_snap.clone();
            }
            entry.enter_permission = prev.enter_permission;
            if entry.cur_role_id <= 0 && prev.cur_role_id > 0 {
                entry.cur_role_id = prev.cur_role_id;
            }
            if entry.match_host_id == 0 && prev.match_host_id > 0 {
                entry.match_inst_id = prev.match_inst_id;
                entry.match_host_id = prev.match_host_id;
                entry.match_ready = prev.match_ready;
                entry.match_confirm = prev.match_confirm;
                entry.match_flag = prev.match_flag;
                entry.match_ui_state = prev.match_ui_state;
            }
        }
        entry.is_can_lobby_online = entry.enter_permission != WorldEnterPermission::ForbidJoin;
        online.insert(entry.player_id, entry);
    }

    pub fn unregister_online(&self, player_id: i32) {
        self.live_sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&player_id);
        let (in_match, room_host) = {
            let online = self.online.lock().unwrap_or_else(|p| p.into_inner());
            let Some(me) = online.get(&player_id) else {
                return;
            };
            let in_match = me.match_host_id != 0 || me.match_inst_id != 0;
            let room_host = me.room_host_id;
            (in_match, room_host)
        };

        if in_match {
            self.cancel_match(player_id);
        }
        if room_host > 0 {
            self.leave_or_kick_room(player_id, WorldTeamLeaveReason::Logout);
        }

        self.pending_join_requests
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|&(req_id, host_id), _| req_id != player_id && host_id != player_id);

        let mut online = self.online.lock().unwrap_or_else(|p| p.into_inner());
        online.remove(&player_id);
    }

    pub fn with_online_player_mut<R>(&self, player_id: i32, f: impl FnOnce(&mut OnlinePlayer) -> R) -> Option<R> {
        let mut online = self.online.lock().unwrap_or_else(|p| p.into_inner());
        online.get_mut(&player_id).map(f)
    }

    pub fn with_online_player<R>(&self, player_id: i32, f: impl FnOnce(&OnlinePlayer) -> R) -> Option<R> {
        let online = self.online.lock().unwrap_or_else(|p| p.into_inner());
        online.get(&player_id).map(f)
    }

    pub fn set_permission(&self, player_id: i32, perm: WorldEnterPermission) {
        let mut online = self.online.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(p) = online.get_mut(&player_id) {
            p.enter_permission = perm;
            p.is_can_lobby_online = perm != WorldEnterPermission::ForbidJoin;
        }
    }

    pub fn online_player_areas(&self) -> Vec<(i32, i32)> {
        let online = self.online.lock().unwrap_or_else(|p| p.into_inner());
        online
            .values()
            .map(|p| (p.player_id, p.area_id))
            .collect()
    }

    pub fn push_to_player<M: PbMessage>(&self, target_id: i32, msg_id: u16, msg: &M) -> bool {
        let sender = {
            let online = self.online.lock().unwrap_or_else(|p| p.into_inner());
            online.get(&target_id).map(|p| Arc::clone(&p.sender))
        };
        match sender {
            Some(s) => s.send_raw(msg_id, msg.encode_to_vec()),
            None => false,
        }
    }

    pub fn broadcast_room<M: PbMessage>(&self, host_id: i32, exclude_id: i32, msg_id: u16, msg: &M) {
        let senders: Vec<Arc<dyn CoopSender>> = {
            let online = self.online.lock().unwrap_or_else(|p| p.into_inner());
            online
                .values()
                .filter(|p| p.room_host_id == host_id && p.player_id != exclude_id)
                .take(8)
                .map(|p| Arc::clone(&p.sender))
                .collect()
        };
        if senders.is_empty() {
            return;
        }
        let payload = msg.encode_to_vec();
        for s in senders {
            let _ = s.send_raw(msg_id, payload.clone());
        }
    }

    pub fn broadcast_room_except<M: PbMessage>(&self, sender_id: i32, msg_id: u16, msg: &M) {
        let senders: Vec<Arc<dyn CoopSender>> = {
            let online = self.online.lock().unwrap_or_else(|p| p.into_inner());
            let host_id = online.get(&sender_id).map_or(0, |s| s.room_host_id);
            if host_id <= 0 {
                return;
            }
            online
                .values()
                .filter(|p| p.room_host_id == host_id && p.player_id != sender_id)
                .take(8)
                .map(|p| Arc::clone(&p.sender))
                .collect()
        };
        if senders.is_empty() {
            return;
        }
        let payload = msg.encode_to_vec();
        for s in senders {
            let _ = s.send_raw(msg_id, payload.clone());
        }
    }

    pub fn has_room_peers(&self, sender_id: i32) -> bool {
        let online = self.online.lock().unwrap_or_else(|p| p.into_inner());
        let host_id = online.get(&sender_id).map_or(0, |s| s.room_host_id);
        host_id > 0
            && online
                .values()
                .any(|p| p.room_host_id == host_id && p.player_id != sender_id)
    }

    pub fn notify_player_info_change(
        &self,
        player_id: i32,
        change_type: WorldTeamPlayerChangeType,
        int_value: i32,
        str_value: &str,
    ) {
        {
            let mut online = self.online.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(p) = online.get_mut(&player_id) {
                match change_type {
                    WorldTeamPlayerChangeType::Name => p.name = str_value.to_string(),
                    WorldTeamPlayerChangeType::Head => p.head_id = int_value,
                    WorldTeamPlayerChangeType::Level => p.level = int_value,
                    WorldTeamPlayerChangeType::Signature => p.signature = str_value.to_string(),
                    WorldTeamPlayerChangeType::Sex => p.sex = int_value,
                    WorldTeamPlayerChangeType::PlayerTitle => p.player_title_id = int_value,
                }
            }
        }
        self.broadcast_room_except(
            player_id,
            WorldTeamPlayerInfoChangeNotify::MSG_ID,
            &WorldTeamPlayerInfoChangeNotify {
                PlayerId: player_id,
                ChangeType: Some(change_type),
                IntValue: int_value,
                StringValue: str_value.as_bytes().to_vec(),
            },
        );
    }

    pub fn is_online(&self, player_id: i32) -> bool {
        self.online
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains_key(&player_id)
    }

    pub fn update_player_profile(&self, player_id: i32, f: impl FnOnce(&mut OnlinePlayer)) {
        let mut online = self.online.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(p) = online.get_mut(&player_id) {
            f(p);
        }
    }

    pub fn update_active_role(&self, player_id: i32, role_id: i32) {
        if let Some(p) = self
            .online
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get_mut(&player_id)
        {
            p.cur_role_id = role_id;
        }
    }

    pub fn update_player_formation_roles(
        &self,
        player_id: i32,
        cur_role_id: i32,
        new_roles: Vec<CoopSceneRoleSnapshot>,
    ) -> Option<(Vec<i64>, Vec<EntityPb>, Vec<PlayerSceneGroupDataList>)> {
        let host_id = {
            let mut online = self.online.lock().unwrap_or_else(|p| p.into_inner());
            let host_id = online.get(&player_id).map_or(0, |p| p.room_host_id);
            if host_id <= 0 {
                return None;
            }
            let member_count = count_room_members_locked(&online, host_id).max(1) as usize;
            let has_peers = online
                .values()
                .any(|p| p.room_host_id == host_id && p.player_id != player_id);
            if let Some(p) = online.get_mut(&player_id) {
                if cur_role_id > 0 {
                    p.cur_role_id = cur_role_id;
                }
                if !has_peers {
                    if let Some(snap) = p.scene_snap.as_mut() {
                        if cur_role_id > 0 {
                            snap.cur_role_id = cur_role_id;
                        }
                        snap.roles = new_roles;
                    }
                    return None;
                }
                let Some(snap) = p.scene_snap.as_mut() else {
                    return None;
                };
                let old_ids: Vec<i64> = Self::effective_roles_for_room(snap, host_id, member_count)
                    .into_iter()
                    .map(|r| r.entity_id)
                    .collect();
                if cur_role_id > 0 {
                    snap.cur_role_id = cur_role_id;
                }
                snap.roles = new_roles;
                let effective = Self::effective_roles_for_room(snap, host_id, member_count);
                let new_ids: Vec<i64> = effective.iter().map(|r| r.entity_id).collect();
                let removed_ids: Vec<i64> = old_ids
                    .iter()
                    .copied()
                    .filter(|id| !new_ids.contains(id))
                    .collect();
                let added_pbs: Vec<EntityPb> = effective
                    .into_iter()
                    .filter(|r| !old_ids.contains(&r.entity_id))
                    .filter_map(|r| {
                        let mut epb = r.entity_pb.clone()?;
                        epb.PlayerId = player_id;
                        epb.Pos = Some(Vector {
                            X: snap.location[0],
                            Y: snap.location[1],
                            Z: snap.location[2],
                        });
                        epb.Rot = Some(Rotator {
                            Roll: snap.rotation[0],
                            Pitch: snap.rotation[1],
                            Yaw: snap.rotation[2],
                        });
                        let is_cur = r.role_id == snap.cur_role_id;
                        epb.IsVisible = is_cur;
                        epb.IsActorVisible = is_cur;
                        Some(epb)
                    })
                    .collect();
                Some((host_id, removed_ids, added_pbs))
            } else {
                None
            }
        }?;
        let group_list = self.build_player_scene_group_list(host_id.0);
        Some((host_id.1, host_id.2, group_list))
    }

    pub fn notify_teleport_state(
        &self,
        player_id: i32,
        teleport_state: EPlayerTeleportState,
        entity_net_id: i64,
        pos: [f32; 3],
        rot: [f32; 3],
    ) {
        let cur_pos = (entity_net_id != 0).then_some(EntitySimplyMoveInfo {
            EntityId: entity_net_id,
            Location: Some(Vector {
                X: pos[0],
                Y: pos[1],
                Z: pos[2],
            }),
            Rotation: Some(Rotator {
                Roll: rot[0],
                Pitch: rot[1],
                Yaw: rot[2],
            }),
        });
        self.broadcast_room_except(
            player_id,
            PlayerTeleportStateNotify::MSG_ID,
            &PlayerTeleportStateNotify {
                PlayerId: player_id,
                TeleportState: Some(teleport_state),
                CurRolePosInfo: cur_pos,
            },
        );
    }

    pub fn broadcast_player_location(
        &self,
        player_id: i32,
        map_id: i32,
        area_id: i32,
        pos: [f32; 3],
        gravity: [f32; 3],
    ) {
        let host_id = {
            let mut online = self.online.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(p) = online.get_mut(&player_id) {
                p.area_id = area_id;
                p.room_host_id
            } else {
                0
            }
        };
        if host_id <= 0 {
            return;
        }
        self.broadcast_room(
            host_id,
            player_id,
            SyncPlayerLocationNotify::MSG_ID,
            &SyncPlayerLocationNotify {
                LocationList: vec![PlayerLocation {
                    MapId: map_id,
                    PlayerId: player_id,
                    AreaId: area_id,
                    Location: Some(Vector {
                        X: pos[0],
                        Y: pos[1],
                        Z: pos[2],
                    }),
                    GravityDirection: Some(Vector {
                        X: gravity[0],
                        Y: gravity[1],
                        Z: gravity[2],
                    }),
                }],
            },
        );
    }

    pub fn broadcast_move_except(&self, sender_id: i32, moving: Vec<MovingEntityData>) {
        let senders: Vec<Arc<dyn CoopSender>> = {
            let online = self.online.lock().unwrap_or_else(|p| p.into_inner());
            let host_id = online.get(&sender_id).map_or(0, |s| s.room_host_id);
            if host_id <= 0 {
                return;
            }
            online
                .values()
                .filter(|p| p.room_host_id == host_id && p.player_id != sender_id)
                .take(8)
                .map(|p| Arc::clone(&p.sender))
                .collect()
        };
        if senders.is_empty() {
            return;
        }
        let notify = MovePackageNotify {
            MovingEntities: moving,
        };
        let payload = notify.encode_to_vec();
        for s in senders {
            let _ = s.send_raw(MovePackageNotify::MSG_ID, payload.clone());
        }
    }

    pub fn count_room_members(&self, host_id: i32) -> i32 {
        let online = self.online.lock().unwrap_or_else(|p| p.into_inner());
        count_room_members_locked(&online, host_id)
    }

    pub fn build_lobby_list(&self, caller_id: i32) -> Vec<PlayerDetails> {
        let online = self.online.lock().unwrap_or_else(|p| p.into_inner());
        online
            .values()
            .filter(|p| {
                p.player_id != caller_id && p.enter_permission != WorldEnterPermission::ForbidJoin
            })
            .map(|p| to_details(p, count_room_members_locked(&online, p.room_host_id)))
            .collect()
    }

    pub fn get_online_details(&self, target_id: i32) -> Option<PlayerDetails> {
        let online = self.online.lock().unwrap_or_else(|p| p.into_inner());
        let p = online.get(&target_id)?;
        let cnt = count_room_members_locked(&online, p.room_host_id);
        Some(to_details(p, cnt))
    }

    pub fn request_join_world(
        &self,
        fs: &FileSystem,
        requester_id: i32,
        host_id: i32,
    ) -> io::Result<ErrorCode> {
        if requester_id <= 0 || host_id <= 0 || requester_id == host_id {
            return Ok(ErrorCode::ErrorTeamOperaFail);
        }
        let (host, req, member_count) = {
            let online = self.online.lock().unwrap_or_else(|p| p.into_inner());
            (
                online.get(&host_id).cloned(),
                online.get(&requester_id).cloned(),
                count_room_members_locked(&online, host_id),
            )
        };
        let Some(h) = host else {
            return Ok(ErrorCode::PlayerLoggedOut);
        };
        let Some(r) = req else {
            return Ok(ErrorCode::InternalError);
        };
        if h.room_host_id != host_id {
            return Ok(ErrorCode::ErrorTeamOperaFail);
        }
        if member_count >= 3 {
            return Ok(ErrorCode::ErrorTeamIsFull);
        }
        if h.enter_permission == WorldEnterPermission::ForbidJoin {
            return Ok(ErrorCode::ErrHostForbidJoin);
        }
        if h.enter_permission == WorldEnterPermission::DirectJoin {
            return self.admit_to_room_inner(fs, host_id, requester_id, true, false);
        }
        {
            let now = now_secs();
            let mut pending = self
                .pending_join_requests
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            pending.retain(|_, &mut ts| now.saturating_sub(ts) <= PENDING_JOIN_REQUEST_TTL_SECS);
            pending.insert((requester_id, host_id), now);
        }
        let _ = self.push_to_player(
            host_id,
            ApplyJoinWorldNotify::MSG_ID,
            &ApplyJoinWorldNotify {
                PlayerId: r.player_id,
                PlayerName: r.name.into(),
                Level: r.level,
                HeadId: r.head_id,
                ..Default::default()
            },
        );
        Ok(ErrorCode::Success)
    }

    pub fn admit_to_room(
        &self,
        fs: &FileSystem,
        host_id: i32,
        guest_id: i32,
        accept: bool,
    ) -> io::Result<ErrorCode> {
        self.admit_to_room_inner(fs, host_id, guest_id, accept, true)
    }

    fn admit_to_room_inner(
        &self,
        fs: &FileSystem,
        host_id: i32,
        guest_id: i32,
        accept: bool,
        require_pending: bool,
    ) -> io::Result<ErrorCode> {
        if host_id <= 0 || guest_id <= 0 || host_id == guest_id {
            return Ok(ErrorCode::ErrorTeamOperaFail);
        }
        if require_pending {
            let now = now_secs();
            let has_pending = {
                let mut pending = self
                    .pending_join_requests
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                pending.retain(|_, &mut ts| now.saturating_sub(ts) <= PENDING_JOIN_REQUEST_TTL_SECS);
                pending.remove(&(guest_id, host_id)).is_some()
            };
            if !has_pending {
                return Ok(ErrorCode::ErrorTeamOperaFail);
            }
        } else {
            self.pending_join_requests
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&(guest_id, host_id));
        }
        let need_leave_old_room = {
            let online = self.online.lock().unwrap_or_else(|p| p.into_inner());
            let Some(host_snap) = online.get(&host_id) else {
                return Ok(ErrorCode::PlayerLoggedOut);
            };
            if host_snap.room_host_id != host_id {
                return Ok(ErrorCode::ErrorTeamOperaFail);
            }
            let Some(guest_snap) = online.get(&guest_id) else {
                return Ok(ErrorCode::PlayerLoggedOut);
            };
            if accept {
                (guest_snap.room_host_id != 0
                    && guest_snap.room_host_id != guest_id
                    && guest_snap.room_host_id != host_id)
                    || online
                        .values()
                        .any(|p| p.room_host_id == guest_id && p.player_id != guest_id)
            } else {
                false
            }
        };
        if !accept {
            let host_name = self
                .online
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .get(&host_id)
                .map_or_else(String::new, |h| h.name.clone());
            let _ = self.push_to_player(
                guest_id,
                AgreeJoinResultNotify::MSG_ID,
                &AgreeJoinResultNotify {
                    ErrorCode: Some(ErrorCode::ErrHostRefuse),
                    PlayerName: host_name.into(),
                },
            );
            return Ok(ErrorCode::Success);
        }
        if need_leave_old_room {
            self.leave_or_kick_room(guest_id, WorldTeamLeaveReason::Initiative);
        }
        let (host_snap, room_members, guest_world_info, was_solo_room) = {
            let mut online = self.online.lock().unwrap_or_else(|p| p.into_inner());
            let Some(host_snap) = online.get(&host_id).cloned() else {
                return Ok(ErrorCode::PlayerLoggedOut);
            };
            if host_snap.room_host_id != host_id {
                return Ok(ErrorCode::ErrorTeamOperaFail);
            }
            if !online.contains_key(&guest_id) {
                return Ok(ErrorCode::PlayerLoggedOut);
            }
            let already_in_room = online
                .get(&guest_id)
                .is_some_and(|g| g.room_host_id == host_id);
            let prev_member_count = count_room_members_locked(&online, host_id);
            let was_solo_room = !already_in_room && prev_member_count <= 1;
            if !already_in_room && prev_member_count >= 3 {
                return Ok(ErrorCode::ErrorTeamIsFull);
            }
            let used_slots: [bool; 3] = [
                true,
                online
                    .values()
                    .any(|p| p.room_host_id == host_id && p.player_id != guest_id && p.room_slot == 1),
                online
                    .values()
                    .any(|p| p.room_host_id == host_id && p.player_id != guest_id && p.room_slot == 2),
            ];
            let slot = if !used_slots[1] { 1 } else { 2 };
            if let Some(h) = online.get_mut(&host_id) {
                h.room_slot = 0;
            }
            if let Some(g) = online.get_mut(&guest_id) {
                g.room_host_id = host_id;
                if !already_in_room || g.room_slot <= 0 {
                    g.room_slot = slot;
                }
            }
            let member_count = count_room_members_locked(&online, host_id);
            let mut room_members = Vec::new();
            let mut guest_world_info = None;
            let mut sorted_members: Vec<&OnlinePlayer> = online
                .values()
                .filter(|p| p.room_host_id == host_id)
                .collect();
            sorted_members.sort_by_key(|p| {
                if p.player_id == host_id {
                    (0, 0)
                } else {
                    (1, p.room_slot)
                }
            });
            for p in sorted_members {
                let det = to_details(p, member_count);
                let wi = to_world_team_member(p, det, Some(fs));
                if p.player_id == guest_id {
                    guest_world_info = Some(wi.clone());
                }
                room_members.push(wi);
            }
            (host_snap, room_members, guest_world_info, was_solo_room)
        };

        self.record_recent_team(fs, host_id, guest_id)?;
        self.record_recent_team(fs, guest_id, host_id)?;

        let _ = self.push_to_player(
            guest_id,
            AgreeJoinResultNotify::MSG_ID,
            &AgreeJoinResultNotify {
                ErrorCode: Some(ErrorCode::Success),
                PlayerName: host_snap.name.into(),
            },
        );
        if was_solo_room {
            // Host was previously in Solo (OnlineModel.WorldTeamPlayerFightInfo empty).
            // Send JoinWorldTeamNotify to Host too so GetAllWorldTeamPlayer() includes Host!
            let _ = self.push_to_player(
                host_id,
                JoinWorldTeamNotify::MSG_ID,
                &JoinWorldTeamNotify {
                    OwnerId: host_id,
                    PlayerInfos: room_members.clone(),
                },
            );
        }
        let _ = self.push_to_player(
            guest_id,
            JoinWorldTeamNotify::MSG_ID,
            &JoinWorldTeamNotify {
                OwnerId: host_id,
                PlayerInfos: room_members,
            },
        );
        if let Some(gwi) = guest_world_info {
            if !was_solo_room {
                self.broadcast_room(
                    host_id,
                    guest_id,
                    PlayerEnterWorldTeamNotify::MSG_ID,
                    &PlayerEnterWorldTeamNotify {
                        PlayerInfo: Some(gwi),
                    },
                );
            }
            self.broadcast_room(
                host_id,
                guest_id,
                ApplyerEnterSceneNotify::MSG_ID,
                &ApplyerEnterSceneNotify {
                    PlayerId: guest_id,
                    ErrorCode: Some(ErrorCode::Success),
                },
            );
        }
        self.enqueue_scene_event(guest_id, CoopSceneEvent::EnterHostWorld { host_id });
        Ok(ErrorCode::Success)
    }

    pub fn leave_or_kick_room(&self, target_id: i32, reason: WorldTeamLeaveReason) {
        let (old_host, dissolved_guests, target_entity_ids, remaining_peers, recipients) = {
            let mut online = self.online.lock().unwrap_or_else(|p| p.into_inner());
            let mut target_entity_ids = Vec::new();
            let old_host = if let Some(p) = online.get_mut(&target_id) {
                let h = p.room_host_id;
                p.room_host_id = target_id;
                p.room_slot = 0;
                if let Some(snap) = p.scene_snap.as_ref() {
                    if let Some(pe) = snap.player_entity_pb.as_ref() {
                        target_entity_ids.push(pe.Id);
                    }
                    target_entity_ids.extend(snap.roles.iter().map(|r| r.entity_id));
                }
                h
            } else {
                0
            };
            let dissolved_guests: Vec<i32> = if old_host == target_id {
                let mut gids = Vec::new();
                for p in online.values_mut() {
                    if p.room_host_id == target_id && p.player_id != target_id {
                        p.room_host_id = p.player_id;
                        p.room_slot = 0;
                        gids.push(p.player_id);
                    }
                }
                gids
            } else {
                Vec::new()
            };
            let remaining_peers: Vec<i32> = if old_host > 0 && old_host != target_id {
                online
                    .values()
                    .filter(|p| p.room_host_id == old_host)
                    .map(|p| p.player_id)
                    .collect()
            } else {
                Vec::new()
            };
            let recipients: Vec<(i32, Arc<dyn CoopSender>)> = if old_host > 0 {
                online
                    .values()
                    .filter(|p| {
                        p.player_id == target_id
                            || p.room_host_id == old_host
                            || dissolved_guests.contains(&p.player_id)
                    })
                    .map(|p| (p.player_id, Arc::clone(&p.sender)))
                    .collect()
            } else {
                online
                    .get(&target_id)
                    .map(|p| vec![(p.player_id, Arc::clone(&p.sender))])
                    .unwrap_or_default()
            };
            (
                old_host,
                dissolved_guests,
                target_entity_ids,
                remaining_peers,
                recipients,
            )
        };
        if !dissolved_guests.is_empty() {
            let target_notify = PlayerLeaveWorldTeamNotify {
                PlayerId: target_id,
                Reason: Some(reason),
            }
            .encode_to_vec();
            for (pid, sender) in &recipients {
                if *pid == target_id {
                    let _ = sender.send_raw(
                        PlayerLeaveWorldTeamNotify::MSG_ID,
                        target_notify.clone(),
                    );
                } else if dissolved_guests.contains(pid) {
                    let payload = PlayerLeaveWorldTeamNotify {
                        PlayerId: *pid,
                        Reason: Some(WorldTeamLeaveReason::Dissolve),
                    }
                    .encode_to_vec();
                    let _ = sender.send_raw(PlayerLeaveWorldTeamNotify::MSG_ID, payload);
                }
            }
            for gid in dissolved_guests {
                self.enqueue_scene_event(gid, CoopSceneEvent::LeaveHostWorld { old_host_id: old_host });
            }
            return;
        }
        let notify = PlayerLeaveWorldTeamNotify {
            PlayerId: target_id,
            Reason: Some(reason),
        };
        let payload = notify.encode_to_vec();
        for (_pid, sender) in recipients {
            let _ = sender.send_raw(PlayerLeaveWorldTeamNotify::MSG_ID, payload.clone());
        }
        if old_host > 0 && old_host != target_id {
            self.enqueue_scene_event(
                target_id,
                CoopSceneEvent::LeaveHostWorld {
                    old_host_id: old_host,
                },
            );
            let now_solo = remaining_peers.len() <= 1;
            for pid in remaining_peers {
                self.enqueue_scene_event(
                    pid,
                    CoopSceneEvent::PeerLeftScene {
                        peer_id: target_id,
                        peer_entity_ids: target_entity_ids.clone(),
                        now_solo,
                    },
                );
            }
        }
    }

    pub fn load_social(fs: &FileSystem, player_id: i32) -> io::Result<SocialRecord> {
        let _guard = SOCIAL_FILE_MUTEX.lock().unwrap_or_else(|p| p.into_inner());
        load_or_create_zon::<SocialRecord>(fs, &format!("social/{player_id}"))
    }

    pub fn save_social(fs: &FileSystem, player_id: i32, rec: &SocialRecord) -> io::Result<()> {
        let _guard = SOCIAL_FILE_MUTEX.lock().unwrap_or_else(|p| p.into_inner());
        let bytes = serialize_zon(rec)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        fs.write_file(&format!("social/{player_id}"), &bytes)
    }

    pub fn player_exists_on_disk(fs: &FileSystem, player_id: i32) -> bool {
        if player_id <= 0 {
            return false;
        }
        matches!(
            fs.read_file(&format!("player/{player_id}/basic_info")),
            Ok(Some(_))
        )
    }

    pub fn resolve_offline_details(fs: &FileSystem, target_id: i32) -> Option<PlayerDetails> {
        if target_id <= 0 {
            return None;
        }
        let basic_bytes = fs
            .read_file(&format!("player/{target_id}/basic_info"))
            .ok()
            .flatten()?;
        let basic = parse_zon::<BasicInfo>(&basic_bytes).ok()?;
        let social_opt = {
            let _guard = SOCIAL_FILE_MUTEX.lock().unwrap_or_else(|p| p.into_inner());
            fs.read_file(&format!("social/{target_id}"))
                .ok()
                .flatten()
                .and_then(|bytes| parse_zon::<SocialRecord>(&bytes).ok())
        };
        let cur_card = if basic.cur_card_id > 0 {
            basic.cur_card_id
        } else {
            DEFAULT_BACKGROUND_CARD_ID
        };
        let role_show_list: Vec<RoleShowEntry> = basic
            .role_show_list
            .iter()
            .filter_map(|&rid| {
                if rid <= 0 {
                    return None;
                }
                let lv = fs
                    .read_file(&format!("player/{target_id}/role/{rid}"))
                    .ok()
                    .flatten()
                    .and_then(|b| parse_zon::<RoleInfo>(&b).ok())
                    .map_or(1, |r| r.level.max(1));
                Some(RoleShowEntry {
                    RoleId: rid,
                    Level: lv,
                })
            })
            .collect();
        let name_bytes = if basic.attributes.name.is_empty() {
            format!("Rover {target_id}").into_bytes()
        } else {
            basic.attributes.name.into_bytes()
        };
        let head_id = if basic.attributes.head_photo > 0 {
            basic.attributes.head_photo
        } else {
            82_001_209
        };
        Some(PlayerDetails {
            PlayerId: target_id,
            Name: name_bytes,
            Level: basic.attributes.level.max(1),
            OriginWorldLevel: basic.attributes.origin_world_level,
            CurWorldLevel: basic.attributes.cur_world_level,
            HeadId: head_id,
            HeadFrameId: basic.attributes.head_frame,
            Signature: basic.attributes.sign.into_bytes(),
            IsOnline: false,
            IsCanLobbyOnline: false,
            LastOfflineTime: social_opt.as_ref().map_or(0, |s| s.last_offline_time),
            Birthday: normalize_birthday_mmdd(basic.birthday),
            RoleShowList: role_show_list,
            CardShowList: vec![cur_card],
            CurCard: cur_card,
            DisplayBirthday: basic.display_birthday,
            CrossPlayEnabled: true,
            PlayerTitleId: basic.cur_player_title_id,
            CurPlayerTitleId: i32::from(basic.cur_player_title_id > 0),
            Sex: basic.attributes.sex,
            ..Default::default()
        })
    }

    pub fn resolve_player_details(
        &self,
        fs: &FileSystem,
        target_id: i32,
    ) -> Option<PlayerDetails> {
        if let Some(details) = self.get_online_details(target_id) {
            return Some(details);
        }
        Self::resolve_offline_details(fs, target_id)
    }

    pub fn sync_social_profile(
        &self,
        fs: &FileSystem,
        player_id: i32,
        basic: &BasicInfo,
        role_show_list: Vec<RoleShowRecord>,
        last_offline_time: Option<i64>,
    ) -> io::Result<()> {
        if player_id <= 0 {
            return Ok(());
        }
        let _guard = self.social_mutex.lock().unwrap_or_else(|p| p.into_inner());
        let mut rec = Self::load_social(fs, player_id)?;
        let cur_card = if basic.cur_card_id > 0 {
            basic.cur_card_id
        } else {
            DEFAULT_BACKGROUND_CARD_ID
        };
        rec.name = basic.attributes.name.clone();
        rec.level = basic.attributes.level.max(1);
        rec.origin_world_level = basic.attributes.origin_world_level;
        rec.cur_world_level = basic.attributes.cur_world_level;
        rec.head_id = basic.attributes.head_photo;
        rec.head_frame_id = basic.attributes.head_frame;
        rec.signature = basic.attributes.sign.clone();
        rec.sex = basic.attributes.sex;
        rec.cur_card = cur_card;
        if !rec.card_show_list.contains(&cur_card) {
            rec.card_show_list = vec![cur_card];
        }
        rec.role_show_list = role_show_list;
        rec.birthday = normalize_birthday_mmdd(basic.birthday);
        rec.display_birthday = basic.display_birthday;
        rec.player_title_id = basic.cur_player_title_id;
        if let Some(ts) = last_offline_time {
            rec.last_offline_time = ts;
        }
        Self::save_social(fs, player_id, &rec)
    }

    pub fn record_recent_team(
        &self,
        fs: &FileSystem,
        player_id: i32,
        mate_id: i32,
    ) -> io::Result<()> {
        if player_id == mate_id {
            return Ok(());
        }
        let _guard = self.social_mutex.lock().unwrap_or_else(|p| p.into_inner());
        let mut rec = Self::load_social(fs, player_id)?;
        let now_s = now_seconds();
        if let Some(existing) = rec.recent_teams.iter_mut().find(|r| r.id == mate_id) {
            existing.team_time = now_s;
        } else {
            rec.recent_teams.push(RecentTeamRecord {
                id: mate_id,
                team_time: now_s,
            });
        }
        Self::save_social(fs, player_id, &rec)
    }

    pub fn send_friend_apply(
        &self,
        fs: &FileSystem,
        sender_id: i32,
        target_id: i32,
    ) -> io::Result<ErrorCode> {
        if sender_id == target_id {
            return Ok(ErrorCode::ErrCanNotFriendApplySendToSelf);
        }
        if target_id <= 0 || (!self.is_online(target_id) && !Self::player_exists_on_disk(fs, target_id))
        {
            return Ok(ErrorCode::InvalidUserId);
        }
        let now_s = now_seconds();
        {
            let _guard = self.social_mutex.lock().unwrap_or_else(|p| p.into_inner());
            let sender = Self::load_social(fs, sender_id)?;
            let mut target = Self::load_social(fs, target_id)?;
            if sender.friends.iter().any(|f| f.id == target_id)
                || target.friends.iter().any(|f| f.id == sender_id)
            {
                return Ok(ErrorCode::ErrAlreadyOnFriendList);
            }
            if sender.blocked.contains(&target_id) {
                return Ok(ErrorCode::ErrIsBlockedPlayer);
            }
            if target.blocked.contains(&sender_id) {
                return Ok(ErrorCode::ErrYouAreBlocked);
            }
            if target.pending_applies.contains(&sender_id) {
                return Ok(ErrorCode::ErrFriendApplySended);
            }
            if sender.pending_applies.contains(&target_id) {
                return Ok(ErrorCode::ErrAlreadyOnFriendApplyList);
            }
            if target.pending_applies.len() >= 50 {
                return Ok(ErrorCode::ErrReceiverApplyListCountMax);
            }
            if sender.friends.len() >= 50 {
                return Ok(ErrorCode::ErrInitiatorFriendListCountMax);
            }
            if target.friends.len() >= 50 {
                return Ok(ErrorCode::ErrFriendListCountMax);
            }
            append_unique_i32(&mut target.pending_applies, sender_id);
            set_pending_apply_time(&mut target.pending_apply_times, sender_id, now_s);
            Self::save_social(fs, target_id, &target)?;
        }

        if let Some(det) = self.resolve_player_details(fs, sender_id) {
            let _ = self.push_to_player(
                target_id,
                FriendApplyReceivedNotify::MSG_ID,
                &FriendApplyReceivedNotify {
                    FriendApply: Some(FriendApply {
                        Info: Some(det),
                        CreatedTime: now_s,
                    }),
                },
            );
        }
        Ok(ErrorCode::Success)
    }

    pub fn handle_friend_apply(
        &self,
        fs: &FileSystem,
        player_id: i32,
        requester_id: i32,
        approve: bool,
    ) -> io::Result<()> {
        if player_id <= 0 || requester_id <= 0 || requester_id == player_id {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid friend apply target",
            ));
        }
        let mut approved = false;
        {
            let _guard = self.social_mutex.lock().unwrap_or_else(|p| p.into_inner());
            let mut mine = Self::load_social(fs, player_id)?;
            if !mine.pending_applies.contains(&requester_id) {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "friend apply not found",
                ));
            }
            if approve {
                let mut other = Self::load_social(fs, requester_id)?;
                if mine.blocked.contains(&requester_id) || other.blocked.contains(&player_id) {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "friend apply blocked",
                    ));
                }
                if mine.friends.len() >= 50 || other.friends.len() >= 50 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "friend list limit reached",
                    ));
                }
                remove_i32(&mut mine.pending_applies, requester_id);
                remove_pending_apply_time(&mut mine.pending_apply_times, requester_id);
                add_friend(&mut mine, requester_id, "");
                remove_i32(&mut other.pending_applies, player_id);
                remove_pending_apply_time(&mut other.pending_apply_times, player_id);
                add_friend(&mut other, player_id, "");
                Self::save_social(fs, requester_id, &other)?;
                approved = true;
            } else {
                remove_i32(&mut mine.pending_applies, requester_id);
                remove_pending_apply_time(&mut mine.pending_apply_times, requester_id);
            }
            Self::save_social(fs, player_id, &mine)?;
        }

        if approved {
            if let Some(det) = self.resolve_player_details(fs, player_id) {
                let _ = self.push_to_player(
                    requester_id,
                    FriendAddedNotify::MSG_ID,
                    &FriendAddedNotify {
                        Info: Some(FriendInfo {
                            Info: Some(det),
                            Remark: Vec::new(),
                        }),
                    },
                );
            }
            if let Some(det) = self.resolve_player_details(fs, requester_id) {
                let _ = self.push_to_player(
                    player_id,
                    FriendAddedNotify::MSG_ID,
                    &FriendAddedNotify {
                        Info: Some(FriendInfo {
                            Info: Some(det),
                            Remark: Vec::new(),
                        }),
                    },
                );
            }
        } else {
            let _ = self.push_to_player(
                requester_id,
                FriendApplyDeletedNotify::MSG_ID,
                &FriendApplyDeletedNotify { Id: player_id },
            );
        }
        Ok(())
    }

    pub fn delete_friend(
        &self,
        fs: &FileSystem,
        player_id: i32,
        target_id: i32,
    ) -> io::Result<()> {
        {
            let _guard = self.social_mutex.lock().unwrap_or_else(|p| p.into_inner());
            let mut mine = Self::load_social(fs, player_id)?;
            remove_friend(&mut mine, target_id);
            Self::save_social(fs, player_id, &mine)?;

            let mut other = Self::load_social(fs, target_id)?;
            remove_friend(&mut other, player_id);
            Self::save_social(fs, target_id, &other)?;
        }
        let _ = self.push_to_player(
            target_id,
            FriendDeletedNotify::MSG_ID,
            &FriendDeletedNotify { Id: player_id },
        );
        Ok(())
    }

    pub fn block_player_with_cleanup(
        &self,
        fs: &FileSystem,
        player_id: i32,
        target_id: i32,
        is_block: bool,
    ) -> io::Result<()> {
        let mut removed_friend = false;
        {
            let _guard = self.social_mutex.lock().unwrap_or_else(|p| p.into_inner());
            let mut mine = Self::load_social(fs, player_id)?;
            if is_block {
                append_unique_i32(&mut mine.blocked, target_id);
                remove_i32(&mut mine.pending_applies, target_id);
                remove_pending_apply_time(&mut mine.pending_apply_times, target_id);
                if remove_friend(&mut mine, target_id) {
                    removed_friend = true;
                }
            } else {
                remove_i32(&mut mine.blocked, target_id);
            }
            Self::save_social(fs, player_id, &mine)?;

            if removed_friend {
                let mut other = Self::load_social(fs, target_id)?;
                remove_friend(&mut other, player_id);
                Self::save_social(fs, target_id, &other)?;
            }
        }
        if removed_friend {
            let _ = self.push_to_player(
                target_id,
                FriendDeletedNotify::MSG_ID,
                &FriendDeletedNotify { Id: player_id },
            );
        }
        Ok(())
    }

    pub fn block_player(
        fs: &FileSystem,
        player_id: i32,
        target_id: i32,
        is_block: bool,
    ) -> io::Result<()> {
        let mut mine = Self::load_social(fs, player_id)?;
        if is_block {
            append_unique_i32(&mut mine.blocked, target_id);
            remove_i32(&mut mine.pending_applies, target_id);
            remove_pending_apply_time(&mut mine.pending_apply_times, target_id);
            remove_friend(&mut mine, target_id);
        } else {
            remove_i32(&mut mine.blocked, target_id);
        }
        Self::save_social(fs, player_id, &mine)
    }

    pub fn load_advices(fs: &FileSystem) -> io::Result<AdviceStore> {
        let _guard = ADVICE_FILE_MUTEX.lock().unwrap_or_else(|p| p.into_inner());
        load_or_create_zon::<AdviceStore>(fs, "social/advices")
    }

    pub fn save_advices(fs: &FileSystem, store: &AdviceStore) -> io::Result<()> {
        let _guard = ADVICE_FILE_MUTEX.lock().unwrap_or_else(|p| p.into_inner());
        let bytes = serialize_zon(store)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        fs.write_file("social/advices", &bytes)
    }

    pub fn is_room_host(&self, caller_id: i32, target_id: i32) -> bool {
        let online = self.online.lock().unwrap_or_else(|p| p.into_inner());
        let Some(caller) = online.get(&caller_id) else {
            return false;
        };
        if caller.room_host_id != caller_id {
            return false;
        }
        online
            .get(&target_id)
            .is_some_and(|t| t.room_host_id == caller_id)
    }

    pub fn is_match_host(&self, caller_id: i32) -> bool {
        let online = self.online.lock().unwrap_or_else(|p| p.into_inner());
        online
            .get(&caller_id)
            .is_some_and(|c| c.match_host_id != 0 && c.match_host_id == caller_id)
    }

    pub fn broadcast_match<M: PbMessage>(
        &self,
        player_id: i32,
        exclude_id: i32,
        msg_id: u16,
        msg: &M,
    ) {
        let senders: Vec<Arc<dyn CoopSender>> = {
            let online = self.online.lock().unwrap_or_else(|p| p.into_inner());
            let host_id = online.get(&player_id).map_or(0, |p| {
                if p.match_host_id > 0 {
                    p.match_host_id
                } else {
                    player_id
                }
            });
            if host_id <= 0 {
                return;
            }
            online
                .values()
                .filter(|p| {
                    let p_host = if p.match_host_id > 0 {
                        p.match_host_id
                    } else {
                        p.player_id
                    };
                    (p_host == host_id || p.player_id == player_id) && p.player_id != exclude_id
                })
                .take(8)
                .map(|p| Arc::clone(&p.sender))
                .collect()
        };
        if senders.is_empty() {
            return;
        }
        let payload = msg.encode_to_vec();
        for s in senders {
            let _ = s.send_raw(msg_id, payload.clone());
        }
    }

    pub fn confirm_match(&self, player_id: i32, is_accept: bool) {
        if !is_accept {
            self.broadcast_match(
                player_id,
                0,
                MatchFailNotify::MSG_ID,
                &MatchFailNotify {
                    Reason: Some(MatchFailReason::NotAccept),
                },
            );
            let mut online = self.online.lock().unwrap_or_else(|p| p.into_inner());
            let host_id = online.get(&player_id).map_or(0, |p| {
                if p.match_host_id > 0 {
                    p.match_host_id
                } else {
                    player_id
                }
            });
            for p in online.values_mut() {
                if p.player_id == player_id || (host_id > 0 && p.match_host_id == host_id) {
                    p.match_inst_id = 0;
                    p.match_host_id = 0;
                    p.match_ready = false;
                    p.match_confirm = false;
                    p.match_ui_state = EMatchPlayerUiState::Wait;
                }
            }
            return;
        }

        self.broadcast_match(
            player_id,
            0,
            MatchConfirmNotify::MSG_ID,
            &MatchConfirmNotify {
                ConfirmId: player_id,
            },
        );

        let all_confirmed = {
            let mut online = self.online.lock().unwrap_or_else(|p| p.into_inner());
            let mut host_id = 0;
            if let Some(me) = online.get_mut(&player_id) {
                me.match_confirm = true;
                host_id = if me.match_host_id > 0 {
                    me.match_host_id
                } else {
                    player_id
                };
            }
            host_id > 0
                && online
                    .values()
                    .all(|p| p.match_host_id != host_id || p.match_confirm)
        };

        if all_confirmed {
            self.broadcast_match(
                player_id,
                0,
                MatchTeamStateNotify::MSG_ID,
                &MatchTeamStateNotify {
                    TeamState: Some(MatchTeamState::ReadyConfirm),
                },
            );
        }
    }

    pub fn start_match(&self, player_id: i32, inst_id: i32) {
        let (paired, matched_ids, team_players) = {
            let mut online = self.online.lock().unwrap_or_else(|p| p.into_inner());
            let mut waiter_ids: Vec<i32> = online
                .values()
                .filter(|p| p.player_id != player_id && p.match_inst_id == inst_id && p.match_host_id == 0)
                .take(3)
                .map(|p| p.player_id)
                .collect();
            waiter_ids.sort_unstable();
            let paired = !waiter_ids.is_empty();
            if let Some(me) = online.get_mut(&player_id) {
                me.match_inst_id = inst_id;
                me.match_host_id = if paired { player_id } else { 0 };
                me.match_ready = paired;
                me.match_confirm = false;
                me.match_ui_state = if paired {
                    EMatchPlayerUiState::Confirm
                } else {
                    EMatchPlayerUiState::Wait
                };
            }
            let mut matched_ids = vec![player_id];
            if paired {
                for wid in waiter_ids {
                    if let Some(p) = online.get_mut(&wid) {
                        p.match_host_id = player_id;
                        p.match_ready = true;
                        p.match_confirm = false;
                        p.match_ui_state = EMatchPlayerUiState::Confirm;
                        matched_ids.push(wid);
                    }
                }
            }
            let team_players: Vec<MatchPlayerInfo> = matched_ids
                .iter()
                .filter_map(|mid| online.get(mid))
                .map(|mp| MatchPlayerInfo {
                    PlayerId: mp.player_id,
                    PlayerName: mp.name.as_bytes().to_vec(),
                    IsConfirm: mp.match_confirm,
                    IsReady: mp.match_ready,
                    MatchUiState: Some(mp.match_ui_state),
                    ..Default::default()
                })
                .collect();
            (paired, matched_ids, team_players)
        };

        for mid in matched_ids {
            let _ = self.push_to_player(mid, StartMatchNotify::MSG_ID, &StartMatchNotify { InstId: inst_id });
            if paired {
                let _ = self.push_to_player(
                    mid,
                    MatchTeamNotify::MSG_ID,
                    &MatchTeamNotify {
                        TeamInfo: Some(MatchTeamInfo {
                            HostId: player_id,
                            PlayerInfos: team_players.clone(),
                            TeamState: Some(MatchTeamState::WaiteConfirm),
                            ..Default::default()
                        }),
                    },
                );
            }
        }
    }

    pub fn leave_match_team(&self, player_id: i32, reason: MatchPlayerLeaveReason) {
        let (is_host, recipients) = {
            let mut online = self.online.lock().unwrap_or_else(|p| p.into_inner());
            let host_id = online.get(&player_id).map_or(0, |p| p.match_host_id);
            let is_host = host_id == player_id && host_id > 0;
            let recipients: Vec<(i32, Arc<dyn CoopSender>)> = online
                .values()
                .filter(|p| p.player_id == player_id || (host_id > 0 && p.match_host_id == host_id))
                .map(|p| (p.player_id, Arc::clone(&p.sender)))
                .collect();
            for p in online.values_mut() {
                let clear = p.player_id == player_id || (is_host && p.match_host_id == host_id);
                if clear {
                    p.match_inst_id = 0;
                    p.match_host_id = 0;
                    p.match_ready = false;
                    p.match_confirm = false;
                    p.match_flag = false;
                    p.match_ui_state = EMatchPlayerUiState::Wait;
                }
            }
            (is_host, recipients)
        };

        let leave_notify = LeaveMatchTeamNotify {
            PlayerId: player_id,
            LeaveReason: Some(if is_host {
                MatchPlayerLeaveReason::HostLeave
            } else {
                reason
            }),
        }
        .encode_to_vec();
        for (_pid, sender) in &recipients {
            let _ = sender.send_raw(LeaveMatchTeamNotify::MSG_ID, leave_notify.clone());
        }
    }

    pub fn cancel_match(&self, player_id: i32) {
        self.broadcast_match(
            player_id,
            0,
            CancelMatchNotify::MSG_ID,
            &CancelMatchNotify {
                PlayerId: player_id,
            },
        );
        let mut online = self.online.lock().unwrap_or_else(|p| p.into_inner());
        let host_id = online.get(&player_id).map_or(0, |p| {
            if p.match_host_id > 0 {
                p.match_host_id
            } else {
                player_id
            }
        });
        for p in online.values_mut() {
            if p.player_id == player_id || (host_id > 0 && p.match_host_id == host_id) {
                p.match_inst_id = 0;
                p.match_host_id = 0;
                p.match_ready = false;
                p.match_confirm = false;
                p.match_ui_state = EMatchPlayerUiState::Wait;
            }
        }
    }

    pub fn invite_room_to_match(&self, host_id: i32, inst_id: i32) {
        let targets: Vec<i32> = {
            let mut online = self.online.lock().unwrap_or_else(|p| p.into_inner());
            let effective_host = online.get(&host_id).map_or(host_id, |me| {
                if me.room_host_id > 0 {
                    me.room_host_id
                } else {
                    host_id
                }
            });
            if let Some(me) = online.get_mut(&host_id) {
                me.match_inst_id = inst_id;
                me.match_host_id = host_id;
                me.match_ready = true;
                me.match_confirm = true;
                me.match_ui_state = EMatchPlayerUiState::Ready;
            }
            online
                .values()
                .filter(|p| p.room_host_id == effective_host && p.player_id != host_id)
                .map(|p| p.player_id)
                .collect()
        };
        let invite = TeamMatchInviteNotify {
            InstId: inst_id,
            HostId: host_id,
        };
        for tid in targets {
            let _ = self.push_to_player(tid, TeamMatchInviteNotify::MSG_ID, &invite);
        }
        let _ = self.push_to_player(
            host_id,
            TeamMatchInviteRetToHostNotify::MSG_ID,
            &TeamMatchInviteRetToHostNotify {
                ErrorCode: Some(ErrorCode::Success),
                InstId: inst_id,
            },
        );
    }

    pub fn respond_to_match_invite(
        &self,
        player_id: i32,
        host_id: i32,
        inst_id: i32,
        accept_result: EMatchAcceptInviteResult,
    ) {
        let _ = self.push_to_player(
            host_id,
            TeamMatchAcceptInviteNotify::MSG_ID,
            &TeamMatchAcceptInviteNotify {
                PlayerId: player_id,
                AcceptResult: Some(accept_result),
            },
        );

        let accepted = accept_result == EMatchAcceptInviteResult::Accept;
        if !accepted {
            let fail_reason = if accept_result == EMatchAcceptInviteResult::TimeOutRefuse {
                MatchFailReason::TimeOut
            } else {
                MatchFailReason::NotAccept
            };
            let _ = self.push_to_player(
                host_id,
                MatchFailNotify::MSG_ID,
                &MatchFailNotify {
                    Reason: Some(fail_reason),
                },
            );
            let mut online = self.online.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(me) = online.get_mut(&player_id)
                && me.match_host_id == host_id
            {
                me.match_inst_id = 0;
                me.match_host_id = 0;
                me.match_ready = false;
                me.match_confirm = false;
                me.match_ui_state = EMatchPlayerUiState::Wait;
            }
            return;
        }

        let (peer_ids, team_players) = {
            let mut online = self.online.lock().unwrap_or_else(|p| p.into_inner());
            let target_inst = if inst_id > 0 {
                inst_id
            } else {
                online.get(&host_id).map_or(0, |h| h.match_inst_id)
            };
            if let Some(host) = online.get_mut(&host_id) {
                if host.match_inst_id == 0 && target_inst > 0 {
                    host.match_inst_id = target_inst;
                }
                if host.match_host_id == 0 {
                    host.match_host_id = host_id;
                }
                host.match_ready = true;
                host.match_confirm = true;
                host.match_ui_state = EMatchPlayerUiState::Ready;
            }
            if let Some(me) = online.get_mut(&player_id) {
                me.match_inst_id = target_inst;
                me.match_host_id = host_id;
                me.match_ready = true;
                me.match_confirm = true;
                me.match_ui_state = EMatchPlayerUiState::Ready;
            }
            let peer_ids: Vec<i32> = online
                .values()
                .filter(|p| p.player_id == host_id || p.match_host_id == host_id)
                .map(|p| p.player_id)
                .collect();
            let team_players: Vec<MatchPlayerInfo> = peer_ids
                .iter()
                .filter_map(|pid| online.get(pid))
                .map(|mp| MatchPlayerInfo {
                    PlayerId: mp.player_id,
                    PlayerName: mp.name.as_bytes().to_vec(),
                    IsConfirm: mp.match_confirm,
                    IsReady: mp.match_ready,
                    MatchUiState: Some(mp.match_ui_state),
                    ..Default::default()
                })
                .collect();
            (peer_ids, team_players)
        };

        let team_notify = MatchTeamNotify {
            TeamInfo: Some(MatchTeamInfo {
                HostId: host_id,
                PlayerInfos: team_players,
                TeamState: Some(MatchTeamState::ReadyConfirm),
                ..Default::default()
            }),
        };
        let state_notify = MatchTeamStateNotify {
            TeamState: Some(MatchTeamState::ReadyConfirm),
        };
        for pid in peer_ids {
            let _ = self.push_to_player(pid, MatchTeamNotify::MSG_ID, &team_notify);
            let _ = self.push_to_player(pid, MatchTeamStateNotify::MSG_ID, &state_notify);
        }
    }

    pub fn prepare_team_enter_inst(
        &self,
        player_id: i32,
        requested_inst_id: i32,
        invite_teammates: bool,
    ) -> i32 {
        let (target_inst_id, teammate_ids) = {
            let mut online = self.online.lock().unwrap_or_else(|p| p.into_inner());
            let (target_inst_id, match_host, room_host) = online.get(&player_id).map_or(
                (requested_inst_id, player_id, player_id),
                |me| {
                    let inst = if requested_inst_id > 0 {
                        requested_inst_id
                    } else {
                        me.match_inst_id
                    };
                    let mh = if me.match_host_id > 0 {
                        me.match_host_id
                    } else {
                        player_id
                    };
                    let rh = if me.room_host_id > 0 {
                        me.room_host_id
                    } else {
                        player_id
                    };
                    (inst, mh, rh)
                },
            );
            if target_inst_id <= 0 {
                return 0;
            }
            if let Some(me) = online.get_mut(&player_id) {
                me.match_inst_id = target_inst_id;
            }
            let mut teammates = Vec::new();
            for p in online.values_mut() {
                if p.player_id == player_id {
                    continue;
                }
                let in_match = p.match_host_id == match_host && match_host > 0;
                let in_room = p.room_host_id == room_host && room_host > 0;
                if in_match || in_room {
                    p.match_inst_id = target_inst_id;
                    if p.match_host_id == 0 {
                        p.match_host_id = match_host;
                    }
                    teammates.push(p.player_id);
                }
            }
            (target_inst_id, teammates)
        };

        let enter_start = MatchTeamStateNotify {
            TeamState: Some(MatchTeamState::EnterInstStart),
        };
        let teleport_start = TeamTeleportStartNotify {
            PlayerId: player_id,
            TimeoutSec: 15,
        };
        let _ = self.push_to_player(player_id, MatchTeamStateNotify::MSG_ID, &enter_start);
        for tid in teammate_ids {
            let _ = self.push_to_player(tid, MatchTeamStateNotify::MSG_ID, &enter_start);
            let _ = self.push_to_player(tid, TeamTeleportStartNotify::MSG_ID, &teleport_start);
            if invite_teammates {
                let _ = self.push_to_player(
                    tid,
                    TeamMatchInviteNotify::MSG_ID,
                    &TeamMatchInviteNotify {
                        InstId: target_inst_id,
                        HostId: player_id,
                    },
                );
            }
        }
        target_inst_id
    }

    pub fn broadcast_all<M: PbMessage>(&self, exclude_id: i32, msg_id: u16, msg: &M) -> usize {
        let senders: Vec<Arc<dyn CoopSender>> = {
            let online = self.online.lock().unwrap_or_else(|p| p.into_inner());
            online
                .values()
                .filter(|p| p.player_id != exclude_id)
                .map(|p| Arc::clone(&p.sender))
                .collect()
        };
        if senders.is_empty() {
            return 0;
        }
        let payload = msg.encode_to_vec();
        let mut delivered = 0usize;
        for s in senders {
            if s.send_raw(msg_id, payload.clone()) {
                delivered += 1;
            }
        }
        delivered
    }

    pub fn deliver_private_chat(
        &self,
        fs: &FileSystem,
        sender_id: i32,
        target_id: i32,
        content: &ChatContentProto,
    ) -> bool {
        let delivered_live = if target_id > 0 && target_id != sender_id {
            self.push_to_player(
                target_id,
                PrivateMessageNotify::MSG_ID,
                &PrivateMessageNotify {
                    ChatContent: Some(content.clone()),
                },
            )
        } else {
            false
        };

        if target_id > 0 && target_id != sender_id {
            if self.is_live_session(target_id) {
                self.enqueue_pending_private_chat(target_id, sender_id, content.clone());
            } else {
                let _guard = SOCIAL_FILE_MUTEX.lock().unwrap_or_else(|p| p.into_inner());
                let rel_path = format!("player/{target_id}/progress_info");
                if let Ok(Some(bytes)) = fs.read_file(&rel_path)
                    && let Ok(mut target_pc) = parse_zon::<ProgressInfo>(&bytes)
                {
                    let priv_key = format!("chat:priv:{sender_id}");
                    let b64 = target_pc.get_key_str(&priv_key);
                    let mut hist = if b64.is_empty() {
                        None
                    } else {
                        BASE64_STANDARD
                            .decode(b64)
                            .ok()
                            .and_then(|raw| PrivateChatHistoryContentProto::decode(&raw).ok())
                    }
                    .unwrap_or_else(|| PrivateChatHistoryContentProto {
                        TargetUid: sender_id,
                        Chats: Vec::new(),
                        HistoryIsEnd: true,
                        TotalNums: 0,
                    });
                    hist.TargetUid = sender_id;
                    hist.Chats.push(content.clone());
                    if hist.Chats.len() > 50 {
                        let drain = hist.Chats.len() - 50;
                        hist.Chats.drain(..drain);
                    }
                    hist.HistoryIsEnd = true;
                    hist.TotalNums = hist.Chats.len() as i32;
                    let encoded = BASE64_STANDARD.encode(hist.encode_to_vec());
                    target_pc.set_key_str(&priv_key, &encoded);
                    if let Ok(out) = serialize_zon(&target_pc) {
                        let _ = fs.write_file(&rel_path, &out);
                    }
                }
            }
        }
        delivered_live
    }

    pub fn collect_server_player_snapshots(
        fs: &FileSystem,
        coop: Option<&CoopService>,
        exclude_id: i32,
    ) -> Vec<ServerPlayerSnapshot> {
        let mut ids = Vec::new();
        if let Ok(Some(entries)) = fs.read_dir("player") {
            for ent in entries {
                if !ent.is_dir {
                    continue;
                }
                if let Some(pid_str) = ent.path.strip_prefix("player/")
                    && !pid_str.contains('/')
                    && let Ok(pid) = pid_str.parse::<i32>()
                    && pid > 0
                    && pid != exclude_id
                {
                    append_unique_i32(&mut ids, pid);
                }
            }
        }
        if let Some(svc) = coop {
            let online = svc.online.lock().unwrap_or_else(|p| p.into_inner());
            for &pid in online.keys() {
                if pid > 0 && pid != exclude_id {
                    append_unique_i32(&mut ids, pid);
                }
            }
        }
        ids.sort_unstable();

        let mut snapshots = Vec::new();
        for pid in ids.into_iter().take(50) {
            let online_entry = coop.and_then(|svc| svc.with_online_player(pid, Clone::clone));
            let basic_opt = fs
                .read_file(&format!("player/{pid}/basic_info"))
                .ok()
                .flatten()
                .and_then(|b| parse_zon::<BasicInfo>(&b).ok());
            let progress = fs
                .read_file(&format!("player/{pid}/progress_info"))
                .ok()
                .flatten()
                .and_then(|b| parse_zon::<ProgressInfo>(&b).ok())
                .unwrap_or_default();

            let (name, head_id, is_online) = if let Some(ref onl) = online_entry {
                (onl.name.clone(), onl.head_id, true)
            } else if let Some(ref b) = basic_opt {
                (
                    b.attributes.name.clone(),
                    if b.attributes.head_photo > 0 {
                        b.attributes.head_photo
                    } else {
                        82_001_209
                    },
                    false,
                )
            } else {
                continue;
            };

            snapshots.push(ServerPlayerSnapshot {
                player_id: pid,
                name: if name.is_empty() {
                    format!("Rover {pid}")
                } else {
                    name
                },
                head_id,
                progress,
                is_online,
            });
        }
        snapshots
    }
}

#[derive(Debug, Clone)]
pub struct ServerPlayerSnapshot {
    pub player_id: i32,
    pub name: String,
    pub head_id: i32,
    pub progress: ProgressInfo,
    pub is_online: bool,
}

pub fn append_unique_i32(list: &mut Vec<i32>, val: i32) -> bool {
    if list.contains(&val) {
        return false;
    }
    list.push(val);
    true
}

pub fn remove_i32(list: &mut Vec<i32>, val: i32) -> bool {
    if let Some(pos) = list.iter().position(|&v| v == val) {
        list.remove(pos);
        true
    } else {
        false
    }
}

pub fn add_friend(rec: &mut SocialRecord, target_id: i32, remark: &str) -> bool {
    if rec.friends.iter().any(|f| f.id == target_id) {
        return false;
    }
    rec.friends.push(FriendRecord {
        id: target_id,
        remark: remark.to_string(),
    });
    true
}

pub fn remove_friend(rec: &mut SocialRecord, target_id: i32) -> bool {
    if let Some(pos) = rec.friends.iter().position(|f| f.id == target_id) {
        rec.friends.remove(pos);
        true
    } else {
        false
    }
}

fn set_pending_apply_time(list: &mut Vec<FriendApplyTimeRecord>, id: i32, created_time: i64) {
    if let Some(entry) = list.iter_mut().find(|e| e.id == id) {
        entry.created_time = created_time;
    } else {
        list.push(FriendApplyTimeRecord { id, created_time });
    }
}

fn remove_pending_apply_time(list: &mut Vec<FriendApplyTimeRecord>, id: i32) {
    if let Some(pos) = list.iter().position(|e| e.id == id) {
        list.remove(pos);
    }
}

fn count_room_members_locked(online: &HashMap<i32, OnlinePlayer>, host_id: i32) -> i32 {
    online
        .values()
        .filter(|p| p.room_host_id == host_id)
        .count() as i32
}

fn to_details(p: &OnlinePlayer, count: i32) -> PlayerDetails {
    let cur_card = if p.cur_card > 0 {
        p.cur_card
    } else {
        DEFAULT_BACKGROUND_CARD_ID
    };
    let card_show_list = if p.card_show_list.is_empty() {
        vec![cur_card]
    } else {
        p.card_show_list.clone()
    };
    let role_show_list = p
        .role_show_list
        .iter()
        .map(|r| RoleShowEntry {
            RoleId: r.role_id,
            Level: r.level.max(1),
        })
        .collect();
    PlayerDetails {
        PlayerId: p.player_id,
        Name: p.name.as_bytes().to_vec(),
        Level: p.level,
        OriginWorldLevel: p.origin_world_level,
        CurWorldLevel: p.cur_world_level,
        HeadId: p.head_id,
        HeadFrameId: p.head_frame_id,
        Signature: p.signature.as_bytes().to_vec(),
        IsOnline: true,
        IsCanLobbyOnline: p.is_can_lobby_online,
        TeamMemberCount: count,
        Birthday: normalize_birthday_mmdd(p.birthday),
        RoleShowList: role_show_list,
        CardShowList: card_show_list,
        CurCard: cur_card,
        DisplayBirthday: p.display_birthday,
        Sex: p.sex,
        PlayerTitleId: p.player_title_id,
        CurPlayerTitleId: i32::from(p.player_title_id > 0),
        CrossPlayEnabled: true,
        ..Default::default()
    }
}

fn resolve_member_role_level_and_skin(
    p: &OnlinePlayer,
    fs: Option<&FileSystem>,
) -> (i32, i32, i32) {
    let fallback_level = p.level.max(1);
    let Some(fs) = fs else {
        return (p.cur_role_id, fallback_level, 0);
    };
    let mut role_id = p.cur_role_id;
    if role_id <= 0
        && let Ok(Some(bytes)) = fs.read_file(&format!("player/{}/formation_info", p.player_id))
        && let Ok(form_info) = parse_zon::<FormationInfo>(&bytes)
    {
        let idx = usize::try_from(form_info.cur_formation)
            .ok()
            .filter(|&i| i < form_info.formations.len())
            .unwrap_or(0);
        if let Some(form) = form_info.formations.get(idx) {
            role_id = form.cur_role;
            if role_id <= 0 {
                role_id = form
                    .roles
                    .iter()
                    .flatten()
                    .next()
                    .map_or(0, |r| r.role_id);
            }
        }
    }
    if role_id > 0
        && let Ok(Some(bytes)) =
            fs.read_file(&format!("player/{}/{}/{role_id}", p.player_id, RoleInfo::DATA_DIR))
        && let Ok(ri) = parse_zon::<RoleInfo>(&bytes)
    {
        (role_id, ri.level.max(1), ri.role_skin_id)
    } else {
        (role_id, fallback_level, 0)
    }
}

fn to_world_team_member(
    p: &OnlinePlayer,
    details: PlayerDetails,
    fs: Option<&FileSystem>,
) -> WorldTeamPlayerInfo {
    let (cur_role_id, role_infos) = if let Some(snap) = p.scene_snap.as_ref()
        && !snap.roles.is_empty()
    {
        let member_count = if p.room_host_id > 0 { 2 } else { 1 };
        let capped = CoopService::effective_roles_for_room(snap, p.room_host_id, member_count);
        let cur = if capped.iter().any(|r| r.role_id == snap.cur_role_id) {
            snap.cur_role_id
        } else {
            capped.first().map_or(snap.cur_role_id, |r| r.role_id)
        };
        let list = capped
            .into_iter()
            .map(|r| WorldTeamRoleInfo {
                RoleId: r.role_id,
                RoleSkinId: r.role_skin_id,
                RoleLevel: r.role_level,
            })
            .collect();
        (cur, list)
    } else {
        let (role_id, role_level, role_skin_id) = resolve_member_role_level_and_skin(p, fs);
        (
            role_id,
            vec![WorldTeamRoleInfo {
                RoleId: role_id,
                RoleSkinId: role_skin_id,
                RoleLevel: role_level,
            }],
        )
    };
    WorldTeamPlayerInfo {
        PlayerId: p.player_id,
        PlayerName: p.name.as_bytes().to_vec(),
        HeadId: p.head_id,
        Level: p.level,
        Signature: p.signature.as_bytes().to_vec(),
        FightInfo: Some(WorldTeamPlayerFightInfo {
            CurRoleId: cur_role_id,
            RoleInfos: role_infos,
        }),
        Item: Some(details),
        PlayerTitleId: p.player_title_id,
        PlayerTitleExtraParam: i32::from(p.player_title_id > 0),
        Sex: p.sex,
        WorldLevel: p.cur_world_level,
        ..Default::default()
    }
}

pub fn snapshot_to_scene_group_data_list(
    snap: &CoopScenePlayerSnapshot,
    host_id: i32,
    member_count: usize,
) -> PlayerSceneGroupDataList {
    let capped = CoopService::effective_roles_for_room(snap, host_id, member_count);
    let cur_role = if capped.iter().any(|r| r.role_id == snap.cur_role_id) {
        snap.cur_role_id
    } else {
        capped.first().map_or(snap.cur_role_id, |r| r.role_id)
    };
    let fight_roles = capped
        .into_iter()
        .map(|r| SceneRoleInformation {
            RoleId: r.role_id,
            EntityId: r.entity_id,
            OnStageOutOfControl: r.on_stage_without_control,
        })
        .collect();
    let grp = snap.group_type.max(1);
    PlayerSceneGroupDataList {
        PlayerId: snap.player_id,
        PlayerSceneGroupData: vec![PlayerSceneGroupData {
            Group: grp,
            FightRoleInfos: fight_roles,
            CurRole: cur_role,
            LivingStatus: Some(LivingStatus::Alive),
            FixedLocationByCfg: false,
        }],
        CurrentGroup: grp,
    }
}

#[allow(dead_code)]
fn _entity_remove_unused_marker(_: EntityRemoveNotify, _: EntityRemoveInfo, _: ERemoveEntityType) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coop_service_manages_online_lobby_and_rooms() {
        let coop = CoopService::new();
        let sender: Arc<dyn CoopSender> = Arc::new(VecCoopSender::default());

        let mut host = OnlinePlayer::new(10, Arc::clone(&sender), "HostPlayer");
        host.enter_permission = WorldEnterPermission::DirectJoin;
        coop.register_online(host);
        coop.register_online(OnlinePlayer::new(20, sender, "GuestPlayer"));

        assert_eq!(coop.count_room_members(10), 1);
        let lobby = coop.build_lobby_list(20);
        assert_eq!(lobby.len(), 1);
        assert_eq!(lobby[0].PlayerId, 10);
    }
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
