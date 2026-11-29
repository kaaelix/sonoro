use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MotionSource {
    QuestSpline,
    LevelAi { state_id: i32 },
    PasserbyPatrol,
}

#[derive(Debug, Clone)]
pub struct SplineWaypoint {
    pub pos: [f32; 3],
    pub rot: [f32; 3],
    pub speed_cm_s: f32,
    pub actions: Vec<serde_json::Value>,
}

#[derive(Debug, Clone)]
pub struct ActiveEntityMotion {
    pub net_id: i64,
    pub config_id: i32,
    pub spline_cfg_id: i32,
    pub points: Vec<SplineWaypoint>,
    pub seg_idx: usize,
    pub seg_dist: f32,
    pub default_speed_cm_s: f32,
    pub is_loop: bool,
    pub last_step_ms: i64,
    pub next_tick_ms: i64,
    pub tick_interval_ms: i64,
    pub source: MotionSource,
    pub client_driven: bool,
}

#[derive(Debug, Clone, Default)]
pub struct MovementScheduler {
    pub motions: HashMap<i64, ActiveEntityMotion>,
}

impl MovementScheduler {
    pub fn new() -> Self {
        Self {
            motions: HashMap::new(),
        }
    }

    pub fn upsert(&mut self, motion: ActiveEntityMotion) {
        self.motions.insert(motion.net_id, motion);
    }

    pub fn cancel(&mut self, net_id: i64) -> Option<ActiveEntityMotion> {
        self.motions.remove(&net_id)
    }

    pub fn cancel_by_config_id(&mut self, cfg_id: i32) {
        if cfg_id <= 0 {
            return;
        }
        self.motions.retain(|_, m| m.config_id != cfg_id);
    }

    pub fn mark_client_driven(&mut self, net_id: i64) {
        if let Some(m) = self.motions.get_mut(&net_id) {
            m.client_driven = true;
        }
    }

    pub fn next_wake_delay_ms(&self, now_ms: i64) -> Option<i64> {
        self.motions
            .values()
            .filter(|m| !m.client_driven)
            .map(|m| (m.next_tick_ms - now_ms).max(0))
            .min()
    }

    pub fn due_net_ids(&self, now_ms: i64) -> Vec<i64> {
        self.motions
            .values()
            .filter(|m| !m.client_driven && m.next_tick_ms <= now_ms)
            .map(|m| m.net_id)
            .collect()
    }

    pub fn due_all_net_ids(&self, now_ms: i64) -> Vec<i64> {
        self.motions
            .values()
            .filter(|m| m.next_tick_ms <= now_ms)
            .map(|m| m.net_id)
            .collect()
    }
}
