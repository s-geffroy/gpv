//! `gpv-server`: the HTTP/JSON service of GP-V (slice S3.9; AAPI03,
//! AAPI04, AAPI05, DK03, DK04). One server per base (FIN15). It calls the
//! same host layer as the C ABI and the Python binding (`gpv::host`).
//! `docs/HTTP.md` is the contract; `openapi.json` its machine form.
//!
//! Security, fail closed:
//! - every route but `health`, `ready`, `version` and `openapi.json`
//!   needs a bearer token of the right scope (read < import < admin),
//!   read from files (Docker secrets); without tokens, they all answer 401;
//! - the `Host` header must be allowed (DNS rebinding); a request
//!   carrying an `Origin` that is not allowed is refused, whatever its
//!   method (cross-origin writes, simple requests included);
//! - the token is checked before the body is read (an anonymous client
//!   never makes the server buffer a body); connections are capped and
//!   must send their headers in time; at most two import bodies are
//!   received at once (imports are serialized by the single writer);
//! - bodies are bounded, engine calls are bounded in number and queue,
//!   queries in time; no path of the server's disk is taken from a
//!   request (backups go to a fixed directory under a validated name).
//!
//! Logs: one line per request (method, route, status, duration), on
//! stdout, without query text, body, token or name.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path as UrlPath, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use gpv::host::{self, Fail, Handle, code};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Semaphore;

/// Version of the HTTP contract, independent of the software (AAPI07).
const API_VERSION: &str = "1.2.0";
const OPENAPI: &str = include_str!("../openapi.json");

// ---------------------------------------------------------------------
// Configuration

struct Config {
    base: PathBuf,
    listen: SocketAddr,
    create: bool,
    write: bool,
    backup_dir: PathBuf,
    token_dir: PathBuf,
    allowed_hosts: Vec<String>,
    allowed_origins: Vec<String>,
    max_query_bytes: usize,
    max_import_bytes: usize,
    /// Largest export held in memory (`GPV_MAX_EXPORT_BYTES`).
    max_export_bytes: usize,
    /// Batch of an HTTP import, in MiB (`GPV_IMPORT_BATCH_MIB`): the
    /// import's memory is about twice this.
    import_batch_mib: usize,
    query_timeout: Duration,
    max_inflight: usize,
    max_queue: usize,
    shutdown_timeout: Duration,
    max_connections: usize,
    header_timeout: Duration,
    /// `--local`: loopback only, read-only, reads without a token (the
    /// interface of a player on their own machine).
    local: bool,
}

/// Hosts accepted by default: the service name and the loopback only.
/// A deployment adds its own names.
const DEFAULT_HOSTS: &str = "gpv,localhost,127.0.0.1";

fn env(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

fn env_num<T: std::str::FromStr>(name: &str, default: T) -> Result<T, String> {
    match std::env::var(name) {
        Ok(v) => v
            .trim()
            .parse()
            .map_err(|_| format!("{name}: not a number")),
        Err(_) => Ok(default),
    }
}

fn list(s: &str) -> Vec<String> {
    s.split(',')
        .map(|x| x.trim().to_ascii_lowercase())
        .filter(|x| !x.is_empty())
        .collect()
}

impl Config {
    fn from_env() -> Result<Self, String> {
        Ok(Self {
            base: env("GPV_BASE", "/base").into(),
            listen: env("GPV_LISTEN", "0.0.0.0:8787")
                .parse()
                .map_err(|_| "GPV_LISTEN: address:port expected")?,
            create: env("GPV_CREATE", "1") == "1",
            write: env("GPV_WRITE", "1") == "1",
            backup_dir: env("GPV_BACKUP_DIR", "/backups").into(),
            token_dir: env("GPV_TOKEN_DIR", "/run/secrets").into(),
            allowed_hosts: list(&env("GPV_ALLOWED_HOSTS", DEFAULT_HOSTS)),
            allowed_origins: list(&env("GPV_ALLOWED_ORIGINS", "")),
            max_query_bytes: env_num("GPV_MAX_QUERY_BYTES", 64 << 10)?,
            max_import_bytes: env_num("GPV_MAX_IMPORT_BYTES", 64 << 20)?,
            max_export_bytes: env_num("GPV_MAX_EXPORT_BYTES", 256 << 20)?,
            import_batch_mib: env_num("GPV_IMPORT_BATCH_MIB", 256)?,
            query_timeout: Duration::from_secs(env_num("GPV_QUERY_TIMEOUT_S", 120)?),
            max_inflight: env_num("GPV_MAX_INFLIGHT", 4)?,
            max_queue: env_num("GPV_MAX_QUEUE", 32)?,
            shutdown_timeout: Duration::from_secs(env_num("GPV_SHUTDOWN_TIMEOUT_S", 20)?),
            max_connections: env_num("GPV_MAX_CONNECTIONS", 256)?,
            header_timeout: Duration::from_secs(env_num("GPV_HEADER_TIMEOUT_S", 10)?),
            local: false,
        })
    }

    /// `gpv-server --local DIR [--port N]`: the base DIR, read-only, on
    /// 127.0.0.1 only; reads need no token, nothing else is allowed (no
    /// token is read). The other settings keep their defaults.
    fn local(args: &[String]) -> Result<Self, String> {
        let usage = "usage: gpv-server --local BASE-DIR [--port N]";
        let (dir, port) = match args {
            [dir] => (dir, 8787),
            [dir, flag, port] if flag == "--port" => (
                dir,
                port.parse::<u16>()
                    .map_err(|_| format!("--port: {port}: 1 to 65535"))?,
            ),
            _ => return Err(usage.into()),
        };
        let mut cfg = Self::from_env()?;
        cfg.base = dir.into();
        cfg.create = false;
        cfg.write = false;
        cfg.listen = SocketAddr::from(([127, 0, 0, 1], port));
        cfg.allowed_hosts = vec!["127.0.0.1".into(), "localhost".into()];
        cfg.allowed_origins = vec![
            format!("http://127.0.0.1:{port}"),
            format!("http://localhost:{port}"),
        ];
        cfg.backup_dir = cfg.base.clone();
        cfg.local = true;
        Ok(cfg)
    }
}

// ---------------------------------------------------------------------
// State, scopes, errors

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Scope {
    Read,
    Import,
    Admin,
}

impl Scope {
    const fn name(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Import => "import",
            Self::Admin => "admin",
        }
    }
}

struct AppState {
    cfg: Config,
    handle: Handle,
    tokens: Vec<Token>,
    engine: Arc<Semaphore>,
    waiting: AtomicUsize,
    draining: AtomicBool,
    /// Import bodies being received or imported: imports wait for the
    /// single writer anyway, so more would only hold memory.
    uploads: Arc<Semaphore>,
    /// Exports running: one at a time, each held in memory up to
    /// `max_export_bytes` (review 2026-12-10, SEC-S2).
    exports: Arc<Semaphore>,
}

/// Import bodies received at once (one importing, one waiting).
const IMPORT_UPLOADS: usize = 2;

/// Scope a route needs, `None` for the open ones. Checked by `guard`
/// before the handler reads the body; the handlers check it again.
fn route_scope(route: &str) -> Option<Scope> {
    match route {
        // "-": no route matched; the fallback answers 404 without a body.
        "/" | "/v1/health" | "/v1/ready" | "/v1/version" | "/v1/openapi.json" | "/v1/language"
        | "/ui" | "/ui/app.js" | "/ui/app.css" | "-" => None,
        "/v1/import" => Some(Scope::Import),
        r if r.starts_with("/v1/admin/") || r == "/v1/curate" => Some(Scope::Admin),
        // Every other route, and any route added later, at least `read`.
        _ => Some(Scope::Read),
    }
}

