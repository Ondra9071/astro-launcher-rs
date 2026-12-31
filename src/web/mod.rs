//! The web panel. Off unless WEB_URL is set.

mod auth;

use crate::{
    Paths, Result,
    config::Config,
    control,
    control::{Action, Control, State, lock},
    log,
    rcon::Rcon,
    saves, settings, sys, warn,
};
use axum::{
    Extension, Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Path, Query, Request, State as Ctx},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{
    env, fs,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const PORT: u16 = 8080;
/// A plain HTML form on another site cannot send this header.
const CSRF_HEADER: &str = "x-astro";

pub struct WebConfig {
    base: String,
    admins: Vec<String>,
}

impl WebConfig {
    pub fn from_env() -> Result<Option<Self>> {
        let var = |name| env::var(name).unwrap_or_default().trim().to_owned();
        let base = as_origin(&var("WEB_URL"));
        if base.is_empty() {
            return Ok(None);
        }
        let host = base.strip_prefix("https://").or(base.strip_prefix("http://"));
        if host.is_none_or(|h| h.is_empty() || h.contains(['/', '?', '#', '@', ' '])) {
            return Err(format!("WEB_URL={base} must look like https://panel.example.com").into());
        }
        let mut admins = Vec::new();
        for id in var("WEB_ADMINS").split([',', ' ']).filter(|s| !s.is_empty()) {
            if !auth::is_steam_id(id) {
                return Err(format!("WEB_ADMINS: '{id}' is not a SteamID64 (17 digits)").into());
            }
            admins.push(id.to_owned());
        }
        Ok(Some(Self { base, admins }))
    }
}

/// The address as browsers send it in Origin: lower case, no slash at the end, no default port.
fn as_origin(url: &str) -> String {
    let url = url.trim_end_matches('/').to_ascii_lowercase();
    let port = if url.starts_with("https://") { ":443" } else { ":80" };
    url.strip_suffix(port).unwrap_or(&url).to_owned()
}

type AskSteam = fn(&[(String, String)]) -> std::result::Result<String, String>;

struct App {
    paths: Paths,
    control: Arc<Control>,
    config: WebConfig,
    sessions: auth::Sessions,
    asking_steam: tokio::sync::Mutex<()>,
    /// Last reading: when, CPU time, load.
    cpu: Mutex<(Instant, u64, f64)>,
    ask_steam: AskSteam,
}
type Shared = Arc<App>;

#[derive(Clone)]
struct User(String);

struct Fail(StatusCode, String);

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

fn bad(message: impl Into<String>) -> Fail {
    Fail(StatusCode::BAD_REQUEST, message.into())
}

type Reply = std::result::Result<Json<Value>, Fail>;

pub fn start(config: WebConfig, paths: Paths, control: Arc<Control>) -> Result<()> {
    if config.admins.is_empty() {
        warn!("WEB_ADMINS is empty: sign in to the web panel to see your SteamID, then add it there");
    }
    if config.base.starts_with("http://")
        && !config.base.starts_with("http://localhost")
        && !config.base.starts_with("http://127.")
    {
        warn!("WEB_URL uses http, so anyone on the way can take over the session. Use https");
    }
    let listener = std::net::TcpListener::bind(("0.0.0.0", PORT))?;
    listener.set_nonblocking(true)?;
    log!("web panel: {}", config.base);
    std::thread::Builder::new().name("web".into()).spawn(move || {
        sys::drop_capabilities();
        let app = app(config, paths, control, auth::ask_steam);
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(4).build();
        let result = runtime.and_then(|rt| {
            rt.block_on(async {
                let listener = tokio::net::TcpListener::from_std(listener)?;
                axum::serve(listener, router(app)).await
            })
        });
        if let Err(e) = result {
            warn!("the web panel has stopped: {e}");
        }
    })?;
    Ok(())
}

fn app(config: WebConfig, paths: Paths, control: Arc<Control>, ask_steam: AskSteam) -> Shared {
    Arc::new(App {
        paths,
        control,
        config,
        sessions: Default::default(),
        asking_steam: Default::default(),
        cpu: Mutex::new((Instant::now(), sys::cpu_usec().unwrap_or(0), 0.0)),
        ask_steam,
    })
}

fn router(app: Shared) -> Router {
    let private = Router::new()
        .route("/api/status", get(status))
        .route("/api/log", get(log_lines))
        .route("/api/action", post(action))
        .route("/api/players", get(players))
        .route("/api/kick", post(kick))
        .route("/api/category", post(category))
        .route("/api/command", post(command))
        .route("/api/settings", get(get_settings).post(set_settings))
        .route("/api/files", get(files))
        .route("/api/delete-backup", post(delete_backup))
        .route("/api/logout", post(logout))
        .route("/files/{kind}/{name}", get(download))
        .route_layer(middleware::from_fn_with_state(app.clone(), require_admin));
    Router::new()
        .route("/", get(|| async { Html(include_str!("index.html")) }))
        .route(
            "/app.js",
            get(|| async { ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8")], include_str!("app.js")) }),
        )
        .route(
            "/style.css",
            get(|| async { ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], include_str!("style.css")) }),
        )
        .route("/figtree-latin.woff2", get(|| async { font(include_bytes!("figtree-latin.woff2")) }))
        .route("/figtree-latin-ext.woff2", get(|| async { font(include_bytes!("figtree-latin-ext.woff2")) }))
        .route("/login", get(login))
        .route("/auth", get(finish_login))
        .merge(private)
        .layer(DefaultBodyLimit::max(16 * 1024))
        .layer(middleware::map_response(security_headers))
        .with_state(app)
}

fn font(data: &'static [u8]) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "font/woff2")], data)
}

async fn security_headers(mut response: Response) -> Response {
    for (name, value) in [
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; connect-src 'self'; base-uri 'none'; \
             form-action 'none'; frame-ancestors 'none'",
        ),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::CACHE_CONTROL, "no-store"),
    ] {
        response.headers_mut().insert(name, HeaderValue::from_static(value));
    }
    response
}

