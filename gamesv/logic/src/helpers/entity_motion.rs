use std::io;

use serde_json::Value;
use sonoro_gamesv_data::Assets;
use sonoro_gamesv_data::asset_indexes::{entity_world_pos, entity_world_rot};
use sonoro_gamesv_fs::progress_info::ProgressInfo;
use sonoro_proto::pb::{
    MovePackageNotify, MoveReplaySample, MoveSplineStatusNotify, MovingEntityData, Rotator,
    SceneItemSplineRuntimeDataRotOneof, Vector,
};

use crate::component::entity::small::EntityType;
use crate::helpers::gravity;
use crate::helpers::quest_actions;
use crate::helpers::quest_engine;
use crate::helpers::quest_types::{QuestContext, json_float, json_int};
use crate::schedulers::{ActiveEntityMotion, MotionSource, SplineWaypoint};
use crate::scene::{Scene, now_millis};
use crate::sink::PushSink;

pub fn scoped_entity_key(map_id: i32, prefix: &str, cfg_id: i64, suffix: &str) -> String {
    if map_id > 0 {
        format!("{prefix}:m{map_id}:{cfg_id}{suffix}")
    } else {
        format!("{prefix}:{cfg_id}{suffix}")
    }
}

pub fn get_scoped_progress_int(
    info: &ProgressInfo,
    assets: Option<&Assets>,
    map_id: i32,
    prefix: &str,
    cfg_id: i64,
    suffix: &str,
) -> Option<i64> {
    if cfg_id <= 0 {
        return None;
    }
    if map_id > 0 {
        let scoped = scoped_entity_key(map_id, prefix, cfg_id, suffix);
        if let Some(val) = info.dynamic.ints.iter().find(|e| e.key == scoped).map(|e| e.val) {
            return Some(val);
        }
    }
    // Only fall back to legacy unscoped keys when this cfg_id is unique across maps.
    if assets.is_none_or(|a| a.indexes.level_entity_indices_by_id(cfg_id).len() <= 1) {
        let legacy = format!("{prefix}:{cfg_id}{suffix}");
        return info.dynamic.ints.iter().find(|e| e.key == legacy).map(|e| e.val);
    }
    None
}

pub fn set_scoped_progress_int(
    info: &mut ProgressInfo,
    assets: Option<&Assets>,
    map_id: i32,
    prefix: &str,
    cfg_id: i64,
    suffix: &str,
    val: i64,
) {
    if cfg_id <= 0 {
        return;
    }
    info.set_key_int(&scoped_entity_key(map_id, prefix, cfg_id, suffix), val);
    if map_id <= 0 || assets.is_none_or(|a| a.indexes.level_entity_indices_by_id(cfg_id).len() <= 1) {
        info.set_key_int(&format!("{prefix}:{cfg_id}{suffix}"), val);
    }
}

pub fn clear_scoped_world_pos(
    info: &mut ProgressInfo,
    assets: Option<&Assets>,
    map_id: i32,
    cfg_id: i64,
) {
    if cfg_id <= 0 {
        return;
    }
    let prefixes: Vec<String> = ["x", "y", "z", "roll", "pitch", "yaw"]
        .into_iter()
        .flat_map(|axis| {
            let mut keys = Vec::with_capacity(2);
            if map_id > 0 {
                keys.push(scoped_entity_key(map_id, "world_pos", cfg_id, &format!(":{axis}")));
            }
            if map_id <= 0 || assets.is_none_or(|a| a.indexes.level_entity_indices_by_id(cfg_id).len() <= 1) {
                keys.push(format!("world_pos:{cfg_id}:{axis}"));
            }
            keys
        })
        .collect();
    info.retain_key_ints(|e| !prefixes.contains(&e.key));
}