type Shared = Arc<AppState>;

struct ApiError {
    status: StatusCode,
    code: &'static str,
    engine: Option<i32>,
    message: String,
}

impl ApiError {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            engine: None,
            message: message.into(),
        }
    }
}

impl From<Fail> for ApiError {
    fn from(f: Fail) -> Self {
        let (status, name) = match f.code {
            code::SYNTAX => (StatusCode::BAD_REQUEST, "syntax"),
            code::CURSOR => (StatusCode::BAD_REQUEST, "cursor"),
            code::INVALID | code::NULL | code::UTF8 => (StatusCode::BAD_REQUEST, "invalid"),
            code::NOT_FOUND => (StatusCode::NOT_FOUND, "not_found"),
            code::LOCKED => (StatusCode::CONFLICT, "locked"),
            code::STALE => (StatusCode::CONFLICT, "stale"),
            code::CONFLICT => (StatusCode::CONFLICT, "conflict"),
            code::BUDGET => (StatusCode::UNPROCESSABLE_ENTITY, "budget"),
            code::CANCELLED => (StatusCode::GATEWAY_TIMEOUT, "timeout"),
            code::DISK_FULL => (StatusCode::INSUFFICIENT_STORAGE, "disk_full"),
            code::INTEGRITY => (StatusCode::INTERNAL_SERVER_ERROR, "integrity"),
            code::CORRUPT => (StatusCode::INTERNAL_SERVER_ERROR, "corrupt"),
            code::VERSION => (StatusCode::INTERNAL_SERVER_ERROR, "format_version"),
            code::OVERFLOW => (StatusCode::INTERNAL_SERVER_ERROR, "overflow"),
            code::IO => (StatusCode::INTERNAL_SERVER_ERROR, "io"),
            _ => (StatusCode::INTERNAL_SERVER_ERROR, "internal"),
        };
        Self {
            status,
            code: name,
            engine: Some(f.code),
            message: f.message,
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        // The cause of a failure of the server goes to its log, never to
        // the client: it may name internal paths, and /v1/ready needs no
        // token (review 2026-12-10, SEC-S5, DATA-10).
        let message = if self.engine.is_some()
            && matches!(
                self.status,
                StatusCode::INTERNAL_SERVER_ERROR | StatusCode::INSUFFICIENT_STORAGE
            ) {
            log(&format!("error {}: {}", self.code, self.message));
            format!("{}: the cause is in the server's log", self.code)
        } else {
            self.message
        };
        let mut error = serde_json::Map::new();
        error.insert("code".into(), self.code.into());
        error.insert("message".into(), message.into());
        if let Some(c) = self.engine {
            error.insert("engine_status".into(), c.into());
        }
        let body = json!({ "error": error });
        let mut r = (self.status, axum::Json(body)).into_response();
        if self.status == StatusCode::UNAUTHORIZED {
            r.headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        if self.status == StatusCode::SERVICE_UNAVAILABLE {
            r.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
        }
        r
    }
}

type ApiResult = Result<Response, ApiError>;

fn json_ok(v: Value) -> ApiResult {
    Ok(axum::Json(host::stringify_ints(v)).into_response())
}

/// Constant-time comparison of two byte strings of any lengths.
fn same(a: &[u8], b: &[u8]) -> bool {
    let mut diff = u8::from(a.len() != b.len());
    for (i, x) in a.iter().enumerate() {
        diff |= x ^ b.get(i).copied().unwrap_or(0);
    }
    diff == 0
}

/// Checks the bearer token for `need`; on success, the name of the
/// token (`read`, `read:NAME`…) for the log, `None` in local mode.
fn authorize(st: &AppState, headers: &HeaderMap, need: Scope) -> Result<Option<String>, ApiError> {
    // Local mode: the machine's own user reads; nothing else is open.
    if st.cfg.local && need == Scope::Read {
        return Ok(None);
    }
    let unauthorized = || {
        ApiError::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "bearer token required",
        )
    };
    let given = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        // The scheme's case does not matter (RFC 9110, 11.1).
        .and_then(|v| v.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, t)| t)
        .ok_or_else(unauthorized)?
        .trim()
        .as_bytes();
    // Every token is compared, so that the time does not tell which one
    // matched; tokens are distinct (`read_tokens`), at most one matches.
    let mut found: Option<&Token> = None;
    for t in &st.tokens {
        if same(&t.secret, given) {
            found = Some(t);
        }
    }
    let t = found.ok_or_else(unauthorized)?;
    if t.scope < need {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            format!("scope {} required", need.name()),
        ));
    }
    Ok(Some(t.name.clone()))
}

/// A bearer token: its scope, its secret, and the name the log gives it
/// (`read` for `api_read_token`, `read:NAME` for `api_read_token_NAME`).
struct Token {
    scope: Scope,
    secret: Vec<u8>,
    name: String,
}

/// Name of a personal token file: 1 to 32 characters among a-z, 0-9
/// and `-` (it is written in the log).
fn token_suffix_ok(s: &str) -> bool {
    (1..=32).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Tokens of `dir`: `api_SCOPE_token`, and personal ones,
/// `api_SCOPE_token_NAME` (one per tester, withdrawn alone).
fn read_tokens(dir: &Path) -> Vec<Token> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| Some(e.ok()?.file_name().to_string_lossy().into_owned()))
        .collect();
    names.sort();
    let mut out: Vec<Token> = Vec::new();
    for scope in [Scope::Read, Scope::Import, Scope::Admin] {
        let main = format!("api_{}_token", scope.name());
        let prefix = format!("{main}_");
        let mut files = vec![(main.clone(), scope.name().to_string())];
        for n in &names {
            if let Some(suffix) = n.strip_prefix(&prefix) {
                if token_suffix_ok(suffix) {
                    files.push((n.clone(), format!("{}:{suffix}", scope.name())));
                } else {
                    log(&format!(
                        "token file {n}: name not allowed (a-z, 0-9, -), ignored"
                    ));
                }
            }
        }
        for (file, name) in files {
            match std::fs::read_to_string(dir.join(&file)) {
                // One token in two places would give its holder the higher
                // scope, or hide who used it: only the first is kept
                // (review 2026-12-10, SEC2-7).
                Ok(t) if out.iter().any(|o| same(&o.secret, t.trim().as_bytes())) => {
                    log(&format!("token {name}: same as another, ignored"));
                }
                Ok(t) if t.trim().len() >= 32 => out.push(Token {
                    scope,
                    secret: t.trim().as_bytes().to_vec(),
                    name,
                }),
                Ok(_) => log(&format!(
                    "token {name}: shorter than 32 characters, ignored"
                )),
                Err(_) if file == main => log(&format!("token {name}: not configured")),
                Err(e) => log(&format!("token {name}: {e}, ignored")),
            }
        }
    }
    out
}

fn log(line: &str) {
    println!("{} {line}", timestamp());
}

fn timestamp() -> String {
    let s = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    // UTC, without a date library: days since 1970 → civil date.
    let (days, rem) = (s / 86_400, s % 86_400);
    let z = days.saturating_add(719_468);
    let era = z / 146_097;
    let doe = z.saturating_sub(era.saturating_mul(146_097));
    let yoe = doe
        .saturating_sub(doe / 1460)
        .saturating_add(doe / 36_524)
        .saturating_sub(doe / 146_096)
        / 365;
    let doy = doe.saturating_sub(
        yoe.saturating_mul(365)
            .saturating_add(yoe / 4)
            .saturating_sub(yoe / 100),
    );
    let mp = doy.saturating_mul(5).saturating_add(2) / 153;
    let d = doy
        .saturating_sub(mp.saturating_mul(153).saturating_add(2) / 5)
        .saturating_add(1);
    let m = if mp < 10 {
        mp.saturating_add(3)
    } else {
        mp.saturating_sub(9)
    };
    let y = yoe
        .saturating_add(era.saturating_mul(400))
        .saturating_add(u64::from(m <= 2));
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

// ---------------------------------------------------------------------
// Engine calls: bounded in number, queue and (for queries) time

struct CancelOnDrop(Arc<AtomicBool>, bool);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        // The request was dropped (client gone) before the engine ended.
        if self.1 {
            self.0.store(true, Ordering::Relaxed);
        }
    }
}

