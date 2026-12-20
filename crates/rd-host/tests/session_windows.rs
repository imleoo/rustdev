//! PTY 会话守护在 Windows（ConPTY）上的行为：输出、重连还原、缩放、慢消费者、退出码。
//! 与 `session.rs` 的 Unix 用例一一对应，被启动的程序换成 `cmd.exe` 与 `powershell.exe`；
//! 另有一项是 Windows 特有的：没有客户端挂接时启动会话不能卡住（ConPTY 启动时可能向终端发查询，没人回应）。
#![cfg(windows)]

use rd_host::{
    config::which,
    session::{Attachment, SessionEvent, SessionManager, SpawnSpec},
};
use std::time::Duration;
use tokio::time::{sleep, timeout, Instant};

/// PowerShell 在这台机器上的路径：优先 PowerShell 7（`pwsh`），否则系统自带的 `powershell.exe`。
fn powershell() -> String {
    which("pwsh")
        .or_else(|| which("powershell"))
        .expect("找不到 powershell")
        .to_string_lossy()
        .into_owned()
}

fn spec(program: &str, args: &[&str]) -> SpawnSpec {
    SpawnSpec {
        program: program.into(),
        args: args.iter().map(|s| s.to_string()).collect(),
        cwd: None,
        env: vec![],
        rows: 24,
        cols: 80,
    }
}

/// 用 `cmd.exe` 跑一段命令行（`%VAR%` 会被展开，可以借此检查环境变量）。
fn cmd(script: &str) -> SpawnSpec {
    let comspec = std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".into());
    spec(&comspec, &["/d", "/q", "/c", script])
}

/// 用 PowerShell 跑一段脚本。不走 `.ps1` 文件，所以不受执行策略影响。
fn ps(script: &str) -> SpawnSpec {
    spec(
        &powershell(),
        &["-NoLogo", "-NoProfile", "-Command", script],
    )
}

/// 模拟客户端终端：用 vt100 解析收到的字节。
struct Term {
    p: vt100::Parser,
}

impl Term {
    fn new(rows: u16, cols: u16) -> Self {
        Self {
            p: vt100::Parser::new(rows.try_into().unwrap(), cols.try_into().unwrap(), 0),
        }
    }
    fn from_attach(a: &Attachment) -> Self {
        let mut t = Self::new(a.size.0, a.size.1);
        t.feed(&a.snapshot);
        t
    }
    fn feed(&mut self, b: &[u8]) {
        self.p.process(b);
    }
    fn text(&self) -> String {
        self.p.screen().contents()
    }
}

/// 持续读取事件并喂给终端，直到条件满足或超时。
async fn pump(
    att: &mut Attachment,
    term: &mut Term,
    secs: u64,
    done: impl Fn(&Term) -> bool,
) -> bool {
    if done(term) {
        return true;
    }
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match timeout(left, att.events.recv()).await {
            Ok(Some(SessionEvent::Output(b))) => {
                term.feed(&b);
                if done(term) {
                    return true;
                }
            }
            Ok(Some(SessionEvent::Exited(_))) | Ok(None) | Err(_) => return done(term),
        }
    }
}

async fn wait_until(secs: u64, f: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < deadline {
        if f() {
            return true;
        }
        sleep(Duration::from_millis(50)).await;
    }
    f()
}

fn max_tick(text: &str) -> u32 {
    text.split_whitespace()
        .filter_map(|w| w.strip_prefix("tick")?.parse().ok())
        .max()
        .unwrap_or(0)
}

#[tokio::test]
async fn output_streams_and_term_env_is_set() {
    let m = SessionManager::new();
    let s = m.create("t", cmd("echo hello-%TERM%")).unwrap();
    let mut a = s.attach(24, 80).unwrap();
    let mut t = Term::from_attach(&a);
    assert!(
        pump(&mut a, &mut t, 20, |t| t
            .text()
            .contains("hello-xterm-256color"))
        .await,
        "{}",
        t.text()
    );
}

#[tokio::test]
async fn chinese_output_is_not_garbled() {
    let m = SessionManager::new();
    let s = m.create("cn", ps("[Console]::OutputEncoding = [Console]::InputEncoding = [Text.Encoding]::UTF8; Write-Output '你好，世界'")).unwrap();
    let mut a = s.attach(24, 80).unwrap();
    let mut t = Term::from_attach(&a);
    assert!(
        pump(&mut a, &mut t, 20, |t| t.text().contains("你好，世界")).await,
        "{}",
        t.text()
    );
}

#[tokio::test]
async fn input_reaches_the_process() {
    let m = SessionManager::new();
    let s = m
        .create(
            "stdin",
            ps("$l = [Console]::ReadLine(); Write-Output ('got:' + $l)"),
        )
        .unwrap();
    let mut a = s.attach(24, 80).unwrap();
    let mut t = Term::from_attach(&a);
    s.write_input(b"ping-123\r").unwrap();
    assert!(
        pump(&mut a, &mut t, 20, |t| t.text().contains("got:ping-123")).await,
        "{}",
        t.text()
    );
}