pub fn clear_entity_motion_and_hook_progress(
    info: &mut ProgressInfo,
    assets: Option<&Assets>,
    map_id: i32,
    cfg_id: i64,
) -> bool {
    if cfg_id <= 0 {
        return false;
    }
    let multi_map = assets.is_some_and(|a| a.indexes.level_entity_indices_by_id(cfg_id).len() > 1);
    let allow_unscoped = map_id <= 0 || !multi_map;
    let is_hook_entity = assets.is_some_and(|a| {
        use sonoro_gamesv_data::tables::entity_components::extra::ExtraKind;
        a.find_level_entity(map_id, cfg_id).is_some_and(|lcfg| {
            lcfg.ComponentsData.has_extra(ExtraKind::HookLockPoint)
                || a.find_template_config(&lcfg.BlueprintType)
                    .is_some_and(|tpl| tpl.ComponentsData.has_extra(ExtraKind::HookLockPoint))
        })
    });
    let id_str = cfg_id.to_string();
    let scoped_tag = (map_id > 0).then(|| format!(":m{map_id}:{id_str}"));
    let unscoped_tag = format!(":{id_str}");
    let motion_prefixes = [
        "world_pos:",
        "quest_spline:",
        "quest_spline_active:",
        "scene_item_spline_active:",
        "scene_item_spline_cfg:",
        "scene_item_spline_status:",
        "scene_item_spline_opt:",
        "vehicle:spline_active:",
        "vehicle:spline:",
        "scene_item_move_target_active:",
        "scene_item_move_target:",
        "patrol:dir:",
    ];
    let hook_prefixes = ["hook_point:active:", "hook_point:disabled:"];

    let matches_key = |key: &str| {
        if let Some(prefix) = motion_prefixes.iter().find(|&&p| key.starts_with(p)) {
            let rest = &key[prefix.len() - 1..];
            if let Some(ref st) = scoped_tag
                && let Some(after) = rest.strip_prefix(st.as_str())
                && (after.is_empty() || after.starts_with(':'))
            {
                return true;
            }
            if allow_unscoped
                && let Some(after) = rest.strip_prefix(unscoped_tag.as_str())
                && (after.is_empty() || after.starts_with(':'))
            {
                return true;
            }
        }
        if (allow_unscoped || is_hook_entity)
            && hook_prefixes.iter().any(|&p| {
                key.strip_prefix(p).is_some_and(|tail| tail == id_str)
            })
        {
            return true;
        }
        false
    };

    let changed_i = info.retain_key_ints(|e| !matches_key(&e.key));
    let changed_c = info.retain_claims(|c| !matches_key(c));
    changed_i || changed_c
}