/// Counts a request in the queue for as long as it lives: dropped with
/// the request too (client gone while waiting), so the count never leaks
/// (review 2026-12-10, CODE-C1).
struct Waiting<'a>(&'a AtomicUsize);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A slot of the engine, after at most `max_queue` others; `None` if the
/// queue is full or the semaphore closed.
async fn queued(
    waiting: &AtomicUsize,
    max_queue: usize,
    engine: &Arc<Semaphore>,
) -> Option<tokio::sync::OwnedSemaphorePermit> {
    let full = waiting.fetch_add(1, Ordering::SeqCst) >= max_queue;
    let place = Waiting(waiting);
    if full {
        return None;
    }
    let permit = Arc::clone(engine).acquire_owned().await.ok();
    drop(place);
    permit
}

async fn engine<T: Send + 'static>(
    st: &Shared,
    timeout: Option<Duration>,
    f: impl FnOnce(&AppState, Arc<AtomicBool>) -> Result<T, Fail> + Send + 'static,
) -> Result<T, ApiError> {
    let overloaded = || {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "overloaded",
            "too many requests in progress",
        )
    };
    // Nobody waits for a slot longer than a query may run (review
    // 2026-12-10, CODE-C4). Once started, an administration call has no
    // time limit: it ends, or the server stops.
    let queue = queued(&st.waiting, st.cfg.max_queue, &st.engine);
    let permit = tokio::time::timeout(st.cfg.query_timeout, queue)
        .await
        .ok()
        .flatten()
        .ok_or_else(overloaded)?;
    let flag = Arc::new(AtomicBool::new(false));
    let mut guard = CancelOnDrop(Arc::clone(&flag), true);
    let st2 = Arc::clone(st);
    let flag2 = Arc::clone(&flag);
    let task = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        f(&st2, flag2)
    });
    let joined = match timeout {
        Some(t) => match tokio::time::timeout(t, task).await {
            Ok(j) => j,
            Err(_) => {
                flag.store(true, Ordering::Relaxed);
                guard.1 = false;
                return Err(ApiError::new(
                    StatusCode::GATEWAY_TIMEOUT,
                    "timeout",
                    format!("query stopped after {} s", t.as_secs()),
                ));
            }
        },
        None => task.await,
    };
    guard.1 = false;
    joined
        .map_err(|_| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "engine task failed",
            )
        })?
        .map_err(ApiError::from)
}

fn writable(st: &AppState) -> Result<(), ApiError> {
    if st.draining.load(Ordering::SeqCst) {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "shutting_down",
            "the server is stopping",
        ));
    }
    if !st.cfg.write {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "read_only",
            "this server is read-only",
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------
// Routes

async fn health() -> ApiResult {
    Ok(axum::Json(json!({"status": "ok"})).into_response())
}

async fn ready(State(st): State<Shared>) -> ApiResult {
    if st.draining.load(Ordering::SeqCst) {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "shutting_down",
            "the server is stopping",
        ));
    }
    // Never waits on the base lock: a long write is busy, not unready.
    st.handle.ready()?;
    Ok(axum::Json(json!({"ready": true})).into_response())
}

async fn version(State(st): State<Shared>) -> ApiResult {
    let mut scopes: Vec<&str> = st.tokens.iter().map(|t| t.scope.name()).collect();
    scopes.dedup();
    Ok(axum::Json(json!({
        "api": API_VERSION,
        "library": env!("CARGO_PKG_VERSION"),
        "abi": gpv::gpv_abi_version(),
        "format": gpv::gpv_format_version(),
        "writer": st.cfg.write,
        // Every operation the API offers (review 2026-12-10, API-7).
        "capabilities": [
            "query", "certificate", "cancel", "game", "stats", "export", "import", "curate",
            "verify", "backup", "compact", "collect", "reindex", "aggregate", "language",
            "content",
        ],
        "int64_fields": host::INT64_KEYS,
        "limits": {
            "query_bytes": st.cfg.max_query_bytes,
            "import_bytes": st.cfg.max_import_bytes,
            "export_bytes": st.cfg.max_export_bytes,
            "query_timeout_s": st.cfg.query_timeout.as_secs(),
        },
        "auth": {"scheme": "bearer", "scopes_configured": scopes},
    }))
    .into_response())
}

/// The interface for players (`/ui`): three static files built into the
/// binary. They hold no data; the page calls the API like any client, and
/// asks for a read token when the server is not in local mode.
const UI_HTML: &str = include_str!("../ui/index.html");
const UI_JS: &str = include_str!("../ui/app.js");
const UI_CSS: &str = include_str!("../ui/app.css");

fn ui_file(kind: &'static str, body: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, kind),
            // Nothing from elsewhere: no script, style, image or connection
            // outside this server, and no framing.
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
                 connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        body,
    )
        .into_response()
}

async fn ui_html() -> Response {
    ui_file("text/html; charset=utf-8", UI_HTML)
}

async fn ui_js() -> Response {
    ui_file("text/javascript; charset=utf-8", UI_JS)
}

async fn ui_css() -> Response {
    ui_file("text/css; charset=utf-8", UI_CSS)
}

async fn openapi() -> Response {
    ([(header::CONTENT_TYPE, "application/json")], OPENAPI).into_response()
}

/// The door of the API: who knows only the address finds here every
/// operation, the token it needs, and where to start. The operations are
/// those of the contract, so the list cannot drift from it.
async fn index(State(st): State<Shared>) -> ApiResult {
    static OPERATIONS: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    let operations = OPERATIONS.get_or_init(operations);
    Ok(axum::Json(json!({
        "service": "GP-V",
        "description": "Chess game database engine: games, positions, moves and openings, \
                        queried with VQL.",
        "api": API_VERSION,
        "library": env!("CARGO_PKG_VERSION"),
        "writer": st.cfg.write,
        "auth": {
            "scheme": "bearer",
            "header": "Authorization: Bearer TOKEN",
            "scopes": "read < import < admin: a token opens its scope and the lower ones; \
                       a null scope needs no token",
        },
        "start_here": [
            {"method": "GET", "path": "/v1/language",
             "why": "the query language: rules, conditions, examples, grammar"},
            {"method": "GET", "path": "/v1/content",
             "why": "what this base holds: games, dates, and the data its games give"},
            {"method": "POST", "path": "/v1/query",
             "why": "ask", "body": {"query": "count games where result = 1-0"}},
        ],
        "operations": operations,
        "contract": "/v1/openapi.json",
    }))
    .into_response())
}

/// Operations of the contract, with the scope the server asks for each.
fn operations() -> Value {
    let contract: Value = serde_json::from_str(OPENAPI).unwrap_or_default();
    let mut out = Vec::new();
    for (path, methods) in contract
        .get("paths")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        for (method, op) in methods.as_object().into_iter().flatten() {
            out.push(json!({
                "method": method.to_ascii_uppercase(),
                "path": path,
                "id": op.get("operationId"),
                "does": op.get("summary"),
                "scope": route_scope(path).map(Scope::name),
            }));
        }
    }
    Value::Array(out)
}

