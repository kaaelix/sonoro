use std::collections::BTreeSet;
use std::convert::Infallible;
use std::env;
use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::extract::{DefaultBodyLimit, RawQuery, State as AxumState};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use rusqlite::{Connection as SqliteConnection, OpenFlags};
use serde::{Deserialize, Serialize};
use sonoro_common::fs::FileSystem;
use sonoro_gamesv_data::Assets;
use sonoro_gamesv_fs::echo_info;
use sonoro_gamesv_logic::commands;
use sonoro_gamesv_logic::commands::{attribute, cheat, progression};
use sonoro_gamesv_logic::event_queue::EventQueue;
use sonoro_gamesv_logic::helpers::{calabash, client_compat, entity_attributes};
use tokio::sync::oneshot;

use super::aki_logic_bridge;
use super::gm_bridge::{GmAction, GmJob};
use super::gm_i18n;
use super::mod_state::SessionManager;
use super::session_supervisor::drain_and_reset;
use super::state::State;

const PANEL_HTML: &str = include_str!("gm_panel.html");

#[derive(Clone)]
struct AppState {
    assets: Arc<Assets>,
    session_manager: Arc<SessionManager>,
}

pub async fn serve(
    bind_address: SocketAddr,
    assets: Arc<Assets>,
    session_manager: Arc<SessionManager>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let app_state = AppState {
        assets,
        session_manager,
    };

    let router = Router::new()
        .route("/", get(handle_panel))
        .route("/gm", get(handle_panel))
        .route("/gm/", get(handle_panel))
        .route("/announcement", get(handle_panel))
        .route("/health", get(handle_health))
        .route("/aki-logic/status", get(handle_aki_status))
        .route("/gm/catalog", get(handle_catalog))
        .route("/gm/auth", post(handle_auth))
        .route("/gm/state", get(handle_state))
        .route("/gm/exec", post(handle_exec))
        .fallback(handle_not_found)
        .layer(DefaultBodyLimit::max(65536))
        .layer(axum::middleware::from_fn(cors_layer))
        .with_state(app_state);

    let listener = match tokio::net::TcpListener::bind(bind_address).await {
        Ok(l) => l,
        Err(err) => {
            tracing::error!("failed to listen GM HTTP at {}: {}", bind_address, err);
            return;
        }
    };
    tracing::info!("GM HTTP & Web Panel listening at http://{}/gm", bind_address);

    let _ = axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            let _ = shutdown.wait_for(|v| *v).await;
        })
        .await;
}

fn is_loopback_origin(origin: &str) -> bool {
    let trimmed = origin.trim();
    for prefix in [
        "http://localhost",
        "http://127.0.0.1",
        "http://[::1]",
        "https://localhost",
        "https://127.0.0.1",
        "https://[::1]",
    ] {
        if let Some(rest) = trimmed.strip_prefix(prefix)
            && (rest.is_empty() || rest.starts_with(':'))
        {
            return true;
        }
    }
    false
}

async fn cors_layer(
    req: axum::http::Request<axum::body::Body>,
    next: axum::middleware::Next,
) -> Result<Response, Infallible> {
    let allowed_origin = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .filter(|o| is_loopback_origin(o))
        .and_then(|o| HeaderValue::from_str(o).ok());
    if req.method() == Method::OPTIONS {
        let mut resp = (StatusCode::NO_CONTENT, "").into_response();
        add_cors_headers(resp.headers_mut(), allowed_origin.as_ref());
        return Ok(resp);
    }
    let mut resp = next.run(req).await;
    add_cors_headers(resp.headers_mut(), allowed_origin.as_ref());
    Ok(resp)
}

fn add_cors_headers(headers: &mut HeaderMap, allowed_origin: Option<&HeaderValue>) {
    if let Some(origin) = allowed_origin {
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin.clone());
    }
    headers.insert(header::VARY, HeaderValue::from_static("Origin"));
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, OPTIONS"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("Content-Type, X-GM-Sign, X-GM-Admin"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
}

fn json_resp(status: StatusCode, body: String) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
        body,
    )
        .into_response()
}

async fn handle_panel() -> impl IntoResponse {
    Html(PANEL_HTML)
}

async fn handle_health() -> Response {
    let aki_ok = tokio::task::spawn_blocking(aki_logic_bridge::ping)
        .await
        .unwrap_or(false);
    let body = if aki_ok {
        r#"{"ok":true,"aki_logic":true}"#
    } else {
        r#"{"ok":true,"aki_logic":false}"#
    };
    json_resp(StatusCode::OK, body.to_string())
}

async fn handle_aki_status() -> Response {
    let aki_ok = tokio::task::spawn_blocking(aki_logic_bridge::ping)
        .await
        .unwrap_or(false);
    let body = if aki_ok {
        r#"{"service":"AkiLogicService","status":"connected","runtime":"Rust","mode":"IPC UnixSocket"}"#
    } else {
        r#"{"service":"AkiLogicService","status":"offline","fallback":"Rust Native Engine"}"#
    };
    json_resp(StatusCode::OK, body.to_string())
}

fn query_param(raw: Option<&str>, key: &str) -> Option<String> {
    let raw = raw?;
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if k == key {
            return Some(url_decode(v));
        }
    }
    None
}

fn url_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hi = (bytes[i + 1] as char).to_digit(16);
                let lo = (bytes[i + 2] as char).to_digit(16);
                if let (Some(h), Some(l)) = (hi, lo) {
                    out.push(((h << 4) | l) as u8);
                    i += 3;
                    continue;
                }
                out.push(b'%');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

async fn handle_catalog(
    AxumState(app): AxumState<AppState>,
    RawQuery(raw): RawQuery,
) -> Response {
    let kind = query_param(raw.as_deref(), "kind").unwrap_or_else(|| "quests".to_string());
    let q = query_param(raw.as_deref(), "q").unwrap_or_default();
    let type_filter = query_param(raw.as_deref(), "type").and_then(|s| s.parse::<i32>().ok());
    let json = build_catalog_json(&app.assets, &kind, &q, type_filter);
    json_resp(StatusCode::OK, json)
}

#[derive(Deserialize, Default)]
struct AuthBody {
    #[serde(default)]
    admin_key: String,
}

async fn handle_auth(headers: HeaderMap, body: String) -> Response {
    let Ok(parsed) = serde_json::from_str::<AuthBody>(&body) else {
        return json_resp(
            StatusCode::BAD_REQUEST,
            r#"{"ok":false,"admin":false,"message":"Invalid JSON payload"}"#.to_string(),
        );
    };
    let hdr_admin = header_str(&headers, "x-gm-admin");
    let supplied = if !hdr_admin.is_empty() {
        hdr_admin
    } else {
        &parsed.admin_key
    };
    if is_valid_admin(supplied) {
        json_resp(
            StatusCode::OK,
            r#"{"ok":true,"admin":true}"#.to_string(),
        )
    } else {
        json_resp(
            StatusCode::UNAUTHORIZED,
            r#"{"ok":false,"admin":false,"message":"Wrong password."}"#.to_string(),
        )
    }
}

#[derive(Serialize)]
struct OfflinePayload<'a> {
    online: bool,
    online_players: Vec<i32>,
    message: &'a str,
}