pub fn batch_clear_entity_motion_and_hook_progress(
    info: &mut ProgressInfo,
    assets: Option<&Assets>,
    map_id: i32,
    cfg_ids: &[i64],
) -> bool {
    let mut all_ids = std::collections::HashSet::with_capacity(cfg_ids.len());
    let mut allow_unscoped_ids = std::collections::HashSet::with_capacity(cfg_ids.len());
    for &cfg_id in cfg_ids {
        if cfg_id <= 0 {
            continue;
        }
        all_ids.insert(cfg_id);
        let multi_map =
            assets.is_some_and(|a| a.indexes.level_entity_indices_by_id(cfg_id).len() > 1);
        if map_id <= 0 || !multi_map {
            allow_unscoped_ids.insert(cfg_id);
        }
    }
    if all_ids.is_empty() {
        return false;
    }

    let mut candidate_hook_ids = std::collections::HashSet::new();
    let collect_hook = |key: &str, out: &mut std::collections::HashSet<i64>| {
        if let Some(tail) = key
            .strip_prefix("hook_point:active:")
            .or_else(|| key.strip_prefix("hook_point:disabled:"))
            && let Ok(cid) = tail.parse::<i64>()
            && all_ids.contains(&cid)
        {
            out.insert(cid);
        }
    };
    for e in &info.dynamic.ints {
        collect_hook(&e.key, &mut candidate_hook_ids);
    }
    for c in &info.dynamic.claims {
        collect_hook(c, &mut candidate_hook_ids);
    }
    let mut hook_ids = std::collections::HashSet::with_capacity(candidate_hook_ids.len());
    for cid in candidate_hook_ids {
        if allow_unscoped_ids.contains(&cid)
            || assets.is_some_and(|a| {
                use sonoro_gamesv_data::tables::entity_components::extra::ExtraKind;
                a.find_level_entity(map_id, cid).is_some_and(|lcfg| {
                    lcfg.ComponentsData.has_extra(ExtraKind::HookLockPoint)
                        || a.find_template_config(&lcfg.BlueprintType)
                            .is_some_and(|tpl| tpl.ComponentsData.has_extra(ExtraKind::HookLockPoint))
                })
            })
        {
            hook_ids.insert(cid);
        }
    }

    let motion_prefixes = [
        "world_pos:",
        "quest_spline:",
        "quest_spline_active:",
        "scene_item_spline_active:",
        "scene_item_spline_cfg:",
        "scene_item_spline_status:",
        "scene_item_spline_opt:",
        "vehicle:spline_active:",
        "vehicle:spline:",
        "scene_item_move_target_active:",
        "scene_item_move_target:",
        "patrol:dir:",
    ];
    let hook_prefixes = ["hook_point:active:", "hook_point:disabled:"];

    let matches_any = |key: &str| {
        if let Some(prefix) = motion_prefixes.iter().find(|&&p| key.starts_with(p)) {
            let rest = &key[prefix.len()..];
            if map_id > 0
                && let Some(after_m) = rest.strip_prefix('m')
                && let Some((m_str, cid_and_tail)) = after_m.split_once(':')
                && m_str.parse::<i32>().ok() == Some(map_id)
            {
                let cid_str = cid_and_tail.split_once(':').map_or(cid_and_tail, |(id, _)| id);
                if let Ok(cid) = cid_str.parse::<i64>()
                    && all_ids.contains(&cid)
                {
                    return true;
                }
            }
            let cid_str = rest.split_once(':').map_or(rest, |(id, _)| id);
            if let Ok(cid) = cid_str.parse::<i64>()
                && allow_unscoped_ids.contains(&cid)
            {
                return true;
            }
        }
        if hook_prefixes.iter().any(|&p| {
            key.strip_prefix(p)
                .and_then(|tail| tail.parse::<i64>().ok())
                .is_some_and(|cid| hook_ids.contains(&cid))
        }) {
            return true;
        }
        false
    };

    let changed_i = info.retain_key_ints(|e| !matches_any(&e.key));
    let changed_c = info.retain_claims(|c| !matches_any(c));
    changed_i || changed_c
}

pub fn clear_scoped_lift_progress(
    info: &mut ProgressInfo,
    assets: Option<&Assets>,
    map_id: i32,
    cfg_id: i64,
) {
    if cfg_id <= 0 {
        return;
    }
    let multi_map = assets.is_some_and(|a| a.indexes.level_entity_indices_by_id(cfg_id).len() > 1);
    let mut keys = Vec::with_capacity(4);
    for prefix in ["lift_target", "elevator"] {
        if map_id > 0 {
            keys.push(scoped_entity_key(map_id, prefix, cfg_id, ""));
        }
        if map_id <= 0 || !multi_map {
            keys.push(format!("{prefix}:{cfg_id}"));
        }
    }
    info.retain_key_ints(|e| !keys.contains(&e.key));
}

pub fn resolve_initial_lift_floor(assets: &Assets, map_id: i32, cfg_id: i64) -> Option<i32> {
    let lcfg = assets
        .find_level_entity(map_id, cfg_id)
        .or_else(|| assets.find_level_entity_any_map(cfg_id))?;
    let mut comps = lcfg.ComponentsData.clone();
    if let Some(tpl) = assets.find_template_config(&lcfg.BlueprintType) {
        tpl.ComponentsData.merge_into(&mut comps);
    }
    let lc = comps.LiftComponent.as_ref()?;
    if lc.Disabled.unwrap_or(false) {
        return None;
    }
    Some(lc.InitialFloor.unwrap_or(1))
}