async fn language() -> ApiResult {
    static LANGUAGE: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    Ok(axum::Json(LANGUAGE.get_or_init(host::language)).into_response())
}

async fn content(State(st): State<Shared>, headers: HeaderMap) -> ApiResult {
    authorize(&st, &headers, Scope::Read)?;
    json_ok(engine(&st, None, |s, _| s.handle.content()).await?)
}

async fn stats(State(st): State<Shared>, headers: HeaderMap) -> ApiResult {
    authorize(&st, &headers, Scope::Read)?;
    json_ok(engine(&st, None, |s, _| s.handle.stat()).await?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExploreBody {
    /// The position (FEN; four fields are enough).
    fen: String,
    /// Reference games: only those that played this move (SAN).
    #[serde(rename = "move")]
    games_move: Option<String>,
    /// Reference games: page size (default 20, at most 500).
    limit: Option<u32>,
    /// Reference games: rows skipped.
    offset: Option<Value>,
}

async fn explore(State(st): State<Shared>, headers: HeaderMap, body: Bytes) -> ApiResult {
    authorize(&st, &headers, Scope::Read)?;
    let b: ExploreBody = serde_json::from_slice(&body)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, "invalid", format!("body: {e}")))?;
    let options = json!({
        "games_move": b.games_move,
        "games_limit": b.limit,
        "games_offset": u64_of(b.offset.as_ref(), "offset")?.unwrap_or(0),
    })
    .to_string();
    let fen = b.fen;
    let timeout = st.cfg.query_timeout;
    json_ok(
        engine(&st, Some(timeout), move |s, _| {
            s.handle.explore(&fen, Some(&options))
        })
        .await?,
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QueryBody {
    /// VQL text.
    query: Option<String>,
    /// GP-V-IR, instead of `query`.
    ir: Option<Value>,
    after: Option<String>,
    #[serde(default)]
    reference: bool,
    budget: Option<Value>,
    #[serde(default)]
    partial: bool,
    #[serde(default)]
    certify: bool,
    /// `none`, `sample` (default) or `full` (K22).
    verify: Option<String>,
    seed: Option<Value>,
    #[serde(default)]
    unknown: bool,
}

/// An integer sent as a JSON number or a decimal string (A04).
fn u64_of(v: Option<&Value>, what: &str) -> Result<Option<u64>, ApiError> {
    let bad = || {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid",
            format!("{what}: unsigned integer or decimal string"),
        )
    };
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n.as_u64().map(Some).ok_or_else(bad),
        Some(Value::String(s)) => s.parse().map(Some).map_err(|_| bad()),
        Some(_) => Err(bad()),
    }
}

async fn query(State(st): State<Shared>, headers: HeaderMap, body: Bytes) -> ApiResult {
    authorize(&st, &headers, Scope::Read)?;
    let b: QueryBody = serde_json::from_slice(&body)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, "invalid", format!("body: {e}")))?;
    let (text, ir) = match (b.query, b.ir) {
        (Some(q), None) => (q, false),
        (None, Some(ir)) => (ir.to_string(), true),
        _ => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid",
                "give exactly one of `query` (VQL) and `ir`",
            ));
        }
    };
    let mut options = serde_json::Map::new();
    options.insert("ir".into(), ir.into());
    options.insert("reference".into(), b.reference.into());
    options.insert("partial".into(), b.partial.into());
    options.insert("certify".into(), b.certify.into());
    if let Some(v) = b.verify {
        options.insert("verify".into(), v.into());
    }
    options.insert("unknown".into(), b.unknown.into());
    if let Some(a) = b.after {
        options.insert("after".into(), a.into());
    }
    if let Some(n) = u64_of(b.budget.as_ref(), "budget")? {
        options.insert("budget".into(), n.into());
    }
    if let Some(n) = u64_of(b.seed.as_ref(), "seed")? {
        options.insert("seed".into(), n.into());
    }
    let options = Value::Object(options);
    let options = options.to_string();
    let timeout = st.cfg.query_timeout;
    let page = engine(&st, Some(timeout), move |s, flag| {
        s.handle.query(&text, Some(&options), Some(flag))
    })
    .await?;
    let page: Value = serde_json::from_str(&page)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string()))?;
    json_ok(page)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportBody {
    /// VQL `games` query; every active game if absent.
    query: Option<String>,
    /// `games` or `moves`.
    table: String,
    /// `parquet` (default) or `arrow` (IPC stream).
    format: Option<String>,
}

/// Games or moves of a `games` query as Parquet or an Arrow IPC stream
/// (K29). Built in memory, one at a time, stopped at the query timeout
/// and at `GPV_MAX_EXPORT_BYTES` (422 `too_large`); large exports belong
/// to the command line or Python.
async fn export(State(st): State<Shared>, headers: HeaderMap, body: Bytes) -> ApiResult {
    authorize(&st, &headers, Scope::Read)?;
    let b: ExportBody = serde_json::from_slice(&body)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, "invalid", format!("body: {e}")))?;
    let table = gpv_export::Table::parse(&b.table)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, "invalid", e.0))?;
    let parquet = match b.format.as_deref() {
        None | Some("parquet") => true,
        Some("arrow") => false,
        Some(other) => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid",
                format!("format `{other}`: parquet or arrow"),
            ));
        }
    };
    let query = b.query.unwrap_or_else(|| "games".into());
    let timeout = st.cfg.query_timeout;
    let limit = Some(st.cfg.max_export_bytes);
    // Held by the work itself, which may outlive a timed-out request
    // until it sees its flag.
    let permit = Arc::clone(&st.exports).try_acquire_owned().map_err(|_| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "overloaded",
            "an export is already running",
        )
    })?;
    let bytes = engine(&st, Some(timeout), move |s, flag| {
        let _permit = permit;
        let made = s.handle.with_base(|base| {
            if parquet {
                gpv_export::parquet_bytes(base, &query, table, Some(&flag), limit)
            } else {
                gpv_export::arrow_stream(base, &query, table, Some(&flag), limit)
            }
        })?;
        match made {
            Ok((bytes, _)) => Ok(Ok(bytes)),
            Err(e) if e.1 == gpv_export::Kind::TooLarge => Ok(Err(e.0)),
            Err(e) => {
                let c = match e.1 {
                    gpv_export::Kind::Invalid => code::INVALID,
                    gpv_export::Kind::Cancelled => code::CANCELLED,
                    gpv_export::Kind::Internal | gpv_export::Kind::TooLarge => code::IO,
                };
                Err(Fail::new(c, e.0))
            }
        }
    })
    .await?
    .map_err(|m| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "too_large", m))?;
    let kind = if parquet {
        "application/vnd.apache.parquet"
    } else {
        "application/vnd.apache.arrow.stream"
    };
    Ok(([(header::CONTENT_TYPE, kind)], bytes).into_response())
}

