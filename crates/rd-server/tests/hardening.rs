//! 公网入口的防护：配对校验、配对窗口、IP 限流、握手并发上限、空闲超时、单设备配额。

use futures_util::StreamExt;
use rd_core::{
    link::Link,
    noise::Identity,
    wire::{Frame, FrameType},
};
use rd_server::{serve, Limits, ServerOpts};
use std::time::Duration;
use tokio::{net::TcpListener, time::timeout};
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Error as WsError};

const T: Duration = Duration::from_secs(10);

async fn start(limits: Limits) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    tokio::spawn(serve(listener, ServerOpts { identity: Identity::generate().unwrap(), tap: None, limits , accounts: None, admin: None }));
    url
}

/// 连接并等 server 登记该设备（Ping 往返）。
async fn online(url: &str, id: &Identity) -> Link {
    let mut l = Link::connect(url, id, None).await.unwrap();
    ping(&mut l).await;
    l
}

async fn ping(l: &mut Link) {
    l.tx.send(Frame::new(FrameType::Ping, 0, vec![])).await.unwrap();
    loop {
        let f = timeout(T, l.rx.recv()).await.unwrap().expect("链路意外关闭");
        if f.ftype == FrameType::Ping {
            return;
        }
    }
}

/// 发起路由，返回 Ok(conn_id) 或 server 返回的错误文字。
async fn route(l: &mut Link, dst: &[u8]) -> Result<u64, String> {
    l.tx.send(Frame::new(FrameType::Route, 0, dst.to_vec())).await.unwrap();
    loop {
        let f = timeout(T, l.rx.recv()).await.map_err(|_| "timeout")?.ok_or("link closed")?;
        match f.ftype {
            FrameType::ConnOpen => return Ok(f.conn_id),
            FrameType::Error => return Err(String::from_utf8_lossy(&f.payload).into()),
            _ => {}
        }
    }
}

fn strict() -> Limits {
    Limits::default()
}

#[tokio::test]
async fn unpaired_route_is_refused_until_the_host_allows_it() {
    let url = start(strict()).await;
    let (h, a, b) = (Identity::generate().unwrap(), Identity::generate().unwrap(), Identity::generate().unwrap());
    let mut host = online(&url, &h).await;
    let mut app = online(&url, &a).await;
    let mut other = online(&url, &b).await;

    assert_eq!(route(&mut app, &h.public).await.unwrap_err(), "not paired");

    host.tx.send(Frame::new(FrameType::Allow, 0, a.public.clone())).await.unwrap();
    ping(&mut host).await; // 同一连接上 Allow 先于 Ping 被处理

    assert!(route(&mut app, &h.public).await.is_ok(), "被 host 允许后应可路由");
    assert_eq!(route(&mut other, &h.public).await.unwrap_err(), "not paired", "未被允许的设备仍被拒绝");
}

#[tokio::test]
async fn allow_only_grants_access_to_the_sender_itself() {
    // 攻击者 X 想给自己授权访问 H：它只能声明"X 允许 A 访问 X"，对 H 没有任何效力
    let url = start(strict()).await;
    let (h, x, a) = (Identity::generate().unwrap(), Identity::generate().unwrap(), Identity::generate().unwrap());
    let _host = online(&url, &h).await;
    let mut attacker = online(&url, &x).await;
    attacker.tx.send(Frame::new(FrameType::Allow, 0, x.public.clone())).await.unwrap();
    attacker.tx.send(Frame::new(FrameType::Allow, 0, a.public.clone())).await.unwrap();
    ping(&mut attacker).await;
    assert_eq!(route(&mut attacker, &h.public).await.unwrap_err(), "not paired");
}

#[tokio::test]
async fn pairing_window_admits_strangers_then_closes() {
    let url = start(strict()).await;
    let (h, a, b) = (Identity::generate().unwrap(), Identity::generate().unwrap(), Identity::generate().unwrap());
    let mut host = online(&url, &h).await;
    let mut stranger = online(&url, &a).await;
    let mut late = online(&url, &b).await;

    assert_eq!(route(&mut stranger, &h.public).await.unwrap_err(), "not paired");

    host.tx.send(Frame::new(FrameType::PairWindow, 0, 30u16.to_be_bytes().to_vec())).await.unwrap();
    ping(&mut host).await;
    assert!(route(&mut stranger, &h.public).await.is_ok(), "窗口内陌生设备可以路由到 host");

    host.tx.send(Frame::new(FrameType::PairWindow, 0, 0u16.to_be_bytes().to_vec())).await.unwrap();
    ping(&mut host).await;
    assert_eq!(route(&mut late, &h.public).await.unwrap_err(), "not paired", "窗口关闭后恢复拒绝");
}

#[tokio::test]
async fn pairing_window_expires_on_its_own_and_is_capped() {
    let url = start(Limits { max_pair_window: Duration::from_secs(1), ..strict() }).await;
    let (h, a) = (Identity::generate().unwrap(), Identity::generate().unwrap());
    let mut host = online(&url, &h).await;
    let mut app = online(&url, &a).await;
    // host 请求 600 秒，但上限只有 1 秒
    host.tx.send(Frame::new(FrameType::PairWindow, 0, 600u16.to_be_bytes().to_vec())).await.unwrap();
    ping(&mut host).await;
    assert!(route(&mut app, &h.public).await.is_ok());
    tokio::time::sleep(Duration::from_millis(1400)).await;
    assert_eq!(route(&mut app, &h.public).await.unwrap_err(), "not paired", "超过上限后窗口必须自动失效");
}