async fn handle_state(
    AxumState(app): AxumState<AppState>,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
) -> Response {
    let role_id = query_param(raw.as_deref(), "role_id")
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or(0);
    let q_admin = query_param(raw.as_deref(), "admin_key").unwrap_or_default();
    let q_sign = query_param(raw.as_deref(), "sign").unwrap_or_default();
    let hdr_admin = header_str(&headers, "x-gm-admin");
    let req_admin = if !hdr_admin.is_empty() {
        hdr_admin
    } else {
        &q_admin
    };
    let hdr_sign = header_str(&headers, "x-gm-sign");
    let req_sign = if !hdr_sign.is_empty() {
        hdr_sign
    } else {
        &q_sign
    };
    let is_admin = is_valid_admin(req_admin);

    if !is_admin {
        let state_dir = app.session_manager.state_dir();
        let fs_opt = app.session_manager.fs();
        let sign_owned = req_sign.to_string();
        let authorized = tokio::task::spawn_blocking(move || {
            is_authorized_for_player(&state_dir, fs_opt.as_deref(), role_id, &sign_owned, "")
        })
        .await
        .unwrap_or(false);
        if !authorized {
            return json_resp(
                StatusCode::UNAUTHORIZED,
                r#"{"ok":false,"online":false,"auth_required":true,"online_players":[],"message":"Access denied. Open the GM panel from in-game Announcements or enter your UID and Access Key."}"#.to_string(),
            );
        }
    }

    if role_id > 0 {
        let (tx, rx) = oneshot::channel();
        let job = GmJob {
            action: GmAction::GetState,
            target_str: String::new(),
            int_a: 0,
            int_b: 0,
            int_c: 0,
            flag: is_admin,
            raw_cmd: String::new(),
            reply_tx: tx,
        };
        if app.session_manager.submit_gm_job(role_id, job).is_ok()
            && let Ok(res) = rx.await
        {
            return json_resp(StatusCode::OK, res.response_json);
        }
    }

    let online_players = if is_admin {
        app.session_manager.list_online_ids()
    } else {
        Vec::new()
    };
    let json = serde_json::to_string(&OfflinePayload {
        online: false,
        online_players,
        message: "No active online player session",
    })
    .unwrap_or_else(|_| r#"{"online":false,"online_players":[]}"#.to_string());
    json_resp(StatusCode::OK, json)
}

#[derive(Deserialize, Default)]
struct ExecBody {
    #[serde(default)]
    action: String,
    #[serde(default)]
    role_id: i32,
    #[serde(default)]
    target_str: String,
    #[serde(default)]
    int_a: i32,
    #[serde(default)]
    int_b: i32,
    #[serde(default)]
    int_c: i32,
    #[serde(default)]
    flag: bool,
    #[serde(default)]
    raw_cmd: String,
    #[serde(default)]
    sign: String,
    #[serde(default)]
    admin_key: String,
}

#[derive(Serialize)]
struct RotateResp<'a> {
    ok: bool,
    gm_key: String,
    message: &'a str,
}

async fn handle_exec(
    AxumState(app): AxumState<AppState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let Ok(parsed) = serde_json::from_str::<ExecBody>(&body) else {
        return json_resp(
            StatusCode::BAD_REQUEST,
            r#"{"ok":false,"message":"Invalid JSON payload"}"#.to_string(),
        );
    };
    let Some(action) = parse_gm_action(&parsed.action) else {
        return json_resp(
            StatusCode::BAD_REQUEST,
            r#"{"ok":false,"message":"Unknown action"}"#.to_string(),
        );
    };

    let hdr_admin = header_str(&headers, "x-gm-admin");
    let req_admin = if !hdr_admin.is_empty() {
        hdr_admin
    } else {
        &parsed.admin_key
    };
    let hdr_sign = header_str(&headers, "x-gm-sign");
    let req_sign = if !hdr_sign.is_empty() {
        hdr_sign
    } else {
        &parsed.sign
    };
    let is_admin = is_valid_admin(req_admin);

    if parsed.role_id <= 0 {
        return json_resp(
            StatusCode::OK,
            r#"{"ok":false,"message":"Invalid target player ID"}"#.to_string(),
        );
    }
    if !is_admin {
        let state_dir = app.session_manager.state_dir();
        let fs_opt = app.session_manager.fs();
        let role_id = parsed.role_id;
        let sign_owned = req_sign.to_string();
        let authorized = tokio::task::spawn_blocking(move || {
            is_authorized_for_player(&state_dir, fs_opt.as_deref(), role_id, &sign_owned, "")
        })
        .await
        .unwrap_or(false);
        if !authorized {
            return json_resp(
                StatusCode::UNAUTHORIZED,
                r#"{"ok":false,"auth_required":true,"message":"Access denied. Invalid UID or Access Key."}"#.to_string(),
            );
        }
    }

    if action == GmAction::RotateGmKey {
        let state_dir = app.session_manager.state_dir();
        let role_id = parsed.role_id;
        let rotate_res =
            tokio::task::spawn_blocking(move || rotate_player_sign_token(&state_dir, role_id))
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
        match rotate_res {
            Ok(new_key) => {
                let json = serde_json::to_string(&RotateResp {
                    ok: true,
                    gm_key: new_key,
                    message: "New personal Access Key generated. Previous keys are now invalid.",
                })
                .unwrap_or_default();
                return json_resp(StatusCode::OK, json);
            }
            Err(err) => {
                return json_resp(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    serde_json::json!({"ok": false, "message": format!("Key rotation failed: {err}")}).to_string(),
                );
            }
        }
    }

    if action == GmAction::ResetPlayer {
        let target_id = parsed.role_id;
        let Some(_maint_guard) = app.session_manager.try_begin_maintenance(target_id) else {
            return json_resp(
                StatusCode::CONFLICT,
                r#"{"ok":false,"message":"Player reset already in progress; please wait."}"#.to_string(),
            );
        };
        app.session_manager.kick_player(target_id);
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.session_manager.has_session(target_id) {
            if Instant::now() >= deadline {
                return json_resp(
                    StatusCode::CONFLICT,
                    r#"{"ok":false,"message":"Timed out waiting for active player session to close; please retry."}"#.to_string(),
                );
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let sm = Arc::clone(&app.session_manager);
        let state_dir = sm.state_dir();
        let reset_res = tokio::task::spawn_blocking(move || {
            if let Some(mut st) = sm.take_handoff(target_id) {
                st.state.cleanup();
            }
            if let Some(fs) = sm.fs() {
                fs.flush();
                if let Err(err) = fs.delete_tree(&format!("player/{target_id}")) {
                    tracing::warn!(
                        target: "gm_http",
                        "failed to delete player/{} via FileSystem: {}",
                        target_id,
                        err
                    );
                }
                fs.flush();
            } else {
                let player_dir = state_dir.join("player").join(target_id.to_string());
                if let Err(err) = fs::remove_dir_all(&player_dir)
                    && err.kind() != std::io::ErrorKind::NotFound
                {
                    tracing::warn!("failed to delete {}: {}", player_dir.display(), err);
                }
            }
            purge_player_sqlite(&state_dir.join("gamesv.db"), target_id);
        })
        .await;
        if let Err(err) = reset_res {
            return json_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                serde_json::json!({"ok": false, "message": format!("Reset failed: {err}")}).to_string(),
            );
        }
        return json_resp(
            StatusCode::OK,
            format!(
                r#"{{"ok":true,"message":"Account UID {target_id} has been completely reset. Please log in again to start fresh."}}"#
            ),
        );
    }

    let (tx, rx) = oneshot::channel();
    let job = GmJob {
        action,
        target_str: parsed.target_str,
        int_a: parsed.int_a,
        int_b: parsed.int_b,
        int_c: parsed.int_c,
        flag: resolve_exec_job_flag(action, is_admin, parsed.flag),
        raw_cmd: parsed.raw_cmd,
        reply_tx: tx,
    };
    if app.session_manager.submit_gm_job(parsed.role_id, job).is_err() {
        return json_resp(
            StatusCode::OK,
            r#"{"ok":false,"message":"Player is offline or not logged in. Please log in to the game first."}"#.to_string(),
        );
    }
    match rx.await {
        Ok(res) => json_resp(StatusCode::OK, res.response_json),
        Err(_) => json_resp(
            StatusCode::OK,
            r#"{"ok":false,"message":"Session closed before responding"}"#.to_string(),
        ),
    }
}

async fn handle_not_found() -> Response {
    json_resp(
        StatusCode::NOT_FOUND,
        r#"{"ok":false,"message":"Not found"}"#.to_string(),
    )
}

fn header_str<'a>(headers: &'a HeaderMap, key: &str) -> &'a str {
    headers
        .get(key)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
}

