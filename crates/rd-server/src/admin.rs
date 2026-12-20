//! 运营后台：只监听环回地址的 HTTP 接口与网页，用持有者令牌认证。
//!
//! 本身不监听公网：运营人员经 SSH 隧道访问，或经本机的反向代理（nginx）公开访问。后者要用
//! `allowed_hosts` 放行代理转来的 Host（域名），并靠代理传来的 `X-Real-IP` 区分来源做失败限流。
//! 接口只做账号与设备的查询、停用、删除、配置与审计查看，终端内容 server 本来就看不到，这里自然也看不到。

use crate::accounts::{AdminError, Effect, Tunables};
use crate::Hub;
use axum::{
    extract::{ConnectInfo, Path, Query, Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{atomic::Ordering, Arc, Mutex},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;

pub struct AdminOpts {
    pub listener: TcpListener,
    /// 持有者令牌。至少 24 个字符，调用方负责生成与保管。
    pub token: String,
    /// 除环回名之外额外放行的 Host（域名，不含端口）。经反向代理公开访问时填站点域名；默认空。
    pub allowed_hosts: Vec<String>,
}

impl AdminOpts {
    pub fn new(listener: TcpListener, token: String) -> Self {
        Self {
            listener,
            token,
            allowed_hosts: vec![],
        }
    }
}

struct AdminState {
    hub: Arc<Hub>,
    token: String,
    allowed_hosts: Vec<String>,
    gate: Mutex<AuthGate>,
}

/// 令牌猜测限流：同一来源 IP 在 [`WINDOW`] 内失败 [`MAX_FAILS`] 次就锁定 [`LOCK`]。
/// 锁定期间连正确的令牌也不受理（和设备码认领的限制一致）。令牌本身是 256 位随机数，
/// 这层限流防的是公开访问后的扫描与消耗资源，不是靠它挡暴力破解。
const MAX_FAILS: u32 = 8;
const WINDOW: Duration = Duration::from_secs(600);
const LOCK: Duration = Duration::from_secs(900);
/// 最多同时跟踪多少个来源；满了就清空，宁可放过也不让表无限增长。
const MAX_TRACKED: usize = 10_000;

#[derive(Default)]
struct AuthGate {
    entries: HashMap<IpAddr, GateEntry>,
}

struct GateEntry {
    fails: u32,
    window_start: Instant,
    locked_until: Option<Instant>,
}

impl AuthGate {
    /// 来源被锁定则返回还要等多久。
    fn locked(&self, ip: IpAddr, now: Instant) -> Option<Duration> {
        self.entries
            .get(&ip)
            .and_then(|e| e.locked_until)
            .and_then(|u| u.checked_duration_since(now))
            .filter(|d| !d.is_zero())
    }

    /// 记一次失败；这一次触发了锁定则返回 true。
    fn fail(&mut self, ip: IpAddr, now: Instant) -> bool {
        self.entries.retain(|_, e| {
            e.locked_until.is_some_and(|u| u > now) || now < e.window_start + WINDOW
        });
        if self.entries.len() >= MAX_TRACKED {
            self.entries.clear();
        }
        let e = self.entries.entry(ip).or_insert(GateEntry {
            fails: 0,
            window_start: now,
            locked_until: None,
        });
        if now >= e.window_start + WINDOW {
            *e = GateEntry {
                fails: 0,
                window_start: now,
                locked_until: None,
            };
        }
        e.fails += 1;
        if e.fails >= MAX_FAILS && e.locked_until.is_none_or(|u| u <= now) {
            e.locked_until = Some(now + LOCK);
            e.fails = 0;
            e.window_start = now;
            return true;
        }
        false
    }

    /// 令牌正确：清掉这个来源的失败记录。
    fn ok(&mut self, ip: IpAddr) {
        self.entries.remove(&ip);
    }
}

type S = State<Arc<AdminState>>;

const INDEX_HTML: &str = include_str!("admin_ui/index.html");
const APP_JS: &str = include_str!("admin_ui/app.js");

pub async fn serve(hub: Arc<Hub>, opts: AdminOpts) -> anyhow::Result<()> {
    anyhow::ensure!(opts.token.len() >= 24, "admin token too short");
    anyhow::ensure!(
        opts.listener.local_addr()?.ip().is_loopback(),
        "the admin interface may only listen on a loopback address"
    );
    let allowed_hosts = opts
        .allowed_hosts
        .iter()
        .map(|h| h.trim().to_ascii_lowercase())
        .filter(|h| !h.is_empty())
        .collect();
    let st = Arc::new(AdminState {
        hub,
        token: opts.token,
        allowed_hosts,
        gate: Mutex::new(AuthGate::default()),
    });
    let api = Router::new()
        .route("/overview", get(overview))
        .route("/users", get(users))
        .route("/users/{id}", get(user).delete(delete_user))
        .route("/users/{id}/suspend", post(suspend))
        .route("/users/{id}/unsuspend", post(unsuspend))
        .route("/devices/{id}", delete(remove_device))
        .route("/audit", get(audit))
        .route("/settings", get(get_settings).put(put_settings))
        .route("/backup", post(backup))
        .layer(middleware::from_fn_with_state(st.clone(), guard));
    let app = Router::new()
        .route(
            "/",
            get(|| async { asset("text/html; charset=utf-8", INDEX_HTML) }),
        )
        .route(
            "/app.js",
            get(|| async { asset("text/javascript; charset=utf-8", APP_JS) }),
        )
        .route(
            "/metrics",
            get(metrics).layer(middleware::from_fn_with_state(st.clone(), guard)),
        )
        .nest("/api", api)
        .with_state(st);
    axum::serve(
        opts.listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await?;
    Ok(())
}

fn asset(ctype: &'static str, body: &'static str) -> Response {
    let mut r = body.into_response();
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(ctype));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    r
}

/// Host 是否放行：环回名，或运营者显式配置的域名。其他一律拒绝（防 DNS 重绑定）。
fn host_allowed(h: &HeaderMap, allowed: &[String]) -> bool {
    let Some(host) = h.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let name = host
        .rsplit_once(':')
        .filter(|(_, p)| p.bytes().all(|b| b.is_ascii_digit()))
        .map_or(host, |(n, _)| n)
        .to_ascii_lowercase();
    matches!(name.as_str(), "127.0.0.1" | "localhost" | "[::1]") || allowed.contains(&name)
}

/// 认证：Host 白名单、按来源 IP 的失败限流、令牌常量时间比较。
async fn guard(
    State(st): S,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
    next: Next,
) -> Response {
    if !host_allowed(req.headers(), &st.allowed_hosts) {
        return (StatusCode::FORBIDDEN, "bad host").into_response();
    }
    // 连接来自环回（反向代理或 SSH 隧道），代理会写入真实来源的 X-Real-IP
    let ip = crate::client_ip(peer, req.headers());
    if let Some(wait) = st.gate.lock().unwrap().locked(ip, Instant::now()) {
        let mut r = (StatusCode::TOO_MANY_REQUESTS, "too many failed attempts").into_response();
        r.headers_mut().insert(
            header::RETRY_AFTER,
            HeaderValue::from(wait.as_secs().max(1)),
        );
        return r;
    }
    let given = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    if !bool::from(given.as_bytes().ct_eq(st.token.as_bytes())) {
        if st.gate.lock().unwrap().fail(ip, Instant::now()) {
            tracing::warn!(
                "admin: {MAX_FAILS} failed token attempts from {ip}, locked for {}s",
                LOCK.as_secs()
            );
        }
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    st.gate.lock().unwrap().ok(ip);
    let mut r = next.run(req).await;
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

fn accounts(st: &AdminState) -> Result<&Arc<crate::accounts::Accounts>, Response> {
    st.hub.accounts.as_ref().ok_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": "accounts are not enabled"})),
        )
            .into_response()
    })
}

fn fail(e: AdminError) -> Response {
    match e {
        AdminError::NotFound => {
            (StatusCode::NOT_FOUND, Json(json!({"error": "not found"}))).into_response()
        }
        AdminError::Invalid(m) => {
            (StatusCode::BAD_REQUEST, Json(json!({"error": m}))).into_response()
        }
        AdminError::Internal => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": "internal error"})),
        )
            .into_response(),
    }
}

