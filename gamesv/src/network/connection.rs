use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sonoro_common::fs::FileSystem;
use sonoro_gamesv_data::Assets;
use sonoro_gamesv_fs::basic_info::{DEFAULT_BACKGROUND_CARD_ID, normalize_birthday_mmdd};
use sonoro_gamesv_logic::coop_service::{
    CoopSender, CoopService, OnlinePlayer, RoleShowRecord,
};
use sonoro_gamesv_logic::event_queue::EventQueue;
use sonoro_gamesv_logic::events::Event;
use sonoro_gamesv_logic::handlers::{self as logic_handlers};
use sonoro_gamesv_logic::scene::now_millis;
use sonoro_gamesv_logic::sink::PushSink;
use sonoro_proto::enums::{ErrorCode, WorldEnterPermission};
use sonoro_proto::pb::{
    HeartbeatRequest, HeartbeatResponse, JoinSceneNotify, LeaveSceneNotify, ReconnectResponse,
};
use sonoro_proto::registry::{msg_name, response_id_for};
use sonoro_proto::{PbEnum, PbMessage};
use tokio::sync::{Notify, mpsc};

use super::CloseReason;
use super::gm_bridge::GmJob;
use super::gm_http;
use super::handlers;
use super::handlers::auth::{AuthSessionState, handle_auth_group_request};
use super::kcp_transport::ConnectionHandle;
use super::message::{
    Header, Message, PushHeader, ResponseHeader, try_encode_alloc, try_encode_raw_alloc,
};
use super::mod_state::SessionManager;
use super::now_unix_ms;
use super::state::{PlayerComponentStorage, State};

const GAMEPLAY_EVENT_LIMIT: usize = 512;
const GAMEPLAY_TIME_LIMIT: Duration = Duration::from_millis(16);
const INBOUND_BATCH_LIMIT: usize = 256;
pub const MAX_DOWNLINK_HISTORY_FRAMES: usize = 4096;
pub const MAX_DOWNLINK_HISTORY_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BufferedHeader {
    Push { seq_no: u32, msg_id: u16 },
    Response { seq_no: u32, rpc_id: u16, msg_id: u16 },
}

impl BufferedHeader {
    pub fn seq_no(&self) -> u32 {
        match *self {
            Self::Push { seq_no, .. } | Self::Response { seq_no, .. } => seq_no,
        }
    }

    fn to_wire_header(&self) -> Header {
        match *self {
            Self::Push { seq_no, msg_id } => Header::Push(PushHeader { seq_no, msg_id }),
            Self::Response {
                seq_no,
                rpc_id,
                msg_id,
            } => Header::Response(ResponseHeader {
                seq_no,
                rpc_id,
                msg_id,
            }),
        }
    }
}

/// Unencrypted downlink frame stored in sequence order for lossless reconnect replay.
#[derive(Debug, Clone)]
pub struct BufferedDownlinkFrame {
    pub header: BufferedHeader,
    pub payload: Vec<u8>,
}

/// Bounded ring buffer of sent downlink frames indexed by server sequence number.
#[derive(Debug, Default)]
pub struct DownlinkHistory {
    frames: VecDeque<BufferedDownlinkFrame>,
    total_bytes: usize,
}

impl DownlinkHistory {
    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    pub fn push(&mut self, frame: BufferedDownlinkFrame) {
        self.total_bytes = self.total_bytes.saturating_add(frame.payload.len());
        self.frames.push_back(frame);
        while self.frames.len() > MAX_DOWNLINK_HISTORY_FRAMES
            || self.total_bytes > MAX_DOWNLINK_HISTORY_BYTES
        {
            let Some(evicted) = self.frames.pop_front() else {
                self.total_bytes = 0;
                break;
            };
            self.total_bytes = self.total_bytes.saturating_sub(evicted.payload.len());
        }
    }

    /// Returns the exact contiguous slice `(last_client_seen_seq + 1)..=current_seq`,
    /// or `None` if any sequence number in that range was evicted or never buffered.
    pub fn extract_replay_after(
        &self,
        last_client_seen_seq: u32,
        current_seq: u32,
    ) -> Option<Vec<BufferedDownlinkFrame>> {
        if last_client_seen_seq == current_seq {
            return Some(Vec::new());
        }
        if last_client_seen_seq > current_seq {
            return None;
        }
        let expected_len = (current_seq - last_client_seen_seq) as usize;
        if expected_len > self.frames.len() {
            return None;
        }
        let mut out = Vec::with_capacity(expected_len);
        for frame in &self.frames {
            let seq = frame.header.seq_no();
            if seq > last_client_seen_seq && seq <= current_seq {
                out.push(frame.clone());
            }
        }
        if out.len() != expected_len {
            return None;
        }
        for (idx, frame) in out.iter().enumerate() {
            if frame.header.seq_no() != last_client_seen_seq + 1 + idx as u32 {
                return None;
            }
        }
        Some(out)
    }
}

#[derive(Clone)]
pub struct Connection {
    outbound: mpsc::Sender<Vec<u8>>,
    transport_work: Arc<Notify>,
    send_mutex: Arc<Mutex<()>>,
    session_key: Arc<Mutex<Option<[u8; 32]>>>,
    seq: Arc<AtomicU32>,
    last_client_seq_no: Arc<AtomicU32>,
    last_scene_transition_seq: Arc<AtomicU32>,
    downlink_history: Arc<Mutex<DownlinkHistory>>,
    coop_wake: Arc<Notify>,
}

impl Connection {
    pub fn new(outbound: mpsc::Sender<Vec<u8>>, transport_work: Arc<Notify>) -> Self {
        Self {
            outbound,
            transport_work,
            send_mutex: Arc::new(Mutex::new(())),
            session_key: Arc::new(Mutex::new(None)),
            seq: Arc::new(AtomicU32::new(0)),
            last_client_seq_no: Arc::new(AtomicU32::new(0)),
            last_scene_transition_seq: Arc::new(AtomicU32::new(0)),
            downlink_history: Arc::new(Mutex::new(DownlinkHistory::default())),
            coop_wake: Arc::new(Notify::new()),
        }
    }

