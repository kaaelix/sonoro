use sonoro_gamesv_data::Assets;
use sonoro_gamesv_fs::progress_info::ProgressInfo;
use sonoro_proto::pb::{
    MoveSplineConfig, MoveSplineConfigCircleOneof, MoveSplineConfigCycleOneof,
    MoveSplineConfigEndPointOneof, MoveSplineConfigLookDirOneof, MoveSplineConfigStartPointOneof,
};

const ABSENT_VALUE: i64 = i64::MIN;

pub fn persist_move_spline_config(
    info: &mut ProgressInfo,
    config_id: i32,
    config_opt: Option<&MoveSplineConfig>,
) {
    persist_move_spline_config_scoped(info, None, 0, config_id, config_opt);
}

pub fn persist_move_spline_config_scoped(
    info: &mut ProgressInfo,
    assets: Option<&Assets>,
    map_id: i32,
    config_id: i32,
    config_opt: Option<&MoveSplineConfig>,
) {
    if config_id <= 0 {
        return;
    }
    let default_cfg = MoveSplineConfig::default();
    let config = config_opt.unwrap_or(&default_cfg);

    let start = match config.StartPoint {
        Some(MoveSplineConfigStartPointOneof::StartPointIndex(v)) => i64::from(v),
        None => ABSENT_VALUE,
    };
    let end = match config.EndPoint {
        Some(MoveSplineConfigEndPointOneof::EndPointIndex(v)) => i64::from(v),
        None => ABSENT_VALUE,
    };
    let look_dir = match config.LookDir {
        Some(MoveSplineConfigLookDirOneof::IsLookDir(v)) => i64::from(i32::from(v)),
        None => ABSENT_VALUE,
    };
    let cycle = match config.Cycle {
        Some(MoveSplineConfigCycleOneof::CycleCount(v)) => i64::from(v),
        None => ABSENT_VALUE,
    };
    let circle = match config.Circle {
        Some(MoveSplineConfigCircleOneof::IsCircle(v)) => i64::from(i32::from(v)),
        None => ABSENT_VALUE,
    };

    for (field, value) in [
        ("start", start),
        ("end", end),
        ("look_dir", look_dir),
        ("cycle", cycle),
        ("circle", circle),
    ] {
        crate::helpers::entity_motion::set_scoped_progress_int(
            info,
            assets,
            map_id,
            "scene_item_spline_opt",
            i64::from(config_id),
            &format!(":{field}"),
            value,
        );
    }
    crate::helpers::entity_motion::set_scoped_progress_int(
        info,
        assets,
        map_id,
        "scene_item_spline_opt",
        i64::from(config_id),
        ":written",
        1,
    );
}

pub fn restore_move_spline_config(info: &ProgressInfo, config_id: i32) -> Option<MoveSplineConfig> {
    restore_move_spline_config_scoped(info, None, 0, config_id)
}

pub fn restore_move_spline_config_scoped(
    info: &ProgressInfo,
    assets: Option<&Assets>,
    map_id: i32,
    config_id: i32,
) -> Option<MoveSplineConfig> {
    if config_id <= 0
        || crate::helpers::entity_motion::get_scoped_progress_int(
            info,
            assets,
            map_id,
            "scene_item_spline_opt",
            i64::from(config_id),
            ":written",
        ) != Some(1)
    {
        return None;
    }
    let mut config = MoveSplineConfig::default();
    let mut has_config = false;

    let start = crate::helpers::entity_motion::get_scoped_progress_int(
        info,
        assets,
        map_id,
        "scene_item_spline_opt",
        i64::from(config_id),
        ":start",
    )
    .unwrap_or(0);
    if start != ABSENT_VALUE {
        config.StartPoint = Some(MoveSplineConfigStartPointOneof::StartPointIndex(
            i32::try_from(start).ok()?,
        ));
        has_config = true;
    }
    let end = crate::helpers::entity_motion::get_scoped_progress_int(
        info,
        assets,
        map_id,
        "scene_item_spline_opt",
        i64::from(config_id),
        ":end",
    )
    .unwrap_or(0);
    if end != ABSENT_VALUE {
        config.EndPoint = Some(MoveSplineConfigEndPointOneof::EndPointIndex(
            i32::try_from(end).ok()?,
        ));
        has_config = true;
    }
    let look_dir = crate::helpers::entity_motion::get_scoped_progress_int(
        info,
        assets,
        map_id,
        "scene_item_spline_opt",
        i64::from(config_id),
        ":look_dir",
    )
    .unwrap_or(0);
    if look_dir != ABSENT_VALUE {
        config.LookDir = Some(MoveSplineConfigLookDirOneof::IsLookDir(look_dir != 0));
        has_config = true;
    }
    let cycle = crate::helpers::entity_motion::get_scoped_progress_int(
        info,
        assets,
        map_id,
        "scene_item_spline_opt",
        i64::from(config_id),
        ":cycle",
    )
    .unwrap_or(0);
    if cycle != ABSENT_VALUE {
        config.Cycle = Some(MoveSplineConfigCycleOneof::CycleCount(
            i32::try_from(cycle).ok()?,
        ));
        has_config = true;
    }
    let circle = crate::helpers::entity_motion::get_scoped_progress_int(
        info,
        assets,
        map_id,
        "scene_item_spline_opt",
        i64::from(config_id),
        ":circle",
    )
    .unwrap_or(0);
    if circle != ABSENT_VALUE {
        config.Circle = Some(MoveSplineConfigCircleOneof::IsCircle(circle != 0));
        has_config = true;
    }

    has_config.then_some(config)
}