#[tokio::test]
async fn session_survives_detach_and_snapshot_has_output_produced_while_away() {
    let m = SessionManager::new();
    let s = m
        .create(
            "ticker",
            ps("for($i = 0; ; $i++) { Write-Output ('tick' + $i); Start-Sleep -Milliseconds 100 }"),
        )
        .unwrap();

    let mut a = s.attach(24, 80).unwrap();
    let mut t = Term::from_attach(&a);
    assert!(
        pump(&mut a, &mut t, 20, |t| max_tick(&t.text()) >= 3).await,
        "{}",
        t.text()
    );
    let before = max_tick(&t.text());
    s.detach(a.sub_id);
    assert_eq!(s.info().attached, 0);

    sleep(Duration::from_millis(3000)).await; // 无人连接期间进程继续运行
    assert!(s.is_running());

    let b = s.attach(24, 80).unwrap();
    let t2 = Term::from_attach(&b);
    let after = max_tick(&t2.text());
    assert!(
        after >= before + 15,
        "断开期间的输出必须出现在快照里：断开时 {before}，重连快照 {after}"
    );
}

#[tokio::test]
async fn resize_reaches_the_process() {
    let m = SessionManager::new();
    let s = m.create("size", ps("for(;;) { Write-Output ('' + [Console]::WindowHeight + ' ' + [Console]::WindowWidth); Start-Sleep -Milliseconds 100 }")).unwrap();
    let mut a = s.attach(24, 80).unwrap();
    let mut ta = Term::from_attach(&a);
    assert!(
        pump(&mut a, &mut ta, 20, |t| t.text().contains("24 80")).await,
        "{}",
        ta.text()
    );

    let mut b = s.attach(30, 100).unwrap(); // 与当前尺寸不同，触发 resize
    let mut tb = Term::from_attach(&b);
    assert_eq!(b.size, (30, 100));
    assert!(
        pump(&mut b, &mut tb, 20, |t| t.text().contains("30 100")).await,
        "{}",
        tb.text()
    );
    assert_eq!((s.info().rows, s.info().cols), (30, 100));
}

#[tokio::test]
async fn slow_consumer_is_dropped_without_blocking_the_session() {
    let m = SessionManager::new();
    // ConPTY 传给客户端的是屏幕状态而不是原始字节：反复刷同一行几乎不产生输出。
    // 要每行内容都不同并持续几秒，事件数才会超过队列深度（256）。
    let s = m.create("flood", ps("$w = [Diagnostics.Stopwatch]::StartNew(); $i = 0; while ($w.Elapsed.TotalSeconds -lt 4) { Write-Output ('flood-' + $i); $i++ }; Write-Output 'FLOOD-DONE'; Start-Sleep 30")).unwrap();

    let mut slow = s.attach(24, 80).unwrap(); // 故意不读
    let mut fast = s.attach(24, 80).unwrap();
    let mut tf = Term::from_attach(&fast);
    let events = std::cell::Cell::new(0usize);
    assert!(
        pump(&mut fast, &mut tf, 60, |t| {
            events.set(events.get() + 1);
            t.text().contains("FLOOD-DONE")
        })
        .await,
        "快速订阅者必须能看到结尾，说明 PTY 读取没有被慢订阅者拖住"
    );
    assert!(
        events.get() > 256,
        "只产生了 {} 个事件，没到队列深度，这项测试没有测到慢订阅者",
        events.get()
    );

    // 慢订阅者：只能收到队列深度以内的事件，随后通道被关闭
    let mut got = 0;
    while let Ok(Some(_)) = timeout(Duration::from_secs(2), slow.events.recv()).await {
        got += 1;
    }
    assert!(got <= 256, "慢订阅者收到 {got} 条，超出队列深度");
    assert_eq!(s.info().attached, 1, "慢订阅者应已被移除，只剩快速订阅者");

    // 重新挂接即得到最新整屏，不会失步
    let c = s.attach(24, 80).unwrap();
    assert!(Term::from_attach(&c).text().contains("FLOOD-DONE"));
}