    pub fn coop_wake_notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.coop_wake.notified()
    }

    pub fn seq(&self) -> u32 {
        self.seq.load(Ordering::Acquire)
    }

    pub fn set_seq(&self, v: u32) {
        self.seq.store(v, Ordering::Release);
    }

    pub fn last_client_seq_no(&self) -> u32 {
        self.last_client_seq_no.load(Ordering::Acquire)
    }

    pub fn set_last_client_seq_no(&self, v: u32) {
        self.last_client_seq_no.store(v, Ordering::Release);
    }

    pub fn last_scene_transition_seq(&self) -> u32 {
        self.last_scene_transition_seq.load(Ordering::Acquire)
    }

    pub fn set_last_scene_transition_seq(&self, v: u32) {
        self.last_scene_transition_seq.store(v, Ordering::Release);
    }

    pub fn set_session_key(&mut self, key: [u8; 32]) {
        *self.session_key.lock().unwrap_or_else(|e| e.into_inner()) = Some(key);
    }

    pub fn session_key(&self) -> Option<[u8; 32]> {
        *self.session_key.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn next_seq_no(&self) -> u32 {
        self.seq.fetch_add(1, Ordering::AcqRel) + 1
    }

    pub fn record_client_seq_no(&self, header: &Header) {
        let seq_no = match *header {
            Header::Request(h) => h.seq_no,
            Header::Push(h) => h.seq_no,
            Header::Response(_) => return,
        };
        self.last_client_seq_no.fetch_max(seq_no, Ordering::AcqRel);
    }

    pub fn resolve_reconnect_last_recv_seq_no(
        restored_client_seq_no: u32,
        fallback_seq_no: i32,
    ) -> i32 {
        if restored_client_seq_no > 0 {
            restored_client_seq_no.min(i32::MAX as u32) as i32
        } else {
            fallback_seq_no
        }
    }

    fn record_downlink_frame(&self, header: BufferedHeader, payload: Vec<u8>) {
        let mut history = self
            .downlink_history
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        history.push(BufferedDownlinkFrame { header, payload });
    }

    pub fn take_downlink_history(&self) -> DownlinkHistory {
        let mut history = self
            .downlink_history
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *history)
    }

    pub fn restore_downlink_history(&self, restored: DownlinkHistory) {
        let mut history = self
            .downlink_history
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *history = restored;
    }

    /// Re-encrypts and queues previously assigned downlink frames under the current session key
    /// without advancing `seq` or duplicating entries in `downlink_history`.
    pub fn replay_buffered_frames(&self, frames: &[BufferedDownlinkFrame]) -> Result<(), &'static str> {
        if frames.is_empty() {
            return Ok(());
        }
        let _guard = self.send_mutex.lock().unwrap_or_else(|e| e.into_inner());
        let key = *self.session_key.lock().unwrap_or_else(|e| e.into_inner());
        for frame in frames {
            let bytes = try_encode_raw_alloc(
                frame.header.to_wire_header(),
                &frame.payload,
                key.as_ref(),
            )
            .map_err(|_| "outbound frame too large")?;
            self.send_frame(bytes)?;
        }
        Ok(())
    }

    fn send_frame(&self, bytes: Vec<u8>) -> Result<(), &'static str> {
        self.outbound
            .try_send(bytes)
            .map_err(|_| "outbound queue full or closed")?;
        self.transport_work.notify_one();
        Ok(())
    }

    #[allow(dead_code)]
    pub fn push_msg<M: PbMessage>(&self, msg_id: u16, message: &M) -> Result<(), &'static str> {
        let _guard = self.send_mutex.lock().unwrap_or_else(|e| e.into_inner());
        let seq_no = self.seq.load(Ordering::Acquire).wrapping_add(1);
        let key = *self.session_key.lock().unwrap_or_else(|e| e.into_inner());
        let payload = message.encode_to_vec();
        let bytes = try_encode_raw_alloc(
            Header::Push(PushHeader { seq_no, msg_id }),
            &payload,
            key.as_ref(),
        )
        .map_err(|_| "outbound frame too large")?;
        self.send_frame(bytes)?;
        self.seq.store(seq_no, Ordering::Release);
        if msg_id == LeaveSceneNotify::MSG_ID || msg_id == JoinSceneNotify::MSG_ID {
            self.last_scene_transition_seq
                .store(seq_no, Ordering::Release);
        }
        self.record_downlink_frame(BufferedHeader::Push { seq_no, msg_id }, payload);
        Ok(())
    }

    pub fn respond_with_msg_id<M: PbMessage>(
        &self,
        rpc_id: u16,
        message_id: u16,
        response: &M,
    ) -> Result<(), &'static str> {
        let _guard = self.send_mutex.lock().unwrap_or_else(|e| e.into_inner());
        let seq_no = self.seq.load(Ordering::Acquire).wrapping_add(1);
        let key = *self.session_key.lock().unwrap_or_else(|e| e.into_inner());
        let payload = response.encode_to_vec();
        let bytes = try_encode_raw_alloc(
            Header::Response(ResponseHeader {
                seq_no,
                rpc_id,
                msg_id: message_id,
            }),
            &payload,
            key.as_ref(),
        )
        .map_err(|_| "outbound frame too large")?;
        self.send_frame(bytes)?;
        self.seq.store(seq_no, Ordering::Release);
        self.record_downlink_frame(
            BufferedHeader::Response {
                seq_no,
                rpc_id,
                msg_id: message_id,
            },
            payload,
        );
        Ok(())
    }

    pub fn respond_seq0_with_msg_id<M: PbMessage>(
        &self,
        rpc_id: u16,
        message_id: u16,
        response: &M,
    ) -> Result<(), &'static str> {
        let _guard = self.send_mutex.lock().unwrap_or_else(|e| e.into_inner());
        let key = *self.session_key.lock().unwrap_or_else(|e| e.into_inner());
        let bytes = try_encode_alloc(
            Header::Response(ResponseHeader {
                seq_no: 0,
                rpc_id,
                msg_id: message_id,
            }),
            response,
            key.as_ref(),
        )
        .map_err(|_| "outbound frame too large")?;
        self.send_frame(bytes)
    }

    pub fn push_raw_with_message_id(
        &self,
        message_id: u16,
        raw_payload: &[u8],
    ) -> Result<(), &'static str> {
        let _guard = self.send_mutex.lock().unwrap_or_else(|e| e.into_inner());
        let seq_no = self.seq.load(Ordering::Acquire).wrapping_add(1);
        let key = *self.session_key.lock().unwrap_or_else(|e| e.into_inner());
        let bytes = try_encode_raw_alloc(
            Header::Push(PushHeader {
                seq_no,
                msg_id: message_id,
            }),
            raw_payload,
            key.as_ref(),
        )
        .map_err(|_| "outbound frame too large")?;
        self.send_frame(bytes)?;
        self.seq.store(seq_no, Ordering::Release);
        if message_id == LeaveSceneNotify::MSG_ID || message_id == JoinSceneNotify::MSG_ID {
            self.last_scene_transition_seq
                .store(seq_no, Ordering::Release);
        }
        self.record_downlink_frame(
            BufferedHeader::Push {
                seq_no,
                msg_id: message_id,
            },
            raw_payload.to_vec(),
        );
        Ok(())
    }

    pub fn respond_raw_with_message_id(
        &self,
        rpc_id: u16,
        message_id: u16,
        raw_payload: &[u8],
    ) -> Result<(), &'static str> {
        let _guard = self.send_mutex.lock().unwrap_or_else(|e| e.into_inner());
        let seq_no = self.seq.load(Ordering::Acquire).wrapping_add(1);
        let key = *self.session_key.lock().unwrap_or_else(|e| e.into_inner());
        let bytes = try_encode_raw_alloc(
            Header::Response(ResponseHeader {
                seq_no,
                rpc_id,
                msg_id: message_id,
            }),
            raw_payload,
            key.as_ref(),
        )
        .map_err(|_| "outbound frame too large")?;
        self.send_frame(bytes)?;
        self.seq.store(seq_no, Ordering::Release);
        self.record_downlink_frame(
            BufferedHeader::Response {
                seq_no,
                rpc_id,
                msg_id: message_id,
            },
            raw_payload.to_vec(),
        );
        Ok(())
    }
}

pub trait PbResponseId: PbMessage {
    const RESP_MSG_ID: u16;
}

impl PbResponseId for sonoro_proto::pb::ProtoKeyResponse {
    const RESP_MSG_ID: u16 = sonoro_proto::registry::msg_id::PROTO_KEY_RESPONSE;
}
impl PbResponseId for sonoro_proto::pb::LoginResponse {
    const RESP_MSG_ID: u16 = sonoro_proto::registry::msg_id::LOGIN_RESPONSE;
}
impl PbResponseId for sonoro_proto::pb::CreateCharacterResponse {
    const RESP_MSG_ID: u16 = sonoro_proto::registry::msg_id::CREATE_CHARACTER_RESPONSE;
}
impl PbResponseId for ReconnectResponse {
    const RESP_MSG_ID: u16 = sonoro_proto::registry::msg_id::RECONNECT_RESPONSE;
}
impl PbResponseId for HeartbeatResponse {
    const RESP_MSG_ID: u16 = sonoro_proto::registry::msg_id::HEARTBEAT_RESPONSE;
}
impl PbResponseId for sonoro_proto::pb::EnterGameResponse {
    const RESP_MSG_ID: u16 = sonoro_proto::registry::msg_id::ENTER_GAME_RESPONSE;
}

impl Connection {
    pub fn respond<M: PbResponseId>(&self, rpc_id: u16, response: &M) -> Result<(), &'static str> {
        self.respond_with_msg_id(rpc_id, M::RESP_MSG_ID, response)
    }

    pub fn respond_seq0<M: PbResponseId>(
        &self,
        rpc_id: u16,
        response: &M,
    ) -> Result<(), &'static str> {
        self.respond_seq0_with_msg_id(rpc_id, M::RESP_MSG_ID, response)
    }
}

