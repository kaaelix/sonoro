use sonoro_gamesv_logic::event_queue::EventQueue;
use sonoro_gamesv_logic::helpers::quest_engine;
use sonoro_proto::enums::{BtType, ErrorCode};
use sonoro_proto::pb::{
    FlowActionRequest, FlowActionResponse, FlowEndRequest, FlowEndResponse,
    FlowServerSkipNotify, GameCtxPb, GameCtxPbCtxInfoOneof,
};

use super::State;

pub fn handle_flow_end_request(
    state: &mut State,
    events: &mut EventQueue,
    req: FlowEndRequest,
) -> Result<FlowEndResponse, String> {
    let (had_active_flow, prev_flow_list, prev_flow_id, prev_state_id) = state
        .scene
        .as_ref()
        .map_or((false, String::new(), 0, 0), |scene| {
            if scene.active_flow_inc_id != 0
                && (req.FlowIncId == 0 || scene.active_flow_inc_id == req.FlowIncId)
            {
                (
                    true,
                    scene.active_flow_list_name.clone(),
                    scene.active_flow_id,
                    scene.active_flow_state_id,
                )
            } else if req.FlowIncId != 0
                && let Some(af) = scene.async_flows.iter().find(|af| af.inc_id == req.FlowIncId)
            {
                (true, af.flow_list_name.clone(), af.flow_id, af.state_id)
            } else {
                (false, String::new(), 0, 0)
            }
        });
    let prev_instance_id = state.player_components.scene.last_scene_info.instance_id;
    let prev_fade_out_seq = state
        .scene
        .as_ref()
        .map_or(0, |s| s.fade_out_pushed_seq);
    let prev_disable_auto_fade_out = had_active_flow
        && state
            .assets
            .flow_states
            .get_flow_state(&prev_flow_list, prev_flow_id, prev_state_id)
            .ok()
            .flatten()
            .is_some_and(|v| {
                sonoro_gamesv_data::lazy_flow_store::flow_has_disable_auto_fade_out(&v)
            });

    {
        let mut qctx = state.quest_context(events);
        quest_engine::on_flow_end_with_options(
            &mut qctx,
            req.FlowIncId,
            &req.OptionInfos,
            req.IsSkip,
        )
        .map_err(|e| e.to_string())?;
    }

    let transition_pending = state.scene.as_ref().is_some_and(|s| {
        s.pending_transition_instance_id
            .is_some_and(|id| id != s.instance_id)
    });
    let same_instance = state.player_components.scene.last_scene_info.instance_id == prev_instance_id
        && !transition_pending
        && state
            .scene
            .as_ref()
            .is_none_or(|s| s.instance_id == state.player_components.scene.last_scene_info.instance_id);
    let active_flow_inc_id = state
        .scene
        .as_ref()
        .map_or(0, |scene| scene.active_flow_inc_id);
    let has_blocking_flow = state
        .scene
        .as_ref()
        .is_some_and(|scene| scene.has_any_active_blocking_flow());

    let client_black_screen_open = state
        .scene
        .as_ref()
        .is_some_and(|s| s.client_black_screen_open);
    let has_pending_transition = state
        .scene
        .as_ref()
        .is_some_and(|s| s.has_pending_black_screen_transition());
    let active_flow_manages_fade = state.scene.as_ref().is_some_and(|s| {
        s.active_flow_inc_id != 0
            && quest_engine::triggers::flow_manages_own_black_screen_fade(
                &state.assets,
                &s.active_flow_list_name,
                s.active_flow_id,
                s.active_flow_state_id,
            )
    });
    let fade_out_just_pushed = state
        .scene
        .as_ref()
        .is_some_and(|s| s.fade_out_pushed_seq != prev_fade_out_seq);
    let has_upcoming_fade = state.scene.as_ref().is_some_and(|s| {
        quest_engine::has_upcoming_tree_fade_out(
            &state.assets,
            &state.player_components.quest,
            Some(&state.player_components.progress),
            s,
        )
    });
    let need_auto_fade_clear = prev_disable_auto_fade_out && !fade_out_just_pushed;
    let chained_skip =
        req.IsSkip && had_active_flow && active_flow_inc_id != 0 && !active_flow_manages_fade;
    let now_ms = sonoro_gamesv_logic::scene::now_millis();
    let keep_after_tree_end = state
        .scene
        .as_ref()
        .is_some_and(|s| s.client_black_screen_keep_after_tree_end);
    let min_hold_elapsed = state
        .scene
        .as_ref()
        .is_none_or(|s| now_ms >= s.client_black_screen_min_hold_until_ms);
    let has_paused_action = state
        .scene
        .as_ref()
        .is_some_and(|s| s.has_any_paused_action_node());
    if (!has_blocking_flow
        && !has_pending_transition
        && !keep_after_tree_end
        && min_hold_elapsed
        && !has_paused_action
        && !has_upcoming_fade
        && (client_black_screen_open || need_auto_fade_clear))
        || chained_skip
    {
        if same_instance {
            push_skip_black_screen_clear(state, prev_flow_list, prev_flow_id, prev_state_id);
        } else if let Some(scene) = state.scene.as_mut() {
            // Defer clearing until SceneLoadingFinishRequest so CameraFade stays active during load.
            scene.mark_client_black_screen_open(now_ms, true);
        }
    } else if (req.IsSkip || need_auto_fade_clear || has_upcoming_fade)
        && had_active_flow
        && !has_blocking_flow
        && (!same_instance || has_pending_transition || has_upcoming_fade)
        && let Some(scene) = state.scene.as_mut()
    {
        scene.mark_client_black_screen_open(now_ms, true);
    }

    Ok(FlowEndResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

pub(crate) fn push_skip_black_screen_clear(
    state: &mut State,
    flow_list_name: String,
    flow_id: i32,
    state_id: i32,
) {
    if let Some(scene) = state.scene.as_mut() {
        scene.clear_client_black_screen_flags();
        scene.record_fade_out_pushed();
    }
    let _ = state.conn.push_msg(
        FlowServerSkipNotify::MSG_ID,
        &FlowServerSkipNotify {
            FlowListName: flow_list_name.into_bytes(),
            FlowId: flow_id,
            StateId: state_id,
            FadeOutScreen: true,
        },
    );
}

pub(crate) fn clear_client_black_screen_if_idle(state: &mut State) {
    let now_ms = sonoro_gamesv_logic::scene::now_millis();
    let should_clear = state.scene.as_ref().is_some_and(|scene| {
        scene.client_black_screen_open
            && !scene.client_black_screen_keep_after_tree_end
            && now_ms >= scene.client_black_screen_min_hold_until_ms
            && !scene.has_any_active_blocking_flow()
            && !scene.has_pending_black_screen_transition()
            && !scene.is_scene_loading_or_transitioning()
            && !scene.has_any_paused_action_node()
            && !quest_engine::should_defer_auto_black_screen_clear(
                &state.assets,
                &state.player_components.quest,
                Some(&state.player_components.progress),
                scene,
                now_ms,
            )
    });
    if should_clear {
        push_skip_black_screen_clear(state, String::new(), 0, 0);
    }
}

pub fn handle_flow_action_request(
    state: &mut State,
    events: &mut EventQueue,
    req: FlowActionRequest,
) -> Result<FlowActionResponse, String> {
    let mut qctx = state.quest_context(events);
    quest_engine::on_flow_action(&mut qctx, req.FlowIncId, req.ActionId)
        .map_err(|e| e.to_string())?;
    Ok(FlowActionResponse {
        ErrorCode: Some(ErrorCode::Success),
    })
}

#[allow(dead_code)]
pub fn build_flow_bt_ctx(bt_type: BtType, bt_id: i32, node_id: i32) -> GameCtxPb {
    let inc_id = sonoro_gamesv_logic::helpers::quest_types::bt_tree_inc_id(bt_type, bt_id);
    GameCtxPb {
        CtxType: Some(sonoro_proto::enums::GameCtxType::BehaviorTree),
        CtxInfo: Some(GameCtxPbCtxInfoOneof::BehaviorTree(
            sonoro_proto::pb::BehaviorTreeCtxPb {
                IncId: inc_id,
                BtType: Some(bt_type),
                BtId: bt_id,
                NodeId: node_id,
            },
        )),
    }
}