fn parse_gm_action(s: &str) -> Option<GmAction> {
    match s {
        "get_state" => Some(GmAction::GetState),
        "exec_cmd" => Some(GmAction::ExecCmd),
        "give_item" => Some(GmAction::GiveItem),
        "set_union_level" => Some(GmAction::SetUnionLevel),
        "set_world_level" => Some(GmAction::SetWorldLevel),
        "set_role_level" => Some(GmAction::SetRoleLevel),
        "unlock_roles" => Some(GmAction::UnlockRoles),
        "role_max" => Some(GmAction::RoleMax),
        "role_chain" => Some(GmAction::RoleChain),
        "weapon_max" => Some(GmAction::WeaponMax),
        "quest_pick" => Some(GmAction::QuestPick),
        "quest_step" => Some(GmAction::QuestStep),
        "quest_skip" => Some(GmAction::QuestSkip),
        "unlock_tp" => Some(GmAction::UnlockTp),
        "unlock_func" => Some(GmAction::UnlockFunc),
        "time_set" => Some(GmAction::TimeSet),
        "heal_team" => Some(GmAction::HealTeam),
        "reset_cd" => Some(GmAction::ResetCd),
        "no_cd_mode" => Some(GmAction::NoCdMode),
        "spawn_echo" => Some(GmAction::SpawnEcho),
        "repair_account" => Some(GmAction::RepairAccount),
        "switch_rover" => Some(GmAction::SwitchRover),
        "reset_player" => Some(GmAction::ResetPlayer),
        "rotate_gm_key" => Some(GmAction::RotateGmKey),
        "god_mode" => Some(GmAction::GodMode),
        "one_hit_kill" => Some(GmAction::OneHitKill),
        "damage_mult" => Some(GmAction::DamageMult),
        "no_cd" => Some(GmAction::NoCd),
        "inf_stamina" => Some(GmAction::InfStamina),
        "full_energy" => Some(GmAction::FullEnergy),
        "speed_mult" => Some(GmAction::SpeedMult),
        "atk_speed" => Some(GmAction::AtkSpeed),
        "stat_boost" => Some(GmAction::StatBoost),
        "kill_all" => Some(GmAction::KillAll),
        "refill_energy" => Some(GmAction::RefillEnergy),
        "calabash_max" => Some(GmAction::CalabashMax),
        "unlock_skins" => Some(GmAction::UnlockSkins),
        "unlock_recipes" => Some(GmAction::UnlockRecipes),
        "give_all_weapons" => Some(GmAction::GiveAllWeapons),
        "echo_max_all" => Some(GmAction::EchoMaxAll),
        "gacha_5star" => Some(GmAction::Gacha5Star),
        "unlock_all_achievements" => Some(GmAction::UnlockAllAchievements),
        "teleport_tp" => Some(GmAction::TeleportTp),
        "teleport_pos" => Some(GmAction::TeleportPos),
        "spawn_boss" => Some(GmAction::SpawnBoss),
        _ => None,
    }
}

fn admin_secret() -> String {
    static EPHEMERAL_SECRET: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    if let Ok(val) = env::var("GM_ADMIN_PASSWORD")
        && !val.is_empty()
    {
        return val;
    }
    EPHEMERAL_SECRET
        .get_or_init(|| {
            let mut buf = [0u8; 24];
            if getrandom::fill(&mut buf).is_ok() {
                let hex: String = buf.iter().map(|b| format!("{b:02x}")).collect();
                tracing::warn!(
                    target: "gm_http",
                    "GM_ADMIN_PASSWORD not set; generated ephemeral startup admin secret"
                );
                hex
            } else {
                tracing::error!(
                    target: "gm_http",
                    "GM_ADMIN_PASSWORD not set and CSPRNG failed; GM admin endpoint locked"
                );
                String::new()
            }
        })
        .clone()
}

fn timing_safe_equal(a: &[u8], b: &[u8]) -> bool {
    if a.is_empty() || a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn is_valid_admin(key: &str) -> bool {
    timing_safe_equal(key.as_bytes(), admin_secret().as_bytes())
}

fn open_gm_sqlite(db_path: &Path, read_only: bool) -> Result<SqliteConnection, rusqlite::Error> {
    let conn = if read_only {
        SqliteConnection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)?
    } else {
        SqliteConnection::open(db_path)?
    };
    conn.busy_timeout(Duration::from_millis(5000))?;
    Ok(conn)
}

fn extract_sign_token_from_progress_info(content: &str) -> Option<String> {
    let marker = ".key = \"gm:sign_token\", .val = \"";
    let idx = content.find(marker)?;
    let rest = &content[idx + marker.len()..];
    let end = rest.find('"')?;
    let val = &rest[..end];
    (val.len() >= 16).then(|| val.to_string())
}

fn lookup_player_sign_token(
    state_dir: &Path,
    fs_opt: Option<&FileSystem>,
    target_id: i32,
) -> Option<String> {
    if target_id <= 0 {
        return None;
    }
    let db_path = state_dir.join("gamesv.db");
    if db_path.exists()
        && let Ok(conn) = open_gm_sqlite(&db_path, true)
    {
        if let Ok(val) = conn.query_row(
            "SELECT val FROM player_kv WHERE player_id = ?1 AND ns = 'gm' AND k = 'sign_token' LIMIT 1",
            [target_id],
            |row| row.get::<_, String>(0),
        ) && val.len() >= 16
        {
            return Some(val);
        }
        let rel = format!("player/{target_id}/progress_info");
        if let Ok(blob) = conn.query_row(
            "SELECT content FROM state_files WHERE path = ?1 LIMIT 1",
            [&rel],
            |row| row.get::<_, Vec<u8>>(0),
        ) && let Ok(text) = std::str::from_utf8(&blob)
            && let Some(val) = extract_sign_token_from_progress_info(text)
        {
            return Some(val);
        }
    }

    let rel = format!("player/{target_id}/progress_info");
    if let Some(fs) = fs_opt
        && let Ok(Some(bytes)) = fs.read_file(&rel)
        && let Ok(text) = std::str::from_utf8(&bytes)
        && let Some(val) = extract_sign_token_from_progress_info(text)
    {
        return Some(val);
    }

    let content = fs::read_to_string(state_dir.join(rel)).ok()?;
    extract_sign_token_from_progress_info(&content)
}

fn rotate_player_sign_token(state_dir: &Path, target_id: i32) -> Result<String, String> {
    let mut rand_bytes = [0u8; 12];
    getrandom::fill(&mut rand_bytes).map_err(|e| e.to_string())?;
    let mut token = String::with_capacity(24);
    for b in rand_bytes {
        token.push_str(&format!("{b:02x}"));
    }

    let db_path = state_dir.join("gamesv.db");
    let conn = open_gm_sqlite(&db_path, false).map_err(|e| e.to_string())?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS player_kv (
            player_id INTEGER NOT NULL,
            ns TEXT NOT NULL,
            k TEXT NOT NULL,
            val TEXT NOT NULL,
            updated_at INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (player_id, ns, k)
        );",
    )
    .map_err(|e| e.to_string())?;
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0i64, |d| d.as_secs() as i64);
    conn.execute(
        "INSERT INTO player_kv(player_id, ns, k, val, updated_at) VALUES(?1, 'gm', 'sign_token', ?2, ?3)
         ON CONFLICT(player_id, ns, k) DO UPDATE SET val = excluded.val, updated_at = excluded.updated_at",
        rusqlite::params![target_id, token, ts],
    )
    .map_err(|e| e.to_string())?;
    Ok(token)
}

fn is_authorized_for_player(
    state_dir: &Path,
    fs_opt: Option<&FileSystem>,
    target_id: i32,
    req_sign: &str,
    req_admin: &str,
) -> bool {
    if is_valid_admin(req_admin) {
        return true;
    }
    if target_id <= 0 || req_sign.len() < 16 {
        return false;
    }
    let Some(expected) = lookup_player_sign_token(state_dir, fs_opt, target_id) else {
        return false;
    };
    timing_safe_equal(req_sign.as_bytes(), expected.as_bytes())
}

fn contains_case_insensitive(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack
        .to_ascii_lowercase()
        .contains(&needle.to_ascii_lowercase())
}

fn id_matches_query(id: i32, text: &str, q: &str) -> bool {
    if q.is_empty() {
        return true;
    }
    contains_case_insensitive(text, q) || id.to_string().contains(q)
}