impl PushSink for Connection {
    fn push_raw(&mut self, msg_id: u16, payload: Vec<u8>) {
        if let Err(err) = self.push_raw_with_message_id(msg_id, &payload) {
            tracing::warn!("push_raw msg_id={} failed: {}", msg_id, err);
        }
    }
}

impl CoopSender for Connection {
    fn send_raw(&self, msg_id: u16, payload: Vec<u8>) -> bool {
        self.push_raw_with_message_id(msg_id, &payload).is_ok()
    }

    fn wake_gameplay(&self) {
        self.coop_wake.notify_one();
    }
}

pub struct GameplayState {
    pub connection: Connection,
    pub state: Option<State>,
    pub claimed_player_id: Option<i32>,
}

impl GameplayState {
    pub fn new(outbound: mpsc::Sender<Vec<u8>>, transport_work: Arc<Notify>) -> Self {
        Self {
            connection: Connection::new(outbound, transport_work),
            state: None,
            claimed_player_id: None,
        }
    }
}

pub struct GameplayBudget {
    started: Instant,
    completed_events: usize,
}

impl GameplayBudget {
    pub fn start() -> Self {
        Self {
            started: Instant::now(),
            completed_events: 0,
        }
    }

    pub fn can_start(&self) -> bool {
        if self.completed_events == 0 {
            return true;
        }
        self.completed_events < GAMEPLAY_EVENT_LIMIT && self.started.elapsed() < GAMEPLAY_TIME_LIMIT
    }

    pub fn complete(&mut self) {
        self.completed_events += 1;
    }
}

pub fn drain_event_queue(events: &mut EventQueue, state: &mut State) -> std::io::Result<()> {
    while let Some(event) = events.dequeue() {
        let mut rt = state.as_runtime(
            events,
            Some(super::handlers::activity::push_activity_update_notify),
        );
        logic_handlers::dispatch_event(&mut rt, event)?;
    }
    Ok(())
}

pub fn drain_event_queue_best_effort(events: &mut EventQueue, state: &mut State) {
    while let Some(event) = events.dequeue() {
        let mut rt = state.as_runtime(
            events,
            Some(super::handlers::activity::push_activity_update_notify),
        );
        if let Err(err) = logic_handlers::dispatch_event(&mut rt, event) {
            tracing::error!(target: "connection", "best-effort event dispatch error: {}", err);
        }
    }
}

fn drain_gameplay_deadlines(state: &mut State, now_ms: i64) -> bool {
    super::handlers::chat::flush_pending_private_chats(state);
    super::handlers::coop::flush_pending_coop_scene_events(state);
    let mut budget = GameplayBudget::start();
    let mut scheduled_changed = false;

    if state.dirty_saves.is_due(now_ms) && budget.can_start() {
        let mut events = EventQueue::new();
        if state.dirty_saves.enqueue_due(&mut events, now_ms) {
            drain_event_queue_best_effort(&mut events, state);
            budget.complete();
            scheduled_changed = true;
        }
    }

    if state.scene.is_some() {
        if !budget.can_start() {
            return scheduled_changed;
        }
        {
            let State {
                scene,
                buff_timers,
                assets,
                ..
            } = state;
            if let Some(sc) = scene.as_ref() {
                buff_timers.ensure_initialized(sc, assets, now_ms);
            }
        }

        let post_load_due = state
            .scene
            .as_mut()
            .and_then(|s| s.take_due_deferred_post_load_sync(now_ms));
        if let Some((run_world_sync, skip_initial_map_push)) = post_load_due {
            let mut events = EventQueue::new();
            if let Err(err) = super::handlers::scene::run_deferred_post_load_sync(
                state,
                &mut events,
                run_world_sync,
                skip_initial_map_push,
            ) {
                tracing::error!(target: "connection", "deferred post-load sync error: {err}");
            }
            drain_event_queue_best_effort(&mut events, state);
            budget.complete();
            scheduled_changed = true;
        }

        if state
            .scene
            .as_ref()
            .is_some_and(|s| s.is_post_load_sync_pending(now_ms))
        {
            return scheduled_changed;
        }

        let buff_due = state
            .buff_timers
            .peek_due_ms()
            .is_some_and(|due| due <= now_ms);
        if buff_due && budget.can_start() {
            let mut events = EventQueue::new();
            events.enqueue(Event::BuffTimersDue { now_ms });
            drain_event_queue_best_effort(&mut events, state);
            budget.complete();
            scheduled_changed = true;
        }

        let fsm_due = state
            .scene
            .as_ref()
            .and_then(|s| s.fsm_wakes.next_wake_delay_ms(now_ms))
            .is_some_and(|d| d <= 0);
        if fsm_due && budget.can_start() {
            let mut events = EventQueue::new();
            events.enqueue(Event::FsmWake {
                entity_id: 0,
                now_ms,
            });
            drain_event_queue_best_effort(&mut events, state);
            budget.complete();
            scheduled_changed = true;
        }

        let quest_due = state
            .scene
            .as_ref()
            .and_then(|s| s.next_quest_wake_delay_ms(now_ms))
            .is_some_and(|d| d <= 0);
        if quest_due && budget.can_start() {
            let mut events = EventQueue::new();
            events.enqueue(Event::QuestTimersDue { now_ms });
            drain_event_queue_best_effort(&mut events, state);
            budget.complete();
            scheduled_changed = true;
        }

        let motion_due = state
            .scene
            .as_ref()
            .and_then(|s| s.next_movement_wake_delay_ms(now_ms))
            .is_some_and(|d| d <= 0);
        if motion_due && budget.can_start() {
            let mut events = EventQueue::new();
            events.enqueue(Event::EntityMotionDue { now_ms });
            drain_event_queue_best_effort(&mut events, state);
            budget.complete();
            scheduled_changed = true;
        }

        let pending_due = state
            .scene
            .as_ref()
            .and_then(|s| s.pending_update_wake_delay_ms(now_ms))
            .is_some_and(|d| d <= 0);
        if pending_due && budget.can_start() {
            let mut events = EventQueue::new();
            events.enqueue(Event::ScenePendingUpdates);
            drain_event_queue_best_effort(&mut events, state);
            budget.complete();
            scheduled_changed = true;
        }

        let spatial_due = state
            .scene
            .as_mut()
            .is_some_and(|s| s.take_due_deferred_spatial_spawns(now_ms));
        if spatial_due && budget.can_start() {
            let mut events = EventQueue::new();
            events.enqueue(Event::SpatialSpawnsCheck {
                player_id: state.player_id,
            });
            drain_event_queue_best_effort(&mut events, state);
            budget.complete();
            scheduled_changed = true;
        }

        while state
            .buff_timers
            .peek_due_ms()
            .is_some_and(|due| due <= now_ms)
            && budget.can_start()
        {
            let mut events = EventQueue::new();
            events.enqueue(Event::BuffTimersDue { now_ms });
            drain_event_queue_best_effort(&mut events, state);
            budget.complete();
            scheduled_changed = true;
        }

        if black_screen_idle_wake_delay_ms(state, now_ms).is_some_and(|d| d <= 0)
            && budget.can_start()
        {
            super::handlers::flow::clear_client_black_screen_if_idle(state);
            budget.complete();
            scheduled_changed = true;
        }
    }

    scheduled_changed
}