#[tokio::test]
async fn pairing_window_closes_when_the_host_disconnects() {
    let url = start(strict()).await;
    let (h, a) = (Identity::generate().unwrap(), Identity::generate().unwrap());
    let mut host = online(&url, &h).await;
    let mut app = online(&url, &a).await;
    host.tx.send(Frame::new(FrameType::PairWindow, 0, 60u16.to_be_bytes().to_vec())).await.unwrap();
    ping(&mut host).await;
    drop(host);
    tokio::time::sleep(Duration::from_millis(400)).await;
    // 窗口随 host 掉线而移除；host 之后重新上线也不应恢复旧窗口
    let _host2 = online(&url, &h).await;
    assert_eq!(route(&mut app, &h.public).await.unwrap_err(), "not paired");
}

#[tokio::test]
async fn idle_connection_is_closed_but_pings_keep_it_alive() {
    let url = start(Limits { idle_timeout: Duration::from_secs(1), ..strict() }).await;
    let (quiet, busy) = (Identity::generate().unwrap(), Identity::generate().unwrap());
    let mut quiet_link = online(&url, &quiet).await;
    let mut busy_link = online(&url, &busy).await;

    // busy 每 0.4 秒一个 Ping，持续 2.5 秒，必须一直活着
    for _ in 0..6 {
        tokio::time::sleep(Duration::from_millis(400)).await;
        ping(&mut busy_link).await;
    }
    // quiet 什么都不发，必须被 server 关闭
    let closed = timeout(Duration::from_secs(3), async {
        loop {
            match quiet_link.rx.recv().await {
                None => return true,
                Some(_) => continue,
            }
        }
    })
    .await;
    assert_eq!(closed, Ok(true), "空闲连接应被关闭");
}

#[tokio::test]
async fn per_device_route_cap_is_enforced() {
    let url = start(Limits { require_pairing: false, max_routes_per_device: 2, ..strict() }).await;
    let (h, a) = (Identity::generate().unwrap(), Identity::generate().unwrap());
    let _host = online(&url, &h).await;
    let mut app = online(&url, &a).await;
    assert!(route(&mut app, &h.public).await.is_ok());
    assert!(route(&mut app, &h.public).await.is_ok());
    assert_eq!(route(&mut app, &h.public).await.unwrap_err(), "too many connections");
}

#[tokio::test]
async fn pending_handshakes_are_capped() {
    let url = start(Limits { max_unauth_handshakes: 2, per_ip_max_conns: 100, per_ip_new_per_min: 1000, ..strict() }).await;
    // 4 条只连不握手的原始连接：前 2 条占满名额并保持，后 2 条应被立刻关闭
    let mut socks = Vec::new();
    for _ in 0..4 {
        let (ws, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
        socks.push(ws);
        tokio::time::sleep(Duration::from_millis(100)).await; // 让 server 依次处理
    }
    let mut closed = 0;
    for ws in socks.iter_mut() {
        match timeout(Duration::from_millis(800), ws.next()).await {
            Ok(None) | Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Close(_)))) | Ok(Some(Err(_))) => closed += 1,
            Ok(Some(Ok(_))) => {}
            Err(_) => {} // 仍在等待握手 = 占着名额
        }
    }
    assert_eq!(closed, 2, "名额为 2：多出的 2 条必须被关闭，实际关闭 {closed} 条");
}

#[tokio::test]
async fn per_ip_rate_limit_returns_429_and_uses_the_proxy_header() {
    let url = start(Limits { per_ip_new_per_min: 2, per_ip_max_conns: 100, ..strict() }).await;
    let with_ip = |ip: &str| {
        let mut req = url.as_str().into_client_request().unwrap();
        req.headers_mut().insert("x-real-ip", ip.parse().unwrap());
        req
    };
    let mut keep = Vec::new();
    for _ in 0..2 {
        keep.push(tokio_tungstenite::connect_async(with_ip("198.51.100.1")).await.expect("额度内应成功").0);
    }
    match tokio_tungstenite::connect_async(with_ip("198.51.100.1")).await {
        Err(WsError::Http(resp)) => assert_eq!(resp.status().as_u16(), 429),
        other => panic!("超过每分钟额度应返回 429，实际 {:?}", other.map(|_| ())),
    }
    // 来自环回的连接按 X-Real-IP 区分客户端：另一个 IP 有自己的额度
    assert!(tokio_tungstenite::connect_async(with_ip("198.51.100.2")).await.is_ok());
}

#[tokio::test]
async fn per_ip_concurrent_connection_cap() {
    let url = start(Limits { per_ip_max_conns: 2, per_ip_new_per_min: 1000, ..strict() }).await;
    let a = tokio_tungstenite::connect_async(&url).await.unwrap();
    let _b = tokio_tungstenite::connect_async(&url).await.unwrap();
    assert!(matches!(tokio_tungstenite::connect_async(&url).await, Err(WsError::Http(r)) if r.status().as_u16() == 429));
    drop(a);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(tokio_tungstenite::connect_async(&url).await.is_ok(), "释放一条后应可再连");
}
