use sonoro_gamesv_data::Assets;
use sonoro_gamesv_data::asset_indexes;
use sonoro_gamesv_data::tables::entity_components::base_info::GravityDirection;
use sonoro_gamesv_data::tables::entity_components::components::Components;
use sonoro_gamesv_data::tables::entity_components::extra::{ExtraEntry, ExtraKind};
use sonoro_gamesv_data::tables::level_entity_config::LevelEntityConfig;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GravityResult {
    pub dir: [f32; 3],
    pub configured: bool,
}

pub fn rotate_local_offset_ue(local: [f32; 3], rot_deg: [f32; 3]) -> [f32; 3] {
    let to_rad = std::f32::consts::PI / 180.0;
    let (sr, cr) = (rot_deg[0] * to_rad).sin_cos();
    let (sp, cp) = (rot_deg[1] * to_rad).sin_cos();
    let (sy, cy) = (rot_deg[2] * to_rad).sin_cos();

    [
        local[0] * (cp * cy) + local[1] * (sr * sp * cy - cr * sy) + local[2] * (-(cr * sp * cy + sr * sy)),
        local[0] * (cp * sy) + local[1] * (sr * sp * sy + cr * cy) + local[2] * (cy * sr - cr * sp * sy),
        local[0] * sp + local[1] * (-sr * cp) + local[2] * (cr * cp),
    ]
}

/// Converts UE Euler `[Roll, Pitch, Yaw]` (degrees) into `[x, y, z, w]` unit quaternion
/// matching `rotate_local_offset_ue`.
pub fn euler_to_quat_ue(rot_deg: [f32; 3]) -> [f32; 4] {
    let half_rad = std::f32::consts::PI / 360.0;
    let (sr, cr) = (rot_deg[0] * half_rad).sin_cos();
    let (sp, cp) = (rot_deg[1] * half_rad).sin_cos();
    let (sy, cy) = (rot_deg[2] * half_rad).sin_cos();
    let qx = [-sr, 0.0, 0.0, cr];
    let qy = [0.0, -sp, 0.0, cp];
    let qz = [0.0, 0.0, sy, cy];
    quat_mul(qz, quat_mul(qy, qx))
}

#[inline]
pub fn quat_mul(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
        a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
        a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
        a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
    ]
}

#[inline]
pub fn quat_rotate_vec(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let tx = 2.0 * (q[1] * v[2] - q[2] * v[1]);
    let ty = 2.0 * (q[2] * v[0] - q[0] * v[2]);
    let tz = 2.0 * (q[0] * v[1] - q[1] * v[0]);
    [
        v[0] + q[3] * tx + (q[1] * tz - q[2] * ty),
        v[1] + q[3] * ty + (q[2] * tx - q[0] * tz),
        v[2] + q[3] * tz + (q[0] * ty - q[1] * tx),
    ]
}

#[inline]
pub fn quat_forward_ue(rot_deg: [f32; 3]) -> [f32; 3] {
    quat_rotate_vec(euler_to_quat_ue(rot_deg), [1.0, 0.0, 0.0])
}

pub fn quat_to_euler_ue(q: [f32; 4]) -> [f32; 3] {
    let [qx, qy, qz, qw] = q;
    let sp = 2.0 * (qw * qy - qz * qx);
    if sp.abs() >= 0.999_999 {
        let pitch = -(std::f32::consts::FRAC_PI_2.copysign(sp)).to_degrees();
        let yaw = (2.0 * qz.atan2(qw)).to_degrees();
        [0.0, pitch, yaw]
    } else {
        let pitch = (-sp.clamp(-1.0, 1.0)).asin().to_degrees();
        let roll = (-2.0 * (qw * qx + qy * qz))
            .atan2(1.0 - 2.0 * (qx * qx + qy * qy))
            .to_degrees();
        let yaw = (2.0 * (qw * qz + qx * qy))
            .atan2(1.0 - 2.0 * (qy * qy + qz * qz))
            .to_degrees();
        [roll, pitch, yaw]
    }
}