fn build_catalog_json(
    assets: &Assets,
    kind: &str,
    q: &str,
    type_filter: Option<i32>,
) -> String {
    const MAX_ROWS: usize = 200;
    match kind {
        "quests" => {
            #[derive(Serialize)]
            struct QuestItem<'a> {
                id: i32,
                #[serde(rename = "type")]
                qtype: i32,
                type_name: &'a str,
                ch: i32,
                chapter: &'a str,
                reg: i32,
                region: &'a str,
                title: String,
            }
            let priority_types = [1, 3, 16, 9, 2, 7, 10, 14, 15, 17, 4, 11];
            let mut rows = Vec::new();
            for pt in priority_types {
                if let Some(tf) = type_filter
                    && tf != pt
                {
                    continue;
                }
                for entry in &assets.tables.quest_data.items {
                    let d = &entry.Data;
                    if d.Id <= 0 || d.Type == 100 || d.Type != pt {
                        continue;
                    }
                    let title = gm_i18n::resolve_quest_title(
                        d.Id,
                        d.Type,
                        d.ChapterId,
                        d.RegionId,
                        &d.Key,
                    );
                    let ch_name = gm_i18n::chapter_name(d.ChapterId);
                    let reg_name = gm_i18n::region_name(d.RegionId);
                    let type_name = gm_i18n::quest_type_name(d.Type);
                    if !id_matches_query(d.Id, &title, q)
                        && !contains_case_insensitive(ch_name, q)
                        && !contains_case_insensitive(reg_name, q)
                        && !contains_case_insensitive(type_name, q)
                        && !contains_case_insensitive(&d.Key, q)
                    {
                        continue;
                    }
                    rows.push(QuestItem {
                        id: d.Id,
                        qtype: d.Type,
                        type_name,
                        ch: d.ChapterId,
                        chapter: ch_name,
                        reg: d.RegionId,
                        region: reg_name,
                        title,
                    });
                    if rows.len() >= MAX_ROWS {
                        break;
                    }
                }
                if rows.len() >= MAX_ROWS {
                    break;
                }
            }
            serde_json::json!({ "items": rows }).to_string()
        }
        "roles" => {
            #[derive(Serialize)]
            struct RoleCat<'a> {
                id: i32,
                star: i32,
                elem: i32,
                weapon: i32,
                name: String,
                abp: &'a str,
            }
            let mut rows = Vec::new();
            for r in &assets.tables.role_info.items {
                if !(1000..=1999).contains(&r.Id)
                    || r.IsTrial
                    || r.RoleType != 1
                    || client_compat::is_v4_only_role(r.Id)
                {
                    continue;
                }
                let name = gm_i18n::role_name(r.Id, &r.UiScenePerformanceABP);
                if !id_matches_query(r.Id, &name, q)
                    && !contains_case_insensitive(&r.UiScenePerformanceABP, q)
                    && !contains_case_insensitive(&r.Name, q)
                {
                    continue;
                }
                rows.push(RoleCat {
                    id: r.Id,
                    star: r.QualityId,
                    elem: r.ElementId,
                    weapon: r.WeaponType,
                    name,
                    abp: &r.UiScenePerformanceABP,
                });
            }
            rows.sort_by(|a, b| b.star.cmp(&a.star).then_with(|| a.id.cmp(&b.id)));
            rows.truncate(MAX_ROWS);
            serde_json::json!({ "items": rows }).to_string()
        }
        "weapons" => {
            #[derive(Serialize)]
            struct WepCat<'a> {
                id: i32,
                star: i32,
                wtype: i32,
                kind: &'a str,
                name: String,
            }
            let mut rows = Vec::new();
            for w in &assets.tables.weapon_conf.items {
                if client_compat::is_v4_only_weapon(w.ItemId) {
                    continue;
                }
                if let Some(tf) = type_filter {
                    let matched = match tf {
                        50 => w.QualityId == 5,
                        40 => w.QualityId >= 4,
                        1..=5 => w.WeaponType == tf,
                        _ => true,
                    };
                    if !matched {
                        continue;
                    }
                }
                let wlabel = gm_i18n::weapon_type_name(w.WeaponType);
                let name = gm_i18n::weapon_name(w.ItemId, w.WeaponType, w.QualityId);
                let star_tag = format!("{}★", w.QualityId);
                if !id_matches_query(w.ItemId, &name, q)
                    && !contains_case_insensitive(wlabel, q)
                    && !contains_case_insensitive(&star_tag, q)
                {
                    continue;
                }
                rows.push(WepCat {
                    id: w.ItemId,
                    star: w.QualityId,
                    wtype: w.WeaponType,
                    kind: wlabel,
                    name,
                });
            }
            rows.sort_by(|a, b| b.star.cmp(&a.star).then_with(|| a.id.cmp(&b.id)));
            rows.truncate(MAX_ROWS);
            serde_json::json!({ "items": rows }).to_string()
        }
        "echoes" => {
            #[derive(Serialize)]
            struct EchoCat<'a> {
                id: i32,
                mon: i32,
                star: i32,
                rarity: i32,
                cost_hint: &'a str,
                name: String,
                fetters: &'a [i32],
                fetter_names: Vec<String>,
            }
            let mut rows = Vec::new();
            for p in &assets.tables.phantom_item.items {
                if p.QualityId != 5
                    || client_compat::is_v4_only_phantom_item(p.ItemId)
                    || !echo_info::valid_default_owned_item(assets, p)
                {
                    continue;
                }
                if let Some(tf) = type_filter
                    && tf != p.Rarity
                {
                    continue;
                }
                let cost_lbl = match p.Rarity {
                    0 => "Cost 1 (Common)",
                    1 => "Cost 3 (Elite)",
                    2 => "Cost 4 (Overlord)",
                    3 => "Cost 4 (Calamity)",
                    _ => "Echo",
                };
                let name = gm_i18n::echo_name(p.MonsterId, p.ItemId, p.Rarity);
                let fetter_names: Vec<String> = p
                    .FetterGroup
                    .iter()
                    .map(|&fid| gm_i18n::fetter_name(fid))
                    .collect();
                if !id_matches_query(p.ItemId, &name, q)
                    && !id_matches_query(p.MonsterId, cost_lbl, q)
                    && !fetter_names
                        .iter()
                        .any(|fnm| contains_case_insensitive(fnm, q))
                {
                    continue;
                }
                rows.push(EchoCat {
                    id: p.ItemId,
                    mon: p.MonsterId,
                    star: p.QualityId,
                    rarity: p.Rarity,
                    cost_hint: cost_lbl,
                    name,
                    fetters: &p.FetterGroup,
                    fetter_names,
                });
            }
            rows.sort_by(|a, b| b.rarity.cmp(&a.rarity).then_with(|| a.name.cmp(&b.name)));
            rows.truncate(MAX_ROWS);
            serde_json::json!({ "items": rows }).to_string()
        }
        "sonatas" => {
            #[derive(Serialize)]
            struct SonataCat {
                id: i32,
                name: String,
            }
            let mut ids = BTreeSet::new();
            for p in &assets.tables.phantom_item.items {
                if !client_compat::is_v4_only_phantom_item(p.ItemId) {
                    for &fid in &p.FetterGroup {
                        if fid > 0 {
                            ids.insert(fid);
                        }
                    }
                }
            }
            let rows: Vec<SonataCat> = ids
                .into_iter()
                .filter_map(|id| {
                    let name = gm_i18n::fetter_name(id);
                    if !id_matches_query(id, &name, q) {
                        return None;
                    }
                    Some(SonataCat { id, name })
                })
                .collect();
            serde_json::json!({ "items": rows }).to_string()
        }
        "bosses" => {
            #[derive(Serialize)]
            struct BossCat {
                entity_id: i32,
                map_id: i32,
                name: &'static str,
                tier: &'static str,
            }
            const BOSSES: &[(&str, i32, i32, &str)] = &[
                ("Tempest Mephis", 130_000_225, 8, "Overlord"),
                ("Thundering Mephis", 110_000_570, 8, "Overlord"),
                ("Crownless", 310_000_014, 8, "Overlord"),
                ("Inferno Rider", 110_001_087, 8, "Overlord"),
                ("Impermanence Heron", 122_005_479, 8, "Overlord"),
                ("Lampylumen Myriad", 134_000_708, 8, "Overlord"),
                ("Feilian Beringal", 106_002_642, 8, "Overlord"),
                ("Mourning Aix", 118_700_916, 8, "Overlord"),
                ("Mech Abomination", 118_003_818, 8, "Overlord"),
                ("Bell-Borne Geochelone", 121_000_938, 8, "Calamity"),
                ("Scar: Aberrant Nightmare", 316_800_002, 100, "Calamity"),
                ("Dreamless", 102_800_000, 2031, "Calamity"),
                ("Jué", 662_900_000, 2041, "Calamity"),
                ("Fallacy of No Return", 136_750_513, 900, "Overlord"),
                ("Lorelei", 106_900_593, 8, "Overlord"),
                ("Sentry Construct", 122_900_002, 8, "Overlord"),
                ("Dragon of Dirge", 133_850_396, 8, "Overlord"),
                ("Fleurdelys", 241_000_004, 2061, "Calamity"),
                ("Lioness of Glory", 121_850_055, 8, "Overlord"),
                ("Fenrico", 172_700_154, 905, "Overlord"),
                ("Nightmare: Hecate", 255_750_011, 2103, "Calamity"),
                ("The False Sovereign", 157_750_591, 8, "Overlord"),
                ("Threnodian: Leviathan", 316_800_004, 2071, "Calamity"),
                ("Hyvatia", 242_700_100, 906, "Overlord"),
                ("Reactor Husk", 146_700_139, 906, "Overlord"),
                ("Sigillum", 200_750_017, 892, "Calamity"),
                ("Voidworm", 131_700_046, 906, "Calamity"),
                ("Aleph-1's Creation", 316_850_004, 2091, "Calamity"),
                ("Myriad Snare: Rustfire Chassis", 180_750_199, 8, "Overlord"),
                ("Thousand-Puppet Pavilion", 316_750_000, 892, "Calamity"),
                ("Suhsin the Inevitable", 168_850_004, 1597, "Calamity"),
            ];
            let rows: Vec<BossCat> = BOSSES
                .iter()
                .filter_map(|&(name, entity_id, map_id, tier)| {
                    if !id_matches_query(entity_id, name, q)
                        && !contains_case_insensitive(tier, q)
                    {
                        return None;
                    }
                    Some(BossCat {
                        entity_id,
                        map_id,
                        name,
                        tier,
                    })
                })
                .collect();
            serde_json::json!({ "items": rows }).to_string()
        }
        _ => {
            #[derive(Serialize)]
            struct ItemCat<'a> {
                id: i32,
                star: i32,
                kind: &'a str,
                main_type: i32,
                name: String,
                #[serde(skip)]
                has_en_name: bool,
            }
            let mut rows = Vec::new();
            for it in &assets.tables.item_info.items {
                if let Some(tf) = type_filter
                    && tf != it.MainTypeId
                {
                    continue;
                }
                let tag = gm_i18n::item_kind_name(it.MainTypeId, it.ItemType);
                let name = gm_i18n::item_name(it.Id, it.MainTypeId, it.ItemType);
                let has_en_name = !name.starts_with(tag) || !name.contains(" #");
                if !id_matches_query(it.Id, &name, q) && !contains_case_insensitive(tag, q) {
                    continue;
                }
                rows.push(ItemCat {
                    id: it.Id,
                    star: it.QualityId,
                    kind: tag,
                    main_type: it.MainTypeId,
                    name,
                    has_en_name,
                });
            }
            rows.sort_by(|a, b| {
                b.has_en_name
                    .cmp(&a.has_en_name)
                    .then_with(|| b.star.cmp(&a.star))
                    .then_with(|| a.id.cmp(&b.id))
            });
            rows.truncate(MAX_ROWS);
            serde_json::json!({ "items": rows }).to_string()
        }
    }
}

