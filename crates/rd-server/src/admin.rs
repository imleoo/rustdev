//! 运营后台：只监听环回地址的 HTTP 接口与网页，用持有者令牌认证。
//!
//! 不直接暴露公网：运营人员经 SSH 隧道访问。接口只做账号与设备的查询、停用、删除、配置与审计查看，
//! 终端内容 server 本来就看不到，这里自然也看不到。

use crate::accounts::{AdminError, Effect, Tunables};
use crate::Hub;
use axum::{
    extract::{Path, Query, Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::json;
use std::sync::{atomic::Ordering, Arc};
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;

pub struct AdminOpts {
    pub listener: TcpListener,
    /// 持有者令牌。至少 24 个字符，调用方负责生成与保管。
    pub token: String,
}

struct AdminState {
    hub: Arc<Hub>,
    token: String,
}

type S = State<Arc<AdminState>>;

const INDEX_HTML: &str = include_str!("admin_ui/index.html");
const APP_JS: &str = include_str!("admin_ui/app.js");

pub async fn serve(hub: Arc<Hub>, opts: AdminOpts) -> anyhow::Result<()> {
    anyhow::ensure!(opts.token.len() >= 24, "admin token too short");
    anyhow::ensure!(opts.listener.local_addr()?.ip().is_loopback(), "the admin interface may only listen on a loopback address");
    let st = Arc::new(AdminState { hub, token: opts.token });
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
        .route("/", get(|| async { asset("text/html; charset=utf-8", INDEX_HTML) }))
        .route("/app.js", get(|| async { asset("text/javascript; charset=utf-8", APP_JS) }))
        .route("/metrics", get(metrics).layer(middleware::from_fn_with_state(st.clone(), guard)))
        .nest("/api", api)
        .with_state(st);
    axum::serve(opts.listener, app).await?;
    Ok(())
}

fn asset(ctype: &'static str, body: &'static str) -> Response {
    let mut r = body.into_response();
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(ctype));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    r
}

fn host_is_loopback(h: &HeaderMap) -> bool {
    let Some(host) = h.get(header::HOST).and_then(|v| v.to_str().ok()) else { return false };
    let name = host.rsplit_once(':').filter(|(_, p)| p.bytes().all(|b| b.is_ascii_digit())).map_or(host, |(n, _)| n);
    matches!(name, "127.0.0.1" | "localhost" | "[::1]")
}

/// 认证与防 DNS 重绑定：Host 必须是环回名，令牌用常量时间比较。
async fn guard(State(st): S, req: Request, next: Next) -> Response {
    if !host_is_loopback(req.headers()) {
        return (StatusCode::FORBIDDEN, "bad host").into_response();
    }
    let given = req.headers().get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("");
    if !bool::from(given.as_bytes().ct_eq(st.token.as_bytes())) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let mut r = next.run(req).await;
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

fn accounts(st: &AdminState) -> Result<&Arc<crate::accounts::Accounts>, Response> {
    st.hub.accounts.as_ref().ok_or_else(|| (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"error": "accounts are not enabled"}))).into_response())
}

fn fail(e: AdminError) -> Response {
    match e {
        AdminError::NotFound => (StatusCode::NOT_FOUND, Json(json!({"error": "not found"}))).into_response(),
        AdminError::Invalid(m) => (StatusCode::BAD_REQUEST, Json(json!({"error": m}))).into_response(),
        AdminError::Internal => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "internal error"}))).into_response(),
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
    let (total, rows) = a.list_users(q.q.as_deref(), q.offset.unwrap_or(0), q.limit.unwrap_or(50), &|d: &[u8]| hub.is_online(d)).await;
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
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "add ?confirm=<id> to delete an account"}))).into_response();
    }
    done(&st, a.admin_delete_user(id).await).await
}

async fn remove_device(State(st): S, Path(id): Path<String>) -> Response {
    let a = acc!(st);
    let Ok(dev) = hex::decode(&id) else { return fail(AdminError::Invalid("device id must be hex".into())) };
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
    put("rustdev_uptime_seconds", "Seconds since start", "gauge", vec![(String::new(), m.started.elapsed().as_secs())]);
    put("rustdev_online_devices_now", "Devices connected right now", "gauge", vec![(String::new(), hub.devices.lock().unwrap().len() as u64)]);
    put("rustdev_active_routes", "Established device-to-device connections", "gauge", vec![(String::new(), hub.conns.lock().unwrap().len() as u64)]);
    put("rustdev_device_connections_total", "Authenticated device connections", "counter", vec![(String::new(), m.device_connections.load(Ordering::Relaxed))]);
    put(
        "rustdev_routes_total",
        "Route requests by result",
        "counter",
        vec![("{result=\"ok\"}".into(), m.routes_ok.load(Ordering::Relaxed)), ("{result=\"denied\"}".into(), m.routes_denied.load(Ordering::Relaxed))],
    );
    put("rustdev_ctl_requests_total", "Account control requests received", "counter", vec![(String::new(), m.ctl_requests.load(Ordering::Relaxed))]);
    put("rustdev_ctl_rate_limited_total", "Account control requests rejected by the per-connection limiter", "counter", vec![(String::new(), m.ctl_rate_limited.load(Ordering::Relaxed))]);
    if let Some(a) = &hub.accounts {
        let o = a.overview(&|d: &[u8]| hub.is_online(d)).await;
        put("rustdev_users", "Registered accounts", "gauge", vec![(String::new(), o.users as u64)]);
        put("rustdev_users_suspended", "Suspended accounts", "gauge", vec![(String::new(), o.suspended_users as u64)]);
        put("rustdev_registered_devices", "Registered devices by kind", "gauge", vec![("{kind=\"host\"}".into(), o.hosts as u64), ("{kind=\"phone\"}".into(), o.phones as u64)]);
        put("rustdev_registered_devices_online", "Registered devices currently online", "gauge", vec![(String::new(), o.online_devices as u64)]);
        put("rustdev_codes_sent_24h", "Verification codes sent in the rolling 24h window", "gauge", vec![("{channel=\"sms\"}".into(), o.sms_sent_24h as u64), ("{channel=\"email\"}".into(), o.email_sent_24h as u64)]);
        put("rustdev_codes_daily_cap", "Configured rolling 24h cap", "gauge", vec![("{channel=\"sms\"}".into(), o.sms_daily_cap as u64), ("{channel=\"email\"}".into(), o.email_daily_cap as u64)]);
    }
    let mut r = out.into_response();
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain; version=0.0.4"));
    r
}