#[inline]
pub fn quat_angular_distance_deg(a: [f32; 4], b: [f32; 4]) -> f32 {
    let dot = (a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3])
        .abs()
        .clamp(0.0, 1.0);
    2.0 * dot.acos().to_degrees()
}

pub fn resolve_direction(direction: &GravityDirection, base_rot: [f32; 3]) -> GravityResult {
    if let Some(v) = &direction.Direction
        && let Some(dir) = normalize_gravity_dir([v.X, v.Y, v.Z])
    {
        return GravityResult {
            dir,
            configured: true,
        };
    }
    if let Some(axis) = direction.WorldAxis.as_deref() {
        let dir = match axis {
            "PositiveX" => Some([1.0, 0.0, 0.0]),
            "NegativeX" => Some([-1.0, 0.0, 0.0]),
            "PositiveY" => Some([0.0, 1.0, 0.0]),
            "NegativeY" => Some([0.0, -1.0, 0.0]),
            "PositiveZ" => Some([0.0, 0.0, 1.0]),
            "NegativeZ" => Some([0.0, 0.0, -1.0]),
            _ => None,
        };
        if let Some(dir) = dir {
            return GravityResult {
                dir,
                configured: true,
            };
        }
    }
    if direction.Type.as_deref() == Some("SelfRotation") {
        return GravityResult {
            dir: self_rotation_dir(base_rot),
            configured: true,
        };
    }

    GravityResult {
        dir: [0.0, 0.0, -1.0],
        configured: false,
    }
}

/// Computes the world-space down gravity vector implied by a UE rotator `[roll, pitch, yaw]`.
#[inline]
pub fn self_rotation_dir(rot_deg: [f32; 3]) -> [f32; 3] {
    let to_rad = std::f32::consts::PI / 180.0;
    let (sr, cr) = (rot_deg[0] * to_rad).sin_cos();
    let (sp, cp) = (rot_deg[1] * to_rad).sin_cos();
    let (sy, cy) = (rot_deg[2] * to_rad).sin_cos();
    [cr * sp * cy + sr * sy, cr * sp * sy - cy * sr, -(cr * cp)]
}

/// Returns `Some(dir)` when a player/entity rotation implies non-default (tilted/inverted)
/// gravity such as Avinoleum upside-down spawns (`Roll = -180`).
#[inline]
pub fn gravity_from_rotation(rot_deg: [f32; 3]) -> Option<[f32; 3]> {
    if rot_deg[0].abs() <= 1.0 && rot_deg[1].abs() <= 1.0 {
        return None;
    }
    Some(self_rotation_dir(rot_deg))
}

/// Maps 0-based proto `GravityFlipType` (`0=Up, 1=Down, 2=Left, 3=Right`)
/// to its local roll delta in degrees relative to `Down`.
#[inline]
pub fn gravity_flip_roll_delta(flip_val: i32) -> f32 {
    match flip_val {
        0 => 180.0,
        1 => 0.0,
        2 => 90.0,
        3 => -90.0,
        _ => 0.0,
    }
}

/// Applies the calibrator's roll offset for `flip_val` to `base_rot` and
/// normalizes roll into `(-180.0, 180.0]`.
#[inline]
pub fn gravity_flip_world_rot(base_rot: [f32; 3], flip_val: i32) -> [f32; 3] {
    let mut r = (base_rot[0] + gravity_flip_roll_delta(flip_val)).rem_euclid(360.0);
    if r > 180.0 {
        r -= 360.0;
    }
    if r.abs() < 1e-5 {
        r = 0.0;
    }
    [r, base_rot[1], base_rot[2]]
}