#[derive(Serialize)]
struct ActiveQuestSnapshot<'a> {
    id: i32,
    #[serde(rename = "type")]
    qtype: i32,
    type_name: &'a str,
    chapter: &'a str,
    region: &'a str,
    title: String,
    tracked: bool,
    active_nodes: &'a [i32],
}

#[derive(Serialize)]
struct PlayerSnapshot<'a> {
    online: bool,
    online_players: Vec<i32>,
    uid: i32,
    name: &'a str,
    union_lv: i32,
    world_lv: i32,
    astrite: i32,
    coin: i32,
    cash_coin: i32,
    energy: i32,
    store_energy: i32,
    tp_unlocked: usize,
    tp_total: usize,
    roles_owned: usize,
    calabash_lv: i32,
    cur_map_id: i32,
    cheat_god_mode: bool,
    cheat_one_hit_kill: bool,
    cheat_damage_mult: i32,
    cheat_no_cd: bool,
    cheat_inf_stamina: bool,
    cheat_speed_mult: i32,
    cheat_atk_speed: i32,
    cheat_stat_boost: u8,
    gacha_always_5star: bool,
    quest_res_state: i64,
    quest_block_state: i64,
    missing_resource_quests: Vec<i32>,
    active_quests: Vec<ActiveQuestSnapshot<'a>>,
}

fn build_snapshot<'a>(
    state: &'a State,
    session_manager: &SessionManager,
    include_online_players: bool,
) -> PlayerSnapshot<'a> {
    let basic = &state.player_components.basic.info;
    let quest = &state.player_components.quest.info;
    let map_info = &state.player_components.map.info;
    let progress = &state.player_components.progress.info;

    let mut aq_list = Vec::with_capacity(quest.active_quests.len());
    for aq in &quest.active_quests {
        let qdata = state.assets.tables.quest_data.get_data_by_id(&aq.quest_id);
        let (qtype, ch_id, reg_id, raw_key) = qdata.as_deref().map_or((0, 0, 0, ""), |qd| {
            (
                qd.Data.Type,
                qd.Data.ChapterId,
                qd.Data.RegionId,
                qd.Data.Key.as_str(),
            )
        });
        aq_list.push(ActiveQuestSnapshot {
            id: aq.quest_id,
            qtype,
            type_name: gm_i18n::quest_type_name(qtype),
            chapter: gm_i18n::chapter_name(ch_id),
            region: gm_i18n::region_name(reg_id),
            title: gm_i18n::resolve_quest_title(aq.quest_id, qtype, ch_id, reg_id, raw_key),
            tracked: quest.tracked_quest_id == aq.quest_id,
            active_nodes: &aq.active_nodes,
        });
    }

    let missing_resource_quests: Vec<i32> = progress
        .get_key_str("quest:missing_res")
        .split(',')
        .filter_map(|s| s.parse::<i32>().ok().filter(|&qid| qid > 0))
        .collect();

    let online_players = if include_online_players {
        session_manager.list_online_ids()
    } else {
        Vec::new()
    };

    let calabash_lv = calabash::current_level(
        &state.assets,
        &state.player_components.basic,
        &state.player_components.echo,
    );
    let cur_inst = state
        .scene
        .as_ref()
        .map_or(state.player_components.scene.last_scene_info.instance_id, |sc| {
            sc.instance_id
        });
    let cur_map_id = state.assets.resolve_map_config_id(cur_inst);
    let (
        cheat_god_mode,
        cheat_one_hit_kill,
        cheat_damage_mult,
        cheat_no_cd,
        cheat_inf_stamina,
        cheat_speed_mult,
        cheat_atk_speed,
        cheat_stat_boost,
    ) = state.scene.as_ref().map_or(
        (false, false, 1, false, false, 100, 100, 0),
        |sc| {
            (
                sc.cheat_god_mode,
                sc.cheat_one_hit_kill,
                sc.cheat_damage_mult,
                sc.cheat_no_cd,
                sc.cheat_inf_stamina,
                sc.cheat_speed_mult,
                sc.cheat_atk_speed,
                sc.cheat_stat_boost,
            )
        },
    );
    let gacha_always_5star = progress.get_key_int("gm:gacha_always_5star") > 0;

    PlayerSnapshot {
        online: true,
        online_players,
        uid: state.player_id,
        name: &basic.attributes.name,
        union_lv: basic.attributes.level,
        world_lv: basic.attributes.cur_world_level,
        astrite: basic.attributes.rare_coin,
        coin: basic.attributes.coin,
        cash_coin: basic.attributes.cash_coin,
        energy: basic.energy_count,
        store_energy: basic.store_energy_count,
        tp_unlocked: map_info.unlocked_teleporters.len(),
        tp_total: state.assets.tables.teleporter.items.len(),
        roles_owned: state.player_components.role.role_map.len(),
        calabash_lv,
        cur_map_id,
        cheat_god_mode,
        cheat_one_hit_kill,
        cheat_damage_mult,
        cheat_no_cd,
        cheat_inf_stamina,
        cheat_speed_mult,
        cheat_atk_speed,
        cheat_stat_boost,
        gacha_always_5star,
        quest_res_state: progress.get_key_int("quest:res_state"),
        quest_block_state: progress.get_key_int("quest:block_state"),
        missing_resource_quests,
        active_quests: aq_list,
    }
}