fn black_screen_idle_wake_delay_ms(state: &State, now_ms: i64) -> Option<i64> {
    let sc = state.scene.as_ref()?;
    if !sc.client_black_screen_open
        || sc.client_black_screen_keep_after_tree_end
        || sc.has_any_active_blocking_flow()
        || sc.has_pending_black_screen_transition()
        || sc.is_scene_loading_or_transitioning()
        || sc.has_any_paused_action_node()
    {
        return None;
    }
    let mut wake_at = sc.client_black_screen_min_hold_until_ms;
    if sonoro_gamesv_logic::helpers::quest_engine::should_defer_auto_black_screen_clear(
        &state.assets,
        &state.player_components.quest,
        Some(&state.player_components.progress),
        sc,
        now_ms,
    ) {
        let safety_at = sc.client_black_screen_opened_ms.saturating_add(
            sonoro_gamesv_logic::helpers::quest_engine::UPCOMING_FADE_OUT_MAX_HOLD_MS,
        );
        wake_at = wake_at.max(safety_at);
    }
    Some((wake_at - now_ms).max(0))
}

fn next_gameplay_wake_delay_ms(state: Option<&State>, now_ms: i64) -> Option<i64> {
    let s = state?;
    if s.coop_service
        .as_ref()
        .is_some_and(|c| c.has_pending_scene_events(s.player_id))
    {
        return Some(0);
    }
    let scene = s.scene.as_ref();
    let dirty = s.dirty_saves.next_wake_delay_ms(now_ms);
    let post_load = scene.and_then(|sc| sc.next_deferred_post_load_sync_delay_ms(now_ms));
    if scene.is_some_and(|sc| sc.is_post_load_sync_pending(now_ms)) {
        return [post_load, dirty].into_iter().flatten().min();
    }
    let base = gameplay_wake_delay_ms(
        scene.and_then(|_| s.buff_timers.next_wake_delay_ms(now_ms)),
        scene.and_then(|sc| sc.fsm_wakes.next_wake_delay_ms(now_ms)),
        scene.and_then(|sc| sc.next_quest_wake_delay_ms(now_ms)),
        scene.and_then(|sc| sc.pending_update_wake_delay_ms(now_ms)),
        dirty,
    );
    let spatial = scene.and_then(|sc| sc.next_deferred_spatial_spawns_delay_ms(now_ms));
    let motion = scene.and_then(|sc| sc.next_movement_wake_delay_ms(now_ms));
    let black_screen = black_screen_idle_wake_delay_ms(s, now_ms);
    [base, spatial, post_load, motion, black_screen]
        .into_iter()
        .flatten()
        .min()
}

pub fn gameplay_wake_delay_ms(
    buff_delay_ms: Option<i64>,
    fsm_delay_ms: Option<i64>,
    quest_delay_ms: Option<i64>,
    pending_update_delay_ms: Option<i64>,
    dirty_delay_ms: Option<i64>,
) -> Option<i64> {
    [
        buff_delay_ms,
        fsm_delay_ms,
        quest_delay_ms,
        pending_update_delay_ms,
        dirty_delay_ms,
    ]
    .into_iter()
    .flatten()
    .min()
}

pub fn normalize_wait_delay_ms(delay_ms: Option<i64>) -> Option<i64> {
    delay_ms.map(|d| if d <= 0 { 1 } else { d })
}

static UNKNOWN_MSG_LOGGED: [std::sync::atomic::AtomicU64; 1024] = {
    #[allow(clippy::declare_interior_mutable_const)]
    const ZERO: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    [ZERO; 1024]
};

fn mark_unknown_msg_logged(msg_id: u16) -> bool {
    let word_idx = (msg_id >> 6) as usize;
    let bit = 1u64 << (msg_id & 63);
    (UNKNOWN_MSG_LOGGED[word_idx].fetch_or(bit, Ordering::Relaxed) & bit) != 0
}

fn read_varint(bytes: &[u8], pos: &mut usize) -> Option<u64> {
    let mut result = 0u64;
    let mut shift = 0u32;
    let mut count = 0usize;
    while *pos < bytes.len() && count < 10 {
        let b = bytes[*pos];
        *pos += 1;
        result |= u64::from(b & 0x7f) << shift;
        if (b & 0x80) == 0 {
            return Some(result);
        }
        if shift >= 57 {
            return None;
        }
        shift += 7;
        count += 1;
    }
    None
}

pub fn format_proto_wire_summary(payload: &[u8]) -> String {
    let mut pos = 0usize;
    let mut out = String::new();
    let mut fields = 0usize;
    while pos < payload.len() && fields < 16 {
        let Some(tag) = read_varint(payload, &mut pos) else {
            break;
        };
        let field_no = tag >> 3;
        let wire_type = (tag & 7) as u8;
        if field_no == 0 {
            break;
        }
        if fields > 0 {
            out.push_str(", ");
        }
        let _ = write!(out, "{field_no}:{wire_type}");
        match wire_type {
            0 => {
                if read_varint(payload, &mut pos).is_none() {
                    break;
                }
            }
            1 => {
                if pos + 8 > payload.len() {
                    break;
                }
                pos += 8;
            }
            2 => {
                let Some(len) = read_varint(payload, &mut pos) else {
                    break;
                };
                if len as usize > payload.len() - pos {
                    break;
                }
                pos += len as usize;
            }
            5 => {
                if pos + 4 > payload.len() {
                    break;
                }
                pos += 4;
            }
            _ => break,
        }
        fields += 1;
    }
    out
}

fn log_unknown_message_once(msg_id: u16, rpc_id: u16, is_request: bool, payload: &[u8]) {
    if msg_id == 31999 || payload.windows(6).any(|w| w == b"ZPROBE") {
        tracing::warn!(
            target: "connection",
            "[ZPROBE] unmapped msg_id={}, rpc_id={}, len={}, utf8={}",
            msg_id,
            rpc_id,
            payload.len(),
            String::from_utf8_lossy(payload),
        );
        return;
    }
    let kind = if is_request { "request" } else { "push" };
    if mark_unknown_msg_logged(msg_id) {
        tracing::debug!(
            target: "connection",
            "repeated unmapped {} (msg_id: {}, rpc_id: {}, len: {})",
            kind,
            msg_id,
            rpc_id,
            payload.len()
        );
        return;
    }
    let mut hex = String::with_capacity((payload.len() * 2).min(2048));
    for &b in payload.iter().take(1024) {
        let _ = write!(hex, "{b:02x}");
    }
    let wire = format_proto_wire_summary(payload);
    tracing::warn!(
        target: "connection",
        "unhandled unmapped {} (msg_id: {}, rpc_id: {}, len: {}, hex: {}, fields: [{}])",
        kind,
        msg_id,
        rpc_id,
        payload.len(),
        hex,
        wire
    );
}

fn build_role_show_records(s: &State) -> Vec<RoleShowRecord> {
    s.player_components
        .basic
        .info
        .role_show_list
        .iter()
        .filter_map(|&rid| {
            if rid <= 0 {
                return None;
            }
            let level = s
                .player_components
                .role
                .role_map
                .get(&rid)
                .map_or(1, |r| r.level.max(1));
            Some(RoleShowRecord {
                role_id: rid,
                level,
            })
        })
        .collect()
}

fn register_online_coop(coop: &CoopService, s: &State, player_id: i32) {
    let info = &s.player_components.basic.info;
    let attrs = &info.attributes;
    let perm = <WorldEnterPermission as PbEnum>::from_i32_or_default(attrs.world_permission);
    let cur_card = if info.cur_card_id > 0 {
        info.cur_card_id
    } else {
        DEFAULT_BACKGROUND_CARD_ID
    };
    let birthday = normalize_birthday_mmdd(info.birthday);
    let role_show_list = build_role_show_records(s);
    coop.mark_live_session(player_id);
    coop.register_online(OnlinePlayer {
        player_id,
        sender: Arc::new(s.conn.clone()),
        name: attrs.name.clone(),
        level: attrs.level,
        origin_world_level: attrs.origin_world_level,
        cur_world_level: attrs.cur_world_level,
        head_id: attrs.head_photo,
        head_frame_id: attrs.head_frame,
        signature: attrs.sign.clone(),
        sex: attrs.sex,
        cur_card,
        card_show_list: vec![cur_card],
        role_show_list: role_show_list.clone(),
        birthday,
        display_birthday: info.display_birthday,
        player_title_id: info.cur_player_title_id,
        cur_role_id: 0,
        enter_permission: perm,
        is_can_lobby_online: perm != WorldEnterPermission::ForbidJoin,
        match_flag: false,
        room_host_id: 0,
        room_slot: 0,
        scene_snap: None,
        match_inst_id: 0,
        match_host_id: 0,
        match_ready: false,
        match_confirm: false,
        match_ui_state: sonoro_proto::enums::EMatchPlayerUiState::Wait,
        match_roles: [0; 4],
        area_id: attrs.area_id,
    });
    let _ = coop.sync_social_profile(&s.fs, player_id, info, role_show_list, None);
}