/// Computes the clean world-space gravity direction vector for a calibrator at
/// `base_rot` flipped to `flip_val`.
#[inline]
pub fn gravity_flip_world_dir(base_rot: [f32; 3], flip_val: i32) -> [f32; 3] {
    let mut d = self_rotation_dir(gravity_flip_world_rot(base_rot, flip_val));
    for c in &mut d {
        if c.abs() < 1e-5 {
            *c = 0.0;
        }
    }
    d
}

#[inline]
fn normalize_gravity_dir(raw: [f32; 3]) -> Option<[f32; 3]> {
    let len_sq = raw[0] * raw[0] + raw[1] * raw[1] + raw[2] * raw[2];
    if !len_sq.is_finite() || len_sq <= 1e-6 {
        return None;
    }
    let inv = len_sq.sqrt().recip();
    Some([raw[0] * inv, raw[1] * inv, raw[2] * inv])
}

pub fn resolve_entity_gravity(entity_cfg: &LevelEntityConfig, base_rot: [f32; 3]) -> GravityResult {
    resolve_components_gravity(&entity_cfg.ComponentsData, base_rot)
}

pub fn resolve_entity_gravity_with_assets(
    assets: &Assets,
    map_id: i32,
    entity_cfg: &LevelEntityConfig,
    base_rot: [f32; 3],
) -> GravityResult {
    let res = resolve_entity_gravity(entity_cfg, base_rot);
    if res.configured {
        return res;
    }
    if let Some(raw) = assets.find_entity_gravity(map_id, entity_cfg.EntityId)
        && let Some(dir) = normalize_gravity_dir(raw)
    {
        return GravityResult {
            dir,
            configured: true,
        };
    }
    res
}

pub fn resolve_components_gravity(components: &Components, base_rot: [f32; 3]) -> GravityResult {
    let Some(base_info) = &components.BaseInfoComponent else {
        return GravityResult {
            dir: [0.0, 0.0, -1.0],
            configured: false,
        };
    };
    let Some(gravity_config) = &base_info.GravityConfig else {
        return GravityResult {
            dir: [0.0, 0.0, -1.0],
            configured: false,
        };
    };
    let Some(direction) = &gravity_config.GravityDirection else {
        return GravityResult {
            dir: [0.0, 0.0, -1.0],
            configured: false,
        };
    };
    resolve_direction(direction, base_rot)
}

pub fn resolve_hook_gravity(
    assets: &Assets,
    map_id: i32,
    cfg_id: i64,
    base_rot: [f32; 3],
) -> GravityResult {
    let Some(level_cfg) = assets.find_level_entity(map_id, cfg_id) else {
        return GravityResult {
            dir: [0.0, 0.0, -1.0],
            configured: false,
        };
    };
    let effective_rot = if base_rot == [0.0, 0.0, 0.0] {
        asset_indexes::entity_world_rot(&level_cfg)
    } else {
        base_rot
    };

    if let Some(ExtraEntry::HookLockPoint(hlp)) =
        level_cfg.ComponentsData.find_extra_entry(ExtraKind::HookLockPoint)
    {
        if let Some(hic) = &hlp.HookInteractConfig
            && hic.Type.as_deref() == Some("GravityHook")
            && let Some(dir) = &hic.GravityDirection
        {
            let res = resolve_direction(dir, effective_rot);
            if res.configured {
                return res;
            }
        }
        if let Some(gc) = &hlp.GravityConfig
            && let Some(dir) = &gc.GravityDirection
        {
            let res = resolve_direction(dir, effective_rot);
            if res.configured {
                return res;
            }
        }
    }

    let level_base = resolve_entity_gravity(&level_cfg, effective_rot);
    if level_base.configured {
        return level_base;
    }

    if let Some(tpl_cfg) = assets.find_template_config(&level_cfg.BlueprintType) {
        if let Some(ExtraEntry::HookLockPoint(hlp)) =
            tpl_cfg.ComponentsData.find_extra_entry(ExtraKind::HookLockPoint)
        {
            if let Some(hic) = &hlp.HookInteractConfig
                && hic.Type.as_deref() == Some("GravityHook")
                && let Some(dir) = &hic.GravityDirection
            {
                let res = resolve_direction(dir, effective_rot);
                if res.configured {
                    return res;
                }
            }
            if let Some(gc) = &hlp.GravityConfig
                && let Some(dir) = &gc.GravityDirection
            {
                let res = resolve_direction(dir, effective_rot);
                if res.configured {
                    return res;
                }
            }
        }
        if let Some(bi) = &tpl_cfg.ComponentsData.BaseInfoComponent
            && let Some(gc) = &bi.GravityConfig
            && let Some(dir) = &gc.GravityDirection
        {
            let res = resolve_direction(dir, effective_rot);
            if res.configured {
                return res;
            }
        }
    }

    if let Some(raw) = assets.find_entity_gravity(map_id, cfg_id)
        && let Some(dir) = normalize_gravity_dir(raw)
    {
        return GravityResult {
            dir,
            configured: true,
        };
    }

    GravityResult {
        dir: [0.0, 0.0, -1.0],
        configured: false,
    }
}