pub fn parse_scoped_entity_key_id(
    assets: &Assets,
    cur_map_id: i32,
    raw_key: &str,
    prefix: &str,
) -> Option<i32> {
    let rest = raw_key.strip_prefix(prefix)?;
    if let Some(after_m) = rest.strip_prefix('m')
        && let Some((m_str, cid_str)) = after_m.split_once(':')
        && let (Ok(m), Ok(cid)) = (m_str.parse::<i32>(), cid_str.parse::<i32>())
    {
        return (m == cur_map_id && cid > 0).then_some(cid);
    }
    if let Ok(cid) = rest.parse::<i32>()
        && cid > 0
        && assets.indexes.level_entity_indices_by_id(i64::from(cid)).len() <= 1
    {
        return Some(cid);
    }
    None
}

#[inline]
pub fn positive_move_timestamp(now_ms: i64) -> f32 {
    let millis = if now_ms > 0 { now_ms } else { now_millis() };
    ((millis % 86_400_000).max(1) as f32 / 1000.0).max(1.0)
}

pub fn build_move_package_notify(
    net_id: i64,
    pos: [f32; 3],
    rot: Option<[f32; 3]>,
    now_ms: i64,
    force_push: bool,
) -> MovePackageNotify {
    MovePackageNotify {
        MovingEntities: vec![MovingEntityData {
            EntityId: net_id,
            Originator: net_id,
            MoveInfos: vec![MoveReplaySample {
                Location: Some(Vector {
                    X: pos[0],
                    Y: pos[1],
                    Z: pos[2],
                }),
                Rotation: rot.map(|r| Rotator {
                    Roll: r[0],
                    Pitch: r[1],
                    Yaw: r[2],
                }),
                TimeStamp: positive_move_timestamp(now_ms),
                ..Default::default()
            }],
            ForcePush: force_push,
        }],
    }
}

pub fn entity_supports_move_package(scene: Option<&Scene>, net_id: i64) -> bool {
    scene
        .and_then(|sc| sc.entity(net_id))
        .is_some_and(|e| e.config.entity_type != EntityType::Npc)
}

const MOTION_TICK_MS: i64 = 150;
const DEFAULT_SPEED_CM_S: f32 = 250.0;

