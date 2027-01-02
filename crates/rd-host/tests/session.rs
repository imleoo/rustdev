//! PTY 会话守护：输出、重连还原、缩放、慢消费者。
//! 被启动的程序是 `sh`、`printf` 之类，所以只在 Unix 上编译与运行；Windows 的 ConPTY 行为要在真机上另测。
#![cfg(unix)]

use rd_host::session::{Attachment, SessionEvent, SessionManager, SpawnSpec};
use std::time::Duration;
use tokio::time::{sleep, timeout, Instant};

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

fn sh(script: &str) -> SpawnSpec {
    spec("sh", &["-c", script])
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
    let s = m.create("t", sh("echo hello-$TERM; sleep 5")).unwrap();
    let mut a = s.attach(24, 80).unwrap();
    let mut t = Term::from_attach(&a);
    assert!(
        pump(&mut a, &mut t, 5, |t| t
            .text()
            .contains("hello-xterm-256color"))
        .await,
        "{}",
        t.text()
    );
}

/// 程序不读输入、内核缓冲写满时，写输入也不能阻塞调用方（连接的消息循环）：队列满要明确报错，
/// 压力开始之后程序才产生的输出仍然能收到，会话仍然能被结束。
#[tokio::test]
async fn input_to_a_program_that_never_reads_does_not_block_the_caller() {
    let m = SessionManager::new();
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("rd-deaf-{}-{unique}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut sp = sh(r#"stty raw -echo || exit 1
printf 'input-ready\r\n'
n=0
while [ ! -f release ]; do
    [ "$n" -lt 200 ] || exit 1
    n=$((n + 1))
    sleep 0.05
done
printf 'late-output\r\n'
exec sleep 60"#);
    sp.cwd = Some(dir.clone());
    let s = m.create("deaf", sp).unwrap();
    let mut a = s.attach(24, 80).unwrap();
    let mut t = Term::from_attach(&a);
    // Wait until stty has disabled echo before filling the PTY input queue.
    assert!(
        pump(&mut a, &mut t, 5, |t| t.text().contains("input-ready")).await,
        "{}",
        t.text()
    );
    let started = std::time::Instant::now();
    let chunk = vec![b'x'; 1024];
    let mut full = 0;
    for _ in 0..2000 {
        if let Err(e) = s.write_input(&chunk) {
            // 第一次是“队列满”；之后输入暂停（见 `refusal_gate`），报的是暂停的原因
            assert!(
                format!("{e}").contains("queue full") || format!("{e}").contains("input is paused"),
                "{e}"
            );
            full += 1;
        }
    }
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "写输入阻塞了调用方：{:?}",
        started.elapsed()
    );
    assert!(full > 0, "队列应当在写不出去时报满，而不是无限堆积");
    // Release output after the pressure assertions, without sending another PTY input.
    std::fs::write(dir.join("release"), b"").unwrap();
    // 压力已经施加完毕，程序此后才产生的输出仍然能收到
    assert!(
        pump(&mut a, &mut t, 8, |t| t.text().contains("late-output")).await,
        "{}",
        t.text()
    );
    s.kill().unwrap();
    assert!(wait_until(5, || !s.is_running()).await, "结束会话没有生效");
    // 进程退出后输入被拒绝（写线程随之释放），而不是继续排队
    let e = s.write_input(b"x").unwrap_err();
    assert!(format!("{e}").contains("exited"), "{e}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn input_reaches_the_process() {
    let m = SessionManager::new();
    let s = m.create("cat", spec("cat", &[])).unwrap();
    let mut a = s.attach(24, 80).unwrap();
    let mut t = Term::from_attach(&a);
    s.write_input(b"ping-123\n").unwrap();
    assert!(
        pump(&mut a, &mut t, 5, |t| t.text().contains("ping-123")).await,
        "{}",
        t.text()
    );
}

#[tokio::test]
async fn session_survives_detach_and_snapshot_has_output_produced_while_away() {
    // 脚本把打到第几个 tick 记进文件：测试按进度等，不按时间猜（慢机器上 3 秒可能打不够）
    let progress = std::env::temp_dir().join(format!("rd-ticker-{}", std::process::id()));
    let _ = std::fs::remove_file(&progress);
    let ticked = || -> u32 {
        std::fs::read_to_string(&progress)
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0)
    };
    let m = SessionManager::new();
    let s = m
        .create(
            "ticker",
            sh(&format!(
                "i=0; while true; do i=$((i+1)); echo tick$i; echo $i > '{}'; sleep 0.1; done",
                progress.display()
            )),
        )
        .unwrap();

    let mut a = s.attach(24, 80).unwrap();
    let mut t = Term::from_attach(&a);
    assert!(pump(&mut a, &mut t, 5, |t| max_tick(&t.text()) >= 3).await);
    let before = max_tick(&t.text());
    s.detach(a.sub_id);
    assert_eq!(s.info().attached, 0);

    // 无人连接期间进程继续运行。多等一个 tick：刚记进文件的那个，读取线程可能还没读到
    assert!(wait_until(30, || ticked() >= before + 16).await);
    assert!(s.is_running());

    let b = s.attach(24, 80).unwrap();
    let t2 = Term::from_attach(&b);
    let after = max_tick(&t2.text());
    assert!(
        after >= before + 15,
        "断开期间的输出必须出现在快照里：断开时 {before}，重连快照 {after}"
    );
    let _ = std::fs::remove_file(&progress);
}