pub fn execute_session_job(state: &mut State, session_manager: &SessionManager, job: GmJob) {
    state.gm_output.capture = true;
    state.gm_output.output.clear();

    let mut events = EventQueue::new();
    let now_ms = sonoro_gamesv_logic::scene::now_millis();

    let action_res: Result<(), String> = (|| {
        match job.action {
            GmAction::GetState => {}
            GmAction::ExecCmd | GmAction::SpawnEcho => {
                let mut rt = state.as_runtime(
                    &mut events,
                    Some(super::handlers::activity::push_activity_update_notify),
                );
                commands::dispatch(&mut rt, &job.raw_cmd, now_ms).map_err(|e| e.to_string())?;
            }
            GmAction::GiveItem => {
                let count = if job.int_b > 0 { job.int_b } else { 1 };
                progression::give::call(
                    &mut events,
                    &state.fs,
                    &state.assets,
                    &mut state.conn,
                    &mut state.dirty_saves,
                    &mut state.player_components.basic,
                    &mut state.player_components.inventory,
                    &mut state.player_components.weapon,
                    &mut state.player_components.echo,
                    job.int_a,
                    Some(count),
                )
                .map_err(|e| e.to_string())?;
            }
            GmAction::SetUnionLevel => {
                progression::level::call(
                    &mut events,
                    state.scene.as_mut(),
                    &state.fs,
                    &state.assets,
                    &mut state.conn,
                    &mut state.dirty_saves,
                    &mut state.player_components.basic,
                    &mut state.player_components.role,
                    &state.player_components.weapon,
                    &state.player_components.echo,
                    "union",
                    job.int_a,
                )
                .map_err(|e| e.to_string())?;
            }
            GmAction::SetWorldLevel => {
                cheat::world_level::call(
                    &mut events,
                    &state.fs,
                    &mut state.conn,
                    &mut state.dirty_saves,
                    &mut state.player_components.basic,
                    job.int_a,
                )
                .map_err(|e| e.to_string())?;
                let cur_wl = state.player_components.basic.info.attributes.cur_world_level;
                if let Some(scene) = state.scene.as_mut() {
                    let combat_pack = entity_attributes::rescale_scene_monsters_for_world_level(
                        &state.assets,
                        scene,
                        cur_wl,
                    );
                    if !combat_pack.is_empty() {
                        let _ = state.conn.push_msg(
                            sonoro_proto::pb::CombatReceivePackNotify::MSG_ID,
                            &sonoro_proto::pb::CombatReceivePackNotify { Data: combat_pack },
                        );
                    }
                }
            }
            GmAction::SetRoleLevel => {
                let subj = if job.target_str.is_empty() {
                    "team"
                } else {
                    &job.target_str
                };
                progression::level::call(
                    &mut events,
                    state.scene.as_mut(),
                    &state.fs,
                    &state.assets,
                    &mut state.conn,
                    &mut state.dirty_saves,
                    &mut state.player_components.basic,
                    &mut state.player_components.role,
                    &state.player_components.weapon,
                    &state.player_components.echo,
                    subj,
                    job.int_a,
                )
                .map_err(|e| e.to_string())?;
            }
            GmAction::UnlockRoles => {
                let tgt = if job.target_str.is_empty() {
                    "all"
                } else {
                    &job.target_str
                };
                cheat::unlock_roles::call(
                    &mut events,
                    &state.fs,
                    &state.assets,
                    &mut state.conn,
                    &mut state.dirty_saves,
                    &mut state.player_components.basic,
                    &mut state.player_components.role,
                    &mut state.player_components.weapon,
                    &mut state.player_components.echo,
                    Some(tgt),
                )
                .map_err(|e| e.to_string())?;
            }
            GmAction::RoleMax => {
                let subj = if job.target_str.is_empty() {
                    "team"
                } else {
                    &job.target_str
                };
                let lv = if job.int_a > 0 { job.int_a } else { 90 };
                cheat::role_max::call(
                    &mut events,
                    &state.fs,
                    &state.assets,
                    &mut state.conn,
                    &mut state.dirty_saves,
                    state.scene.as_mut(),
                    &mut state.player_components.role,
                    &state.player_components.weapon,
                    &state.player_components.echo,
                    Some(subj),
                    Some(lv),
                )
                .map_err(|e| e.to_string())?;
            }
            GmAction::RoleChain => {
                let subj = if job.target_str.is_empty() {
                    "team"
                } else {
                    &job.target_str
                };
                cheat::role_chain::call(
                    &mut events,
                    &state.fs,
                    &state.assets,
                    &mut state.conn,
                    &mut state.dirty_saves,
                    state.scene.as_mut(),
                    &mut state.player_components.role,
                    &state.player_components.weapon,
                    &state.player_components.echo,
                    subj,
                    job.int_a,
                )
                .map_err(|e| e.to_string())?;
            }
            GmAction::WeaponMax => {
                let scope = if job.target_str.is_empty() {
                    "equipped"
                } else {
                    &job.target_str
                };
                let lv = if job.int_a > 0 { job.int_a } else { 90 };
                let rank = if job.int_b > 0 { job.int_b } else { 5 };
                cheat::weapon_max::call(
                    &mut events,
                    &state.fs,
                    &state.assets,
                    &mut state.conn,
                    &mut state.dirty_saves,
                    state.scene.as_mut(),
                    &mut state.player_components.role,
                    &mut state.player_components.weapon,
                    &state.player_components.echo,
                    Some(scope),
                    Some(lv),
                    Some(rank),
                )
                .map_err(|e| e.to_string())?;
            }
            GmAction::QuestPick => {
                let mut qctx = state.quest_context(&mut events);
                cheat::quest_pick::call(&mut qctx, job.int_a, Some(job.flag))
                    .map_err(|e| e.to_string())?;
            }
            GmAction::QuestStep => {
                let mut qctx = state.quest_context(&mut events);
                cheat::quest_step::call(&mut qctx, (job.int_a > 0).then_some(job.int_a))
                    .map_err(|e| e.to_string())?;
            }
            GmAction::QuestSkip => {
                let mut qctx = state.quest_context(&mut events);
                cheat::quest_skip::call(&mut qctx, (job.int_a > 0).then_some(job.int_a))
                    .map_err(|e| e.to_string())?;
            }
            GmAction::UnlockTp => {
                cheat::unlock_tp::call(
                    &mut events,
                    &state.fs,
                    &state.assets,
                    &mut state.conn,
                    &mut state.dirty_saves,
                    &mut state.player_components.map,
                )
                .map_err(|e| e.to_string())?;
            }
            GmAction::UnlockFunc => {
                let mut qctx = state.quest_context(&mut events);
                cheat::unlock_func::call(&mut qctx).map_err(|e| e.to_string())?;
            }
            GmAction::TimeSet => {
                let mut qctx = state.quest_context(&mut events);
                cheat::time_set::call(&mut qctx, job.int_a, Some(job.int_b))
                    .map_err(|e| e.to_string())?;
            }
            GmAction::HealTeam => {
                let sc = state
                    .scene
                    .as_mut()
                    .ok_or_else(|| "player has no active scene".to_string())?;
                attribute::heal::call(
                    &mut events,
                    sc,
                    &state.fs,
                    &mut state.player_components.role,
                    &mut state.conn,
                    &mut state.dirty_saves,
                );
            }
            GmAction::ResetCd => {
                let sc = state
                    .scene
                    .as_mut()
                    .ok_or_else(|| "player has no active scene".to_string())?;
                cheat::reset_cd::call(
                    &mut events,
                    &state.fs,
                    &state.assets,
                    &mut state.conn,
                    &mut state.dirty_saves,
                    sc,
                    &mut state.player_components.role,
                    &state.player_components.weapon,
                    &state.player_components.echo,
                )
                .map_err(|e| e.to_string())?;
                cheat::full_energy::call(
                    &mut events,
                    &state.fs,
                    &mut state.conn,
                    &mut state.dirty_saves,
                    sc,
                )
                    .map_err(|e| e.to_string())?;
            }
            GmAction::NoCdMode => {
                let sc = state
                    .scene
                    .as_mut()
                    .ok_or_else(|| "player has no active scene".to_string())?;
                cheat::no_cd::call(
                    &mut events,
                    &state.fs,
                    &state.assets,
                    &mut state.conn,
                    &mut state.dirty_saves,
                    sc,
                    &mut state.player_components.role,
                    &state.player_components.weapon,
                    &state.player_components.echo,
                    Some(job.int_a != 0),
                )
                .map_err(|e| e.to_string())?;
            }
            GmAction::GodMode => {
                let sc = state
                    .scene
                    .as_mut()
                    .ok_or_else(|| "player has no active scene".to_string())?;
                let on_opt = if job.target_str == "toggle" {
                    None
                } else {
                    Some(job.flag)
                };
                cheat::god_mode::call(&mut events, sc, on_opt).map_err(|e| e.to_string())?;
            }
            GmAction::OneHitKill => {
                let sc = state
                    .scene
                    .as_mut()
                    .ok_or_else(|| "player has no active scene".to_string())?;
                let on_opt = if job.target_str == "toggle" {
                    None
                } else {
                    Some(job.flag)
                };
                cheat::one_hit_kill::call(&mut events, sc, on_opt).map_err(|e| e.to_string())?;
            }
            GmAction::DamageMult => {
                let sc = state
                    .scene
                    .as_mut()
                    .ok_or_else(|| "player has no active scene".to_string())?;
                cheat::damage_mult::call(&mut events, sc, Some(job.int_a))
                    .map_err(|e| e.to_string())?;
            }
            GmAction::NoCd => {
                let sc = state
                    .scene
                    .as_mut()
                    .ok_or_else(|| "player has no active scene".to_string())?;
                let on_opt = if job.target_str == "toggle" {
                    None
                } else {
                    Some(job.flag)
                };
                cheat::no_cd::call(
                    &mut events,
                    &state.fs,
                    &state.assets,
                    &mut state.conn,
                    &mut state.dirty_saves,
                    sc,
                    &mut state.player_components.role,
                    &state.player_components.weapon,
                    &state.player_components.echo,
                    on_opt,
                )
                .map_err(|e| e.to_string())?;
            }
            GmAction::InfStamina => {
                let sc = state
                    .scene
                    .as_mut()
                    .ok_or_else(|| "player has no active scene".to_string())?;
                let on_opt = if job.target_str == "toggle" {
                    None
                } else {
                    Some(job.flag)
                };
                cheat::inf_stamina::call(
                    &mut events,
                    &state.fs,
                    &state.assets,
                    &mut state.conn,
                    &mut state.dirty_saves,
                    sc,
                    &mut state.player_components.role,
                    &state.player_components.weapon,
                    &state.player_components.echo,
                    on_opt,
                )
                .map_err(|e| e.to_string())?;
            }
            GmAction::FullEnergy => {
                let sc = state
                    .scene
                    .as_mut()
                    .ok_or_else(|| "player has no active scene".to_string())?;
                cheat::full_energy::call(
                    &mut events,
                    &state.fs,
                    &mut state.conn,
                    &mut state.dirty_saves,
                    sc,
                )
                    .map_err(|e| e.to_string())?;
            }
            GmAction::SpeedMult => {
                let sc = state
                    .scene
                    .as_mut()
                    .ok_or_else(|| "player has no active scene".to_string())?;
                cheat::speed_mult::call(
                    &mut events,
                    &state.fs,
                    &state.assets,
                    &mut state.conn,
                    &mut state.dirty_saves,
                    sc,
                    &mut state.player_components.role,
                    &state.player_components.weapon,
                    &state.player_components.echo,
                    Some(job.int_a),
                )
                .map_err(|e| e.to_string())?;
            }
            GmAction::AtkSpeed => {
                let sc = state
                    .scene
                    .as_mut()
                    .ok_or_else(|| "player has no active scene".to_string())?;
                cheat::atk_speed::call(
                    &mut events,
                    &state.fs,
                    &state.assets,
                    &mut state.conn,
                    &mut state.dirty_saves,
                    sc,
                    &mut state.player_components.role,
                    &state.player_components.weapon,
                    &state.player_components.echo,
                    Some(job.int_a),
                )
                .map_err(|e| e.to_string())?;
            }
            GmAction::StatBoost => {
                let sc = state
                    .scene
                    .as_mut()
                    .ok_or_else(|| "player has no active scene".to_string())?;
                cheat::stat_boost::call(
                    &mut events,
                    &state.fs,
                    &state.assets,
                    &mut state.conn,
                    &mut state.dirty_saves,
                    sc,
                    &mut state.player_components.role,
                    &state.player_components.weapon,
                    &state.player_components.echo,
                    Some(job.int_a),
                )
                .map_err(|e| e.to_string())?;
            }
            GmAction::KillAll => {
                let mut rt = state.as_runtime(
                    &mut events,
                    Some(super::handlers::activity::push_activity_update_notify),
                );
                commands::dispatch(&mut rt, "kill_all", now_ms).map_err(|e| e.to_string())?;
            }
            GmAction::RefillEnergy => {
                let amt_opt = if job.int_a > 0 {
                    Some(job.int_a)
                } else {
                    None
                };
                cheat::refill_energy::call(
                    &mut events,
                    &state.fs,
                    &mut state.conn,
                    &mut state.dirty_saves,
                    &mut state.player_components.basic,
                    amt_opt,
                )
                .map_err(|e| e.to_string())?;
            }
            GmAction::CalabashMax => {
                cheat::calabash_max::call(
                    &mut events,
                    &state.fs,
                    &state.assets,
                    &mut state.conn,
                    &mut state.dirty_saves,
                    &mut state.player_components.basic,
                    &mut state.player_components.echo,
                )
                .map_err(|e| e.to_string())?;
            }
            GmAction::UnlockSkins => {
                cheat::unlock_skins::call(
                    &mut events,
                    &state.fs,
                    &state.assets,
                    &mut state.conn,
                    &mut state.dirty_saves,
                    state.player_id,
                    &mut state.player_components.cosmetic,
                )
                .map_err(|e| e.to_string())?;
            }
            GmAction::UnlockRecipes => {
                cheat::unlock_recipes::call(
                    &mut events,
                    &state.fs,
                    &state.assets,
                    &mut state.conn,
                    &mut state.dirty_saves,
                    state.player_id,
                    &mut state.player_components.progress,
                )
                .map_err(|e| e.to_string())?;
            }
            GmAction::GiveAllWeapons => {
                let min_star = if job.int_a > 0 { job.int_a } else { 5 };
                let lv = if job.int_b > 0 { job.int_b } else { 90 };
                let rank = if job.int_c > 0 { job.int_c } else { 5 };
                cheat::give_all_weapons::call(
                    &mut events,
                    &state.fs,
                    &state.assets,
                    &mut state.conn,
                    &mut state.dirty_saves,
                    state.player_id,
                    &mut state.player_components.weapon,
                    Some(min_star),
                    Some(lv),
                    Some(rank),
                )
                .map_err(|e| e.to_string())?;
            }
            GmAction::EchoMaxAll => {
                cheat::echo_max_all::call(
                    &mut events,
                    &state.fs,
                    &state.assets,
                    &mut state.conn,
                    &mut state.dirty_saves,
                    state.scene.as_mut(),
                    &mut state.player_components.role,
                    &state.player_components.weapon,
                    &mut state.player_components.echo,
                )
                .map_err(|e| e.to_string())?;
            }
            GmAction::Gacha5Star => {
                let on_opt = if job.target_str == "toggle" {
                    None
                } else {
                    Some(job.flag)
                };
                cheat::gacha_5star::call(
                    &mut events,
                    &state.fs,
                    &mut state.dirty_saves,
                    &mut state.player_components.progress,
                    on_opt,
                )
                .map_err(|e| e.to_string())?;
            }
            GmAction::UnlockAllAchievements => {
                cheat::unlock_all_achievements::call(
                    &mut events,
                    &state.fs,
                    &state.assets,
                    &mut state.conn,
                    &mut state.dirty_saves,
                    state.player_id,
                    &state.player_components.role,
                    &state.player_components.echo,
                    &mut state.player_components.progress,
                )
                .map_err(|e| e.to_string())?;
            }
            GmAction::TeleportTp => {
                let msg = super::handlers::teleport::gm_teleport_to_teleporter(
                    state,
                    &mut events,
                    job.int_a,
                )?;
                if !state.gm_output.output.is_empty() {
                    state.gm_output.output.push('\n');
                }
                state.gm_output.output.push_str(&msg);
            }
            GmAction::TeleportPos => {
                let nums: Vec<f32> = job
                    .target_str
                    .split(|c: char| c == ',' || c.is_ascii_whitespace())
                    .filter(|s| !s.is_empty())
                    .filter_map(|s| s.parse::<f32>().ok())
                    .collect();
                let (x, y, z) = if nums.len() >= 3 {
                    (nums[0], nums[1], nums[2])
                } else {
                    (job.int_a as f32, job.int_b as f32, job.int_c as f32)
                };
                if !x.is_finite() || !y.is_finite() || !z.is_finite() {
                    return Err("teleport coordinates must be finite numbers".to_string());
                }
                let msg =
                    super::handlers::teleport::gm_teleport_to_coords(state, &mut events, x, y, z)?;
                if !state.gm_output.output.is_empty() {
                    state.gm_output.output.push('\n');
                }
                state.gm_output.output.push_str(&msg);
            }
            GmAction::SpawnBoss => {
                let mut rt = state.as_runtime(
                    &mut events,
                    Some(super::handlers::activity::push_activity_update_notify),
                );
                let cmd = format!("spawn_map {} {}", job.int_a, job.int_b);
                commands::dispatch(&mut rt, &cmd, now_ms).map_err(|e| e.to_string())?;
            }
            GmAction::RepairAccount => {
                let mut qctx = state.quest_context(&mut events);
                cheat::repair_account::call(&mut qctx).map_err(|e| e.to_string())?;
            }
            GmAction::SwitchRover => {
                let elem = if job.target_str.is_empty() {
                    "havoc"
                } else {
                    &job.target_str
                };
                cheat::switch_rover::call_with_dirty(
                    &mut events,
                    &state.fs,
                    &state.assets,
                    &mut state.conn,
                    Some(&mut state.dirty_saves),
                    state.scene.as_mut(),
                    &mut state.player_components.basic,
                    &mut state.player_components.role,
                    &mut state.player_components.weapon,
                    &mut state.player_components.echo,
                    elem,
                )
                .map_err(|e| e.to_string())?;
            }
            GmAction::ResetPlayer | GmAction::RotateGmKey => {}
        }
        Ok(())
    })();

    drain_and_reset(state, &mut events);

    let (ok, err_msg) = match action_res {
        Ok(()) => (true, String::new()),
        Err(e) => (false, e),
    };
    let captured = std::mem::take(&mut state.gm_output.output);
    state.gm_output.capture = false;

    let msg = if !ok {
        if captured.is_empty() {
            format!("Error: {err_msg}")
        } else {
            format!("Error: {err_msg}\n{captured}")
        }
    } else if !captured.is_empty() {
        captured
    } else {
        "OK".to_string()
    };

    let include_online = (job.action == GmAction::GetState) && job.flag;
    let snap = build_snapshot(state, session_manager, include_online);
    if job.action == GmAction::GetState {
        match serde_json::to_string(&snap) {
            Ok(json) => job.succeed_and_signal(json),
            Err(_) => job.fail_and_signal("Serialization failed"),
        }
    } else {
        #[derive(Serialize)]
        struct RespPayload<'a> {
            ok: bool,
            message: &'a str,
            state: PlayerSnapshot<'a>,
        }
        match serde_json::to_string(&RespPayload {
            ok,
            message: &msg,
            state: snap,
        }) {
            Ok(json) => job.succeed_and_signal(json),
            Err(_) => job.fail_and_signal("Serialization failed"),
        }
    }
}