fn dist3(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let dz = b[2] - a[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn yaw_from_delta(from: [f32; 3], to: [f32; 3], fallback_yaw: f32) -> f32 {
    let dx = to[0] - from[0];
    let dy = to[1] - from[1];
    if dx * dx + dy * dy < 1e-4 {
        fallback_yaw
    } else {
        dy.atan2(dx).to_degrees()
    }
}

fn read_json_pos3(obj: &serde_json::Map<String, Value>) -> [f32; 3] {
    [
        json_float(obj.get("X")).unwrap_or(0.0),
        json_float(obj.get("Y")).unwrap_or(0.0),
        json_float(obj.get("Z")).unwrap_or(0.0),
    ]
}

/// Parses `SplineComponent.Option` into world-space 3D waypoints (`Points`) and `is_loop`.
pub fn parse_spline_waypoints(
    assets: &Assets,
    instance_id: i32,
    spline_cfg_id: i32,
) -> Option<(Vec<SplineWaypoint>, bool)> {
    let lcfg = assets.find_level_entity(instance_id, i64::from(spline_cfg_id))?;
    let mut comp = lcfg.ComponentsData.SplineComponent.clone();
    if comp.is_none()
        && let Some(tpl) = assets.find_template_config(&lcfg.BlueprintType)
    {
        comp = tpl.ComponentsData.SplineComponent.clone();
    }
    let sc = comp?;
    if sc.Disabled.unwrap_or(false) {
        return None;
    }
    let opt = sc.Option.as_ref()?.as_object()?;
    let pts = opt.get("Points")?.as_array()?;
    if pts.is_empty() {
        return None;
    }
    let base = entity_world_pos(lcfg.as_ref()).unwrap_or([0.0; 3]);
    let rot = entity_world_rot(lcfg.as_ref());
    let is_loop = opt
        .get("CycleOption")
        .and_then(Value::as_object)
        .and_then(|co| {
            co.get("IsCircle")
                .and_then(Value::as_bool)
                .or_else(|| co.get("Type").and_then(Value::as_str).map(|t| t == "Loop"))
        })
        .or_else(|| opt.get("IsCircle").and_then(Value::as_bool))
        .unwrap_or(false);
    let explicit_global_speed = json_float(opt.get("MoveSpeed")).filter(|&s| s > 1.0);
    let global_speed = explicit_global_speed.unwrap_or(DEFAULT_SPEED_CM_S);
    let total_time = opt
        .get("EntireTimePathConfig")
        .and_then(|c| json_float(c.get("TotalTime")))
        .or_else(|| json_float(opt.get("TotalTime")))
        .filter(|&t| t > 0.01);

    let mut out = Vec::with_capacity(pts.len());
    let mut has_point_speed = Vec::with_capacity(pts.len());
    for pt in pts {
        let Some(pobj) = pt.as_object() else {
            continue;
        };
        let local_pos = pobj
            .get("Position")
            .and_then(Value::as_object)
            .map_or([0.0; 3], read_json_pos3);
        let world_off = gravity::rotate_local_offset_ue(local_pos, rot);
        let pos = [
            base[0] + world_off[0],
            base[1] + world_off[1],
            base[2] + world_off[2],
        ];
        let pt_speed = json_float(pobj.get("MoveSpeed")).filter(|&s| s > 1.0);
        let speed_cm_s = pt_speed.unwrap_or(global_speed);
        let actions = pobj
            .get("Actions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        has_point_speed.push(pt_speed.is_some());
        out.push(SplineWaypoint {
            pos,
            rot,
            speed_cm_s,
            actions,
        });
    }
    if out.is_empty() {
        return None;
    }
    if explicit_global_speed.is_none()
        && let Some(tt) = total_time
        && out.len() >= 2
    {
        let mut total_len = 0.0f32;
        for w in out.windows(2) {
            let dx = w[1].pos[0] - w[0].pos[0];
            let dy = w[1].pos[1] - w[0].pos[1];
            let dz = w[1].pos[2] - w[0].pos[2];
            total_len += (dx * dx + dy * dy + dz * dz).sqrt();
        }
        if is_loop {
            let a = out.last().expect("non-empty").pos;
            let b = out[0].pos;
            let dx = b[0] - a[0];
            let dy = b[1] - a[1];
            let dz = b[2] - a[2];
            total_len += (dx * dx + dy * dy + dz * dz).sqrt();
        }
        if total_len > 1.0 {
            let derived_speed = (total_len / tt).max(1.0);
            for (wp, has_pt) in out.iter_mut().zip(has_point_speed) {
                if !has_pt {
                    wp.speed_cm_s = derived_speed;
                }
            }
        }
    }
    for i in 0..out.len() {
        if i + 1 < out.len() {
            out[i].rot[2] = yaw_from_delta(out[i].pos, out[i + 1].pos, rot[2]);
        } else if out.len() >= 2 {
            out[i].rot[2] = yaw_from_delta(out[i - 1].pos, out[i].pos, rot[2]);
        }
    }
    Some((out, is_loop))
}

#[allow(clippy::too_many_arguments)]
pub fn start_entity_spline_motion(
    scene: &mut Scene,
    assets: &Assets,
    net_id: i64,
    cfg_id: i32,
    spline_cfg_id: i32,
    now_ms: i64,
    source: MotionSource,
    client_driven: bool,
) -> bool {
    let Some((points, is_loop)) = parse_spline_waypoints(assets, scene.instance_id, spline_cfg_id)
    else {
        return false;
    };
    let Some(first) = points.first() else {
        return false;
    };
    let default_speed_cm_s = first.speed_cm_s;
    let motion = ActiveEntityMotion {
        net_id,
        config_id: cfg_id,
        spline_cfg_id,
        points,
        seg_idx: 0,
        seg_dist: 0.0,
        default_speed_cm_s,
        is_loop,
        last_step_ms: now_ms,
        next_tick_ms: now_ms + MOTION_TICK_MS,
        tick_interval_ms: MOTION_TICK_MS,
        source,
        client_driven,
    };
    scene.movement.upsert(motion);
    true
}

fn push_entity_move_notify<S: PushSink + ?Sized>(
    scene: Option<&Scene>,
    sink: &mut S,
    net_id: i64,
    pos: [f32; 3],
    rot: [f32; 3],
    now_ms: i64,
) {
    if !entity_supports_move_package(scene, net_id) {
        return;
    }
    let pkg = build_move_package_notify(net_id, pos, Some(rot), now_ms, false);
    sink.push(MovePackageNotify::MSG_ID, &pkg);
}

fn persist_entity_world_transform<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    cfg_id: i32,
    pos: [f32; 3],
    rot: [f32; 3],
) -> io::Result<()> {
    if cfg_id <= 0 {
        return Ok(());
    }
    let map_id = ctx
        .scene
        .as_deref()
        .map_or(0, |sc| ctx.assets.resolve_map_config_id(sc.instance_id));
    let assets = Some(ctx.assets);
    if let Some(pc) = ctx.progress_comp.as_deref_mut() {
        for (axis, val) in [
            ("x", pos[0]),
            ("y", pos[1]),
            ("z", pos[2]),
            ("roll", rot[0]),
            ("pitch", rot[1]),
            ("yaw", rot[2]),
        ] {
            if val.is_finite() {
                set_scoped_progress_int(
                    &mut pc.info,
                    assets,
                    map_id,
                    "world_pos",
                    i64::from(cfg_id),
                    &format!(":{axis}"),
                    i64::from(val.to_bits()),
                );
            }
        }
        ctx.save_progress_dirty()?;
    }
    Ok(())
}

/// Steps all due `ActiveEntityMotion` entries in `Scene::movement`, updates 3D transforms,
/// executes reached waypoint actions, emits `MovePackageNotify`, and notifies `QuestEngine`.
pub fn step_due_motions<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    now_ms: i64,
) -> io::Result<()> {
    step_due_motions_inner(ctx, now_ms, false)
}

fn step_due_motions_inner<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    now_ms: i64,
    include_client_driven: bool,
) -> io::Result<()> {
    let due_ids = match ctx.scene.as_deref() {
        Some(sc) if !sc.is_scene_loading_or_transitioning() => {
            if include_client_driven {
                sc.movement.due_all_net_ids(now_ms)
            } else {
                sc.movement.due_net_ids(now_ms)
            }
        }
        _ => return Ok(()),
    };
    if due_ids.is_empty() {
        return Ok(());
    }

    let mut moved_cfg_ids: Vec<i32> = Vec::new();
    let mut completed_cfgs: Vec<(i32, MotionSource)> = Vec::new();

    for net_id in due_ids {
        let Some(mut motion) = ctx
            .scene
            .as_deref_mut()
            .and_then(|sc| sc.movement.cancel(net_id))
        else {
            continue;
        };
        if ctx
            .scene
            .as_deref()
            .and_then(|sc| sc.entity(net_id))
            .is_none()
        {
            continue;
        }
        let dt_sec = ((now_ms - motion.last_step_ms).max(1) as f32) / 1000.0;
        motion.last_step_ms = now_ms;

        if motion.points.len() == 1 {
            let wp = motion.points[0].clone();
            if let Some(sc) = ctx.scene.as_deref_mut() {
                sc.set_entity_position(net_id, wp.pos, Some(wp.rot[2]));
            }
            if !motion.client_driven {
                push_entity_move_notify(ctx.scene.as_deref(), ctx.sink, net_id, wp.pos, wp.rot, now_ms);
            }
            if !wp.actions.is_empty() {
                let mut cbs = quest_engine::action_callbacks();
                cbs.self_entity_config_id = motion.config_id;
                let _ = quest_actions::execute_action_list(ctx, &mut cbs, 0, 0, &wp.actions);
            }
            if motion.config_id > 0 && !moved_cfg_ids.contains(&motion.config_id) {
                moved_cfg_ids.push(motion.config_id);
            }
            let _ = persist_entity_world_transform(ctx, motion.config_id, wp.pos, wp.rot);
            completed_cfgs.push((motion.config_id, motion.source));
            continue;
        }

        let cur_pt = &motion.points[motion.seg_idx];
        let speed = if cur_pt.speed_cm_s > 1.0 {
            cur_pt.speed_cm_s
        } else {
            motion.default_speed_cm_s
        };
        let mut advance = (speed * dt_sec).max(1.0);
        let mut reached_actions: Vec<Vec<Value>> = Vec::new();
        let mut finished = false;
        let mut new_pos = cur_pt.pos;
        let mut new_rot = cur_pt.rot;

        let max_steps = motion.points.len().saturating_mul(2).max(4);
        let mut step_guard = 0usize;
        while advance > 0.0 && step_guard < max_steps {
            step_guard += 1;
            if motion.points.len() < 2 {
                finished = !motion.is_loop;
                break;
            }
            let next_idx = if motion.seg_idx + 1 < motion.points.len() {
                motion.seg_idx + 1
            } else if motion.is_loop {
                0
            } else {
                finished = true;
                break;
            };
            let p0 = motion.points[motion.seg_idx].pos;
            let p1 = motion.points[next_idx].pos;
            let seg_len = dist3(p0, p1);
            let remaining = (seg_len - motion.seg_dist).max(0.0);
            if advance >= remaining {
                advance -= remaining;
                motion.seg_idx = next_idx;
                motion.seg_dist = 0.0;
                let wp = &motion.points[motion.seg_idx];
                new_pos = wp.pos;
                new_rot = wp.rot;
                if !wp.actions.is_empty() {
                    reached_actions.push(wp.actions.clone());
                }
                if motion.seg_idx + 1 >= motion.points.len() && !motion.is_loop {
                    finished = true;
                    break;
                }
                if seg_len <= 1e-4 && motion.is_loop && step_guard >= motion.points.len() {
                    break;
                }
            } else {
                motion.seg_dist += advance;
                let t = if seg_len > 1e-4 {
                    (motion.seg_dist / seg_len).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                new_pos = [
                    p0[0] + (p1[0] - p0[0]) * t,
                    p0[1] + (p1[1] - p0[1]) * t,
                    p0[2] + (p1[2] - p0[2]) * t,
                ];
                new_rot = [
                    motion.points[motion.seg_idx].rot[0],
                    motion.points[motion.seg_idx].rot[1],
                    yaw_from_delta(p0, p1, motion.points[motion.seg_idx].rot[2]),
                ];
                advance = 0.0;
            }
        }

        if let Some(sc) = ctx.scene.as_deref_mut() {
            sc.set_entity_position(net_id, new_pos, Some(new_rot[2]));
            if let Some(st) = sc.entity_mut(net_id)
                && let Some(ms) = st.world_item.move_spline.as_mut()
                && let Some(rd) = ms.runtime_data.as_mut()
            {
                rd.CurPos = Some(Vector {
                    X: new_pos[0],
                    Y: new_pos[1],
                    Z: new_pos[2],
                });
                rd.Rot = Some(SceneItemSplineRuntimeDataRotOneof::CurRot(Rotator {
                    Roll: new_rot[0],
                    Pitch: new_rot[1],
                    Yaw: new_rot[2],
                }));
            }
        }
        if !motion.client_driven {
            push_entity_move_notify(ctx.scene.as_deref(), ctx.sink, net_id, new_pos, new_rot, now_ms);
        }
        for acts in reached_actions {
            let mut cbs = quest_engine::action_callbacks();
            cbs.self_entity_config_id = motion.config_id;
            let _ = quest_actions::execute_action_list(ctx, &mut cbs, 0, 0, &acts);
        }
        if motion.config_id > 0 && !moved_cfg_ids.contains(&motion.config_id) {
            moved_cfg_ids.push(motion.config_id);
        }

        if finished {
            let _ = persist_entity_world_transform(ctx, motion.config_id, new_pos, new_rot);
            if matches!(motion.source, MotionSource::QuestSpline) {
                if let Some(sc) = ctx.scene.as_deref_mut()
                    && let Some(st) = sc.entity_mut(net_id)
                {
                    st.world_item.move_spline = None;
                }
                let map_id = ctx
                    .scene
                    .as_deref()
                    .map_or(0, |sc| ctx.assets.resolve_map_config_id(sc.instance_id));
                let assets = Some(ctx.assets);
                if let Some(pc) = ctx.progress_comp.as_deref_mut() {
                    set_scoped_progress_int(
                        &mut pc.info,
                        assets,
                        map_id,
                        "quest_spline_active",
                        i64::from(motion.config_id),
                        "",
                        0,
                    );
                    ctx.save_progress_dirty()?;
                }
                ctx.sink.push(
                    MoveSplineStatusNotify::MSG_ID,
                    &MoveSplineStatusNotify {
                        EntityId: net_id,
                        MoveStatus: Some(sonoro_proto::enums::MoveStatus::Stop),
                        SplineEntityId: motion.spline_cfg_id,
                        SceneItemRuntimeData: None,
                        MoveSplineConfig: None,
                    },
                );
            }
            completed_cfgs.push((motion.config_id, motion.source));
        } else {
            motion.next_tick_ms = now_ms + motion.tick_interval_ms;
            if let Some(sc) = ctx.scene.as_deref_mut() {
                sc.movement.upsert(motion);
            }
        }
    }

    if !moved_cfg_ids.is_empty() {
        quest_engine::events::on_non_player_entity_moves(ctx, &moved_cfg_ids)?;
    }
    for (cfg_id, src) in completed_cfgs {
        if let MotionSource::LevelAi { .. } = src {
            let _ = crate::helpers::level_ai::evaluate_entity_level_ai(ctx, cfg_id);
        }
    }
    Ok(())
}

/// Fast-forwards all currently scheduled entity motions in headless tests/runners up to
/// completion so offline verification can assert full 3D spline/LevelAI traversal.
pub fn fast_forward_active_motions_for_sim<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    max_ticks: usize,
) -> io::Result<()> {
    let mut now_ms = crate::scene::now_millis();
    for _ in 0..max_ticks {
        let next_due = match ctx.scene.as_deref() {
            Some(sc) => sc
                .movement
                .motions
                .values()
                .map(|m| m.next_tick_ms)
                .min(),
            None => None,
        };
        let Some(due_ms) = next_due else {
            break;
        };
        now_ms = now_ms.max(due_ms);
        step_due_motions_inner(ctx, now_ms, true)?;
    }
    Ok(())
}

