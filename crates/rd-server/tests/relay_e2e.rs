use rd_core::{
    e2e::{self, Conn, SecureConn},
    link::Link,
    noise::Identity,
    wire::{Frame, FrameType},
};
use rd_server::{serve, Limits, ServerOpts};
use std::{sync::Arc, time::Duration};
use tokio::{net::TcpListener, sync::mpsc, time::timeout};

const T: Duration = Duration::from_secs(10);

struct Env {
    url: String,
    tap: mpsc::UnboundedReceiver<Vec<u8>>,
    server_key: Vec<u8>,
}

async fn start() -> Env {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    let identity = Identity::generate().unwrap();
    let server_key = identity.public.clone();
    let (tx, tap) = mpsc::unbounded_channel();
    // 本文件测试转发与端到端行为，不涉及账号授权；路由授权与防护见 hardening.rs 与 accounts.rs
    let limits = Limits {
        require_account: false,
        ..Limits::default()
    };
    tokio::spawn(serve(
        listener,
        ServerOpts {
            identity,
            tap: Some(tx),
            limits,
            accounts: None,
            admin: None,
        },
    ));
    Env {
        url,
        tap,
        server_key,
    }
}

/// 连接并等到 server 已登记该设备（Ping 往返说明认证后的主循环已在运行）。
async fn online(url: &str, id: &Identity) -> Link {
    let mut l = Link::connect(url, id, None).await.unwrap();
    l.tx.send(Frame::new(FrameType::Ping, 0, vec![]))
        .await
        .unwrap();
    let f = timeout(T, l.rx.recv()).await.unwrap().unwrap();
    assert_eq!(f.ftype, FrameType::Ping);
    l
}

/// 宿主机：对每个新连接做 IK 握手，然后回显。
fn run_host(mut link: Link, id: Arc<Identity>) {
    tokio::spawn(async move {
        let mut conns: std::collections::HashMap<u64, mpsc::Sender<Frame>> = Default::default();
        while let Some(f) = link.rx.recv().await {
            match f.ftype {
                FrameType::ConnOpen => {
                    let (tx, rx) = mpsc::channel(256);
                    conns.insert(f.conn_id, tx);
                    let conn = Conn::opened(f, link.tx.clone(), rx).unwrap();
                    let id = id.clone();
                    tokio::spawn(async move {
                        let (tx, cid) = (conn.tx.clone(), conn.id);
                        match e2e::accept(conn, &id).await {
                            Ok((mut sc, _peer)) => {
                                while let Ok(m) = sc.recv().await {
                                    if sc.send(&m).await.is_err() {
                                        break;
                                    }
                                }
                            }
                            Err(_) => {
                                let _ = tx.send(Frame::new(FrameType::Close, cid, vec![])).await;
                            }
                        }
                    });
                }
                FrameType::Data | FrameType::Close => {
                    if let Some(t) = conns.get(&f.conn_id) {
                        let _ = t.try_send(f);
                    }
                }
                _ => {}
            }
        }
    });
}

/// 向目标设备发起路由，返回 server 分配的连接。
async fn route(link: &mut Link, dst: &[u8]) -> Result<Conn, String> {
    link.tx
        .send(Frame::new(FrameType::Route, 0, dst.to_vec()))
        .await
        .unwrap();
    loop {
        let f = timeout(T, link.rx.recv())
            .await
            .map_err(|_| "timeout")?
            .ok_or("link closed")?;
        match f.ftype {
            FrameType::ConnOpen => {
                // 把 rx 临时挪给 Conn：此后该 Link 只服务这一条连接
                let (_dead_tx, dead_rx) = mpsc::channel(1);
                let rx = std::mem::replace(&mut link.rx, dead_rx);
                return Ok(Conn::opened(f, link.tx.clone(), rx).unwrap());
            }
            FrameType::Error => return Err(String::from_utf8_lossy(&f.payload).into()),
            _ => {}
        }
    }
}

async fn echo(sc: &mut SecureConn, data: &[u8]) -> Vec<u8> {
    sc.send(data).await.unwrap();
    let mut got = Vec::new();
    while got.len() < data.len() {
        got.extend(timeout(T, sc.recv()).await.unwrap().unwrap());
    }
    got
}