fn dispatch_single_state_message(
    st: &mut State,
    conn: &Connection,
    ready_message: &Message,
) -> bool {
    match handlers::dispatch_message(st, ready_message) {
        Ok(()) => true,
        Err(handlers::DispatchError::HandlerNotFound) => {
            let msg_id = ready_message.header.message_id();
            let rpc_id = match ready_message.header {
                Header::Request(h) => h.rpc_id,
                _ => 0,
            };
            let is_request = matches!(ready_message.header, Header::Request(_));
            if is_request {
                if let Some(response_id) = response_id_for(msg_id) {
                    if conn
                        .respond_with_msg_id(rpc_id, response_id, &HeartbeatResponse {})
                        .is_err()
                    {
                        return false;
                    }
                    if let Some(name) = msg_name(msg_id) {
                        tracing::warn!(
                            "sent mapped empty response (msg_id: {}) for unhandled {} (msg_id: {}, rpc_id: {})",
                            response_id,
                            name,
                            msg_id,
                            rpc_id
                        );
                    } else {
                        tracing::warn!(
                            "sent mapped empty response (msg_id: {}) for unmapped-name request (msg_id: {}, rpc_id: {})",
                            response_id,
                            msg_id,
                            rpc_id
                        );
                    }
                } else {
                    log_unknown_message_once(msg_id, rpc_id, true, &ready_message.payload);
                }
            } else if let Some(name) = msg_name(msg_id) {
                tracing::warn!(
                    "no handler for {} (msg_id: {}, len: {})",
                    name,
                    msg_id,
                    ready_message.payload.len()
                );
            } else {
                log_unknown_message_once(msg_id, 0, false, &ready_message.payload);
            }
            true
        }
        Err(handlers::DispatchError::Closed) => false,
        Err(handlers::DispatchError::Message(err)) => {
            tracing::error!(
                "failed to dispatch application message: {}, disconnecting",
                err
            );
            false
        }
    }
}

fn dispatch_state_batch(
    mut st: State,
    handle: &ConnectionHandle,
    conn: &Connection,
    batch: Vec<Vec<u8>>,
) -> (State, bool) {
    for owned_bytes in batch {
        if handle.close_reason() != CloseReason::Active {
            return (st, false);
        }
        let mut ready_message = match Message::decode(&owned_bytes) {
            Ok(m) => m,
            Err(err) => {
                tracing::error!("failed to decode application message: {}, disconnecting", err);
                return (st, false);
            }
        };
        let Some(key) = conn.session_key() else {
            tracing::error!("missing session encryption key during gameplay dispatch, disconnecting");
            return (st, false);
        };
        if let Err(err) = ready_message.decrypt(&key) {
            tracing::error!("failed to decrypt application message: {}, disconnecting", err);
            return (st, false);
        }
        if !dispatch_single_state_message(&mut st, conn, &ready_message) {
            return (st, false);
        }
        conn.record_client_seq_no(&ready_message.header);
    }
    super::handlers::chat::flush_pending_private_chats(&mut st);
    super::handlers::coop::flush_pending_coop_scene_events(&mut st);
    (st, true)
}

fn try_handle_preinit_heartbeat(
    conn: &Connection,
    raw_bytes: &[u8],
) -> Result<bool, &'static str> {
    let mut ready_message = Message::decode(raw_bytes).map_err(|_| "decode error")?;
    if let Some(key) = conn.session_key() {
        ready_message.decrypt(&key).map_err(|_| "decrypt error")?;
    }
    if ready_message.header.message_id() != HeartbeatRequest::MSG_ID {
        return Ok(false);
    }
    let rpc_id = match ready_message.header {
        Header::Request(h) => h.rpc_id,
        _ => return Ok(false),
    };
    HeartbeatRequest::decode(&ready_message.payload).map_err(|_| "decode heartbeat")?;
    conn.respond(rpc_id, &HeartbeatResponse {})?;
    conn.record_client_seq_no(&ready_message.header);
    Ok(true)
}

async fn await_init_servicing_heartbeats<F>(
    handle: &Arc<ConnectionHandle>,
    inbound_rx: &mut mpsc::Receiver<Vec<u8>>,
    conn: &Connection,
    deferred_inbound: &mut Vec<Vec<u8>>,
    init_task: F,
) -> Option<State>
where
    F: std::future::Future<Output = Result<Option<State>, tokio::task::JoinError>>,
{
    tokio::pin!(init_task);
    loop {
        tokio::select! {
            res = &mut init_task => return res.ok().flatten(),
            _ = handle.closed_notify.notified() => {
                if let Ok(Some(mut st)) = init_task.await {
                    st.cleanup();
                }
                return None;
            }
            maybe_msg = inbound_rx.recv() => {
                match maybe_msg {
                    Some(next_bytes) => {
                        handle.transport_work.notify_one();
                        match try_handle_preinit_heartbeat(conn, &next_bytes) {
                            Ok(true) => {}
                            Ok(false) => deferred_inbound.push(next_bytes),
                            Err(err) => {
                                tracing::error!(
                                    "failed to handle pre-init message: {}, disconnecting",
                                    err
                                );
                                if let Ok(Some(mut st)) = init_task.await {
                                    st.cleanup();
                                }
                                return None;
                            }
                        }
                    }
                    None => {
                        if let Ok(Some(mut st)) = init_task.await {
                            st.cleanup();
                        }
                        return None;
                    }
                }
            }
        }
    }
}