fn purge_player_sqlite(db_path: &Path, target_id: i32) {
    if !db_path.exists() {
        return;
    }
    let conn = match open_gm_sqlite(db_path, false) {
        Ok(c) => c,
        Err(err) => {
            tracing::warn!(
                target: "gm_http",
                "failed to open {} for reset: {}",
                db_path.display(),
                err
            );
            return;
        }
    };
    let in_tx = conn.execute_batch("BEGIN IMMEDIATE;").is_ok();
    let exact = format!("player/{target_id}");
    let pattern = format!("player/{target_id}/%");
    if let Err(err) = conn.execute(
        "DELETE FROM state_files WHERE path = ?1 OR path LIKE ?2",
        rusqlite::params![exact, pattern],
    ) {
        tracing::warn!(
            target: "gm_http",
            "resetPlayer state_files delete failed for uid={}: {}",
            target_id,
            err
        );
    }
    let tables = [
        "DELETE FROM players WHERE player_id = ?1",
        "DELETE FROM player_battlepass WHERE player_id = ?1",
        "DELETE FROM player_activity_claims WHERE player_id = ?1",
        "DELETE FROM player_liveness WHERE player_id = ?1",
        "DELETE FROM player_achievements WHERE player_id = ?1",
        "DELETE FROM player_shop_bought WHERE player_id = ?1",
        "DELETE FROM player_kv WHERE player_id = ?1",
    ];
    for sql in tables {
        let _ = conn.execute(sql, [target_id]);
    }
    if in_tx {
        let _ = conn.execute_batch("COMMIT;");
    }
}