#[tokio::test]
async fn echo_through_relay_and_server_sees_only_ciphertext() {
    let mut env = start().await;
    let host = Arc::new(Identity::generate().unwrap());
    let cli = Identity::generate().unwrap();
    run_host(online(&env.url, &host).await, host.clone());

    let mut link = online(&env.url, &cli).await;
    assert_eq!(link.server_key, env.server_key);
    let conn = route(&mut link, &host.public).await.unwrap();
    let mut sc = e2e::initiate(conn, &cli, &host.public).await.unwrap();

    let marker = b"TOP-SECRET-MARKER-0123456789";
    assert_eq!(echo(&mut sc, marker).await, marker);

    let big: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    assert_eq!(echo(&mut sc, &big).await, big);

    let mut seen = Vec::new();
    while let Ok(p) = env.tap.try_recv() {
        seen.push(p);
    }
    assert!(
        seen.len() > 8,
        "握手 + 数据至少应经过 server 若干帧，实际 {}",
        seen.len()
    );
    assert!(
        seen.iter()
            .all(|p| !p.windows(marker.len()).any(|w| w == marker)),
        "server 看到了明文"
    );
}

#[tokio::test]
async fn pinned_server_key_mismatch_is_rejected() {
    let env = start().await;
    let id = Identity::generate().unwrap();
    let wrong = Identity::generate().unwrap().public;
    assert!(Link::connect(&env.url, &id, Some(&wrong)).await.is_err());
    assert!(Link::connect(&env.url, &id, Some(&env.server_key))
        .await
        .is_ok());
}

#[tokio::test]
async fn rogue_relay_target_cannot_impersonate_host() {
    // 攻击者把客户端路由到自己，并让客户端以为对端是真正的宿主机。
    let env = start().await;
    let real_host = Identity::generate().unwrap();
    let rogue = Arc::new(Identity::generate().unwrap());
    let cli = Identity::generate().unwrap();
    run_host(online(&env.url, &rogue).await, rogue.clone());

    let mut link = online(&env.url, &cli).await;
    let mut conn = route(&mut link, &rogue.public).await.unwrap();
    conn.peer = real_host.public.clone(); // 伪造 server 的断言，绕过 initiate 的早期检查
    let res = e2e::initiate(conn, &cli, &real_host.public).await;
    assert!(res.is_err(), "IK 握手必须因对端不持有宿主机私钥而失败");
}

#[tokio::test]
async fn offline_peer_returns_error() {
    let env = start().await;
    let cli = Identity::generate().unwrap();
    let mut link = online(&env.url, &cli).await;
    let err = route(&mut link, &[7u8; 32]).await.err().unwrap();
    assert_eq!(err, "peer offline");
    let err = route(&mut link, &[7u8; 5]).await.err().unwrap();
    assert_eq!(err, "bad destination");
}

#[tokio::test]
async fn non_participant_cannot_inject_or_close() {
    let env = start().await;
    let host = Arc::new(Identity::generate().unwrap());
    let cli = Identity::generate().unwrap();
    let attacker = Identity::generate().unwrap();
    run_host(online(&env.url, &host).await, host.clone());

    let mut link = online(&env.url, &cli).await;
    let conn = route(&mut link, &host.public).await.unwrap();
    let conn_id = conn.id;
    let mut sc = e2e::initiate(conn, &cli, &host.public).await.unwrap();
    assert_eq!(echo(&mut sc, b"before").await, b"before");

    let evil = online(&env.url, &attacker).await;
    for _ in 0..3 {
        evil.tx
            .send(Frame::new(FrameType::Data, conn_id, vec![0xAA; 64]))
            .await
            .unwrap();
    }
    evil.tx
        .send(Frame::new(FrameType::Close, conn_id, vec![]))
        .await
        .unwrap();
    // 让 server 先处理攻击者的帧
    evil.tx
        .send(Frame::new(FrameType::Ping, 0, vec![]))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;

    assert_eq!(
        echo(&mut sc, b"after").await,
        b"after",
        "原会话必须不受影响"
    );
}

#[tokio::test]
async fn reconnect_replaces_old_connection() {
    let env = start().await;
    let host = Arc::new(Identity::generate().unwrap());
    let cli = Identity::generate().unwrap();

    let mut old = online(&env.url, &host).await;
    run_host(online(&env.url, &host).await, host.clone());

    // 旧连接被顶掉后，其接收端应当关闭
    let r = timeout(T, async {
        loop {
            match old.rx.recv().await {
                None => return true,
                Some(_) => continue,
            }
        }
    })
    .await;
    assert_eq!(r, Ok(true));

    let mut link = online(&env.url, &cli).await;
    let conn = route(&mut link, &host.public).await.unwrap();
    let mut sc = e2e::initiate(conn, &cli, &host.public).await.unwrap();
    assert_eq!(echo(&mut sc, b"via new link").await, b"via new link");
}
