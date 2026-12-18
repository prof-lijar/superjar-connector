use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{
        DefaultBodyLimit, FromRequest, Path, Request, State, WebSocketUpgrade,
        ws::{CloseFrame, Message, WebSocket},
    },
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use clap::{Parser, Subcommand};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    os::unix::fs::MetadataExt,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use terminal_core::{
    Auth, Config, DOT_PROFILE, OWNER_PROFILE, Principal, Reservation, Session, Store, digest,
    secret,
};
use terminal_protocol::{
    Control, DATA, MAX_CONTROL, MAX_INPUT, SUBPROTOCOL, WorkerReply, WorkerRequest, codec,
    data_frame, json_frame, parse_json,
};
use tokio::{
    net::{TcpListener, UnixStream},
    sync::{Mutex as AsyncMutex, Semaphore},
    time::{interval, timeout},
};
use tokio_util::{codec::Framed, sync::CancellationToken};
use uuid::Uuid;

type Wire = Framed<UnixStream, tokio_util::codec::LengthDelimitedCodec>;
type Api<T> = std::result::Result<T, ApiError>;

#[derive(Parser)]
struct Args {
    #[arg(long, default_value = "/etc/superjar-terminal/config.toml")]
    config: PathBuf,
    #[command(subcommand)]
    command: Option<Command>,
}
#[derive(Subcommand)]
enum Command {
    Serve,
    Enroll {
        #[arg(long)]
        name: String,
        #[arg(long)]
        role: String,
        #[arg(long, default_value_t = 7)]
        days: i64,
    },
    Rotate {
        id: String,
        #[arg(long, default_value_t = 7)]
        days: i64,
    },
    Revoke {
        id: String,
    },
    Principals,
}

#[derive(Debug)]
struct ApiError(StatusCode, &'static str, &'static str);
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.0,
            Json(json!({"error":{"code":self.1,"message":self.2,"request_id":Uuid::new_v4()}})),
        )
            .into_response()
    }
}
impl From<anyhow::Error> for ApiError {
    fn from(_: anyhow::Error) -> Self {
        unavailable()
    }
}
fn unavailable() -> ApiError {
    ApiError(
        StatusCode::SERVICE_UNAVAILABLE,
        "unavailable",
        "Service unavailable. Try again.",
    )
}
fn denied() -> ApiError {
    ApiError(StatusCode::FORBIDDEN, "denied", "Permission denied.")
}
fn missing() -> ApiError {
    ApiError(
        StatusCode::NOT_FOUND,
        "unavailable_session",
        "Session unavailable.",
    )
}
fn unauthorized() -> ApiError {
    ApiError(
        StatusCode::UNAUTHORIZED,
        "authentication_required",
        "Sign in to continue.",
    )
}
fn conflict() -> ApiError {
    ApiError(
        StatusCode::CONFLICT,
        "controller_conflict",
        "Session already has an active controller.",
    )
}
fn invalid() -> ApiError {
    ApiError(
        StatusCode::BAD_REQUEST,
        "invalid_request",
        "Invalid request.",
    )
}

struct ApiJson<T>(T);
impl<S, T> FromRequest<S> for ApiJson<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = ApiError;
    async fn from_request(req: Request, state: &S) -> Api<Self> {
        Json::<T>::from_request(req, state)
            .await
            .map(|Json(value)| Self(value))
            .map_err(|_| invalid())
    }
}