async fn process_auth_inbound_message(
    handle: &Arc<ConnectionHandle>,
    session_manager: &Arc<SessionManager>,
    fs: &Arc<FileSystem>,
    assets: &Arc<Assets>,
    gameplay: &mut GameplayState,
    auth: &mut AuthSessionState,
    inbound_rx: &mut mpsc::Receiver<Vec<u8>>,
    deferred_inbound: &mut Vec<Vec<u8>>,
    owned_bytes: Vec<u8>,
) -> bool {
    let mut conn = gameplay.connection.clone();
    let key = conn.session_key();
    let fs_auth = Arc::clone(fs);
    let sm_auth = Arc::clone(session_manager);
    let mut moved_auth = std::mem::replace(
        auth,
        AuthSessionState {
            player_id: None,
            enter: false,
            pending_reconnect: None,
            pending_enter_rpc: None,
            client_platform: Vec::new(),
        },
    );
    let Ok((returned_conn, returned_auth, auth_ok)) =
        tokio::task::spawn_blocking(move || {
            let mut ready_message = match Message::decode(&owned_bytes) {
                Ok(m) => m,
                Err(err) => {
                    tracing::error!(
                        "failed to decode application message: {}, disconnecting",
                        err
                    );
                    return (conn, moved_auth, false);
                }
            };
            if let Some(key) = key
                && let Err(err) = ready_message.decrypt(&key)
            {
                tracing::error!(
                    "failed to decrypt application message: {}, disconnecting",
                    err
                );
                return (conn, moved_auth, false);
            }
            if let Err(err) = handle_auth_group_request(
                &ready_message,
                &mut conn,
                &fs_auth,
                &sm_auth,
                &mut moved_auth,
            ) {
                tracing::error!("failed to handle auth request: {}, disconnecting", err);
                return (conn, moved_auth, false);
            }
            conn.record_client_seq_no(&ready_message.header);
            (conn, moved_auth, true)
        })
        .await
    else {
        return false;
    };
    gameplay.connection = returned_conn;
    *auth = returned_auth;
    if !auth_ok {
        return false;
    }

    if auth.enter
        && let Some(id) = auth.player_id
    {
        if let Err(err) = session_manager.acquire(handle, id).await {
            tracing::error!("failed to acquire player session: {}, disconnecting", err);
            return false;
        }
        gameplay.claimed_player_id = Some(id);

        let is_reconnect = auth.pending_reconnect.is_some();
        let mut maybe_handoff = session_manager.take_handoff(id);
        let mut replay_frames = Vec::new();
        if let Some(reconnect) = auth.pending_reconnect.take() {
            let last_seq = reconnect.last_server_seq_no.max(0) as u32;
            if let Some(handoff) = maybe_handoff.as_mut()
                && last_seq < handoff.last_scene_transition_seq
            {
                tracing::info!(
                    "player({}) reconnect seq={} missed scene transition seq={}; forcing fresh login",
                    id,
                    last_seq,
                    handoff.last_scene_transition_seq
                );
                handoff.state.cleanup();
                maybe_handoff = None;
            }
            if let Some(handoff) = maybe_handoff.as_mut() {
                match handoff
                    .downlink_history
                    .extract_replay_after(last_seq, handoff.seq)
                {
                    Some(frames) => {
                        replay_frames = frames;
                    }
                    None => {
                        tracing::info!(
                            "player({}) reconnect seq={} outside downlink replay window (handoff seq={}); forcing fresh login",
                            id,
                            last_seq,
                            handoff.seq
                        );
                        handoff.state.cleanup();
                        maybe_handoff = None;
                    }
                }
            }
            let permit_silent_login = maybe_handoff.is_some();
            let restored_client_seq_no = maybe_handoff
                .as_ref()
                .map_or(0, |h| h.last_client_seq_no);
            let next_seq = maybe_handoff
                .as_ref()
                .map_or(last_seq, |h| h.seq.max(last_seq));
            gameplay.connection.set_seq(next_seq);
            gameplay
                .connection
                .set_last_client_seq_no(restored_client_seq_no);
            gameplay.connection.set_last_scene_transition_seq(
                maybe_handoff
                    .as_ref()
                    .map_or(0, |h| h.last_scene_transition_seq),
            );
            if let Some(handoff) = maybe_handoff.as_mut() {
                gameplay
                    .connection
                    .restore_downlink_history(std::mem::take(&mut handoff.downlink_history));
            }

            // Send ReconnectResponse with seq_no=0 so client DownStreamSeqNo stays at last_seq
            // before replaying any missed downlink frames (last_seq+1..=handoff.seq).
            if gameplay
                .connection
                .respond_seq0(
                    reconnect.rpc_id,
                    &ReconnectResponse {
                        ErrorCode: Some(if permit_silent_login {
                            ErrorCode::Success
                        } else {
                            ErrorCode::ErrReconnectGwgetGatePlayerFailed
                        }),
                        LastRecvSeqNo: Connection::resolve_reconnect_last_recv_seq_no(
                            restored_client_seq_no,
                            0,
                        ),
                        Timestamp: now_unix_ms(),
                        IsPermittedSilentLogin: permit_silent_login,
                    },
                )
                .is_err()
            {
                if let Some(mut h) = maybe_handoff {
                    h.state.cleanup();
                }
                return false;
            }
            if !permit_silent_login {
                // Release the claimed session slot immediately so a follow-up fresh login is
                // unblocked, then allow KCP to drain and transmit ReconnectResponse before closing.
                session_manager.release(handle, id);
                gameplay.claimed_player_id = None;
                tracing::info!(
                    "player({}) reconnect requires fresh login (no compatible live session to hand off)",
                    id
                );
                tokio::select! {
                    _ = handle.closed_notify.notified() => {}
                    _ = tokio::time::sleep(Duration::from_millis(1500)) => {}
                }
                return false;
            }
            if !replay_frames.is_empty() {
                tracing::info!(
                    "player({}) replaying {} missed downlink frame(s) ({}..={}) on silent reconnect",
                    id,
                    replay_frames.len(),
                    replay_frames.first().map_or(0, |f| f.header.seq_no()),
                    replay_frames.last().map_or(0, |f| f.header.seq_no()),
                );
                if gameplay
                    .connection
                    .replay_buffered_frames(&replay_frames)
                    .is_err()
                {
                    if let Some(mut h) = maybe_handoff {
                        h.state.cleanup();
                    }
                    return false;
                }
            }
        }

        handle.mark_authenticated();
        let conn_clone = gameplay.connection.clone();
        let sm_clone = Arc::clone(session_manager);
        let fs_clone = Arc::clone(fs);
        let assets_clone = Arc::clone(assets);
        let mut enter_rpc = auth.pending_enter_rpc.take();
        let login_platform = std::mem::take(&mut auth.client_platform);
        let init_task = tokio::task::spawn_blocking(move || -> Option<State> {
            if is_reconnect {
                let mut handoff = maybe_handoff.expect("checked permit_silent_login above");
                handoff.state.conn = conn_clone;
                handoff.state.coop_service = Some(Arc::clone(&sm_clone.coop));
                register_online_coop(&sm_clone.coop, &handoff.state, id);
                tracing::info!(
                    "player({}) preserved live scene state on silent reconnect (seq={})",
                    id,
                    handoff.state.conn.seq()
                );

                // Send EnterGameResponse before initial resync pushes so the client exits DoingLogin
                // before receiving EnterWorld/scene notifications.
                if let Some(rpc) = enter_rpc.take()
                    && handoff
                        .state
                        .conn
                        .respond(rpc, &sonoro_proto::pb::EnterGameResponse::default())
                        .is_err()
                {
                    handoff.state.cleanup();
                    return None;
                }

                let mut events = EventQueue::new();
                events.enqueue(Event::ReconnectResync {
                    player_id: id,
                    reason: "reconnect".to_string(),
                });
                if let Err(err) = drain_event_queue(&mut events, &mut handoff.state) {
                    tracing::error!(
                        "failed to execute reconnect resync event chain: {}, disconnecting",
                        err
                    );
                    handoff.state.cleanup();
                    return None;
                }
                super::handlers::flow::clear_client_black_screen_if_idle(&mut handoff.state);
                Some(handoff.state)
            } else {
                if let Some(mut h) = maybe_handoff {
                    h.state.cleanup();
                }
                let pcs = match PlayerComponentStorage::init(&fs_clone, &assets_clone, id) {
                    Ok(pcs) => pcs,
                    Err(err) => {
                        tracing::error!(
                            "failed to init player component storage: {}, disconnecting",
                            err
                        );
                        return None;
                    }
                };
                let mut st = State::new(
                    fs_clone,
                    conn_clone,
                    assets_clone,
                    pcs,
                    id,
                );
                if !login_platform.is_empty() {
                    let plat = String::from_utf8_lossy(&login_platform);
                    st.player_components
                        .progress
                        .info
                        .set_key_str("client:platform", &plat);
                    st.dirty_saves.mark_progress_dirty();
                }
                st.coop_service = Some(Arc::clone(&sm_clone.coop));
                register_online_coop(&sm_clone.coop, &st, id);

                // Must respond to EnterGameRequest before drain_event_queue pushes FuncOpenNotify/JoinSceneNotify;
                // otherwise the client is still in Net state `DoingLogin` and drops startup/scene packets.
                if let Some(rpc) = enter_rpc.take()
                    && st
                        .conn
                        .respond(rpc, &sonoro_proto::pb::EnterGameResponse::default())
                        .is_err()
                {
                    st.cleanup();
                    return None;
                }

                let mut events = EventQueue::new();
                events.enqueue(Event::EnterGame { player_id: id });
                if let Err(err) = drain_event_queue(&mut events, &mut st) {
                    tracing::error!(
                        "failed to execute initial event chain: {}, disconnecting",
                        err
                    );
                    st.cleanup();
                    return None;
                }
                Some(st)
            }
        });
        let Some(st) = await_init_servicing_heartbeats(
            handle,
            inbound_rx,
            &gameplay.connection,
            deferred_inbound,
            init_task,
        )
        .await
        else {
            return false;
        };
        gameplay.state = Some(st);
    }

    true
}