async fn game(
    State(st): State<Shared>,
    headers: HeaderMap,
    UrlPath(id): UrlPath<String>,
) -> ApiResult {
    authorize(&st, &headers, Scope::Read)?;
    let version: u64 = id.parse().map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid",
            "version: decimal integer",
        )
    })?;
    let bytes = engine(&st, None, move |s, _| s.handle.game(version)).await?;
    Ok(([(header::CONTENT_TYPE, "application/x-chess-pgn")], bytes).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportParams {
    origin: Option<String>,
    #[serde(default)]
    partial: bool,
    #[serde(default)]
    keep_prefix: bool,
}

async fn import(
    State(st): State<Shared>,
    headers: HeaderMap,
    Query(p): Query<ImportParams>,
    body: Bytes,
) -> ApiResult {
    authorize(&st, &headers, Scope::Import)?;
    writable(&st)?;
    let options = json!({
        "origin": p.origin.unwrap_or_else(|| "http".into()),
        "partial": p.partial, "keep_prefix": p.keep_prefix,
        // The engine's default (1 GiB) would not fit the container
        // (review 2026-12-10, PERF-1/2).
        "batch_mib": st.cfg.import_batch_mib.max(1),
    })
    .to_string();
    json_ok(
        engine(&st, None, move |s, _| {
            s.handle.import(&body, Some(&options))
        })
        .await?,
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CurateBody {
    expected: Value,
    op: Value,
    author: String,
    #[serde(default)]
    reason: String,
}

async fn curate(State(st): State<Shared>, headers: HeaderMap, body: Bytes) -> ApiResult {
    authorize(&st, &headers, Scope::Admin)?;
    writable(&st)?;
    let b: CurateBody = serde_json::from_slice(&body)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, "invalid", format!("body: {e}")))?;
    let expected = u64_of(Some(&b.expected), "expected")?.ok_or_else(|| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid",
            "expected: generation required",
        )
    })?;
    let op = b.op.to_string();
    json_ok(
        engine(&st, None, move |s, _| {
            s.handle.curate(expected, &op, &b.author, &b.reason)
        })
        .await?,
    )
}

async fn verify(State(st): State<Shared>, headers: HeaderMap) -> ApiResult {
    authorize(&st, &headers, Scope::Admin)?;
    json_ok(engine(&st, None, |s, _| s.handle.verify()).await?)
}

/// Builds the missing indexes (S4: plies). Reads wait while it runs.
async fn reindex(State(st): State<Shared>, headers: HeaderMap) -> ApiResult {
    authorize(&st, &headers, Scope::Admin)?;
    writable(&st)?;
    json_ok(engine(&st, None, |s, _| s.handle.reindex()).await?)
}

/// Builds the pre-aggregated totals of the counts (S4). Reads wait.
async fn aggregate(State(st): State<Shared>, headers: HeaderMap) -> ApiResult {
    authorize(&st, &headers, Scope::Admin)?;
    writable(&st)?;
    json_ok(engine(&st, None, |s, _| s.handle.aggregate()).await?)
}

/// Full compaction (FIN04): when many imports left many segments, every
/// lookup consults each of them. Reads wait while it runs.
async fn compact(State(st): State<Shared>, headers: HeaderMap) -> ApiResult {
    authorize(&st, &headers, Scope::Admin)?;
    writable(&st)?;
    json_ok(engine(&st, None, |s, _| s.handle.compact()).await?)
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct CollectBody {
    /// Generations retained, the current one included (default 2).
    keep: Option<u64>,
    /// Remove the files; without it, only report them.
    #[serde(default)]
    confirm: bool,
}

/// Collection of unreferenced files (T04, FIN10), after a compaction for
/// instance. Reports by default; removes only with `"confirm": true`.
async fn collect(State(st): State<Shared>, headers: HeaderMap, body: Bytes) -> ApiResult {
    authorize(&st, &headers, Scope::Admin)?;
    writable(&st)?;
    let b: CollectBody = if body.is_empty() {
        CollectBody::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, "invalid", format!("body: {e}")))?
    };
    let keep = b.keep.unwrap_or(2);
    json_ok(engine(&st, None, move |s, _| s.handle.collect(keep, b.confirm)).await?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BackupBody {
    name: String,
}

/// A backup name: one path component, no traversal (AAPI05).
fn backup_name(name: &str) -> Result<&str, ApiError> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.');
    if ok {
        Ok(name)
    } else {
        Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid",
            "name: 1 to 64 of [A-Za-z0-9._-], not starting with a dot",
        ))
    }
}

async fn backup(State(st): State<Shared>, headers: HeaderMap, body: Bytes) -> ApiResult {
    authorize(&st, &headers, Scope::Admin)?;
    // A copy takes minutes: none starts once the server is stopping.
    if st.draining.load(Ordering::SeqCst) {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "shutting_down",
            "the server is stopping",
        ));
    }
    let b: BackupBody = serde_json::from_slice(&body)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, "invalid", format!("body: {e}")))?;
    let name = backup_name(&b.name)?;
    let dest = st.cfg.backup_dir.join(name);
    // A name already taken is a conflict, told by its name, not by the
    // server's path (review 2026-12-10, API-9); the engine still refuses
    // an existing destination if one appears meanwhile.
    if dest.exists() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "conflict",
            format!("a backup named {name:?} already exists"),
        ));
    }
    let dest = dest
        .to_str()
        .ok_or_else(|| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", "backup path"))?
        .to_string();
    json_ok(engine(&st, None, move |s, _| s.handle.backup(&dest)).await?)
}

// ---------------------------------------------------------------------
// Host, Origin, CORS, request log

fn host_allowed(allowed: &[String], host: &str) -> bool {
    let name = host
        .rsplit_once(':')
        .filter(|(_, port)| port.bytes().all(|b| b.is_ascii_digit()))
        .map_or(host, |(n, _)| n)
        .to_ascii_lowercase();
    allowed
        .iter()
        .any(|a| a == "*" || *a == name || (a.starts_with('.') && name.ends_with(a.as_str())))
}

async fn guard(State(st): State<Shared>, req: Request, next: Next) -> Response {
    let started = Instant::now();
    let method = req.method().clone();
    let route = req
        .extensions()
        .get::<axum::extract::MatchedPath>()
        .map_or_else(|| "-".to_string(), |p| p.as_str().to_string());
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("")
        .to_string();
    let origin = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|h| h.to_str().ok())
        .map(str::to_ascii_lowercase);
    let auth = route_scope(&route).map(|need| authorize(&st, req.headers(), need));
    // Who asked, for the log: the name of the token, never the token.
    let who = match &auth {
        Some(Ok(Some(name))) => format!(" {name}"),
        _ => String::new(),
    };
    let response = if !host_allowed(&st.cfg.allowed_hosts, &host) {
        ApiError::new(StatusCode::FORBIDDEN, "forbidden", "host not allowed").into_response()
    } else if origin
        .as_ref()
        .is_some_and(|o| !st.cfg.allowed_origins.contains(o))
    {
        ApiError::new(StatusCode::FORBIDDEN, "forbidden", "origin not allowed").into_response()
    } else if method == Method::OPTIONS {
        StatusCode::NO_CONTENT.into_response()
    } else if let Some(Err(e)) = auth {
        // Before the handler extracts the body (review 2026-12-10, SEC-S1).
        e.into_response()
    } else if route == "/v1/import" {
        match Arc::clone(&st.uploads).try_acquire_owned() {
            Ok(upload) => {
                let response = next.run(req).await;
                drop(upload);
                response
            }
            Err(_) => ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "overloaded",
                "an import is already being received",
            )
            .into_response(),
        }
    } else {
        next.run(req).await
    };
    let mut response = envelope(response).await;
    if let Some(o) = origin.filter(|o| st.cfg.allowed_origins.contains(o))
        && let Ok(v) = HeaderValue::from_str(&o)
    {
        let h = response.headers_mut();
        h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, v);
        h.insert(header::VARY, HeaderValue::from_static("Origin"));
        h.insert(
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static("authorization, content-type"),
        );
        h.insert(
            header::ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static("GET, POST"),
        );
    }
    // A probe that succeeds, several times a minute, says nothing.
    let quiet = response.status().is_success() && matches!(&*route, "/v1/health" | "/v1/ready");
    if !quiet {
        log(&format!(
            "{method} {route} {} {} ms{who}",
            response.status().as_u16(),
            started.elapsed().as_millis()
        ));
    }
    response
}