macro_rules! acc {
    ($st:expr) => {
        match accounts(&$st) {
            Ok(a) => a.clone(),
            Err(r) => return r,
        }
    };
}

async fn overview(State(st): S) -> Response {
    let a = acc!(st);
    let hub = st.hub.clone();
    Json(a.overview(&|d: &[u8]| hub.is_online(d)).await).into_response()
}

#[derive(Deserialize)]
struct UsersQuery {
    q: Option<String>,
    offset: Option<usize>,
    limit: Option<usize>,
}

async fn users(State(st): S, Query(q): Query<UsersQuery>) -> Response {
    let a = acc!(st);
    let hub = st.hub.clone();
    let (total, rows) = a
        .list_users(
            q.q.as_deref(),
            q.offset.unwrap_or(0),
            q.limit.unwrap_or(50),
            &|d: &[u8]| hub.is_online(d),
        )
        .await;
    Json(json!({"total": total, "users": rows})).into_response()
}

async fn user(State(st): S, Path(id): Path<u64>) -> Response {
    let a = acc!(st);
    let hub = st.hub.clone();
    match a.user_detail(id, &|d: &[u8]| hub.is_online(d)) {
        Ok(d) => Json(d).into_response(),
        Err(e) => fail(e),
    }
}

#[derive(Deserialize, Default)]
struct SuspendBody {
    #[serde(default)]
    reason: String,
}