/// `__Host-` keeps other subdomains from setting the cookie. Needs https.
fn cookie_name(app: &App, name: &str) -> String {
    if app.config.base.starts_with("https://") { format!("__Host-{name}") } else { name.to_owned() }
}

fn set_cookie(app: &App, name: &str, value: &str, seconds: u32) -> (HeaderName, String) {
    let secure = if app.config.base.starts_with("https://") { "; Secure" } else { "" };
    let name = cookie_name(app, name);
    (header::SET_COOKIE, format!("{name}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={seconds}{secure}"))
}

fn cookie(app: &App, headers: &HeaderMap, name: &str) -> String {
    let name = cookie_name(app, name);
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|c| c.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map_or(String::new(), |(_, v)| v.to_owned())
}

async fn require_admin(Ctx(app): Ctx<Shared>, mut request: Request, next: Next) -> Response {
    let headers = request.headers();
    let Some(id) = app.sessions.user(&cookie(&app, headers, "session")) else {
        return Fail(StatusCode::UNAUTHORIZED, "You are not signed in.".into()).into_response();
    };
    if request.method() != Method::GET {
        let foreign = headers.get(header::ORIGIN).is_some_and(|o| o.as_bytes() != app.config.base.as_bytes());
        if foreign || !headers.contains_key(CSRF_HEADER) {
            return Fail(StatusCode::FORBIDDEN, "The request did not come from the panel.".into()).into_response();
        }
    }
    request.extensions_mut().insert(User(id));
    next.run(request).await
}