/// Every error answer in the JSON envelope (`{"error": {"code",
/// "message"}}`), including those axum writes in plain text before a
/// handler runs: body too large (413 `too_large`), method not allowed
/// (405 `method_not_allowed`, with its `Allow` header), invalid query
/// string (400 `invalid`). Review 2026-12-10, API-2/3: clients read the
/// code, not a text they cannot parse.
async fn envelope(r: Response) -> Response {
    let status = r.status();
    let json = r
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/json"));
    if json || !(status.is_client_error() || status.is_server_error()) {
        return r;
    }
    let (parts, body) = r.into_parts();
    let text = axum::body::to_bytes(body, 4096)
        .await
        .map(|b| String::from_utf8_lossy(&b).trim().to_string())
        .unwrap_or_default();
    let (code, default) = match status {
        StatusCode::PAYLOAD_TOO_LARGE => ("too_large", "request body too large"),
        StatusCode::METHOD_NOT_ALLOWED => {
            ("method_not_allowed", "method not allowed on this route")
        }
        StatusCode::NOT_FOUND => ("not_found", "no such route"),
        s if s.is_client_error() => ("invalid", "invalid request"),
        _ => ("internal", "internal error"),
    };
    let message = if text.is_empty() {
        default.to_string()
    } else {
        text
    };
    let mut out = ApiError::new(status, code, message).into_response();
    for (name, value) in &parts.headers {
        if name != header::CONTENT_TYPE && name != header::CONTENT_LENGTH {
            out.headers_mut()
                .entry(name)
                .or_insert_with(|| value.clone());
        }
    }
    out
}

fn router(st: Shared) -> Router {
    let q = st.cfg.max_query_bytes;
    let i = st.cfg.max_import_bytes;
    Router::new()
        .route("/", get(index))
        .route("/ui", get(ui_html))
        .route("/ui/app.js", get(ui_js))
        .route("/ui/app.css", get(ui_css))
        .route("/v1/health", get(health))
        .route("/v1/ready", get(ready))
        .route("/v1/version", get(version))
        .route("/v1/openapi.json", get(openapi))
        .route("/v1/language", get(language))
        .route("/v1/content", get(content))
        .route("/v1/stats", get(stats))
        .route("/v1/query", post(query).layer(DefaultBodyLimit::max(q)))
        .route("/v1/explore", post(explore).layer(DefaultBodyLimit::max(q)))
        .route("/v1/versions/{id}/pgn", get(game))
        .route("/v1/export", post(export).layer(DefaultBodyLimit::max(q)))
        .route("/v1/import", post(import).layer(DefaultBodyLimit::max(i)))
        .route("/v1/curate", post(curate).layer(DefaultBodyLimit::max(q)))
        .route("/v1/admin/verify", post(verify))
        .route("/v1/admin/compact", post(compact))
        .route("/v1/admin/reindex", post(reindex))
        .route("/v1/admin/aggregate", post(aggregate))
        .route(
            "/v1/admin/collect",
            post(collect).layer(DefaultBodyLimit::max(q)),
        )
        .route(
            "/v1/admin/backup",
            post(backup).layer(DefaultBodyLimit::max(q)),
        )
        .fallback(|| async {
            ApiError::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "no such route: GET / lists them",
            )
        })
        .layer(middleware::from_fn_with_state(Arc::clone(&st), guard))
        .with_state(st)
}

// ---------------------------------------------------------------------
// Health probe and main

/// `gpv-server --probe`: the container's healthcheck. GET /v1/ready on
/// the configured port, bounded to 3 s; exit 0 if ready.
fn probe(cfg: &Config) -> i32 {
    use std::io::{Read, Write};
    let addr = SocketAddr::from(([127, 0, 0, 1], cfg.listen.port()));
    let t = Duration::from_secs(3);
    let Ok(mut s) = std::net::TcpStream::connect_timeout(&addr, t) else {
        return 1;
    };
    let _ = s.set_read_timeout(Some(t));
    let _ = s.set_write_timeout(Some(t));
    let req = format!(
        "GET /v1/ready HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        addr.port()
    );
    let mut out = String::new();
    if s.write_all(req.as_bytes()).is_err() || s.read_to_string(&mut out).is_err() {
        return 1;
    }
    i32::from(!out.starts_with("HTTP/1.1 200"))
}

/// One HTTP/1.0 exchange on the Compose network, without TLS: (status,
/// body). For `--selftest` only.
fn exchange(
    host: &str,
    port: u16,
    method: &str,
    path: &str,
    token: Option<&[u8]>,
    body: &[u8],
) -> Result<(u16, String), String> {
    use std::io::{Read, Write};
    use std::net::ToSocketAddrs;
    let addr = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("{host}: {e}"))?
        .next()
        .ok_or_else(|| format!("{host}: no address"))?;
    let t = Duration::from_secs(30);
    let mut s = std::net::TcpStream::connect_timeout(&addr, t).map_err(|e| e.to_string())?;
    let _ = s.set_read_timeout(Some(t));
    let mut req = format!(
        "{method} {path} HTTP/1.0\r\nHost: {host}\r\nContent-Length: {}\r\n",
        body.len()
    )
    .into_bytes();
    if !body.is_empty() {
        req.extend_from_slice(b"Content-Type: application/json\r\n");
    }
    if let Some(t) = token {
        req.extend_from_slice(b"Authorization: Bearer ");
        req.extend_from_slice(t);
        req.extend_from_slice(b"\r\n");
    }
    req.extend_from_slice(b"\r\n");
    req.extend_from_slice(body);
    s.write_all(&req).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    s.read_to_end(&mut out).map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out).into_owned();
    let status = text
        .split(' ')
        .nth(1)
        .and_then(|c| c.parse().ok())
        .ok_or("no HTTP status")?;
    let body = text
        .split_once("\r\n\r\n")
        .map_or(String::new(), |(_, b)| b.to_string());
    Ok((status, body))
}

/// `gpv-server --selftest [HOST]`: checks a running server with the
/// tokens of the secrets, which it never prints, and writes nothing to
/// the base (bounded reads and refusals: fast on any base size). HOST
/// defaults to `gpv`.
fn selftest(cfg: &Config, host: &str) -> i32 {
    let tokens = read_tokens(&cfg.token_dir);
    let token = |s: Scope| {
        tokens
            .iter()
            .find(|t| t.scope == s && t.name == s.name())
            .map(|t| t.secret.as_slice())
    };
    let port = cfg.listen.port();
    let mut failures = 0_u32;
    let mut check = |what: &str,
                     method: &str,
                     path: &str,
                     scope: Option<Scope>,
                     body: &str,
                     want: u16,
                     contains: &str| {
        let tok = scope.and_then(token);
        if scope.is_some() && tok.is_none() {
            println!("FAIL {what}: token not configured");
            failures = failures.saturating_add(1);
            return;
        }
        match exchange(host, port, method, path, tok, body.as_bytes()) {
            Ok((status, b)) if status == want && b.contains(contains) => {
                println!("OK   {what} (HTTP {status})")
            }
            Ok((status, b)) => {
                println!(
                    "FAIL {what}: HTTP {status}, expected {want}: {}",
                    b.chars().take(200).collect::<String>()
                );
                failures = failures.saturating_add(1);
            }
            Err(e) => {
                println!("FAIL {what}: {e}");
                failures = failures.saturating_add(1);
            }
        }
    };
    check("health", "GET", "/v1/health", None, "", 200, "ok");
    check("ready", "GET", "/v1/ready", None, "", 200, "true");
    check(
        "version, three scopes",
        "GET",
        "/v1/version",
        None,
        "",
        200,
        "\"admin\"",
    );
    check(
        "stats without token refused",
        "GET",
        "/v1/stats",
        None,
        "",
        401,
        "unauthorized",
    );
    check(
        "stats with the read token",
        "GET",
        "/v1/stats",
        Some(Scope::Read),
        "",
        200,
        "generation",
    );
    check(
        "query with the read token",
        "POST",
        "/v1/query",
        Some(Scope::Read),
        r#"{"query": "games limit 1"}"#,
        200,
        "\"rows\"",
    );
    check(
        "empty answer certified",
        "POST",
        "/v1/query",
        Some(Scope::Read),
        r#"{"query": "games where white = \"Nobody, Z.\""}"#,
        200,
        "\"empty\":true",
    );
    check(
        "syntax error",
        "POST",
        "/v1/query",
        Some(Scope::Read),
        r#"{"query": "games where ("}"#,
        400,
        "syntax",
    );
    check(
        "import refused to the read token",
        "POST",
        "/v1/import",
        Some(Scope::Read),
        "",
        403,
        "forbidden",
    );
    check(
        "curation refused to the import token",
        "POST",
        "/v1/curate",
        Some(Scope::Import),
        "{}",
        403,
        "forbidden",
    );
    // Bounded checks only: a full count or verification of a large base
    // takes minutes. An invalid curation proves that the admin token is
    // accepted, and is refused before anything is written.
    check(
        "admin token accepted, invalid curation refused",
        "POST",
        "/v1/curate",
        Some(Scope::Admin),
        "{}",
        400,
        "invalid",
    );
    if failures == 0 {
        println!("OK: selftest of {host}:{port}, tokens unprinted, nothing written");
        0
    } else {
        println!("{failures} failure(s)");
        1
    }
}