async fn suspend(State(st): S, Path(id): Path<u64>, body: Option<Json<SuspendBody>>) -> Response {
    let a = acc!(st);
    let reason = body.map(|b| b.0.reason).unwrap_or_default();
    done(&st, a.admin_suspend(id, &reason).await).await
}

async fn unsuspend(State(st): S, Path(id): Path<u64>) -> Response {
    let a = acc!(st);
    done(&st, a.admin_unsuspend(id).await).await
}

#[derive(Deserialize)]
struct Confirm {
    confirm: Option<u64>,
}

/// 删除账号不可恢复：必须在查询参数里重复一遍账号编号，避免手滑或脚本误调用。
async fn delete_user(State(st): S, Path(id): Path<u64>, Query(c): Query<Confirm>) -> Response {
    let a = acc!(st);
    if c.confirm != Some(id) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "add ?confirm=<id> to delete an account"})),
        )
            .into_response();
    }
    done(&st, a.admin_delete_user(id).await).await
}

async fn remove_device(State(st): S, Path(id): Path<String>) -> Response {
    let a = acc!(st);
    let Ok(dev) = hex::decode(&id) else {
        return fail(AdminError::Invalid("device id must be hex".into()));
    };
    done(&st, a.admin_remove_device(&dev).await).await
}

async fn done(st: &AdminState, r: Result<Vec<Effect>, AdminError>) -> Response {
    match r {
        Ok(effects) => {
            st.hub.apply_effects(effects).await;
            Json(json!({"ok": true})).into_response()
        }
        Err(e) => fail(e),
    }
}

#[derive(Deserialize)]
struct AuditQuery {
    limit: Option<usize>,
}

async fn audit(State(st): S, Query(q): Query<AuditQuery>) -> Response {
    let a = acc!(st);
    Json(json!({"events": a.audit_recent(q.limit.unwrap_or(200)).await})).into_response()
}

async fn get_settings(State(st): S) -> Response {
    let a = acc!(st);
    Json(a.tunables()).into_response()
}

async fn put_settings(State(st): S, Json(t): Json<Tunables>) -> Response {
    let a = acc!(st);
    match a.set_tunables(t).await {
        Ok(t) => Json(t).into_response(),
        Err(e) => fail(e),
    }
}

/// 立即做一次备份，返回备份所在目录（在服务器上，不下载）。
async fn backup(State(st): S) -> Response {
    let a = acc!(st);
    match a.backup().await {
        Ok(p) => Json(json!({"ok": true, "path": p.display().to_string()})).into_response(),
        Err(e) => {
            tracing::error!("backup failed: {e:#}");
            fail(AdminError::Internal)
        }
    }
}