#[derive(Clone)]
struct Lease {
    connection: String,
    actor: String,
    cancel: CancellationToken,
    done: CancellationToken,
}
struct Nonce {
    session: String,
    actor: String,
    web: String,
    expires: Instant,
    exclusive: bool,
}
struct App {
    config: Config,
    store: Mutex<Store>,
    boot: String,
    started: Instant,
    lifecycle: AsyncMutex<()>,
    leases: Mutex<HashMap<String, Lease>>,
    nonces: Mutex<HashMap<String, Nonce>>,
    slots: Arc<Semaphore>,
    login_attempts: Mutex<(Instant, usize)>,
}
impl App {
    fn db(&self) -> MutexGuard<'_, Store> {
        self.store.lock().expect("store lock")
    }
    fn cookie_name(&self) -> &'static str {
        if self.config.local_development {
            "sj_local"
        } else {
            "__Host-superjar"
        }
    }
    fn cookie(&self, token: &str, age: i64) -> String {
        let secure = if self.config.local_development {
            ""
        } else {
            "; Secure"
        };
        format!(
            "{}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={age}{secure}",
            self.cookie_name()
        )
    }
    fn cookie_digest(&self, headers: &HeaderMap) -> Option<String> {
        headers
            .get(header::COOKIE)?
            .to_str()
            .ok()?
            .split(';')
            .find_map(|part| {
                let (name, token) = part.trim().split_once('=')?;
                (name == self.cookie_name() && token.len() == 64).then(|| digest(token))
            })
    }
    fn origin(&self, headers: &HeaderMap) -> Api<()> {
        if headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) == Some(&self.config.origin) {
            Ok(())
        } else {
            Err(denied())
        }
    }
    fn auth(&self, headers: &HeaderMap, mutation: bool) -> Api<Auth> {
        let hash = self.cookie_digest(headers).ok_or_else(unauthorized)?;
        let auth = self.db().auth(&hash, false)?.ok_or_else(unauthorized)?;
        if mutation {
            self.origin(headers)?;
            if headers.get("x-csrf-token").and_then(|v| v.to_str().ok()) != Some(&auth.csrf) {
                return Err(denied());
            }
            self.db().auth(&hash, true)?.ok_or_else(unauthorized)?;
        }
        Ok(auth)
    }
    fn session(&self, auth: &Auth, id: &str) -> Api<Session> {
        let id = Uuid::parse_str(id).map_err(|_| missing())?.to_string();
        self.db()
            .session(&id)?
            .filter(|s| self.visible(s, &auth.principal))
            .ok_or_else(missing)
    }
    fn visible(&self, session: &Session, principal: &Principal) -> bool {
        session.visible(principal)
            && (session.profile_id != OWNER_PROFILE
                || !session.live()
                || self.config.creation_profile(principal) == Some(OWNER_PROFILE))
    }
    fn decorated(&self, session: Session) -> Value {
        let controller = self
            .leases
            .lock()
            .expect("lease lock")
            .get(&session.id)
            .map(|lease| lease.actor.clone());
        let controller_name = controller
            .as_deref()
            .and_then(|id| self.db().principal_name(id).ok().flatten());
        let mut value = serde_json::to_value(session).expect("serializable session");
        value["controller"] = json!(controller);
        value["controller_name"] = json!(controller_name);
        value
    }
    async fn worker(&self, profile: &str, request: WorkerRequest) -> Result<Wire> {
        let (socket, uid) = self
            .config
            .worker(profile)
            .ok_or_else(|| anyhow::anyhow!("profile unavailable"))?;
        let stream = timeout(Duration::from_secs(3), UnixStream::connect(socket)).await??;
        ensure!(stream.peer_cred()?.uid() == uid, "unexpected worker uid");
        let mut wire = Framed::new(stream, codec());
        timeout(Duration::from_secs(3), wire.send(json_frame(&request)?)).await??;
        Ok(wire)
    }
    async fn rpc(&self, profile: &str, request: WorkerRequest) -> Result<WorkerReply> {
        let mut wire = self.worker(profile, request).await?;
        let frame = timeout(Duration::from_secs(5), wire.next())
            .await?
            .ok_or_else(|| anyhow::anyhow!("worker closed"))??;
        let reply = parse_json::<WorkerReply>(&frame)?;
        ensure!(!matches!(reply, WorkerReply::Error), "worker unavailable");
        Ok(reply)
    }
    async fn reconcile(&self) -> Result<()> {
        let _guard = self.lifecycle.lock().await;
        let attached = self
            .leases
            .lock()
            .expect("lease lock")
            .keys()
            .cloned()
            .collect();
        let mut unavailable = false;
        for profile in [DOT_PROFILE, OWNER_PROFILE] {
            if self.config.worker(profile).is_none() {
                continue;
            }
            if let Ok(WorkerReply::Sessions { ids }) = self.rpc(profile, WorkerRequest::List).await
            {
                let live = ids.into_iter().map(|id| id.to_string()).collect();
                self.db().reconcile(profile, &self.boot, &live, &attached)?;
            } else {
                unavailable = true;
            }
        }
        ensure!(!unavailable, "worker reconciliation unavailable");
        Ok(())
    }
    fn issue(&self, auth: &Auth, id: &str, exclusive: bool) -> Api<String> {
        let mut nonces = self.nonces.lock().expect("nonce lock");
        nonces.retain(|_, n| n.expires > Instant::now());
        if !exclusive && nonces.values().any(|n| n.session == id && n.exclusive) {
            return Err(conflict());
        }
        nonces.retain(|_, n| !(n.session == id && n.web == auth.digest));
        if nonces.len() >= 128 {
            return Err(ApiError(
                StatusCode::TOO_MANY_REQUESTS,
                "quota",
                "Too many pending attachments.",
            ));
        }
        let nonce = secret()?;
        nonces.insert(
            digest(&nonce),
            Nonce {
                session: id.to_owned(),
                actor: auth.principal.id.clone(),
                web: auth.digest.clone(),
                expires: Instant::now() + Duration::from_secs(30),
                exclusive,
            },
        );
        Ok(nonce)
    }
    fn consume(&self, auth: &Auth, id: &str, nonce: &str) -> bool {
        let mut nonces = self.nonces.lock().expect("nonce lock");
        let hash = digest(nonce);
        if nonces.get(&hash).is_some_and(|n| {
            n.session == id
                && n.web == auth.digest
                && n.actor == auth.principal.id
                && n.expires > Instant::now()
        }) {
            nonces.remove(&hash);
            true
        } else {
            false
        }
    }
    async fn stop_writer(&self, id: &str) -> Api<()> {
        let old = self.leases.lock().expect("lease lock").get(id).cloned();
        if let Some(old) = old {
            old.cancel.cancel();
            timeout(Duration::from_secs(4), old.done.cancelled())
                .await
                .map_err(|_| unavailable())?;
        }
        Ok(())
    }
}