async fn run_gm_job_offloaded(
    gameplay: &mut GameplayState,
    session_manager: &Arc<SessionManager>,
    job: GmJob,
) {
    let Some(mut st) = gameplay.state.take() else {
        job.fail_and_signal("Session is not logged in");
        return;
    };
    let sm = Arc::clone(session_manager);
    if let Ok(st_back) = tokio::task::spawn_blocking(move || {
        gm_http::execute_session_job(&mut st, &sm, job);
        st
    })
    .await
    {
        gameplay.state = Some(st_back);
    }
}

async fn run_state_batch_offloaded(
    handle: &Arc<ConnectionHandle>,
    gameplay: &mut GameplayState,
    batch: Vec<Vec<u8>>,
) -> bool {
    let Some(st) = gameplay.state.take() else {
        return false;
    };
    let conn = gameplay.connection.clone();
    let h_clone = Arc::clone(handle);
    match tokio::task::spawn_blocking(move || dispatch_state_batch(st, &h_clone, &conn, batch))
        .await
    {
        Ok((st_back, keep_going)) => {
            gameplay.state = Some(st_back);
            keep_going
        }
        Err(_) => false,
    }
}

async fn run_deadlines_offloaded(gameplay: &mut GameplayState, now_ms: i64) -> bool {
    let Some(mut st) = gameplay.state.take() else {
        return false;
    };
    match tokio::task::spawn_blocking(move || {
        let progressed = drain_gameplay_deadlines(&mut st, now_ms);
        (st, progressed)
    })
    .await
    {
        Ok((st_back, progressed)) => {
            gameplay.state = Some(st_back);
            progressed
        }
        Err(_) => false,
    }
}