fn resolve_exec_job_flag(action: GmAction, is_admin: bool, parsed_flag: bool) -> bool {
    if action == GmAction::GetState {
        is_admin
    } else {
        parsed_flag
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::kcp_transport::ConnectionHandle;
    use axum::http::HeaderMap;
    use tokio::sync::Notify;

    #[test]
    fn non_admin_get_state_exec_cannot_forge_flag_for_online_players() {
        assert!(!resolve_exec_job_flag(GmAction::GetState, false, true));
        assert!(resolve_exec_job_flag(GmAction::GetState, true, false));
        assert!(resolve_exec_job_flag(GmAction::QuestPick, false, true));

        let tmp = std::env::temp_dir().join(format!("gm_http_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("player/10001")).unwrap();
        fs::write(tmp.join("player/10001/basic_info"), b"dummy").unwrap();
        let fs_root = Arc::new(FileSystem::open(&tmp).unwrap());
        let sm = Arc::new(SessionManager::new());
        sm.attach_fs(Arc::clone(&fs_root));

        let token = rotate_player_sign_token(&tmp, 10001).unwrap();
        assert_eq!(
            lookup_player_sign_token(&tmp, Some(fs_root.as_ref()), 10001).as_deref(),
            Some(token.as_str())
        );

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let channels = ConnectionHandle::open(
                1,
                "127.0.0.1:9999".parse().unwrap(),
                Arc::new(Notify::new()),
            );
            let handle = Arc::new(channels.handle);
            let mut gm_rx = channels.gm_inbox_rx;
            sm.acquire(&handle, 10001).await.unwrap();

            let worker_sm = Arc::clone(&sm);
            let worker_handle = Arc::clone(&handle);
            let worker = tokio::spawn(async move {
                if let Some(job) = gm_rx.recv().await {
                    assert_eq!(job.action, GmAction::GetState);
                    assert!(!job.flag, "non-admin get_state must not set flag=true");
                    job.succeed_and_signal(r#"{"online":true,"online_players":[]}"#.to_string());
                }
                // Wait for kick during reset_player below, then release session cleanly.
                while worker_handle.close_reason() == crate::network::CloseReason::Active {
                    let notified = worker_handle.closed_notify.notified();
                    if worker_handle.close_reason() != crate::network::CloseReason::Active {
                        break;
                    }
                    notified.await;
                }
                worker_sm.release(&worker_handle, 10001);
            });

            let app = AppState {
                assets: Arc::new(Assets::default()),
                session_manager: Arc::clone(&sm),
            };
            let body = serde_json::json!({
                "action": "get_state",
                "role_id": 10001,
                "flag": true,
                "sign": token,
            })
            .to_string();
            let resp = handle_exec(AxumState(app.clone()), HeaderMap::new(), body).await;
            assert_eq!(resp.status(), StatusCode::OK);

            let reset_body = serde_json::json!({
                "action": "reset_player",
                "role_id": 10001,
                "sign": token,
            })
            .to_string();
            let reset_resp = handle_exec(AxumState(app), HeaderMap::new(), reset_body).await;
            assert_eq!(reset_resp.status(), StatusCode::OK);
            worker.await.unwrap();
        });

        assert!(!tmp.join("player/10001").exists());
        assert!(lookup_player_sign_token(&tmp, Some(fs_root.as_ref()), 10001).is_none());
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn gm_en_catalog_and_action_parsers_expose_readable_names() {
        assert_eq!(gm_i18n::weapon_name(21010074, 1, 4), "Autumntrace");
        assert_eq!(gm_i18n::item_name(3, 0, 0), "Astrite");
        assert_eq!(gm_i18n::item_name(10800, 4, 3), "Crystal Solvent");
        assert_eq!(gm_i18n::fetter_name(1), "Freezing Frost");
        assert!(gm_i18n::echo_name(340000010, 60000395, 2).contains("Crownless"));

        for act in [
            "god_mode",
            "one_hit_kill",
            "damage_mult",
            "no_cd",
            "inf_stamina",
            "full_energy",
            "speed_mult",
            "atk_speed",
            "stat_boost",
            "kill_all",
            "refill_energy",
            "calabash_max",
            "unlock_skins",
            "unlock_recipes",
            "give_all_weapons",
            "echo_max_all",
            "gacha_5star",
            "unlock_all_achievements",
            "teleport_tp",
            "teleport_pos",
            "spawn_boss",
        ] {
            assert!(parse_gm_action(act).is_some(), "missing parse for {act}");
        }

        let assets = crate::audit_tests::shared_assets();
        let wep_json = build_catalog_json(&assets, "weapons", "Autumntrace", None);
        assert!(wep_json.contains("\"name\":\"Autumntrace\""));
        assert!(wep_json.contains("21010074"));

        let item_json = build_catalog_json(&assets, "items", "Solvent", None);
        assert!(item_json.contains("\"name\":\"Crystal Solvent\""));

        let son_json = build_catalog_json(&assets, "sonatas", "Freezing Frost", None);
        assert!(son_json.contains("\"id\":1"));

        let boss_json = build_catalog_json(&assets, "bosses", "Fleurdelys", None);
        assert!(boss_json.contains("241000004"));
        assert!(boss_json.contains("2061"));
    }
}