async fn metrics(State(st): S) -> Response {
    let hub = st.hub.clone();
    let m = &hub.metrics;
    let mut out = String::new();
    let mut put = |name: &str, help: &str, kind: &str, lines: Vec<(String, u64)>| {
        out.push_str(&format!("# HELP {name} {help}\n# TYPE {name} {kind}\n"));
        for (labels, v) in lines {
            out.push_str(&format!("{name}{labels} {v}\n"));
        }
    };
    put(
        "rustdev_uptime_seconds",
        "Seconds since start",
        "gauge",
        vec![(String::new(), m.started.elapsed().as_secs())],
    );
    put(
        "rustdev_online_devices_now",
        "Devices connected right now",
        "gauge",
        vec![(String::new(), hub.devices.lock().unwrap().len() as u64)],
    );
    put(
        "rustdev_active_routes",
        "Established device-to-device connections",
        "gauge",
        vec![(String::new(), hub.conns.lock().unwrap().len() as u64)],
    );
    put(
        "rustdev_device_connections_total",
        "Authenticated device connections",
        "counter",
        vec![(String::new(), m.device_connections.load(Ordering::Relaxed))],
    );
    put(
        "rustdev_routes_total",
        "Route requests by result",
        "counter",
        vec![
            (
                "{result=\"ok\"}".into(),
                m.routes_ok.load(Ordering::Relaxed),
            ),
            (
                "{result=\"denied\"}".into(),
                m.routes_denied.load(Ordering::Relaxed),
            ),
        ],
    );
    put(
        "rustdev_ctl_requests_total",
        "Account control requests received",
        "counter",
        vec![(String::new(), m.ctl_requests.load(Ordering::Relaxed))],
    );
    put(
        "rustdev_ctl_rate_limited_total",
        "Account control requests rejected by the per-connection limiter",
        "counter",
        vec![(String::new(), m.ctl_rate_limited.load(Ordering::Relaxed))],
    );
    if let Some(a) = &hub.accounts {
        let o = a.overview(&|d: &[u8]| hub.is_online(d)).await;
        put(
            "rustdev_users",
            "Registered accounts",
            "gauge",
            vec![(String::new(), o.users as u64)],
        );
        put(
            "rustdev_users_suspended",
            "Suspended accounts",
            "gauge",
            vec![(String::new(), o.suspended_users as u64)],
        );
        put(
            "rustdev_registered_devices",
            "Registered devices by kind",
            "gauge",
            vec![
                ("{kind=\"host\"}".into(), o.hosts as u64),
                ("{kind=\"phone\"}".into(), o.phones as u64),
            ],
        );
        put(
            "rustdev_registered_devices_online",
            "Registered devices currently online",
            "gauge",
            vec![(String::new(), o.online_devices as u64)],
        );
        put(
            "rustdev_codes_sent_24h",
            "Verification codes sent in the rolling 24h window",
            "gauge",
            vec![
                ("{channel=\"sms\"}".into(), o.sms_sent_24h as u64),
                ("{channel=\"email\"}".into(), o.email_sent_24h as u64),
            ],
        );
        put(
            "rustdev_codes_daily_cap",
            "Configured rolling 24h cap",
            "gauge",
            vec![
                ("{channel=\"sms\"}".into(), o.sms_daily_cap as u64),
                ("{channel=\"email\"}".into(), o.email_daily_cap as u64),
            ],
        );
    }
    let mut r = out.into_response();
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; version=0.0.4"),
    );
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(n: u8) -> IpAddr {
        IpAddr::from([198, 51, 100, n])
    }

    #[test]
    fn locks_after_max_failures_and_unlocks_when_the_time_is_up() {
        let (mut g, t0) = (AuthGate::default(), Instant::now());
        for i in 1..MAX_FAILS {
            assert!(!g.fail(ip(1), t0), "第 {i} 次还不该锁定");
            assert!(g.locked(ip(1), t0).is_none());
        }
        assert!(g.fail(ip(1), t0), "第 {MAX_FAILS} 次触发锁定");
        assert_eq!(g.locked(ip(1), t0), Some(LOCK));
        assert!(g
            .locked(ip(1), t0 + LOCK - Duration::from_secs(1))
            .is_some());
        assert!(g.locked(ip(1), t0 + LOCK).is_none(), "到点解锁");
        assert!(g.locked(ip(2), t0).is_none(), "别的来源不受影响");
    }

    #[test]
    fn failures_outside_the_window_do_not_add_up() {
        let (mut g, t0) = (AuthGate::default(), Instant::now());
        for _ in 0..MAX_FAILS - 1 {
            g.fail(ip(1), t0);
        }
        // 窗口过后再失败一次：重新计数，不锁定
        assert!(!g.fail(ip(1), t0 + WINDOW + Duration::from_secs(1)));
        assert!(g
            .locked(ip(1), t0 + WINDOW + Duration::from_secs(1))
            .is_none());
    }

    #[test]
    fn a_correct_token_resets_the_count() {
        let (mut g, t0) = (AuthGate::default(), Instant::now());
        for _ in 0..MAX_FAILS - 1 {
            g.fail(ip(1), t0);
        }
        g.ok(ip(1));
        assert!(!g.fail(ip(1), t0), "清零后重新数");
    }

    #[test]
    fn the_table_is_bounded_and_expired_entries_are_dropped() {
        let (mut g, t0) = (AuthGate::default(), Instant::now());
        for n in 0..=255u8 {
            for m in 0..40u8 {
                g.fail(IpAddr::from([10, 0, m, n]), t0);
            }
        }
        assert!(g.entries.len() <= MAX_TRACKED);
        g.fail(ip(1), t0 + WINDOW + LOCK + Duration::from_secs(1));
        assert_eq!(g.entries.len(), 1, "过期的记录在下一次失败时被清掉");
    }

    #[test]
    fn host_matching_is_exact_and_case_insensitive() {
        let mut h = HeaderMap::new();
        let allowed = vec!["ops.example.com".to_string()];
        for (host, want) in [
            ("ops.example.com", true),
            ("OPS.example.com:443", true),
            ("127.0.0.1:18444", true),
            ("localhost", true),
            ("[::1]:1", true),
            ("ops.example.com.evil", false),
            ("evil.com", false),
            ("", false),
        ] {
            h.insert(header::HOST, HeaderValue::from_str(host).unwrap());
            assert_eq!(host_allowed(&h, &allowed), want, "{host:?}");
        }
        assert!(!host_allowed(&HeaderMap::new(), &allowed), "没有 Host 头");
    }
}