async fn shutdown_signal(st: Shared) {
    // SIGTERM (docker stop) on Unix; on Windows, the console being closed
    // or the session ending. Ctrl+C everywhere, below.
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(windows)]
    let term = async {
        match (
            tokio::signal::windows::ctrl_close(),
            tokio::signal::windows::ctrl_shutdown(),
        ) {
            (Ok(mut close), Ok(mut shutdown)) => {
                tokio::select! {
                    _ = close.recv() => {}
                    _ = shutdown.recv() => {}
                }
            }
            _ => std::future::pending::<()>().await,
        }
    };
    tokio::select! {
        _ = term => {}
        _ = tokio::signal::ctrl_c() => {}
    }
    st.draining.store(true, Ordering::SeqCst);
    log("stopping: no new writes; waiting for requests in progress");
    let limit = st.cfg.shutdown_timeout;
    tokio::spawn(async move {
        tokio::time::sleep(limit).await;
        log("stop timeout reached: exiting");
        std::process::exit(1);
    });
}

/// The accept loop: `axum::serve` sets no timer, so a client could hold
/// a connection forever without sending its headers. Here connections
/// are capped (`GPV_MAX_CONNECTIONS`, beyond which they are closed at
/// once) and must send their headers within `GPV_HEADER_TIMEOUT_S`
/// (review 2026-12-10, SEC-S3). On SIGTERM, no new connection; the open
/// ones end (idle ones at once), under the stop timeout.
async fn serve(listener: tokio::net::TcpListener, st: &Shared) {
    use hyper_util::rt::{TokioIo, TokioTimer};
    use hyper_util::server::graceful::GracefulShutdown;
    use hyper_util::service::TowerToHyperService;

    let app = router(Arc::clone(st));
    let graceful = GracefulShutdown::new();
    let slots = Arc::new(Semaphore::new(st.cfg.max_connections.max(1)));
    let mut last_full: Option<Instant> = None;
    let stop = shutdown_signal(Arc::clone(st));
    tokio::pin!(stop);
    loop {
        let accepted = tokio::select! {
            a = listener.accept() => a,
            () = &mut stop => break,
        };
        let stream = match accepted {
            Ok((stream, _)) => stream,
            Err(e) => {
                // EMFILE and the like: wait instead of spinning.
                log(&format!("accept: {e}"));
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
        };
        let Ok(slot) = Arc::clone(&slots).try_acquire_owned() else {
            drop(stream);
            if last_full.is_none_or(|t| t.elapsed() >= Duration::from_secs(10)) {
                log(&format!(
                    "connections: {} open, new ones closed (GPV_MAX_CONNECTIONS)",
                    st.cfg.max_connections
                ));
                last_full = Some(Instant::now());
            }
            continue;
        };
        let conn = hyper::server::conn::http1::Builder::new()
            .timer(TokioTimer::new())
            .header_read_timeout(st.cfg.header_timeout)
            .serve_connection(TokioIo::new(stream), TowerToHyperService::new(app.clone()));
        let conn = graceful.watch(conn);
        tokio::spawn(async move {
            // A connection ends on its own: client gone, header timeout,
            // malformed request. Nothing to report beyond the request log.
            let ended = conn.await;
            drop((ended, slot));
        });
    }
    graceful.shutdown().await;
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cfg = match args.split_first() {
        Some((first, rest)) if first == "--local" => Config::local(rest),
        _ => Config::from_env(),
    };
    let cfg = match cfg {
        Ok(c) => c,
        Err(e) => {
            eprintln!("configuration: {e}");
            std::process::exit(2);
        }
    };
    match std::env::args().nth(1).as_deref() {
        Some("--probe") => std::process::exit(probe(&cfg)),
        Some("--selftest") => {
            let host = std::env::args().nth(2).unwrap_or_else(|| "gpv".into());
            std::process::exit(selftest(&cfg, &host));
        }
        _ => {}
    }
    if let Err(e) = run(cfg) {
        log(&format!("fatal: {e}"));
        std::process::exit(1);
    }
}

/// Staging directories of backups that never ended (`.NAME.partial-PID`):
/// invisible to a plain `ls`, as large as a backup (review 2026-12-10,
/// DATA-6).
fn interrupted_backups(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| Some(e.ok()?.file_name().to_string_lossy().into_owned()))
        .filter(|n| n.starts_with('.') && n.contains(".partial-"))
        .collect();
    v.sort();
    v
}

/// A read-only server follows the base it reads: every
/// [`FOLLOW_EVERY`], if another process (the writer) published a newer
/// generation, the base is opened again at it; queries in progress end on
/// the generation they started with.
const FOLLOW_EVERY: Duration = Duration::from_secs(5);

async fn follow_generations(st: Shared, mut served: u64) {
    let mut tick = tokio::time::interval(FOLLOW_EVERY);
    loop {
        tick.tick().await;
        let s = Arc::clone(&st);
        match tokio::task::spawn_blocking(move || s.handle.refresh()).await {
            Ok(Ok(g)) if g != served => {
                log(&format!("base generation {g}, followed"));
                served = g;
            }
            Ok(Ok(_)) => {}
            Ok(Err(f)) => log(&format!("follow: {}", f.message)),
            Err(e) => log(&format!("follow: {e}")),
        }
    }
}