async fn login(Ctx(app): Ctx<Shared>) -> std::result::Result<Response, Fail> {
    let state = sys::random_hex(16).map_err(|e| Fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let url = auth::login_url(&app.config.base, &state);
    Ok(([set_cookie(&app, "login", &state, 600)], Redirect::to(&url)).into_response())
}

async fn finish_login(
    Ctx(app): Ctx<Shared>,
    headers: HeaderMap,
    Query(params): Query<Vec<(String, String)>>,
) -> Response {
    let state = cookie(&app, &headers, "login");
    let Ok(_guard) = app.asking_steam.try_lock() else {
        return Redirect::to("/?login=busy").into_response();
    };
    let worker = app.clone();
    let checked = blocking(move || auth::verify(&worker.config.base, &state, &params, worker.ask_steam)).await;
    let forget = set_cookie(&app, "login", "", 0);
    let id = match checked {
        Ok(Ok(id)) => id,
        Ok(Err(e)) => {
            warn!("web panel: login refused: {e}");
            return ([forget], Redirect::to("/?login=failed")).into_response();
        }
        Err(e) => return e.into_response(),
    };
    if !app.config.admins.contains(&id) {
        warn!("web panel: {id} is not in WEB_ADMINS");
        return ([forget], Redirect::to(&format!("/?denied={id}"))).into_response();
    }
    match app.sessions.create(&id) {
        Ok(token) => {
            log!("web panel: {id} signed in");
            let session = set_cookie(&app, "session", &token, 7 * 24 * 3600);
            (axum::response::AppendHeaders([forget, session]), Redirect::to("/")).into_response()
        }
        Err(e) => Fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn logout(Ctx(app): Ctx<Shared>, headers: HeaderMap) -> Response {
    app.sessions.remove(&cookie(&app, &headers, "session"));
    ([set_cookie(&app, "session", "", 0)], Json(json!({}))).into_response()
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> std::result::Result<T, Fail> {
    tokio::task::spawn_blocking(f).await.map_err(|_| Fail(StatusCode::INTERNAL_SERVER_ERROR, "Internal error.".into()))
}

async fn console<T: Send + 'static>(
    app: Shared,
    f: impl FnOnce(&Rcon) -> Result<T> + Send + 'static,
) -> std::result::Result<T, Fail> {
    if app.control.status().0 != State::Running {
        return Err(Fail(StatusCode::CONFLICT, "The server is not running.".into()));
    }
    blocking(move || Rcon::from_ini(&app.paths).and_then(|r| f(&r)).map_err(|e| e.to_string()))
        .await?
        .map_err(|e| Fail(StatusCode::BAD_GATEWAY, format!("The game did not answer: {e}")))
}

fn text<'a>(body: &'a Value, key: &str) -> std::result::Result<&'a str, Fail> {
    body[key].as_str().ok_or_else(|| bad(format!("Missing {key}.")))
}

async fn status(Ctx(app): Ctx<Shared>) -> Reply {
    blocking(move || {
        let (state, seconds, players) = app.control.status();
        let (ram, swap) = sys::memory_mb();
        let cpu = {
            let mut last = lock(&app.cpu);
            let elapsed = last.0.elapsed();
            if elapsed >= Duration::from_secs(2)
                && let Some(now) = sys::cpu_usec()
            {
                let load = now.saturating_sub(last.1) as f64 / elapsed.as_micros() as f64 * 100.0;
                *last = (Instant::now(), now, load);
            }
            last.2
        };
        let ini = crate::ini::Ini::load(&app.paths.settings_ini()).unwrap_or_default();
        let get = |k| ini.get(crate::ini::SETTINGS, k).unwrap_or("").to_owned();
        Json(json!({
            "state": state.name(), "seconds": seconds, "players": players,
            "ram": ram, "swap": swap, "cpu": cpu,
            "name": get("ServerName"), "address": format!("{}:{}", get("PublicIP"), get("Port")),
            "pending": app.paths.pending_settings().exists(),
        }))
    })
    .await
}

async fn log_lines(Query(query): Query<Vec<(String, String)>>) -> Json<Value> {
    let after = query.iter().find(|(k, _)| k == "after").and_then(|(_, v)| v.parse().ok()).unwrap_or(0);
    let (last, lines) = control::log_after(after);
    Json(json!({ "last": last, "lines": lines }))
}

async fn action(Ctx(app): Ctx<Shared>, Extension(User(id)): Extension<User>, Json(body): Json<Value>) -> Reply {
    let name = text(&body, "action")?;
    let action = match name {
        "start" => Action::Start,
        "stop" => Action::Stop,
        "restart" => Action::Restart,
        "update" => Action::Update,
        "backup" => Action::Backup,
        "restore" => Action::Restore(text(&body, "name")?.to_owned()),
        _ => return Err(bad("Unknown action.")),
    };
    app.control.request(action).map_err(|e| Fail(StatusCode::CONFLICT, e.into()))?;
    match body["name"].as_str() {
        Some(file) if name == "restore" => log!("web panel: {id} requested {name} of {}", file.escape_debug()),
        _ => log!("web panel: {id} requested {name}"),
    }
    Ok(Json(json!({})))
}

async fn players(Ctx(app): Ctx<Shared>) -> Reply {
    let players = console(app, |rcon| rcon.players()).await?;
    Ok(Json(
        players
            .iter()
            .map(|p| json!({ "guid": p.guid, "name": p.name, "category": p.category, "online": p.in_game }))
            .collect(),
    ))
}

async fn kick(Ctx(app): Ctx<Shared>, Extension(User(id)): Extension<User>, Json(body): Json<Value>) -> Reply {
    let guid = text(&body, "guid")?.to_owned();
    console(app, move |rcon| {
        let player = rcon
            .players()?
            .into_iter()
            .find(|p| p.guid == guid && p.in_game)
            .ok_or("that player is not in the game")?;
        log!("web panel: {id} kicked {}", player.name);
        rcon.send(&format!("DSKickPlayerGuid {}", player.guid), Duration::from_secs(1))
    })
    .await?;
    Ok(Json(json!({})))
}

async fn category(Ctx(app): Ctx<Shared>, Extension(User(id)): Extension<User>, Json(body): Json<Value>) -> Reply {
    let name = text(&body, "name")?.trim().to_owned();
    let category = text(&body, "category")?.to_owned();
    if name.is_empty() || name.len() > 100 || name.contains(|c: char| c == '"' || c.is_control()) {
        return Err(bad("Invalid name."));
    }
    if !["Admin", "Whitelisted", "Unlisted", "Blacklisted"].contains(&category.as_str()) {
        return Err(bad("Unknown role."));
    }
    let reply = console(app, move |rcon| {
        log!("web panel: {id} set {name} to {category}");
        rcon.send(&format!("DSSetPlayerCategoryForPlayerName \"{name}\" {category}"), Duration::from_secs(2))
    })
    .await?;
    Ok(Json(json!({ "reply": reply })))
}

async fn command(Ctx(app): Ctx<Shared>, Extension(User(id)): Extension<User>, Json(body): Json<Value>) -> Reply {
    let line = text(&body, "command")?.trim().to_owned();
    if !line.starts_with("DS") || line.len() > 300 || line.contains(char::is_control) {
        return Err(bad("Game commands start with DS and fit on one line."));
    }
    let reply = console(app, move |rcon| {
        log!("web panel: {id} sent {line}");
        rcon.send(&line, Duration::from_secs(5))
    })
    .await?;
    Ok(Json(json!({ "reply": reply })))
}

async fn get_settings(Ctx(app): Ctx<Shared>) -> Reply {
    blocking(move || settings::list(&app.paths).map_err(|e| e.to_string()))
        .await?
        .map(Json)
        .map_err(|e| Fail(StatusCode::INTERNAL_SERVER_ERROR, e))
}

async fn set_settings(Ctx(app): Ctx<Shared>, Extension(User(id)): Extension<User>, Json(body): Json<Value>) -> Reply {
    let changes = body.as_object().ok_or_else(|| bad("Invalid request."))?.clone();
    let keys = changes.keys().cloned().collect::<Vec<_>>().join(", ");
    blocking(move || {
        settings::change(&app.paths, &changes)?;
        app.control.set_config(Config::load(&app.paths).map_err(|e| e.to_string())?);
        Ok(())
    })
    .await?
    .map_err(|e: String| bad(e))?;
    log!("web panel: {id} changed {keys}");
    Ok(Json(json!({})))
}

async fn files(Ctx(app): Ctx<Shared>) -> Reply {
    blocking(move || {
        let list = |kind: &str| -> Vec<Value> {
            saves::listing(&app.paths, kind)
                .into_iter()
                .map(|(name, size)| json!({ "name": name, "world": saves::world(&name), "size": size }))
                .collect()
        };
        let Config { backup_minutes, keep, .. } = app.control.config();
        Json(json!({
            "saves": list("saves"), "backups": list("backups"),
            "minutes": backup_minutes, "hours": keep.hours, "days": keep.days, "weeks": keep.weeks,
        }))
    })
    .await
}

async fn delete_backup(Ctx(app): Ctx<Shared>, Extension(User(id)): Extension<User>, Json(body): Json<Value>) -> Reply {
    let name = text(&body, "name")?.to_owned();
    blocking(move || {
        saves::delete_backup(&app.paths, &name).map_err(|e| e.to_string())?;
        log!("web panel: {id} deleted the backup {name}");
        Ok(())
    })
    .await?
    .map_err(|e: String| Fail(StatusCode::NOT_FOUND, e))?;
    Ok(Json(json!({})))
}

async fn download(
    Ctx(app): Ctx<Shared>,
    Path((kind, name)): Path<(String, String)>,
) -> std::result::Result<Response, Fail> {
    let missing = || Fail(StatusCode::NOT_FOUND, "The file no longer exists.".into());
    let (data, name) = blocking(move || {
        let (name, _) = saves::listing(&app.paths, &kind).into_iter().find(|(n, _)| *n == name)?;
        let dir = if kind == "saves" { app.paths.saves() } else { app.paths.backups() };
        Some((fs::read(dir.join(&name)).ok()?, name))
    })
    .await?
    .ok_or_else(missing)?;
    let disposition = format!("attachment; filename*=UTF-8''{}", auth::encode(&name));
    Ok((
        [(header::CONTENT_TYPE, "application/octet-stream".to_owned()), (header::CONTENT_DISPOSITION, disposition)],
        Body::from(data),
    )
        .into_response())
}

#[cfg(test)]
mod tests;