async fn security(
    State(app): State<Arc<App>>,
    req: axum::extract::Request,
    next: Next,
) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    let actor = app
        .cookie_digest(req.headers())
        .and_then(|hash| app.db().auth(&hash, false).ok().flatten())
        .map(|a| a.principal.id);
    let mut response = next.run(req).await;
    if matches!(
        response.status(),
        StatusCode::UNAUTHORIZED
            | StatusCode::FORBIDDEN
            | StatusCode::NOT_FOUND
            | StatusCode::CONFLICT
            | StatusCode::TOO_MANY_REQUESTS
    ) && path.starts_with("/api/")
    {
        let session = path
            .split('/')
            .nth(4)
            .and_then(|part| Uuid::parse_str(part).ok())
            .map(|id| id.to_string());
        let _ = app.db().audit(
            actor.as_deref(),
            session.as_deref(),
            "deny",
            "denied",
            Some(if method == "GET" { "read" } else { "mutation" }),
        );
    }
    let h = response.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    h.insert("x-frame-options", HeaderValue::from_static("DENY"));
    let websocket_origin = app.config.origin.replacen("http", "ws", 1);
    let csp = format!(
        "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; font-src 'self'; img-src 'self' data:; connect-src 'self' {websocket_origin}; frame-ancestors 'none'; base-uri 'none'; form-action 'self'"
    );
    h.insert(
        "content-security-policy",
        HeaderValue::from_str(&csp).expect("validated origin"),
    );
    h.insert(
        "permissions-policy",
        HeaderValue::from_static(
            "clipboard-read=(), clipboard-write=(), camera=(), microphone=(), geolocation=()",
        ),
    );
    if !app.config.local_development {
        h.insert(
            "strict-transport-security",
            HeaderValue::from_static("max-age=31536000"),
        );
    }
    response
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Login {
    key: String,
}
async fn login(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    ApiJson(body): ApiJson<Login>,
) -> Api<Response> {
    app.origin(&headers)?;
    {
        let mut attempts = app.login_attempts.lock().expect("login lock");
        if attempts.0.elapsed() > Duration::from_secs(60) {
            *attempts = (Instant::now(), 0);
        }
        if attempts.1 >= 20 {
            return Err(ApiError(
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limit",
                "Wait one minute before retrying.",
            ));
        }
        attempts.1 += 1;
    }
    let token = app.db().login(&body.key)?.ok_or_else(unauthorized)?;
    if let Some(hash) = app.cookie_digest(&headers) {
        let old = app.db().auth(&hash, false)?;
        if let Some(old) = old {
            app.db().logout(&old)?;
        }
    }
    let mut response = StatusCode::NO_CONTENT.into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&app.cookie(&token, terminal_core::ABSOLUTE_SECONDS))
            .map_err(|_| unavailable())?,
    );
    Ok(response)
}

