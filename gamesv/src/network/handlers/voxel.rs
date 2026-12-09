use sonoro_gamesv_logic::event_queue::EventQueue;
use sonoro_gamesv_logic::helpers::{pb_kv, quest_engine};
use sonoro_proto::enums::ErrorCode;
use sonoro_proto::pb::{PlayerVoxelEnvRequest, PlayerVoxelEnvResponse};

use super::super::connection::drain_event_queue_best_effort;
use super::State;

pub fn handle_player_voxel_env_request(
    state: &mut State,
    req: PlayerVoxelEnvRequest,
) -> Result<PlayerVoxelEnvResponse, String> {
    if let Some(scene) = state.scene.as_mut() {
        scene.voxel_env = req.VoxelEnv;
    }
    pb_kv::persist_int(&mut state.dirty_saves,
        &mut state.player_components.progress,
        "player:voxel_env",
        i64::from(req.VoxelEnv),
    )
    .map_err(|e| e.to_string())?;
    let mut events = EventQueue::new();
    {
        let mut qctx = state.quest_context(&mut events);
        let _ = quest_engine::events::on_condition_state_changed(&mut qctx);
    }
    drain_event_queue_best_effort(&mut events, state);
    Ok(PlayerVoxelEnvResponse {
        ErrorCode: Some(ErrorCode::Success),
        VoxelEnv: req.VoxelEnv,
    })
}