/// Default standing player capsule half-height in UE centimeters.
pub const PLAYER_CAPSULE_HALF_HEIGHT: f32 = 85.0;

/// Offsets a floor/marker position along the resolved up vector (`-gravity` when provided,
/// otherwise local `+Z` rotated by `rot_deg`).
#[inline]
pub fn offset_along_up(
    pos: [f32; 3],
    rot_deg: [f32; 3],
    gravity_dir: Option<[f32; 3]>,
    dist: f32,
) -> [f32; 3] {
    if dist == 0.0 {
        return pos;
    }
    let up = if let Some(g) = gravity_dir {
        let len_sq = g[0] * g[0] + g[1] * g[1] + g[2] * g[2];
        if len_sq.is_finite() && len_sq > 1e-6 {
            let inv = dist / len_sq.sqrt();
            [-g[0] * inv, -g[1] * inv, -g[2] * inv]
        } else {
            rotate_local_offset_ue([0.0, 0.0, dist], rot_deg)
        }
    } else {
        rotate_local_offset_ue([0.0, 0.0, dist], rot_deg)
    };
    [pos[0] + up[0], pos[1] + up[1], pos[2] + up[2]]
}

#[inline]
fn finish_rollback_gravity(
    gres: GravityResult,
    rot_deg: [f32; 3],
    gravity_flip: bool,
) -> Option<[f32; 3]> {
    if gres.configured {
        Some(gres.dir)
    } else if gravity_flip {
        Some(gravity_from_rotation(rot_deg).unwrap_or([0.0, 0.0, -1.0]))
    } else {
        gravity_from_rotation(rot_deg)
    }
}

/// Resolves down gravity for a quest/level-play rollback or failure teleport target entity.
/// Prefers explicit `BaseInfo.GravityConfig`, falling back to `rot_deg` when tilted or when
/// `gravity_flip` is true (never flipping upright `Roll=0` spawns upside down to `+Z`).
pub fn resolve_rollback_gravity(
    entity_cfg: &LevelEntityConfig,
    rot_deg: [f32; 3],
    gravity_flip: bool,
) -> Option<[f32; 3]> {
    finish_rollback_gravity(resolve_entity_gravity(entity_cfg, rot_deg), rot_deg, gravity_flip)
}

/// Same as [`resolve_rollback_gravity`], plus `EntityGravityConfig.json` fallback.
pub fn resolve_rollback_gravity_with_assets(
    assets: &Assets,
    map_id: i32,
    entity_cfg: &LevelEntityConfig,
    rot_deg: [f32; 3],
    gravity_flip: bool,
) -> Option<[f32; 3]> {
    finish_rollback_gravity(
        resolve_entity_gravity_with_assets(assets, map_id, entity_cfg, rot_deg),
        rot_deg,
        gravity_flip,
    )
}