#[tokio::test]
async fn fullscreen_app_is_restored_exactly_after_reattach() {
    // The pager draws its prompt after the page body, possibly in a later PTY chunk.
    fn at_top(t: &Term) -> bool {
        let text = t.text();
        text.contains("L001") && !text.contains("L300") && text.ends_with("RD-PAGER-PAGE")
    }

    fn at_end(t: &Term) -> bool {
        let text = t.text();
        text.contains("L300") && text.ends_with("RD-PAGER-END")
    }

    let dir = std::env::temp_dir().join(format!("rd-less-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("doc.txt");
    let body: String = (1..=300)
        .map(|i| format!("L{i:03} some text on this line\n"))
        .collect();
    std::fs::write(&file, body).unwrap();

    let m = SessionManager::new();
    let mut sp = spec(
        "less",
        &["-Ps?eRD-PAGER-END:RD-PAGER-PAGE.", file.to_str().unwrap()],
    );
    sp.env = vec![
        ("LESSSECURE".into(), "1".into()),
        ("LESSHISTFILE".into(), "-".into()),
        ("LESS".into(), "".into()),
    ];
    let s = m.create("less", sp).unwrap();

    // 一直在线的参照终端：吃下全部输出
    let mut a = s.attach(24, 80).unwrap();
    let mut reference = Term::from_attach(&a);
    assert!(
        pump(&mut a, &mut reference, 5, at_top).await,
        "{}",
        reference.text()
    );
    assert!(
        reference.p.screen().alternate_screen(),
        "less 应使用备用屏幕"
    );

    s.write_input(b"G").unwrap(); // 跳到文件末尾
    assert!(
        pump(&mut a, &mut reference, 5, at_end).await,
        "{}",
        reference.text()
    );
    s.detach(a.sub_id);

    // 重新连接：全新终端只拿快照
    let mut b = s.attach(24, 80).unwrap();
    let mut restored = Term::from_attach(&b);
    assert_eq!(
        restored.text(),
        reference.text(),
        "快照还原的屏幕必须与一直在线的参照终端一致"
    );
    assert_eq!(
        restored.p.screen().cursor_position(),
        reference.p.screen().cursor_position()
    );
    assert!(restored.p.screen().alternate_screen());

    // 重连后继续操作：回到顶部，状态应连续
    s.write_input(b"g").unwrap();
    assert!(
        pump(&mut b, &mut restored, 5, at_top).await,
        "{}",
        restored.text()
    );
    s.detach(b.sub_id);

    // 第三次连接仍能还原
    let c = s.attach(24, 80).unwrap();
    let t3 = Term::from_attach(&c);
    assert!(at_top(&t3), "{}", t3.text());

    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn resize_reaches_the_process() {
    let m = SessionManager::new();
    let s = m
        .create(
            "winch",
            sh("trap 'stty size' WINCH; stty size; while true; do sleep 0.1; done"),
        )
        .unwrap();
    let mut a = s.attach(24, 80).unwrap();
    let mut ta = Term::from_attach(&a);
    assert!(
        pump(&mut a, &mut ta, 5, |t| t.text().contains("24 80")).await,
        "{}",
        ta.text()
    );

    let mut b = s.attach(30, 100).unwrap(); // 与当前尺寸不同，触发 resize
    let mut tb = Term::from_attach(&b);
    assert_eq!(b.size, (30, 100));
    assert!(
        pump(&mut b, &mut tb, 5, |t| t.text().contains("30 100")).await,
        "{}",
        tb.text()
    );
    assert_eq!((s.info().rows, s.info().cols), (30, 100));
}

#[tokio::test]
async fn slow_consumer_is_dropped_without_blocking_the_session() {
    let m = SessionManager::new();
    // 输入门控 + 分批洪流：等两个订阅者都挂好再放输出，且每批之间让出时间给快订阅者排空。
    // 否则 attach 期间队列就可能被连续输出灌满，快订阅者自己也会被误判为慢消费者
    // （release 下尤其明显）。改用无换行的块，避免 PTY 按行拆成海量小事件。
    let s = m.create(
        "flood",
        sh("read line; for i in $(seq 1 30); do head -c 200000 /dev/zero | tr '\\0' 'a'; sleep 0.02; done; echo FLOOD-DONE; sleep 30"),
    )
    .unwrap();

    let mut slow = s.attach(24, 80).unwrap(); // 故意不读
    let mut fast = s.attach(24, 80).unwrap();
    let mut tf = Term::from_attach(&fast);
    s.write_input(b"go\n").unwrap();
    assert!(
        pump(&mut fast, &mut tf, 30, |t| t.text().contains("FLOOD-DONE")).await,
        "快速订阅者必须能看到结尾，说明 PTY 读取没有被慢订阅者拖住"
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

    let s = m.create("live", sh("sleep 0.5; exit 4")).unwrap();
    let mut a = s.attach(24, 80).unwrap();
    let ev = timeout(Duration::from_secs(5), async {
        loop {
            if let Some(SessionEvent::Exited(c)) = a.events.recv().await {
                return c;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(ev, Some(4));

    let s = m.create("late", sh("echo bye; exit 3")).unwrap();
    assert!(wait_until(5, || !s.is_running()).await);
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
    let s = m.create("sleeper", sh("sleep 60")).unwrap();
    assert!(s.is_running());
    s.kill().unwrap();
    assert!(wait_until(5, || !s.is_running()).await);
}

#[tokio::test]
async fn manager_lists_and_removes() {
    let m = SessionManager::new();
    let a = m.create("a", sh("sleep 30")).unwrap();
    let b = m.create("b", sh("sleep 30")).unwrap();
    let ids: Vec<_> = m.list().iter().map(|i| (i.id, i.name.clone())).collect();
    assert_eq!(ids, vec![(a.id, "a".to_string()), (b.id, "b".to_string())]);
    assert!(m.get(a.id).is_some() && m.get(999).is_none());
    assert!(m.remove(a.id) && !m.remove(a.id));
    assert_eq!(m.list().len(), 1);
}

#[tokio::test]
async fn ended_sessions_leave_the_manager() {
    let m = SessionManager::new();
    let keep = m.create("keep", sh("sleep 30")).unwrap();
    let exits = m.create("exits", sh("exit 0")).unwrap();
    let killed = m.create("killed", sh("sleep 30")).unwrap();
    killed.kill().unwrap();
    assert!(wait_until(10, || exits.is_settled() && killed.is_settled()).await);

    let ids: Vec<_> = m.list_for_clients().iter().map(|i| i.id).collect();
    assert_eq!(ids, vec![keep.id]);
    assert_eq!(m.list().len(), 1);
    assert!(m.get(exits.id).is_none() && m.get(killed.id).is_none());
    keep.kill().unwrap();
}

#[tokio::test]
async fn screen_mode_follows_the_program_into_and_out_of_the_alternate_screen() {
    let m = SessionManager::new();

    // 仍在备用屏幕：快照必须让客户端进入备用屏幕
    let alt = m
        .create(
            "alt",
            sh("printf '\\033[?1049h\\033[HALT-SCREEN'; sleep 30"),
        )
        .unwrap();
    assert!(
        wait_until(5, || {
            Term::from_attach(&alt.attach(24, 80).unwrap())
                .text()
                .contains("ALT-SCREEN")
        })
        .await
    );
    let t = Term::from_attach(&alt.attach(24, 80).unwrap());
    assert!(t.p.screen().alternate_screen(), "客户端应处于备用屏幕");

    // 已退出备用屏幕：快照必须让客户端回到主屏幕，且看到主屏幕内容
    let main = m.create("main", sh("printf '\\033[?1049h\\033[HALT-SCREEN'; sleep 0.5; printf '\\033[?1049lMAIN-SCREEN'; sleep 30")).unwrap();
    assert!(
        wait_until(5, || {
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

/// 工具自己报告的状态优先于输出判断：不到 3 秒的一轮也提醒，刚打开就空闲的不提醒，看过后不再提醒。
#[cfg(unix)]
#[test]
fn a_reported_state_decides_whether_a_session_needs_attention() {
    use rd_host::agent_state::AgentState::{Active, Busy, Waiting};
    let m = SessionManager::new();
    let s = m
        .create(
            "agy",
            rd_host::session::SpawnSpec {
                program: "/bin/sh".into(),
                args: vec!["-c".into(), "sleep 30".into()],
                cwd: None,
                env: Vec::new(),
                rows: 24,
                cols: 80,
            },
        )
        .unwrap();
    s.report(Waiting, 1);
    assert!(!s.needs_attention(None), "第一次就是空闲：还没干过活");
    s.report(Busy, 2);
    assert!(!s.needs_attention(None));
    s.report(Waiting, 3);
    assert!(s.needs_attention(None));
    let seen = std::time::Instant::now();
    assert!(!s.needs_attention(Some(seen)), "看过了");
    std::thread::sleep(std::time::Duration::from_millis(5));
    s.report(Waiting, 3);
    assert!(!s.needs_attention(Some(seen)), "同一次不重复提醒");
    s.report(Waiting, 4);
    assert!(s.needs_attention(Some(seen)), "两次轮询之间又跑完一轮");
    s.report(Active, 5);
    assert!(!s.needs_attention(None), "没有输出时按输出判断是不提醒");
    let _ = s.kill();
}
