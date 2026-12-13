use sonoro_gamesv_logic::fsm::types::wake_reason;
use sonoro_gamesv_logic::scene::now_millis;
use sonoro_proto::enums::ErrorCode;
use sonoro_proto::pb::{
    AiControlSwitch, AiControlSwitchNotify, AiControlSwitchRequest, AiControlSwitchResponse,
    TimeCheckRequest, TimeCheckResponse, TimeStopPush,
};

use super::State;

pub fn handle_time_stop_push(state: &mut State, req: TimeStopPush) -> Result<(), String> {
    if let Some(scene) = state.scene.as_mut() {
        scene.scene_time.set_time_stop_dilation(
            now_millis(),
            f64::from(req.TimeDilation).clamp(0.0, 1.0),
            0,
        );
    }
    Ok(())
}

pub fn handle_time_check_request(
    state: &mut State,
    req: TimeCheckRequest,
) -> Result<TimeCheckResponse, String> {
    let monotonic_now = now_millis();
    let flow_timestamp = match state.scene.as_ref() {
        Some(scene) => scene.scene_time.current_flow_timestamp(monotonic_now),
        None => monotonic_now,
    };
    let wall_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
    Ok(TimeCheckResponse {
        ErrorCode: Some(ErrorCode::Success),
        ClientTime: req.ClientTime,
        ServerTime: wall_ms,
        ServerCombatTime: flow_timestamp,
        ServerStopTime: flow_timestamp,
        ServerFlowTimestamp: flow_timestamp,
    })
}

pub fn handle_ai_control_switch_request(
    state: &mut State,
    req: AiControlSwitchRequest,
) -> Result<AiControlSwitchResponse, String> {
    if req.EntityId <= 0 {
        return Ok(AiControlSwitchResponse {
            ErrorCode: Some(ErrorCode::RequestParamError),
        });
    }
    let player_id = state.player_id;
    if let Some(scene) = state.scene.as_mut() {
        let Some(entity) = scene.entity_mut(req.EntityId) else {
            return Ok(AiControlSwitchResponse {
                ErrorCode: Some(ErrorCode::ErrSceneEntityNotExist),
            });
        };
        entity.player_id = Some(player_id);
        scene.mark_fsm_dirty(req.EntityId, wake_reason::INITIAL);
    }
    let notify = AiControlSwitchNotify {
        AiControlSwitchInfos: vec![AiControlSwitch {
            EntityId: req.EntityId,
            AiInfo: None,
            PlayerId: player_id,
        }],
    };
    let _ = state.conn.push_msg(AiControlSwitchNotify::MSG_ID, &notify);
    if let Some(coop) = state.coop_service.as_ref()
        && coop.has_room_peers(player_id)
    {
        coop.broadcast_room_except(player_id, AiControlSwitchNotify::MSG_ID, &notify);
    }
    Ok(AiControlSwitchResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}