async fn me(State(app): State<Arc<App>>, headers: HeaderMap) -> Api<Json<Value>> {
    let auth = app.auth(&headers, false)?;
    Ok(Json(
        json!({"principal":auth.principal,"csrf":auth.csrf,"device":app.config.device,"profile_id":app.config.creation_profile(&auth.principal),"architecture":std::env::consts::ARCH}),
    ))
}
async fn logout(State(app): State<Arc<App>>, headers: HeaderMap) -> Api<Response> {
    let auth = app.auth(&headers, true)?;
    app.db().logout(&auth)?;
    let mut response = StatusCode::NO_CONTENT.into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&app.cookie("", 0)).map_err(|_| unavailable())?,
    );
    Ok(response)
}
async fn status(State(app): State<Arc<App>>, headers: HeaderMap) -> Api<Json<Value>> {
    let auth = app.auth(&headers, false)?;
    if !auth.principal.owner() {
        return Err(denied());
    }
    let healthy = app.rpc(DOT_PROFILE, WorkerRequest::List).await.is_ok();
    let owner_healthy = if app.config.owner_profile.is_some() {
        Some(app.rpc(OWNER_PROFILE, WorkerRequest::List).await.is_ok())
    } else {
        None
    };
    Ok(Json(
        json!({"version":env!("CARGO_PKG_VERSION"),"device":app.config.device,"architecture":std::env::consts::ARCH,"uptime_seconds":app.started.elapsed().as_secs(),"worker_healthy":healthy,"owner_worker_healthy":owner_healthy,"writers":app.leases.lock().expect("lease lock").len()}),
    ))
}
async fn principals(State(app): State<Arc<App>>, headers: HeaderMap) -> Api<Json<Value>> {
    let auth = app.auth(&headers, false)?;
    if !auth.principal.owner() {
        return Err(denied());
    }
    Ok(Json(json!(app.db().principals()?)))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Confirm {
    confirm: bool,
}
async fn revoke(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<Confirm>,
) -> Api<StatusCode> {
    let auth = app.auth(&headers, true)?;
    if !auth.principal.owner() {
        return Err(denied());
    }
    let id = Uuid::parse_str(&id).map_err(|_| missing())?.to_string();
    if !body.confirm || id == auth.principal.id {
        return Err(invalid());
    }
    if !app.db().revoke(Some(&auth.principal.id), &id)? {
        return Err(missing());
    }
    for lease in app
        .leases
        .lock()
        .expect("lease lock")
        .values()
        .filter(|l| l.actor == id)
    {
        lease.cancel.cancel();
    }
    app.nonces
        .lock()
        .expect("nonce lock")
        .retain(|_, n| n.actor != id);
    Ok(StatusCode::NO_CONTENT)
}
async fn sessions(State(app): State<Arc<App>>, headers: HeaderMap) -> Api<Json<Value>> {
    let auth = app.auth(&headers, false)?;
    let items = app.db().list(&auth.principal)?;
    Ok(Json(json!(
        items
            .into_iter()
            .filter(|s| app.visible(s, &auth.principal))
            .map(|s| app.decorated(s))
            .collect::<Vec<_>>()
    )))
}
async fn detail(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Api<Json<Value>> {
    let auth = app.auth(&headers, false)?;
    Ok(Json(app.decorated(app.session(&auth, &id)?)))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    label: String,
    profile_id: String,
}
async fn create(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    ApiJson(body): ApiJson<Create>,
) -> Api<(StatusCode, Json<Value>)> {
    let auth = app.auth(&headers, true)?;
    if app.config.creation_profile(&auth.principal) != Some(body.profile_id.as_str()) {
        return Err(denied());
    }
    let label = body.label.trim();
    let key = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty() && s.len() <= 128)
        .ok_or_else(invalid)?;
    if label.is_empty() || label.chars().count() > 64 || label.chars().any(char::is_control) {
        return Err(invalid());
    }
    let _guard = app.lifecycle.lock().await;
    app.db()
        .auth(&auth.digest, false)?
        .ok_or_else(unauthorized)?;
    let reservation = app.db().reserve(
        &auth.principal,
        key,
        label,
        &body.profile_id,
        &app.boot,
        app.config.max_sessions,
    )?;
    let id = match reservation {
        Reservation::Conflict => {
            return Err(ApiError(
                StatusCode::CONFLICT,
                "idempotency_conflict",
                "Request key already used.",
            ));
        }
        Reservation::Quota => {
            return Err(ApiError(
                StatusCode::TOO_MANY_REQUESTS,
                "quota",
                "Session quota reached.",
            ));
        }
        Reservation::Existing(id) => {
            return Ok((
                StatusCode::OK,
                Json(app.decorated(app.session(&auth, &id)?)),
            ));
        }
        Reservation::New(id) => id,
    };
    let result = app
        .rpc(
            &body.profile_id,
            WorkerRequest::Create {
                id: Uuid::parse_str(&id).map_err(|_| unavailable())?,
            },
        )
        .await;
    if result.is_err() {
        app.db().audit(
            Some(&auth.principal.id),
            Some(&id),
            "create",
            "failed",
            Some("worker"),
        )?;
        return Err(unavailable());
    }
    app.db().state(&id, "detached")?;
    app.db()
        .audit(Some(&auth.principal.id), Some(&id), "create", "ok", None)?;
    Ok((
        StatusCode::CREATED,
        Json(app.decorated(app.session(&auth, &id)?)),
    ))
}
async fn attach_request(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Api<Json<Value>> {
    let auth = app.auth(&headers, true)?;
    let _guard = app.lifecycle.lock().await;
    let session = app.session(&auth, &id)?;
    if session.owner_id != auth.principal.id {
        return Err(denied());
    }
    if !matches!(session.state.as_str(), "running" | "detached") {
        return Err(missing());
    }
    if app
        .leases
        .lock()
        .expect("lease lock")
        .contains_key(&session.id)
    {
        return Err(conflict());
    }
    Ok(Json(
        json!({"nonce":app.issue(&auth,&session.id,false)?,"expires_in":30}),
    ))
}
async fn takeover(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<Confirm>,
) -> Api<Json<Value>> {
    let auth = app.auth(&headers, true)?;
    if !body.confirm {
        return Err(invalid());
    }
    let _guard = app.lifecycle.lock().await;
    let session = app.session(&auth, &id)?;
    if !matches!(session.state.as_str(), "running" | "detached") {
        return Err(missing());
    }
    app.stop_writer(&session.id).await?;
    app.db()
        .auth(&auth.digest, false)?
        .ok_or_else(unauthorized)?;
    app.nonces
        .lock()
        .expect("nonce lock")
        .retain(|_, n| n.session != session.id);
    app.db().audit(
        Some(&auth.principal.id),
        Some(&session.id),
        "takeover",
        "ok",
        None,
    )?;
    Ok(Json(
        json!({"nonce":app.issue(&auth,&session.id,true)?,"expires_in":30}),
    ))
}
async fn terminate(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<Confirm>,
) -> Api<StatusCode> {
    let auth = app.auth(&headers, true)?;
    if !body.confirm {
        return Err(invalid());
    }
    let _guard = app.lifecycle.lock().await;
    let session = app.session(&auth, &id)?;
    if !session.live() {
        return Err(missing());
    }
    app.stop_writer(&session.id).await?;
    app.db()
        .auth(&auth.digest, false)?
        .ok_or_else(unauthorized)?;
    app.nonces
        .lock()
        .expect("nonce lock")
        .retain(|_, n| n.session != session.id);
    if app
        .rpc(
            &session.profile_id,
            WorkerRequest::Terminate {
                id: Uuid::parse_str(&session.id).map_err(|_| unavailable())?,
            },
        )
        .await
        .is_err()
    {
        app.db().audit(
            Some(&auth.principal.id),
            Some(&session.id),
            "terminate",
            "failed",
            Some("worker"),
        )?;
        return Err(unavailable());
    }
    app.db().state(&session.id, "ended")?;
    app.db().audit(
        Some(&auth.principal.id),
        Some(&session.id),
        "terminate",
        "ok",
        None,
    )?;
    Ok(StatusCode::ACCEPTED)
}

async fn delete_session(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<Confirm>,
) -> Api<StatusCode> {
    let auth = app.auth(&headers, true)?;
    if !body.confirm {
        return Err(invalid());
    }
    let _guard = app.lifecycle.lock().await;
    let session = app.session(&auth, &id)?;
    if session.live() {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "session_active",
            "Terminate or end the session before deleting it.",
        ));
    }
    app.db()
        .auth(&auth.digest, false)?
        .ok_or_else(unauthorized)?;
    if !app.db().delete_finished(&session.id, &auth.principal)? {
        return Err(missing());
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn terminal(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    ws: WebSocketUpgrade,
) -> Api<Response> {
    app.origin(&headers)?;
    let auth = app.auth(&headers, false)?;
    let session = app.session(&auth, &id)?;
    if !matches!(session.state.as_str(), "running" | "detached") {
        return Err(missing());
    }
    if !headers
        .get(header::SEC_WEBSOCKET_PROTOCOL)
        .and_then(|s| s.to_str().ok())
        .is_some_and(|s| s.split(',').any(|p| p.trim() == SUBPROTOCOL))
    {
        return Err(invalid());
    }
    let permit = app.slots.clone().try_acquire_owned().map_err(|_| {
        ApiError(
            StatusCode::TOO_MANY_REQUESTS,
            "quota",
            "Connection quota reached.",
        )
    })?;
    Ok(ws
        .protocols([SUBPROTOCOL])
        .max_frame_size(MAX_INPUT)
        .max_message_size(MAX_INPUT)
        .write_buffer_size(0)
        .max_write_buffer_size(128 * 1024)
        .on_upgrade(move |socket| async move {
            let _permit = permit;
            if let Err(error) =
                socket_session(app.clone(), auth.clone(), session.id.clone(), socket).await
            {
                let _ = app.db().audit(
                    Some(&auth.principal.id),
                    Some(&session.id),
                    "attach",
                    "denied",
                    Some(error.1),
                );
            }
        }))
}

async fn send_ws(socket: &mut WebSocket, message: Message) -> Result<()> {
    timeout(Duration::from_secs(2), socket.send(message)).await??;
    Ok(())
}
async fn policy(socket: &mut WebSocket, code: &'static str) {
    let _ = timeout(Duration::from_secs(1), async {
        socket
            .send(Message::Text(
                json!({"type":"status","state":code}).to_string().into(),
            ))
            .await?;
        socket
            .send(Message::Close(Some(CloseFrame {
                code: 1008,
                reason: code.into(),
            })))
            .await
    })
    .await;
    let _ = timeout(Duration::from_millis(250), socket.recv()).await;
}
async fn socket_session(app: Arc<App>, auth: Auth, id: String, mut socket: WebSocket) -> Api<()> {
    let initial = timeout(Duration::from_secs(5), socket.recv())
        .await
        .ok()
        .flatten()
        .and_then(|r| r.ok());
    let Some(Message::Text(text)) = initial else {
        policy(&mut socket, "denied").await;
        return Err(invalid());
    };
    let Ok(Control::Attach { nonce, size }) = serde_json::from_str::<Control>(&text) else {
        policy(&mut socket, "denied").await;
        return Err(invalid());
    };
    if text.len() > MAX_CONTROL || nonce.len() != 64 || size.validate().is_err() {
        policy(&mut socket, "denied").await;
        return Err(invalid());
    }
    let (lease, mut wire) = {
        let _guard = app.lifecycle.lock().await;
        let valid = app.db().auth(&auth.digest, false)?.is_some();
        if !valid || !app.consume(&auth, &id, &nonce) {
            policy(&mut socket, "authentication_required").await;
            return Err(denied());
        }
        let session = app.session(&auth, &id)?;
        if !matches!(session.state.as_str(), "running" | "detached") {
            policy(&mut socket, "session_interrupted").await;
            return Err(missing());
        }
        let occupied = app.leases.lock().expect("lease lock").contains_key(&id);
        if occupied {
            policy(&mut socket, "controller_conflict").await;
            return Err(conflict());
        }
        let mut wire = app
            .worker(
                &session.profile_id,
                WorkerRequest::Attach {
                    id: Uuid::parse_str(&id).map_err(|_| missing())?,
                    size,
                },
            )
            .await?;
        let reply = timeout(Duration::from_secs(5), wire.next())
            .await
            .ok()
            .flatten()
            .and_then(|result| result.ok());
        if !reply
            .is_some_and(|frame| matches!(parse_json::<WorkerReply>(&frame), Ok(WorkerReply::Ok)))
        {
            policy(&mut socket, "session_interrupted").await;
            return Err(unavailable());
        }
        if app.db().auth(&auth.digest, false)?.is_none() {
            policy(&mut socket, "authentication_required").await;
            return Err(unauthorized());
        }
        let lease = Lease {
            connection: Uuid::new_v4().to_string(),
            actor: auth.principal.id.clone(),
            cancel: CancellationToken::new(),
            done: CancellationToken::new(),
        };
        app.db().state(&id, "running")?;
        app.db()
            .audit(Some(&auth.principal.id), Some(&id), "attach", "ok", None)?;
        app.leases
            .lock()
            .expect("lease lock")
            .insert(id.clone(), lease.clone());
        (lease, wire)
    };
    let result=async {
        send_ws(&mut socket,Message::Text(json!({"type":"status","state":"ready","session_id":id,"connection_id":lease.connection,"role":"writer","protocol":1}).to_string().into())).await?;
        let mut check=interval(Duration::from_secs(1));
        let mut ping=interval(Duration::from_secs(15));
        let mut last_pong=Instant::now();
        loop {
            tokio::select! {
                biased;
                _=lease.cancel.cancelled()=>{
                    let state=if app.db().auth(&auth.digest,false)?.is_none() {"denied"} else {"controller_lost"};
                    policy(&mut socket,state).await; break;
                },
                _=check.tick()=>{
                    if app.db().auth(&auth.digest,false)?.is_none() { policy(&mut socket,"authentication_required").await; break; }
                    if !app.db().session(&id)?.is_some_and(|s|s.live()) { policy(&mut socket,"session_interrupted").await; break; }
                },
                _=ping.tick()=>{
                    if last_pong.elapsed()>Duration::from_secs(30) {break;}
                    send_ws(&mut socket,Message::Ping(Default::default())).await?;
                },
                incoming=socket.recv()=>match incoming {
                    Some(Ok(Message::Binary(data))) if data.len()<=MAX_INPUT=>{
                        if app.db().auth(&auth.digest,true)?.is_none() || lease.cancel.is_cancelled() { policy(&mut socket,"authentication_required").await; break; }
                        timeout(Duration::from_secs(2),wire.send(data_frame(DATA,&data))).await??;
                    },
                    Some(Ok(Message::Text(text))) if text.len()<=MAX_CONTROL=>{
                        if app.db().auth(&auth.digest,true)?.is_none() || lease.cancel.is_cancelled() { policy(&mut socket,"authentication_required").await; break; }
                        match serde_json::from_str::<Control>(&text) {
                            Ok(control @ Control::Resize{size}) if size.validate().is_ok()=>timeout(Duration::from_secs(2),wire.send(json_frame(&control)?)).await??,
                            _=>{policy(&mut socket,"denied").await;break;},
                        }
                    },
                    Some(Ok(Message::Pong(_)))=>last_pong=Instant::now(),
                    Some(Ok(Message::Ping(_)))=>{},
                    _=>break,
                },
                incoming=wire.next()=>match incoming {
                    Some(Ok(frame)) if frame.first()==Some(&DATA)=>send_ws(&mut socket,Message::Binary(frame.freeze().slice(1..))).await?,
                    Some(Ok(frame)) if matches!(parse_json::<WorkerReply>(&frame),Ok(WorkerReply::Ended))=>{
                        app.db().state(&id,"ended")?;
                        app.db().audit(Some(&auth.principal.id),Some(&id),"exit","ok",None)?;
                        send_ws(&mut socket,Message::Text(json!({"type":"status","state":"session_ended"}).to_string().into())).await?;
                        break;
                    },
                    _=>break,
                },
            }
        }
        Ok::<_,anyhow::Error>(())
    }.await;
    drop(wire);
    {
        let mut leases = app.leases.lock().expect("lease lock");
        if leases
            .get(&id)
            .is_some_and(|l| l.connection == lease.connection)
        {
            leases.remove(&id);
            let _ = app.db().state(&id, "detached");
        }
    }
    lease.done.cancel();
    let _ = app
        .db()
        .audit(Some(&auth.principal.id), Some(&id), "detach", "ok", None);
    let _ = send_ws(&mut socket, Message::Close(None)).await;
    result.map_err(Into::into)
}

async fn index() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        include_bytes!("../../../web/dist/index.html").as_slice(),
    )
}
async fn js() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_bytes!("../../../web/dist/assets/app.js").as_slice(),
    )
}
async fn css() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        include_bytes!("../../../web/dist/assets/app.css").as_slice(),
    )
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt().with_target(false).init();
    unsafe { libc::umask(0o077) };
    let args = Args::parse();
    let config = Config::load(&args.config)?;
    let uid = unsafe { libc::geteuid() };
    ensure!(
        uid != 0 && (uid != config.worker_uid || config.local_development),
        "separate non-root service identity required"
    );
    if let Some(owner) = &config.owner_profile {
        ensure!(
            uid != owner.worker_uid || config.local_development,
            "separate owner worker identity required"
        );
    }
    if !config.local_development {
        let parent = config
            .database
            .parent()
            .ok_or_else(|| anyhow::anyhow!("database directory missing"))?;
        let dir = std::fs::symlink_metadata(parent)?;
        ensure!(
            dir.is_dir() && dir.uid() == uid && dir.mode() & 0o077 == 0,
            "database directory must be private and owned by the service account"
        );
        if config.database.exists() {
            let file = std::fs::symlink_metadata(&config.database)?;
            ensure!(
                file.is_file() && file.uid() == uid && file.mode() & 0o077 == 0,
                "database must be private and owned by the service account"
            );
        }
    }
    let mut store = Store::open(&config.database)?;
    if let Some(owner) = &config.owner_profile {
        ensure!(
            store
                .principals()?
                .iter()
                .any(|principal| principal.id == owner.principal_id && principal.owner()),
            "owner profile must bind to an enrolled Owner principal"
        );
    }
    match args.command.unwrap_or(Command::Serve) {
        Command::Enroll { name, role, days } => {
            let (id, key) = store.enroll(&name, &role, days, !config.local_development)?;
            println!("Principal: {id}\nAccess key (store securely): {key}");
            return Ok(());
        }
        Command::Rotate { id, days } => {
            println!("Access key (store securely): {}", store.rotate(&id, days)?);
            return Ok(());
        }
        Command::Revoke { id } => {
            ensure!(store.revoke(None, &id)?, "principal unavailable");
            return Ok(());
        }
        Command::Principals => {
            println!("{}", serde_json::to_string_pretty(&store.principals()?)?);
            return Ok(());
        }
        Command::Serve => {}
    }
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")?
        .trim()
        .to_owned();
    store.interrupt_previous_boot(&boot)?;
    let app = Arc::new(App {
        boot,
        started: Instant::now(),
        slots: Arc::new(Semaphore::new(config.max_connections)),
        config,
        store: Mutex::new(store),
        lifecycle: AsyncMutex::new(()),
        leases: Mutex::new(HashMap::new()),
        nonces: Mutex::new(HashMap::new()),
        login_attempts: Mutex::new((Instant::now(), 0)),
    });
    let _ = app.reconcile().await;
    let reconciler = app.clone();
    tokio::spawn(async move {
        let mut tick = interval(Duration::from_secs(5));
        loop {
            tick.tick().await;
            if reconciler.reconcile().await.is_err() {
                tracing::warn!("worker reconciliation unavailable");
            }
            let _ = reconciler.db().prune(reconciler.config.audit_days);
        }
    });
    let router = Router::new()
        .route("/", get(index))
        .route("/assets/app.js", get(js))
        .route("/assets/app.css", get(css))
        .route("/healthz", get(|| async { Json(json!({"status":"ok"})) }))
        .route("/api/v1/login", post(login))
        .route("/api/v1/me", get(me))
        .route("/api/v1/logout", post(logout))
        .route("/api/v1/status", get(status))
        .route("/api/v1/admin/principals", get(principals))
        .route("/api/v1/admin/principals/{id}/revoke", post(revoke))
        .route("/api/v1/sessions", get(sessions).post(create))
        .route("/api/v1/sessions/{id}", get(detail))
        .route("/api/v1/sessions/{id}/attach", post(attach_request))
        .route("/api/v1/sessions/{id}/takeover", post(takeover))
        .route("/api/v1/sessions/{id}/terminate", post(terminate))
        .route("/api/v1/sessions/{id}/delete", post(delete_session))
        .route("/api/v1/sessions/{id}/terminal", get(terminal))
        .layer(DefaultBodyLimit::max(MAX_CONTROL))
        .layer(middleware::from_fn_with_state(app.clone(), security))
        .with_state(app.clone());
    let listener = TcpListener::bind(&app.config.listen).await?;
    tracing::info!("SuperJar Terminal listening on loopback");
    axum::serve(listener, router).await?;
    Ok(())
}