#[tokio::test]
async fn exit_is_reported_live_and_to_late_attachers() {
    let m = SessionManager::new();

    let s = m
        .create("live", cmd("ping -n 2 127.0.0.1 > NUL & exit 4"))
        .unwrap();
    let mut a = s.attach(24, 80).unwrap();
    let ev = timeout(Duration::from_secs(20), async {
        loop {
            if let Some(SessionEvent::Exited(c)) = a.events.recv().await {
                return c;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(ev, Some(4));

    let s = m.create("late", cmd("echo bye & exit 3")).unwrap();
    assert!(wait_until(20, || !s.is_running()).await);
    let mut late = s.attach(24, 80).unwrap();
    assert_eq!(late.exited, Some(Some(3)));
    assert!(Term::from_attach(&late).text().contains("bye"));
    assert!(
        late.events.recv().await.is_none(),
        "已结束会话不再有实时事件"
    );
    assert_eq!(s.info().exit_code, Some(3));
}

#[tokio::test]
async fn kill_terminates_the_session() {
    let m = SessionManager::new();
    let s = m
        .create("sleeper", cmd("ping -n 60 127.0.0.1 > NUL"))
        .unwrap();
    assert!(s.is_running());
    s.kill().unwrap();
    assert!(wait_until(10, || !s.is_running()).await);
}

#[tokio::test]
async fn manager_lists_and_removes() {
    let m = SessionManager::new();
    let a = m.create("a", cmd("ping -n 30 127.0.0.1 > NUL")).unwrap();
    let b = m.create("b", cmd("ping -n 30 127.0.0.1 > NUL")).unwrap();
    let ids: Vec<_> = m.list().iter().map(|i| (i.id, i.name.clone())).collect();
    assert_eq!(ids, vec![(a.id, "a".to_string()), (b.id, "b".to_string())]);
    assert!(m.get(a.id).is_some() && m.get(999).is_none());
    assert!(m.remove(a.id) && !m.remove(a.id));
    assert_eq!(m.list().len(), 1);
}

#[tokio::test]
async fn screen_mode_follows_the_program_into_and_out_of_the_alternate_screen() {
    let m = SessionManager::new();
    // PowerShell 双引号里的转义字符：写成 `$e[?1049h` 会被当成对 `$e` 取下标，所以要写成 `$(...)` 子表达式
    let e = "$([char]27)";

    // 仍在备用屏幕：快照必须让客户端进入备用屏幕
    let alt = m.create("alt", ps(&format!(r#"[Console]::Write("{e}[?1049h{e}[HALT-SCREEN"); for(;;) {{ Start-Sleep -Milliseconds 100 }}"#))).unwrap();
    assert!(
        wait_until(20, || {
            Term::from_attach(&alt.attach(24, 80).unwrap())
                .text()
                .contains("ALT-SCREEN")
        })
        .await
    );
    let t = Term::from_attach(&alt.attach(24, 80).unwrap());
    assert!(t.p.screen().alternate_screen(), "客户端应处于备用屏幕");

    // 已退出备用屏幕：快照必须让客户端回到主屏幕，且看到主屏幕内容
    let main = m.create(
        "main",
        ps(&format!(r#"[Console]::Write("{e}[?1049h{e}[HALT-SCREEN"); Start-Sleep -Milliseconds 500; [Console]::Write("{e}[?1049lMAIN-SCREEN"); for(;;) {{ Start-Sleep -Milliseconds 100 }}"#)),
    )
    .unwrap();
    assert!(
        wait_until(20, || {
            Term::from_attach(&main.attach(24, 80).unwrap())
                .text()
                .contains("MAIN-SCREEN")
        })
        .await
    );
    let t = Term::from_attach(&main.attach(24, 80).unwrap());
    assert!(!t.p.screen().alternate_screen(), "客户端应回到主屏幕");
    assert!(
        t.text().contains("MAIN-SCREEN") && !t.text().contains("ALT-SCREEN"),
        "{}",
        t.text()
    );
}

/// 没有手机挂接时启动会话：ConPTY 启动时向终端查询光标位置并等回应，而此时没有客户端可以回应，
/// 必须由宿主机代答，否则会话卡在启动。通过标准：没人挂接也照常出提示符，之后挂接并输入命令仍有输出。
async fn starts_without_a_client(program: &str, args: &[&str], prompt: &str) {
    let m = SessionManager::new();
    let s = m.create("idle", spec(program, args)).unwrap();
    sleep(Duration::from_millis(3000)).await; // 期间没有任何客户端
    assert!(s.is_running(), "无人挂接时会话不应结束");

    let mut a = s.attach(24, 80).unwrap();
    let mut t = Term::from_attach(&a);
    assert!(
        pump(&mut a, &mut t, 20, |t| t.text().contains(prompt)).await,
        "挂接后应看到提示符：{}",
        t.text()
    );
    s.write_input(b"echo ping-123\r").unwrap();
    assert!(
        pump(&mut a, &mut t, 20, |t| t.text().matches("ping-123").count()
            >= 1)
        .await,
        "挂接后输入命令应有输出：{}",
        t.text()
    );
}

#[tokio::test]
async fn cmd_starts_without_a_client() {
    let comspec = std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".into());
    starts_without_a_client(&comspec, &["/d"], ">").await;
}

#[tokio::test]
async fn powershell_starts_without_a_client() {
    starts_without_a_client(&powershell(), &["-NoLogo", "-NoProfile"], "PS ").await;
}

/// 代答的那条查询不能再转发给客户端：客户端终端会再回应一次，多出来的回应会被当成键盘输入送进子程序。
#[tokio::test]
async fn startup_cursor_query_is_not_forwarded_to_clients() {
    let m = SessionManager::new();
    let s = m
        .create("query", cmd("ping -n 60 127.0.0.1 > NUL"))
        .unwrap();
    let mut a = s.attach(24, 80).unwrap();
    let mut raw = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(3);
    while let Ok(Some(SessionEvent::Output(b))) = timeout(
        deadline.saturating_duration_since(Instant::now()),
        a.events.recv(),
    )
    .await
    {
        raw.extend_from_slice(&b);
    }
    assert!(
        !raw.windows(5).any(|w| w == b"\x1b[6n"),
        "启动查询不应转发给客户端：{:?}",
        String::from_utf8_lossy(&raw)
    );
}