pub fn parse_json_pos_vec3(v: Option<&Value>) -> Option<[f32; 3]> {
    let obj = v?.as_object()?;
    Some(read_json_pos3(obj))
}

#[allow(dead_code)]
fn _unused_json_int_keep(_v: Option<&Value>) -> Option<i32> {
    json_int(_v)
}

#[cfg(test)]
mod batch_clear_tests {
    #[test]
    fn batch_clear_entity_motion_clears_target_and_keeps_others() {
        let mut info = sonoro_gamesv_fs::progress_info::ProgressInfo::default();
        info.set_key_int("world_pos:m8:1001:x", 123);
        info.set_key_int("quest_spline_active:1001", 1);
        info.set_key_int("hook_point:active:1001", 1);
        info.set_key_int("world_pos:m8:2002:x", 456);
        info.mark_claim("scene_item_move_target:1001");
        info.mark_claim("scene_item_move_target:2002");

        assert!(super::batch_clear_entity_motion_and_hook_progress(
            &mut info,
            None,
            8,
            &[1001, 9999],
        ));
        assert_eq!(info.get_key_int("world_pos:m8:1001:x"), 0);
        assert_eq!(info.get_key_int("quest_spline_active:1001"), 0);
        assert_eq!(info.get_key_int("hook_point:active:1001"), 0);
        assert!(!info.has_claim("scene_item_move_target:1001"));
        assert_eq!(info.get_key_int("world_pos:m8:2002:x"), 456);
        assert!(info.has_claim("scene_item_move_target:2002"));
    }
}