pub async fn run_gameplay(
    handle: &Arc<ConnectionHandle>,
    inbound_rx: &mut mpsc::Receiver<Vec<u8>>,
    gm_inbox_rx: &mut mpsc::Receiver<GmJob>,
    session_manager: &Arc<SessionManager>,
    fs: &Arc<FileSystem>,
    assets: &Arc<Assets>,
    gameplay: &mut GameplayState,
) {
    let mut auth = AuthSessionState {
        player_id: None,
        enter: false,
        pending_reconnect: None,
        pending_enter_rpc: None,
        client_platform: Vec::new(),
    };
    let mut deferred_inbound: Vec<Vec<u8>> = Vec::new();

    loop {
        if handle.close_reason() != CloseReason::Active {
            return;
        }

        while let Ok(job) = gm_inbox_rx.try_recv() {
            if handle.close_reason() != CloseReason::Active {
                job.fail_and_signal("session closed");
                return;
            }
            run_gm_job_offloaded(gameplay, session_manager, job).await;
        }

        if gameplay.state.is_some() {
            let mut batch = Vec::new();
            if !deferred_inbound.is_empty() {
                let take_n = deferred_inbound.len().min(INBOUND_BATCH_LIMIT);
                batch.extend(deferred_inbound.drain(..take_n));
            }
            while batch.len() < INBOUND_BATCH_LIMIT {
                match inbound_rx.try_recv() {
                    Ok(msg) => {
                        handle.transport_work.notify_one();
                        batch.push(msg);
                    }
                    Err(mpsc::error::TryRecvError::Empty) => break,
                    Err(mpsc::error::TryRecvError::Disconnected) => return,
                }
            }
            if !batch.is_empty() {
                if handle.close_reason() != CloseReason::Active {
                    return;
                }
                if !run_state_batch_offloaded(handle, gameplay, batch).await {
                    return;
                }
                continue;
            }
        } else if let Ok(msg) = inbound_rx.try_recv() {
            handle.transport_work.notify_one();
            if handle.close_reason() != CloseReason::Active {
                return;
            }
            if !process_auth_inbound_message(
                handle,
                session_manager,
                fs,
                assets,
                gameplay,
                &mut auth,
                inbound_rx,
                &mut deferred_inbound,
                msg,
            )
            .await
            {
                return;
            }
            continue;
        }

        if handle.close_reason() != CloseReason::Active {
            return;
        }

        let now_ms = now_millis();
        let mut delay_ms = next_gameplay_wake_delay_ms(gameplay.state.as_ref(), now_ms);
        if delay_ms.is_some_and(|d| d <= 0) && gameplay.state.is_some() {
            let progressed = run_deadlines_offloaded(gameplay, now_ms).await;
            if handle.close_reason() != CloseReason::Active {
                return;
            }
            if progressed {
                continue;
            }
            delay_ms = next_gameplay_wake_delay_ms(gameplay.state.as_ref(), now_millis());
        }

        let wait_ms = normalize_wait_delay_ms(delay_ms);
        let timer = async {
            match wait_ms {
                Some(ms) => tokio::time::sleep(Duration::from_millis(ms.max(1) as u64)).await,
                None => std::future::pending::<()>().await,
            }
        };

        tokio::select! {
            _ = handle.closed_notify.notified() => return,
            maybe_job = gm_inbox_rx.recv() => {
                match maybe_job {
                    Some(job) => run_gm_job_offloaded(gameplay, session_manager, job).await,
                    None => return,
                }
            }
            maybe_msg = inbound_rx.recv() => {
                match maybe_msg {
                    Some(msg) => {
                        handle.transport_work.notify_one();
                        if gameplay.state.is_some() {
                            let mut batch = vec![msg];
                            while batch.len() < INBOUND_BATCH_LIMIT {
                                match inbound_rx.try_recv() {
                                    Ok(next_msg) => {
                                        handle.transport_work.notify_one();
                                        batch.push(next_msg);
                                    }
                                    Err(mpsc::error::TryRecvError::Empty) => break,
                                    Err(mpsc::error::TryRecvError::Disconnected) => return,
                                }
                            }
                            if !run_state_batch_offloaded(handle, gameplay, batch).await {
                                return;
                            }
                        } else if !process_auth_inbound_message(
                            handle,
                            session_manager,
                            fs,
                            assets,
                            gameplay,
                            &mut auth,
                            inbound_rx,
                            &mut deferred_inbound,
                            msg,
                        )
                        .await
                        {
                            return;
                        }
                    }
                    None => return,
                }
            }
            _ = gameplay.connection.coop_wake_notified() => {
                if handle.close_reason() != CloseReason::Active {
                    return;
                }
                if gameplay.state.is_some() {
                    let _ = run_deadlines_offloaded(gameplay, now_millis()).await;
                }
            }
            _ = timer => {
                if handle.close_reason() != CloseReason::Active {
                    return;
                }
                if gameplay.state.is_some() {
                    let _ = run_deadlines_offloaded(gameplay, now_millis()).await;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::message::Message;
    use sonoro_proto::pb::{JSPatchNotify, ProtoKeyResponse};

    #[test]
    fn format_proto_wire_summary_inspects_fields_without_panicking() {
        assert_eq!(
            format_proto_wire_summary(&[0x08, 0x96, 0x01, 0x12, 0x02, b'a', b'b']),
            "1:0, 2:2"
        );
        assert_eq!(format_proto_wire_summary(&[0x0a, 0x10, 0x01]), "1:2");
    }

    #[test]
    fn connection_queues_push_and_response_frames_in_sequence_order() {
        let (tx, mut rx) = mpsc::channel(8);
        let work = Arc::new(Notify::new());
        let conn = Connection::new(tx, work);

        conn.push_msg(
            JSPatchNotify::MSG_ID,
            &JSPatchNotify {
                Content: b"owned".to_vec(),
            },
        )
        .unwrap();
        conn.respond(77, &HeartbeatResponse {}).unwrap();
        conn.respond_with_msg_id(88, 1234, &HeartbeatResponse {})
            .unwrap();

        let f1 = rx.try_recv().unwrap();
        let f2 = rx.try_recv().unwrap();
        let f3 = rx.try_recv().unwrap();

        let m1 = Message::decode(&f1[3..]).unwrap();
        let m2 = Message::decode(&f2[3..]).unwrap();
        let m3 = Message::decode(&f3[3..]).unwrap();

        assert_eq!(m1.header.seq_no(), 1);
        assert_eq!(m2.header.seq_no(), 2);
        assert_eq!(m3.header.seq_no(), 3);
        assert_eq!(m3.header.message_id(), 1234);
    }

    #[test]
    fn queued_proto_key_response_retains_old_key_boundary() {
        let (tx, mut rx) = mpsc::channel(8);
        let work = Arc::new(Notify::new());
        let mut conn = Connection::new(tx, work);

        conn.respond(
            9,
            &ProtoKeyResponse {
                Type: 2,
                Key: b"unencrypted".to_vec(),
                ..Default::default()
            },
        )
        .unwrap();
        let key = [0x5au8; 32];
        conn.set_session_key(key);
        conn.push_msg(
            JSPatchNotify::MSG_ID,
            &JSPatchNotify {
                Content: b"encrypted".to_vec(),
            },
        )
        .unwrap();

        let kframe = rx.try_recv().unwrap();
        let eframe = rx.try_recv().unwrap();
        let km = Message::decode(&kframe[3..]).unwrap();
        let mut em = Message::decode(&eframe[3..]).unwrap();
        em.decrypt(&key).unwrap();
        assert_eq!(
            ProtoKeyResponse::decode(&km.payload).unwrap().Key,
            b"unencrypted"
        );
        assert_eq!(
            JSPatchNotify::decode(&em.payload).unwrap().Content,
            b"encrypted"
        );
    }

    #[test]
    fn gameplay_wake_and_normalize_prevent_spinning() {
        assert_eq!(
            gameplay_wake_delay_ms(Some(50), Some(0), None, Some(1000), Some(30000)),
            Some(0)
        );
        assert_eq!(
            gameplay_wake_delay_ms(Some(50), Some(100), Some(15), Some(1000), None),
            Some(15)
        );
        assert_eq!(gameplay_wake_delay_ms(None, None, None, None, None), None);
        assert_eq!(normalize_wait_delay_ms(None), None);
        assert_eq!(normalize_wait_delay_ms(Some(-50)), Some(1));
        assert_eq!(normalize_wait_delay_ms(Some(0)), Some(1));
        assert_eq!(normalize_wait_delay_ms(Some(25)), Some(25));
    }

    #[test]
    fn post_load_quiet_window_suppresses_busy_wake_until_due() {
        let mut sc = sonoro_gamesv_logic::scene::Scene::from_parts(
            1,
            8,
            Default::default(),
            Default::default(),
            Default::default(),
        );
        let now_ms = 10_000;
        sc.fsm_wakes.upsert(
            sonoro_gamesv_logic::schedulers::fsm_wake_scheduler::WakeEntry {
                entity_id: 1,
                fsm_id: 1,
                kind: sonoro_gamesv_logic::schedulers::fsm_wake_scheduler::WakeKind::RootTimer,
                due_ms: 5_000,
            },
        );
        assert_eq!(sc.fsm_wakes.next_wake_delay_ms(now_ms), Some(0));

        sc.schedule_deferred_post_load_sync(now_ms + 900, true, true);
        assert!(sc.is_post_load_sync_pending(now_ms));
        assert_eq!(sc.next_deferred_post_load_sync_delay_ms(now_ms), Some(900));
        assert_eq!(
            sc.take_due_deferred_post_load_sync(now_ms + 899),
            None
        );
        assert!(!sc.is_post_load_sync_pending(now_ms + 900));
        assert_eq!(
            sc.take_due_deferred_post_load_sync(now_ms + 900),
            Some((true, true))
        );
        assert!(!sc.is_post_load_sync_pending(now_ms + 900));
    }

    #[test]
    fn tracks_highest_client_seq_and_resolves_reconnect_ack() {
        let (tx, _rx) = mpsc::channel(4);
        let conn = Connection::new(tx, Arc::new(Notify::new()));
        assert_eq!(conn.last_client_seq_no(), 0);
        assert_eq!(
            Connection::resolve_reconnect_last_recv_seq_no(conn.last_client_seq_no(), 1),
            1
        );
        conn.record_client_seq_no(&Header::Request(crate::network::message::RequestHeader {
            seq_no: 245,
            rpc_id: 9,
            msg_id: 100,
        }));
        conn.record_client_seq_no(&Header::Push(PushHeader {
            seq_no: 200,
            msg_id: 101,
        }));
        conn.record_client_seq_no(&Header::Response(ResponseHeader {
            seq_no: 999,
            rpc_id: 1,
            msg_id: 102,
        }));
        assert_eq!(conn.last_client_seq_no(), 245);
        assert_eq!(
            Connection::resolve_reconnect_last_recv_seq_no(u32::MAX, 1),
            i32::MAX
        );
    }

    #[tokio::test]
    async fn await_init_servicing_heartbeats_replies_while_init_runs() {
        let transport_work = Arc::new(Notify::new());
        let channels = ConnectionHandle::open(
            1,
            "127.0.0.1:0".parse().unwrap(),
            Arc::clone(&transport_work),
        );
        let inbound_tx = channels.handle.inbound_tx.clone();
        let handle = Arc::new(channels.handle);
        let mut inbound_rx = channels.inbound_rx;
        let mut conn = Connection::new(channels.outbound_tx, transport_work);
        let mut rx = channels.outbound_rx;
        let key = [0x42u8; 32];
        conn.set_session_key(key);

        let mut deferred = Vec::new();

        // Send a non-heartbeat frame first so FIFO guarantees it is buffered in `deferred`
        // before the HeartbeatResponse is emitted.
        let other_frame = crate::network::message::encode_alloc(
            Header::Request(crate::network::message::RequestHeader {
                seq_no: 7,
                rpc_id: 3,
                msg_id: 9999,
            }),
            &HeartbeatRequest::default(),
            Some(&key),
        );
        inbound_tx
            .send(other_frame[3..].to_vec())
            .await
            .unwrap();

        let hb_frame = crate::network::message::encode_alloc(
            Header::Request(crate::network::message::RequestHeader {
                seq_no: 8,
                rpc_id: 4,
                msg_id: HeartbeatRequest::MSG_ID,
            }),
            &HeartbeatRequest::default(),
            Some(&key),
        );
        inbound_tx
            .send(hb_frame[3..].to_vec())
            .await
            .unwrap();

        let (init_done_tx, init_done_rx) = tokio::sync::oneshot::channel::<()>();
        let init_task = tokio::spawn(async move {
            let _ = init_done_rx.await;
            None
        });

        let mut got_hb = false;
        let init_res = {
            let hb_fut = await_init_servicing_heartbeats(
                &handle,
                &mut inbound_rx,
                &conn,
                &mut deferred,
                init_task,
            );
            tokio::pin!(hb_fut);

            for _ in 0..16 {
                tokio::select! {
                    _ = &mut hb_fut => panic!("init_task should still be pending"),
                    maybe_out = rx.recv() => {
                        let frame = maybe_out.expect("heartbeat response frame");
                        let mut msg = Message::decode(&frame[3..]).unwrap();
                        msg.decrypt(&key).unwrap();
                        assert_eq!(msg.header.message_id(), HeartbeatResponse::MSG_ID);
                        if let Header::Response(resp) = msg.header {
                            assert_eq!(resp.rpc_id, 4);
                        } else {
                            panic!("expected response header");
                        }
                        got_hb = true;
                        break;
                    }
                    _ = tokio::time::sleep(Duration::from_millis(10)) => {}
                }
            }
            let _ = init_done_tx.send(());
            hb_fut.await
        };

        assert!(got_hb);
        assert_eq!(deferred.len(), 1);
        assert_eq!(conn.last_client_seq_no(), 8);
        assert!(init_res.is_none());
    }
}