fn run(cfg: Config) -> Result<(), String> {
    let base = cfg.base.to_str().ok_or("GPV_BASE: not UTF-8")?.to_string();
    if cfg.create && !cfg.base.join("CURRENT").exists() && !cfg.base.is_file() {
        host::create(&base).map_err(|f| f.message)?;
        log("created an empty base");
    }
    if cfg.local && !cfg.listen.ip().is_loopback() {
        return Err("local mode listens on the loopback only".into());
    }
    if !cfg.base.join("CURRENT").exists() && !cfg.base.is_file() && !cfg.create {
        return Err(format!("{base}: no GP-V base here"));
    }
    let handle = Handle::open(&base, cfg.write).map_err(|f| f.message)?;
    let tokens = if cfg.local {
        Vec::new()
    } else {
        read_tokens(&cfg.token_dir)
    };
    let generation = handle.generation().map_err(|f| f.message)?;
    log(&format!(
        "GP-V server {} (API {API_VERSION}), base generation {generation}, {}, listening on {}, {} token scope(s)",
        env!("CARGO_PKG_VERSION"),
        if cfg.write { "writer" } else { "read-only" },
        cfg.listen,
        tokens.len()
    ));
    if cfg.local {
        log(&format!(
            "local mode: reads without a token, from this machine only; open http://{}/ui",
            cfg.listen
        ));
    }
    for name in interrupted_backups(&cfg.backup_dir) {
        log(&format!(
            "backups: {name} was left by an interrupted backup or is still being written; remove it if none is running"
        ));
    }
    let listen = cfg.listen;
    let st = Arc::new(AppState {
        engine: Arc::new(Semaphore::new(cfg.max_inflight.max(1))),
        cfg,
        handle,
        tokens,
        waiting: AtomicUsize::new(0),
        draining: AtomicBool::new(false),
        uploads: Arc::new(Semaphore::new(IMPORT_UPLOADS)),
        exports: Arc::new(Semaphore::new(1)),
    });
    let follow = !st.cfg.write;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .max_blocking_threads(64)
        .build()
        .map_err(|e| e.to_string())?;
    rt.block_on(async {
        let listener = tokio::net::TcpListener::bind(listen)
            .await
            .map_err(|e| format!("{listen}: {e}"))?;
        if follow {
            tokio::spawn(follow_generations(Arc::clone(&st), generation));
        }
        serve(listener, &st).await;
        // The client of a long import may be gone while the engine still
        // works: "stopped" is only logged once every slot is free. The
        // stop timeout still applies (review 2026-12-10, SRE-7).
        let slots = u32::try_from(st.cfg.max_inflight.max(1)).unwrap_or(u32::MAX);
        let _ = st.engine.acquire_many(slots).await;
        Ok::<(), String>(())
    })?;
    drop(st);
    log("stopped");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts() {
        let a = list("gpv,localhost,127.0.0.1,.ts.net");
        assert!(host_allowed(&a, "gpv:8787"));
        assert!(host_allowed(&a, "127.0.0.1:8787"));
        assert!(host_allowed(&a, "gp-v.tail1234.ts.net"));
        assert!(!host_allowed(&a, "evil.example"));
        assert!(!host_allowed(&a, "ts.net.evil.example"));
        assert!(!host_allowed(&a, ""));
        let d = list(DEFAULT_HOSTS);
        assert!(host_allowed(&d, "localhost:8787"));
        assert!(!host_allowed(&d, "gp-v.tail1234.ts.net"));
    }

    #[test]
    fn names_and_tokens() {
        assert!(backup_name("nightly-2026.12.05").is_ok());
        for bad in ["", "..", ".hidden", "a/b", "../x", "a\\b", &"x".repeat(65)] {
            assert!(backup_name(bad).is_err(), "{bad}");
        }
        assert!(same(b"abc", b"abc"));
        assert!(!same(b"abc", b"abd"));
        assert!(!same(b"abc", b"abcd"));
        assert!(!same(b"", b"a"));
    }

    /// Review 2026-12-10, SEC2-7 and DATA-6.
    #[test]
    fn shared_tokens_and_interrupted_backups() {
        let dir = std::env::temp_dir().join(format!("gpv-server-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(".b1.partial-1")).unwrap();
        let (a, b) = ("a".repeat(40), "b".repeat(40));
        for (scope, t) in [("read", &a), ("import", &b), ("admin", &a)] {
            std::fs::write(dir.join(format!("api_{scope}_token")), t).unwrap();
        }
        // Personal tokens: named in the log, a bad name or a copy ignored.
        let c = "c".repeat(40);
        std::fs::write(dir.join("api_read_token_testeur-1"), &c).unwrap();
        std::fs::write(dir.join("api_read_token_Bad"), "d".repeat(40)).unwrap();
        std::fs::write(dir.join("api_read_token_copy"), &a).unwrap();
        let names: Vec<String> = read_tokens(&dir).into_iter().map(|t| t.name).collect();
        assert_eq!(names, ["read", "read:testeur-1", "import"]);
        assert_eq!(interrupted_backups(&dir), [".b1.partial-1"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Review 2026-12-10, SEC-S5: no internal path in a 500.
    #[tokio::test]
    async fn causes_stay_in_the_log() {
        let e = ApiError::from(Fail::new(code::IO, "/base/data/segments/1: gone"));
        let r = e.into_response();
        assert_eq!(r.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains("\"io\"") && !text.contains("/base"), "{text}");
    }

    /// Review 2026-12-10, SEC-S1: `guard` checks these scopes before
    /// any body is read; only the four open routes and the 404 fallback
    /// need no token, and a route unknown here needs at least `read`.
    #[test]
    fn scopes_of_routes() {
        for open in [
            "/v1/health",
            "/v1/ready",
            "/v1/version",
            "/v1/openapi.json",
            "-",
        ] {
            assert_eq!(route_scope(open), None, "{open}");
        }
        assert_eq!(route_scope("/v1/import"), Some(Scope::Import));
        for admin in [
            "/v1/curate",
            "/v1/admin/verify",
            "/v1/admin/compact",
            "/v1/admin/reindex",
            "/v1/admin/aggregate",
            "/v1/admin/collect",
            "/v1/admin/backup",
        ] {
            assert_eq!(route_scope(admin), Some(Scope::Admin), "{admin}");
        }
        for read in [
            "/v1/stats",
            "/v1/query",
            "/v1/export",
            "/v1/versions/{id}/pgn",
            "/v1/new",
        ] {
            assert_eq!(route_scope(read), Some(Scope::Read), "{read}");
        }
        // Every route of the contract is one of the above.
        let v: Value = serde_json::from_str(OPENAPI).unwrap_or(Value::Null);
        let paths = v["paths"].as_object().cloned().unwrap_or_default();
        assert!(paths.len() >= 16);
        for (path, item) in paths {
            let open = item
                .as_object()
                .into_iter()
                .flat_map(|m| m.values())
                .all(|op| op["security"].as_array().is_none_or(Vec::is_empty));
            assert_eq!(route_scope(&path).is_none(), open, "{path}");
        }
    }

    /// Review 2026-12-10, CODE-C1: a request dropped while it waits for
    /// the engine (client gone) leaves the queue; before, each one leaked
    /// a place until the server answered 503 to everything.
    #[test]
    fn queue_count_survives_dropped_waiters() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let waiting = AtomicUsize::new(0);
        let engine = Arc::new(Semaphore::new(0));
        rt.block_on(async {
            for _ in 0..40 {
                let r =
                    tokio::time::timeout(Duration::from_millis(2), queued(&waiting, 32, &engine))
                        .await;
                assert!(r.is_err(), "still waiting when dropped");
            }
            assert_eq!(waiting.load(Ordering::SeqCst), 0);
            // A full queue refuses without counting.
            assert!(queued(&waiting, 0, &engine).await.is_none());
            assert_eq!(waiting.load(Ordering::SeqCst), 0);
            engine.add_permits(1);
            assert!(queued(&waiting, 32, &engine).await.is_some());
            assert_eq!(waiting.load(Ordering::SeqCst), 0);
        });
    }

    #[test]
    fn timestamps() {
        assert_eq!(timestamp().len(), 20);
    }

    #[test]
    fn openapi_is_json() {
        let v: Value = serde_json::from_str(OPENAPI).unwrap_or(Value::Null);
        assert_eq!(v["openapi"], "3.1.0");
        assert_eq!(v["info"]["version"], API_VERSION);
    }
}
