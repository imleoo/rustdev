//! 会话生命周期：结束、退出后的资源回收、进程身份。
//!
//! 每个测试都用“最坏的对手”：忽略 SIGHUP、不读输入、留下后台程序、很快退出。
//! 单独成一个测试文件（单独的进程）并且串行：统计本进程打开的文件描述符时，不能有别的测试同时创建 PTY。
//! macOS 上并发 openpty 超过十来个还会偶发失败，所以这里也不要增加并发。
#![cfg(unix)]

use rd_host::session::{Session, SessionEvent, SessionManager, SpawnSpec, HELD_MESSAGE};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn sh(script: &str) -> SpawnSpec {
    SpawnSpec {
        program: "sh".into(),
        args: vec!["-c".into(), script.into()],
        cwd: None,
        env: vec![],
        rows: 24,
        cols: 80,
    }
}

/// 忽略 SIGHUP、进入 raw 模式后永远不读输入、不退出的程序。
fn deaf_and_hup_proof() -> SpawnSpec {
    sh("trap '' HUP; stty raw -echo; echo RAW-READY; while :; do sleep 1; done")
}

fn open_fds() -> usize {
    // 读不到就直接失败：返回 0 会让“描述符回落”的断言永远成立
    std::fs::read_dir("/dev/fd")
        .expect("读不了 /dev/fd，描述符数量的断言没有意义")
        .count()
}

/// 等本进程的描述符数不再高于 `limit`（线程退出、句柄关闭需要一点时间）。
fn wait_fds_at_most(limit: usize, secs: u64) -> usize {
    let end = Instant::now() + Duration::from_secs(secs);
    loop {
        let n = open_fds();
        if n <= limit || Instant::now() >= end {
            return n;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn wait_until(secs: u64, f: impl Fn() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    f()
}

/// 读到输出里出现 `needle`（快照与实时输出都算）。
fn read_until(att: &mut rd_host::session::Attachment, needle: &str, secs: u64) -> bool {
    let mut seen = att.snapshot.clone();
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        if String::from_utf8_lossy(&seen).contains(needle) {
            return true;
        }
        match att.events.try_recv() {
            Ok(SessionEvent::Output(b)) => seen.extend_from_slice(&b),
            Ok(SessionEvent::Exited(_)) => return String::from_utf8_lossy(&seen).contains(needle),
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    String::from_utf8_lossy(&seen).contains(needle)
}

/// 读到输出里出现 `needle`，返回到那时为止收到的全部文字。
fn read_text_until(
    att: &mut rd_host::session::Attachment,
    needle: &str,
    secs: u64,
) -> Option<String> {
    let mut seen = att.snapshot.clone();
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        let text = String::from_utf8_lossy(&seen).to_string();
        if text.contains(needle) {
            return Some(text);
        }
        match att.events.try_recv() {
            Ok(SessionEvent::Output(b)) => seen.extend_from_slice(&b),
            Ok(SessionEvent::Exited(_)) => return None,
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    None
}

/// 进程还在吗（kill(pid, 0)；回收之前的僵尸也算在）。
fn process_exists(pid: i32) -> bool {
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    // SAFETY: 信号 0 只探测进程是否存在。
    unsafe { kill(pid, 0) == 0 }
}

/// 从输出里取 `CHILD=<pid>`。
fn child_pid(text: &str) -> i32 {
    let rest = text.split("CHILD=").nth(1).expect("输出里没有 CHILD=");
    rest.chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .expect("CHILD 后面不是数字")
}

/// 把输入压到队列报满，证明写线程此刻确实卡在 write_all 上。
fn fill_input_queue(s: &Session) {
    let chunk = vec![b'x'; 1024];
    for _ in 0..3000 {
        if s.write_input(&chunk).is_err() {
            // 被拒绝时队列里一定还压着没写出去的字节：说明写线程确实卡在终端写不动，不是调度慢了一拍
            assert!(s.pending_input_bytes() > 0, "拒绝了，队列里却没有积压");
            return;
        }
    }
    panic!("输入队列一直没有报满：压力没有施加成功");
}

#[test]
fn exited_sessions_give_back_their_pty_and_threads_but_keep_the_screen() {
    let _g = serial();
    let m = SessionManager::new();
    let base = wait_fds_at_most(0, 0);
    let sessions: Vec<_> = (0..6)
        .map(|i| {
            m.create(&format!("s{i}"), sh(&format!("echo done-{i}")))
                .unwrap()
        })
        .collect();
    assert!(
        open_fds() > base,
        "运行中的会话应当占着描述符（测试自身的前提）"
    );
    for s in &sessions {
        assert!(wait_until(5, || !s.is_running()), "会话没有退出");
    }
    // 会话对象仍然被管理器保留（手机还要看历史），但终端设备与读写线程都要还回去
    let after = wait_fds_at_most(base, 5);
    assert!(
        after <= base,
        "已退出的会话仍占着描述符：基线 {base}，现在 {after}"
    );
    assert_eq!(m.list().len(), 6);
    // 画面和退出码保留：之后挂接的客户端仍能看到最后的输出
    let mut late = sessions[3].attach(24, 80).unwrap();
    assert_eq!(late.exited, Some(Some(0)));
    assert!(
        read_until(&mut late, "done-3", 2),
        "已退出会话的快照里应当还有最后的输出"
    );
    // 退出后改尺寸、输入、结束都不会出错也不会碰已释放的终端
    sessions[3].resize(40, 100).unwrap();
    assert!(format!("{}", sessions[3].write_input(b"x").unwrap_err()).contains("exited"));
    sessions[3].kill().unwrap();
}

#[test]
fn kill_ends_a_program_that_ignores_sighup_and_never_reads_input() {
    let _g = serial();
    let m = SessionManager::new();
    let base = wait_fds_at_most(0, 0);
    let s = m.create("deaf", deaf_and_hup_proof()).unwrap();
    let mut att = s.attach(24, 80).unwrap();
    assert!(
        read_until(&mut att, "RAW-READY", 5),
        "程序没有进入 raw 模式"
    );
    fill_input_queue(&s);

    let started = Instant::now();
    s.kill_with_grace(Duration::from_millis(300)).unwrap();
    assert!(
        started.elapsed() < Duration::from_millis(200),
        "kill 不能阻塞调用方：{:?}",
        started.elapsed()
    );
    // SIGHUP 被忽略：要靠超时后的强制结束
    assert!(
        wait_until(8, || !s.is_running()),
        "忽略 SIGHUP 的程序没有被结束"
    );
    assert!(s.pid().is_none(), "已退出的会话不应再持有 PID");
    // 写线程不再卡在 write_all 上、终端设备也还了
    let after = wait_fds_at_most(base, 5);
    assert!(
        after <= base,
        "结束后仍占着描述符：基线 {base}，现在 {after}"
    );
    assert!(format!("{}", s.write_input(b"x").unwrap_err()).contains("exited"));
    // 订阅者收到了退出事件
    let mut got_exit = false;
    while let Ok(ev) = att.events.try_recv() {
        got_exit |= matches!(ev, SessionEvent::Exited(_));
    }
    assert!(got_exit, "挂接的客户端没有收到退出事件");
}

#[test]
fn a_refusal_is_remembered_on_the_session_until_it_is_acknowledged() {
    let _g = serial();
    let m = SessionManager::new();
    let s = m.create("deaf", deaf_and_hup_proof()).unwrap();
    let mut att = s.attach(24, 80).unwrap();
    assert!(read_until(&mut att, "RAW-READY", 5));
    assert_eq!(s.input_refusal(), None, "没被拒绝过就没有提示");
    s.write_input(b"x").unwrap();
    assert_eq!(s.input_refusal(), None, "成功的写入不留痕迹");
    fill_input_queue(&s);
    let first = s.input_refusal().expect("队列满后应当记下被拒绝");
    assert!(
        first.why.contains("not accepting input") && first.why.contains("Ctrl-C"),
        "第一次被拒绝就要带上恢复方法：{}",
        first.why
    );
    // 只有明确确认才算处理
    s.ack_input_refusal(first.seq);
    assert_eq!(s.input_refusal(), None);
    fill_input_queue(&s);
    let second = s.input_refusal().expect("再次被拒绝会再次记下");
    assert!(second.seq > first.seq, "每次拒绝的代次递增");
    // 进程退出后的输入报“已退出”，不算被拒绝，也不再有提示要处理
    s.kill_with_grace(Duration::from_millis(200)).unwrap();
    assert!(wait_until(8, || !s.is_running()));
    // 不用再确认：会话结束了，没有命令行需要处理，拒绝状态随之清掉
    assert_eq!(
        s.input_refusal(),
        None,
        "会话退出时旧的“输入被拒绝”要自己消失"
    );
    assert!(s.write_input(b"x").is_err());
    assert_eq!(
        s.input_refusal(),
        None,
        "已退出会话的输入错误不该再制造拒绝提示"
    );
}

/// 过期的确认不能清掉新的拒绝（R16-02）：用户看到的是第 N 次，在他点“确认”的同时别处又发生了第 N+1 次，
/// 确认只清第 N 次，第 N+1 次仍然保持，回车继续被拦。
#[test]
fn acknowledging_an_old_refusal_does_not_clear_a_newer_one() {
    let _g = serial();
    let m = SessionManager::new();
    let s = m.create("deaf", deaf_and_hup_proof()).unwrap();
    let mut att = s.attach(24, 80).unwrap();
    assert!(read_until(&mut att, "RAW-READY", 5));
    fill_input_queue(&s);
    // 把队列填到一个字节都不剩：拒绝之后输入暂停，要先确认，再一个字节一个字节地填满
    let first = s.input_refusal().unwrap();
    s.ack_input_refusal(first.seq);
    while s.write_input(b"x").is_ok() {}
    let seen_by_user = s.input_refusal().unwrap();
    // 此时另一个客户端按 Ctrl-C 清行：队列仍然满，这个 Ctrl-C 进不去，产生新的一次拒绝（代次变了）
    assert!(s.write_input(&[0x03]).is_err());
    let newer = s.input_refusal().unwrap();
    assert!(newer.seq > seen_by_user.seq);
    s.ack_input_refusal(seen_by_user.seq); // 用户确认的是自己看到的那一次
    assert_eq!(s.input_refusal(), Some(newer), "新的拒绝不能被旧的确认清掉");
    assert_eq!(
        format!("{}", s.write_input(b"\r").unwrap_err()),
        HELD_MESSAGE
    );
    let _ = s.kill_with_grace(Duration::from_millis(200));
    assert!(wait_until(8, || s.is_settled()));
}

/// 被拒绝之后，除单独一个 Ctrl-C 之外一切输入都暂停（R22-02）。以前是枚举“能提交命令行的字节”，被真实终端一再绕过：
/// canonical 模式下两个 Ctrl-D、readline 的 Ctrl-O / Ctrl-X、自定义 EOF、ISTRIP、Zsh 默认的 `Esc a`（两个字节分开发也能执行）。
#[test]
fn after_a_refusal_all_input_is_paused_until_ctrl_c() {
    let _g = serial();
    let m = SessionManager::new();
    let s = m.create("deaf", deaf_and_hup_proof()).unwrap();
    let mut att = s.attach(24, 80).unwrap();
    assert!(read_until(&mut att, "RAW-READY", 5));
    fill_input_queue(&s);
    // 提交字符、编辑键、Zsh 的 `Esc a`（分开发或合在一起）、中文、普通字符：一律暂停
    for held in [
        &b"\r"[..],
        b"\n",
        b"\x04",
        b"\x04\x04",
        b"ab\x04",
        b"\x0f",
        b"\x18",
        b"\x18\x05",
        b"\x7f",
        b"\x15",
        b"\x17",
        b"\x0b",
        b"\x1b[D",
        b"abc",
        b"\x1b",
        b"a",
        b"\x1ba",
        "上".as_bytes(),
        b"\x01",
        b"\x03\x03",
        b"\x03a",
    ] {
        let e = s.write_input(held).unwrap_err();
        assert_eq!(format!("{e}"), HELD_MESSAGE, "{held:?} 没有被暂停");
    }
    assert!(s.input_refusal().is_some(), "暂停期间拒绝状态保持");
    let _ = s.kill_with_grace(Duration::from_millis(200));
    assert!(wait_until(8, || s.is_settled()));
}

/// R20-06 / R22-02：提交字符随终端配置变——`stty eof ^A` 之后，按行模式下连续两个 Ctrl-A 就把残缺命令交给程序（真实 PTY 实测）。
/// 现在拒绝之后输入整体暂停，不依赖终端的配置：raw 与按行模式下都一样。
#[test]
fn a_custom_eof_character_never_gets_through_after_a_refusal() {
    let _g = serial();
    let m = SessionManager::new();
    let s = m
        .create("custom-eof", sh("trap '' HUP; stty raw -echo; echo RAW-READY; sleep 3; stty icanon eof ^A -echo && echo CANON-READY; sleep 1000"))
        .unwrap();
    let mut att = s.attach(24, 80).unwrap();
    assert!(read_until(&mut att, "RAW-READY", 5));
    fill_input_queue(&s);
    // raw 模式：Ctrl-A 是普通的编辑键，不是提交（队列还满着，所以报“满”，但不是被门控拦下）
    let e = s.write_input(b"\x01").unwrap_err();
    assert_eq!(
        format!("{e}"),
        HELD_MESSAGE,
        "暂停期间 raw 模式下的 Ctrl-A 也不送出"
    );
    // 程序把终端切回按行模式、EOF 改成 Ctrl-A
    assert!(
        read_until(&mut att, "CANON-READY", 15),
        "程序没有切回按行模式"
    );
    for held in [&b"\x01"[..], b"\x01\x01", b"ab\x01"] {
        let e = s.write_input(held).unwrap_err();
        assert_eq!(
            format!("{e}"),
            HELD_MESSAGE,
            "{held:?} 在按行模式下会提交残缺命令，必须拦下"
        );
    }
    // 暂停期间普通字符也不送出
    assert_eq!(
        format!("{}", s.write_input(b"abc").unwrap_err()),
        HELD_MESSAGE
    );
    let _ = s.kill_with_grace(Duration::from_millis(200));
    assert!(wait_until(8, || s.is_settled()));
}

/// R21-02：开了 `ISTRIP`，内核先清掉每个输入字节的最高位再处理——普通中文输入 `E4 B8 8A` 里的最后一个字节变成换行，
/// 原始字节里没有 CR/LF，却提交了残缺命令（真实 PTY 实测）。输入整体暂停之后不再需要猜内核会怎么转换。
#[test]
fn input_that_the_kernel_turns_into_a_newline_by_stripping_the_high_bit_is_still_paused() {
    let _g = serial();
    let m = SessionManager::new();
    let s = m.create("istrip", sh("trap '' HUP; stty raw -echo; echo RAW-READY; sleep 3; stty icanon istrip -echo && echo STRIP-READY; sleep 1000")).unwrap();
    let mut att = s.attach(24, 80).unwrap();
    assert!(read_until(&mut att, "RAW-READY", 5));
    fill_input_queue(&s);
    let shang = "上".as_bytes(); // E4 B8 8A
                                 // raw 模式、没有 ISTRIP：中文是普通输入（队列还满着，报“满”，但不是被门控拦下）
    let e = s.write_input(shang).unwrap_err();
    assert_eq!(format!("{e}"), HELD_MESSAGE, "暂停期间中文也不送出");
    assert!(
        read_until(&mut att, "STRIP-READY", 15),
        "程序没有切到 ISTRIP + 按行模式"
    );
    let e = s.write_input(shang).unwrap_err();
    assert_eq!(
        format!("{e}"),
        HELD_MESSAGE,
        "ISTRIP 下 8A 会变成换行，必须拦下"
    );
    assert_eq!(
        format!("{}", s.write_input(b"abc").unwrap_err()),
        HELD_MESSAGE
    );
    let _ = s.kill_with_grace(Duration::from_millis(200));
    assert!(wait_until(8, || s.is_settled()));
}

/// R21-02：macOS 上 NUL 是合法的 EOF 字符（“未设置”是 0xff），把 EOF 设成 NUL 后两个 NUL 就能提交残缺命令。
/// Linux 上 0 才是“未设置”，所以这条只在 macOS 上有意义。
#[cfg(target_os = "macos")]
#[test]
fn nul_is_held_when_it_is_the_eof_character() {
    let _g = serial();
    let m = SessionManager::new();
    let s = m.create("nul-eof", sh("trap '' HUP; stty raw -echo; echo RAW-READY; sleep 3; stty icanon eof ^@ -echo && echo NUL-READY; sleep 1000")).unwrap();
    let mut att = s.attach(24, 80).unwrap();
    assert!(read_until(&mut att, "RAW-READY", 5));
    fill_input_queue(&s);
    assert!(read_until(&mut att, "NUL-READY", 15));
    for held in [&b"\0"[..], b"\0\0", b"ab\0"] {
        let e = s.write_input(held).unwrap_err();
        assert_eq!(
            format!("{e}"),
            HELD_MESSAGE,
            "{held:?}：EOF 是 NUL 时会提交残缺命令"
        );
    }
    let _ = s.kill_with_grace(Duration::from_millis(200));
    assert!(wait_until(8, || s.is_settled()));
}

#[test]
fn queued_input_is_bounded_in_bytes_not_only_in_blocks() {
    let _g = serial();
    let m = SessionManager::new();
    let s = m.create("deaf", deaf_and_hup_proof()).unwrap();
    let mut att = s.attach(24, 80).unwrap();
    assert!(read_until(&mut att, "RAW-READY", 5));
    // 队列是空的：一整块大粘贴照收（不能因为大而被拒）
    s.write_input(&vec![b'a'; 700 * 1024]).unwrap();
    assert!(s.pending_input_bytes() > 0);
    // 再排一块大的：总量超过上限，拒绝；按块数算的话要 256 块才会满，4 MiB 一块就是 1 GiB
    let e = s.write_input(&vec![b'b'; 700 * 1024]).unwrap_err();
    assert!(format!("{e}").contains("not accepting input"), "{e}");
    assert!(
        s.pending_input_bytes() <= 700 * 1024,
        "被拒绝的那一块不能留在队列里或计入字节数：{}",
        s.pending_input_bytes()
    );
    s.write_input(&[0x03]).unwrap(); // 拒绝之后输入暂停：单独一个 Ctrl-C 清行（队列里还有余量）
                                     // 小块在上限内还能继续排，直到总量到顶
    let mut small_ok = 0;
    while s.write_input(&[b'c'; 1024]).is_ok() {
        small_ok += 1;
        assert!(small_ok < 2000, "字节上限没有生效");
    }
    assert!(
        small_ok > 0 && small_ok < 400,
        "还剩约 300 KiB 的额度：{small_ok}"
    );
    let _ = s.kill_with_grace(Duration::from_millis(200));
    assert!(wait_until(8, || !s.is_running()));
}

/// 写线程每写完一块就把它的字节数还回去：读输入的程序不会因为累计写过很多而被误判为“满”。
#[test]
fn input_accounting_returns_to_zero_when_the_program_reads_everything() {
    let _g = serial();
    let m = SessionManager::new();
    let s = m
        .create(
            "cat",
            SpawnSpec {
                program: "cat".into(),
                args: vec![],
                cwd: None,
                env: vec![],
                rows: 24,
                cols: 80,
            },
        )
        .unwrap();
    let mut att = s.attach(24, 80).unwrap();
    // 一直读走 cat 回显的输出，免得它写不出去反过来堵住读输入
    let drain = std::thread::spawn(move || while let Some(_ev) = att.events.blocking_recv() {});
    for round in 0..8 {
        s.write_input(&vec![b'x'; 200 * 1024])
            .unwrap_or_else(|e| panic!("第 {round} 轮被拒绝：{e}"));
        assert!(
            wait_until(10, || s.pending_input_bytes() == 0),
            "第 {round} 轮后记账没有归零：{}",
            s.pending_input_bytes()
        );
    }
    let _ = s.kill_with_grace(Duration::from_millis(200));
    assert!(wait_until(8, || !s.is_running()));
    drain.join().unwrap();
}

/// 组长忽略 SIGHUP、同组的后代也忽略：结束会话要把整个进程组带走（R15-03，旧实现只杀组长，后代存活）。
#[test]
fn kill_takes_the_whole_process_group_not_just_the_leader() {
    let _g = serial();
    let m = SessionManager::new();
    let s = m
        .create(
            "grp",
            sh("trap '' HUP; sleep 60 & echo CHILD=$!; stty raw -echo; echo RAW-READY; wait"),
        )
        .unwrap();
    let mut att = s.attach(24, 80).unwrap();
    let text = read_text_until(&mut att, "RAW-READY", 5).expect("没有就绪");
    let child = child_pid(&text);
    assert!(process_exists(child), "后代应当在运行");
    // 同一时刻旁观：一个不属于这个会话的进程，结束会话不能碰它
    let mut bystander = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();

    s.kill_with_grace(Duration::from_millis(300)).unwrap();
    assert!(
        wait_until(8, || s.is_settled()),
        "会话没有收尾（进程组没有清空）"
    );
    assert!(!process_exists(child), "后代 {child} 没有被带走");
    assert!(bystander.try_wait().unwrap().is_none(), "旁观进程被误杀");
    let _ = bystander.kill();
    let _ = bystander.wait();
}

/// 组长听话地退出了，但留下一个忽略 SIGHUP 的后代：会话已经“退出”，后代仍在组里，
/// 升级线程要在组长回收之后继续对整组补 SIGKILL，直到清空（R15-03 的另一半）。
#[test]
fn a_descendant_that_outlives_the_leader_is_still_killed() {
    let _g = serial();
    let m = SessionManager::new();
    let s = m
        .create("orphan", sh(&format!("{HUP_PROOF_DESCENDANT} wait")))
        .unwrap();
    let mut att = s.attach(24, 80).unwrap();
    let text = read_text_until(&mut att, "READY", 5).expect("没有就绪");
    let child = child_pid(&text);
    assert!(process_exists(child));
    // 宽限要比“退出报告”更晚：Linux 上后代握着终端读不到 EOF，会话要等约 2 秒排空期才报告退出
    s.kill_with_grace(Duration::from_secs(4)).unwrap();
    // 组长（sh）因 SIGHUP 很快就退出：会话先报告已退出，但后代还在，所以还没有“收尾”
    assert!(wait_until(5, || !s.is_running()), "组长没有因 SIGHUP 退出");
    assert!(
        process_exists(child),
        "后代忽略了 SIGHUP，此时应当还活着（测试前提）"
    );
    assert!(!s.is_settled(), "后代还在，会话不能算收尾");
    // 期限一到整组 SIGKILL，后代被带走，会话才算收尾
    assert!(wait_until(10, || s.is_settled()), "后代没有被清掉");
    assert!(
        !wait_until(1, || process_exists(child)),
        "后代 {child} 仍然活着"
    );
}

/// 忽略 SIGHUP 的后代：**由它自己**在装好忽略之后才打印就绪标记（之前由首进程抢先打印，
/// 后代可能还没来得及忽略 SIGHUP 就被收到的信号杀了，测试的前提时有时无）。
/// 输出 `CHILD=<它的进程号>` 与 `READY`，之后一直睡着。
const HUP_PROOF_DESCENDANT: &str =
    "sh -c 'trap \"\" HUP; echo CHILD=$$; echo READY; exec sleep 60' &";

/// 首进程**自然退出**（没人 kill 过），同组里忽略 SIGHUP 的后代还活着：之后的首次 Kill 照样要能把它带走。
/// 以前进程组只在第一次 Kill 时才登记，自然退出之后 PID 清空、组号从未登记，后代成了谁也管不到的孤儿（R16-03）。
const EXITS_LEAVING_A_DESCENDANT: &str =
    "sh -c 'trap \"\" HUP; echo CHILD=$$; echo READY; exec sleep 60' & sleep 0.5; exit 0";

#[test]
fn a_descendant_left_behind_by_a_natural_exit_can_still_be_killed() {
    let _g = serial();
    let m = SessionManager::new();
    let s = m.create("natural", sh(EXITS_LEAVING_A_DESCENDANT)).unwrap();
    let mut att = s.attach(24, 80).unwrap();
    let child = child_pid(&read_text_until(&mut att, "READY", 5).expect("没有就绪"));
    assert!(wait_until(5, || !s.is_running()), "首进程应当自己退出");
    assert!(process_exists(child), "测试前提：后代忽略 SIGHUP，还活着");
    assert!(!s.is_settled(), "后代还在，会话不能算收尾");
    // 首次 Kill 就在自然退出之后：必须找得到后代
    s.kill_with_grace(Duration::from_millis(300)).unwrap();
    assert!(
        wait_until(5, || s.is_settled()),
        "自然退出之后的 Kill 没有处理掉后代"
    );
    assert!(
        !wait_until(1, || process_exists(child)),
        "后代 {child} 仍然活着"
    );
    assert_eq!(s.termination_failure(), None);
}

/// 同样的场景，没人去 Kill：会话结束时留在它进程组里的后代由宿主机收尾（等同关闭终端窗口），
/// 不会作为孤儿一直留在宿主机上。
#[test]
fn a_descendant_left_behind_by_a_natural_exit_is_cleaned_up_without_anyone_asking() {
    let _g = serial();
    let m = SessionManager::new();
    let s = m
        .create("natural-auto", sh(EXITS_LEAVING_A_DESCENDANT))
        .unwrap();
    let mut att = s.attach(24, 80).unwrap();
    let child = child_pid(&read_text_until(&mut att, "READY", 5).expect("没有就绪"));
    assert!(wait_until(5, || !s.is_running()));
    assert!(process_exists(child));
    assert!(!s.is_settled());
    // 默认宽限 3 秒之后整组 SIGKILL
    assert!(
        wait_until(12, || s.is_settled()),
        "自然退出留下的后代没有被收尾"
    );
    assert!(
        !wait_until(1, || process_exists(child)),
        "后代 {child} 仍然活着"
    );
}

/// 一个已经结束、进程组里也没有后代的会话：不留下过期的组号，之后 Kill 是空操作。
#[test]
fn a_session_whose_group_is_empty_after_exit_gives_up_its_group_number() {
    let _g = serial();
    let m = SessionManager::new();
    let s = m.create("clean", sh("echo done")).unwrap();
    assert!(
        wait_until(5, || s.is_settled()),
        "没有后代的会话应当马上收尾"
    );
    s.kill().unwrap();
    s.kill_with_grace(Duration::from_millis(1)).unwrap();
    assert!(s.is_settled());
    assert_eq!(s.termination_failure(), None);
}

/// R17-03：在途创建一直等不到（持有许可的接管卡住了）：shutdown 到了期限放弃等待，**计入残留**，不谎报 0；
/// 之后才建成的会话自己结束，不登记、不留下孤儿。
#[test]
fn shutdown_gives_up_on_a_stuck_permit_reports_it_and_the_late_session_ends_itself() {
    let _g = serial();
    let m = SessionManager::new();
    let permit = m.reserve(16).expect("许可");
    let started = Instant::now();
    let left = m.shutdown_with(Duration::from_millis(200), Duration::from_millis(400));
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    assert!(
        left >= 1,
        "在途创建没有等到，必须计入残留，不能报 0：{left}"
    );
    // 许可这时才用：会话建得出来，但已经没有人清点它了——它必须自己结束。
    // 用一个独一无二的 sleep 参数当标记：不依赖它有没有来得及写文件，按进程列表判断有没有孤儿
    let marker = format!(
        "sleep 7{}{}",
        std::process::id(),
        started.elapsed().subsec_nanos() % 1000
    );
    let spec = sh(&format!("exec {marker}"));
    match m.create_reserved(permit, "late", spec) {
        Err(e) => assert!(format!("{e}").contains("shutting down"), "{e}"),
        Ok(_) => panic!("shutdown 放弃等待之后建成的会话不能登记"),
    }
    assert!(m.list().is_empty());
    let alive = || {
        let out = std::process::Command::new("ps")
            .args(["-A", "-o", "args="])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .any(|l| l.trim() == marker)
    };
    // 已经建成并开始跑（等它 exec 成 sleep），再看它被结束：自己结束的是 500ms 宽限之后的 SIGKILL
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        wait_until(10, || !alive()),
        "迟到创建出来的进程（{marker}）没有被结束，成了孤儿"
    );
}

/// 并发入口的“数量上限”检查与创建是一体的：运行中的会话加上在途的许可不能超过上限，
/// 以前检查（数一数运行中的）和创建分开，并发的入口可以同时通过检查。
#[test]
fn the_running_limit_counts_permits_in_flight_not_just_running_sessions() {
    let _g = serial();
    let m = SessionManager::new();
    let a = m.reserve(2).expect("第一个许可");
    let b = m.reserve(2).expect("第二个许可");
    match m.reserve(2) {
        Err(e) => assert!(e.contains("too many running sessions"), "{e}"),
        Ok(_) => panic!("两个许可都还没用，第三个不应该给"),
    }
    drop(a); // 归还
    let c = m.reserve(2).expect("归还之后又有名额");
    drop((b, c));
    // 运行中的会话同样占名额
    let s = m.create("one", sh("exec sleep 60")).unwrap();
    assert!(
        m.reserve(1).is_err(),
        "已经有一个会话在运行，上限 1 时不能再给许可"
    );
    let ok = m.reserve(2).expect("上限 2：还剩一个名额");
    drop(ok);
    let _ = s.kill_with_grace(Duration::from_millis(100));
    assert!(wait_until(8, || s.is_settled()));
    assert!(m.reserve(1).is_ok(), "会话结束之后名额回来了");
}

/// 拿到创建许可之后 shutdown 才开始：shutdown 要等许可用完（会话建成并登记）再清点，
/// 返回时这个会话已经被结束；关闭之后不再给新的许可（R16-06）。
#[test]
fn shutdown_waits_for_a_creation_that_already_holds_a_permit() {
    use std::sync::{mpsc, Arc};
    let _g = serial();
    let m = Arc::new(SessionManager::new());
    let (reserved_tx, reserved_rx) = mpsc::channel::<()>();
    let (go_tx, go_rx) = mpsc::channel::<()>();
    let creator = {
        let m = m.clone();
        std::thread::spawn(move || {
            let permit = m.reserve(16).expect("关闭之前应当拿得到许可");
            reserved_tx.send(()).unwrap();
            go_rx.recv().unwrap(); // 卡在“已经有许可、还没创建”的状态，等主线程发令
            m.create_reserved(permit, "inflight", sh("exec sleep 60"))
                .map(|s| s.id)
                .map_err(|e| e.to_string())
        })
    };
    reserved_rx.recv().unwrap();
    let shutting = {
        let m = m.clone();
        std::thread::spawn(move || {
            let started = Instant::now();
            let left = m.shutdown(Duration::from_millis(300));
            (left, started.elapsed())
        })
    };
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        !shutting.is_finished(),
        "有创建许可在途，shutdown 不能先返回"
    );
    // 关闭已经开始：新的许可被拒绝
    match m.reserve(16) {
        Err(e) => assert!(e.contains("shutting down"), "{e}"),
        Ok(_) => panic!("关闭之后不应再给创建许可"),
    }
    go_tx.send(()).unwrap();
    let id = creator
        .join()
        .unwrap()
        .expect("拿到许可的创建应当成功（许可是承诺）");
    let (left, took) = shutting.join().unwrap();
    assert_eq!(left, 0);
    assert!(took >= Duration::from_millis(500), "{took:?}");
    assert!(m.get(id).is_none(), "shutdown 之后注册表是空的");
}

/// 提交门控在宿主机的会话里，所有客户端共用：被拒绝之后哪怕队列已经恢复可写，
/// 带回车的输入也送不进去，直到 Ctrl-C 清行（R15-02）。
/// 用 `cat > 文件` 当“程序”：它读到的每个字节都落到文件里，直接证明被挡下的输入**从未到达**终端。
#[test]
fn after_a_refusal_enter_is_held_for_every_client_even_once_the_queue_drains() {
    let _g = serial();
    let m = SessionManager::new();
    let sink = std::env::temp_dir().join(format!(
        "rd-held-{}-{}",
        std::process::id(),
        Instant::now().elapsed().subsec_nanos()
    ));
    let _ = std::fs::remove_file(&sink);
    // 前 2 秒不读输入（队列会满），之后用 cat 把积压的输入读走，写进文件
    let s = m
        .create(
            "late-reader",
            sh(&format!(
                "stty raw -echo; echo READY; sleep 2; exec cat > {}",
                sink.display()
            )),
        )
        .unwrap();
    let mut att = s.attach(24, 80).unwrap();
    assert!(read_until(&mut att, "READY", 5));
    fill_input_queue(&s);
    assert!(s.input_refusal().is_some());
    // 队列排空、程序又在读输入了：拒绝状态还在（只有明确处理才解除）
    assert!(
        wait_until(15, || s.pending_input_bytes() == 0),
        "积压的输入没有被读走：{}",
        s.pending_input_bytes()
    );
    assert!(s.input_refusal().is_some());
    let landed = |needle: &[u8]| {
        std::fs::read(&sink)
            .map(|b| b.windows(needle.len()).any(|w| w == needle))
            .unwrap_or(false)
    };
    assert!(
        wait_until(5, || landed(b"xxxx")),
        "积压的输入应当已经被程序读到"
    );

    // 两个“客户端”（这里都直接对会话写）：带提交字符的一律被挡下，什么都没有入队、更没有到达程序
    for submit in [
        &b"rm -rf x\r"[..],
        b"\r",
        b"a\nb",
        b"\x1b[200~a\rb\x1b[201~",
        b"echo hi\x04",
    ] {
        let e = s.write_input(submit).unwrap_err();
        assert_eq!(format!("{e}"), HELD_MESSAGE);
        assert_eq!(s.pending_input_bytes(), 0, "被挡下的输入不能入队");
    }
    std::thread::sleep(Duration::from_millis(600));
    assert!(
        !landed(b"rm -rf") && !landed(b"echo hi") && !landed(b"\r") && !landed(b"\x04"),
        "被挡下的输入到达了程序"
    );
    // 普通按键也暂停（以前放行，Zsh 的 `Esc a` 就能这样提交残缺命令）：什么都不入队、不到达程序
    for key in [&b"abc"[..], b"\x1b", b"a", b"\x1ba"] {
        assert_eq!(format!("{}", s.write_input(key).unwrap_err()), HELD_MESSAGE);
    }
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        !landed(b"abc") && !landed(b"\x1ba"),
        "暂停期间的输入到达了程序"
    );
    assert!(s.input_refusal().is_some());
    // Ctrl-C 清行：解除门控并送达，之后回车正常送达
    s.write_input(&[0x03]).unwrap();
    assert!(s.input_refusal().is_none());
    s.write_input(b"\r").unwrap();
    assert!(
        wait_until(5, || landed(b"\x03\r")),
        "清行之后的回车应当送达"
    );
    s.write_input(b"abc").unwrap();
    assert!(wait_until(5, || landed(b"abc")), "清行之后普通按键恢复");
    let _ = s.kill_with_grace(Duration::from_millis(200));
    assert!(wait_until(8, || s.is_settled()));
    let _ = std::fs::remove_file(&sink);
}

#[test]
fn a_closing_session_stays_listed_until_it_is_really_gone() {
    use std::sync::Arc;
    let _g = serial();
    let m = Arc::new(SessionManager::new());
    let s = m
        .create("closing", sh(&format!("{HUP_PROOF_DESCENDANT} wait")))
        .unwrap();
    let mut att = s.attach(24, 80).unwrap();
    let child = child_pid(&read_text_until(&mut att, "READY", 5).expect("没有就绪"));
    let id = s.id;
    s.kill_with_grace(Duration::from_millis(2500)).unwrap();
    m.remove_when_ended(id, |_| {});
    assert!(wait_until(5, || !s.is_running()), "组长没有因 SIGHUP 退出");
    assert!(process_exists(child), "测试前提：后代还活着");
    std::thread::sleep(Duration::from_millis(300));
    assert!(m.get(id).is_some(), "进程组里还有后代，记录不能先消失");
    assert!(
        m.list().iter().any(|i| i.id == id && !i.running),
        "组长已退出，列表里显示已结束"
    );
    // 此时退出宿主机：shutdown 要把这个“已退出但没收尾”的会话清点进去，并等它收尾
    let left = m.shutdown(Duration::from_millis(300));
    assert_eq!(left, 0);
    assert!(s.is_settled(), "shutdown 返回时关闭中的会话必须已经收尾");
    assert!(!process_exists(child), "后代在 shutdown 返回时还活着");
    assert!(m.get(id).is_none());
}

#[test]
fn a_session_removed_after_it_ended_disappears_by_itself() {
    use std::sync::Arc;
    let _g = serial();
    let m = Arc::new(SessionManager::new());
    let s = m.create("quick", sh("echo bye")).unwrap();
    assert!(wait_until(5, || s.is_settled()));
    m.remove_when_ended(s.id, |_| {});
    assert!(
        wait_until(5, || m.get(s.id).is_none()),
        "已经结束的会话应当很快被移除"
    );
}

/// 宿主机关闭与创建交错：关闭之后不再有新会话，关闭过程中创建出来的也一并被结束，不留孤儿（R15-05）。
#[test]
fn shutdown_racing_with_creation_leaves_no_session_running() {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    };
    let _g = serial();
    let m = Arc::new(SessionManager::new());
    let made: Arc<Mutex<Vec<Arc<Session>>>> = Arc::default();
    let stop = Arc::new(AtomicBool::new(false));
    let creator = {
        let (m, made, stop) = (m.clone(), made.clone(), stop.clone());
        std::thread::spawn(move || {
            let mut refused = 0;
            while !stop.load(Ordering::Relaxed) && refused < 3 {
                match m.create("race", sh("exec sleep 60")) {
                    Ok(s) => made.lock().unwrap().push(s),
                    Err(e) => {
                        assert!(format!("{e}").contains("shutting down"), "{e}");
                        refused += 1;
                    }
                }
            }
            refused
        })
    };
    std::thread::sleep(Duration::from_millis(400));
    let left = m.shutdown(Duration::from_millis(300));
    assert_eq!(left, 0);
    stop.store(true, Ordering::Relaxed);
    let refused = creator.join().unwrap();
    assert!(refused >= 1 || !made.lock().unwrap().is_empty());
    // 关闭之后再创建一定被拒绝
    match m.create("late", sh("exec sleep 60")) {
        Err(e) => assert!(format!("{e}").contains("shutting down"), "{e}"),
        Ok(_) => panic!("关闭之后不应再创建出会话"),
    }
    let all = made.lock().unwrap().clone();
    assert!(!all.is_empty(), "测试前提：关闭之前应当创建出过会话");
    for s in &all {
        assert!(
            wait_until(8, || s.is_settled()),
            "会话 {} 在关闭后仍然没有结束",
            s.id
        );
    }
    assert!(m.list().is_empty());
}

#[test]
fn default_kill_also_escalates_without_blocking() {
    let _g = serial();
    let m = SessionManager::new();
    let s = m.create("deaf", deaf_and_hup_proof()).unwrap();
    let mut att = s.attach(24, 80).unwrap();
    assert!(read_until(&mut att, "RAW-READY", 5));
    let started = Instant::now();
    s.kill().unwrap();
    assert!(started.elapsed() < Duration::from_millis(200));
    // 默认宽限 3 秒：宽限期内程序（忽略了 SIGHUP）还活着，给它收尾的机会；之后才被强制结束
    std::thread::sleep(Duration::from_millis(1200));
    assert!(
        s.is_running(),
        "宽限期内就被强制结束了：没有给程序收尾的机会"
    );
    assert!(
        wait_until(10, || s.is_settled()),
        "默认的 kill 没能结束忽略 SIGHUP 的程序"
    );
    assert!(
        started.elapsed() >= Duration::from_secs(2),
        "默认宽限应当约 3 秒，实际 {:?}",
        started.elapsed()
    );
}

/// 前台进程退出了，但它留下一个脱离会话、仍握着这个终端的后台程序：读取端迟迟没有 EOF。
#[cfg(target_os = "linux")]
const LEAVES_DETACHED_HOLDER: &str =
    "echo parent-done; perl -MPOSIX -e 'if (fork() == 0) { POSIX::setsid(); sleep 6 }'; exit 7";

// macOS 上会话首进程一退出，系统就挂断它的控制终端（连同 setsid 出去的后台程序握着的那一份），读取端马上 EOF，
// 复现不了“进程已退出但读取端没有 EOF”。这个场景只在 Linux 上成立；其余平台由 session.rs 里的
// `exit_clears_the_pid_at_once_then_waits_only_a_bounded_time_for_output`（不起真实 PTY）覆盖同一段逻辑。
#[cfg(target_os = "linux")]
#[test]
fn session_ends_even_when_a_background_program_keeps_the_terminal_open() {
    if std::process::Command::new("perl")
        .arg("-v")
        .output()
        .is_err()
    {
        eprintln!("没有 perl，跳过");
        return;
    }
    let _g = serial();
    let m = SessionManager::new();
    let base = wait_fds_at_most(0, 0);
    let s = m.create("bg", sh(LEAVES_DETACHED_HOLDER)).unwrap();
    let mut att = s.attach(24, 80).unwrap();
    let started = Instant::now();
    // 进程退出的瞬间 PID 就要置空，哪怕会话还在等输出读完：此后不会再向这个号码发信号
    assert!(
        wait_until(3, || s.pid().is_none()),
        "进程已退出，PID 却没有清掉"
    );
    let pid_cleared_while_draining = s.is_running();
    assert!(
        wait_until(5, || !s.is_running()),
        "后台程序握着终端时，会话一直没有被判定结束"
    );
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "不能等到后台程序退出（约 6 秒）才结束：{:?}",
        started.elapsed()
    );
    assert!(
        pid_cleared_while_draining,
        "测试前提不成立：PID 清掉时会话应当还在等输出"
    );
    assert_eq!(s.info().exit_code, Some(7));
    // 退出前的输出先于退出事件送到
    assert!(read_until(&mut att, "parent-done", 2));
    // 后台程序还握着终端（约 6 秒后才退出）：读写线程不能陪着它等，描述符要在排空期之后很快还回来（R15-04）
    let after = wait_fds_at_most(base, 3);
    assert!(
        after <= base,
        "后台程序握着终端时，读写线程没有结束：基线 {base}，现在 {after}"
    );
}

#[test]
fn a_dead_sessions_pid_is_never_signalled_again() {
    let _g = serial();
    let m = SessionManager::new();
    let s = m.create("pid", sh("exec sleep 30")).unwrap();
    let _pid = s.pid().expect("运行中的会话要有 PID");
    // 结束它，等它被回收
    s.kill_with_grace(Duration::from_millis(200)).unwrap();
    assert!(wait_until(5, || !s.is_running()));
    assert!(s.pid().is_none());
    // 此后的 kill 什么都不发：用一个“替身”验证——PID 已经回收，若还向旧号发信号，
    // 这里拿不到任何可观察的效果，所以只验证它是干净的空操作，且不会重新安排强制结束
    for _ in 0..50 {
        s.kill().unwrap();
        s.kill_with_grace(Duration::from_millis(1)).unwrap();
    }
    drop(s);
    assert!(m.remove(m.list()[0].id));
}

#[test]
fn shutdown_ends_every_session_including_the_ones_that_ignore_sighup() {
    let _g = serial();
    let m = SessionManager::new();
    let a = m.create("a", deaf_and_hup_proof()).unwrap();
    let b = m.create("b", sh("exec sleep 60")).unwrap();
    let c = m.create("c", sh("echo quick")).unwrap();
    let mut att = a.attach(24, 80).unwrap();
    assert!(read_until(&mut att, "RAW-READY", 5));
    let started = Instant::now();
    let left = m.shutdown(Duration::from_millis(500));
    assert_eq!(left, 0, "仍有会话没有结束");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    assert!(m.list().is_empty(), "退出时要把会话从管理器里清掉");
    assert!(!a.is_running() && !b.is_running() && !c.is_running());
}

#[test]
fn dropping_a_running_session_still_ends_its_process() {
    let _g = serial();
    let m = SessionManager::new();
    let s = m.create("drop", deaf_and_hup_proof()).unwrap();
    let mut att = s.attach(24, 80).unwrap();
    assert!(read_until(&mut att, "RAW-READY", 5));
    let pid = s.pid().unwrap();
    let id = s.id;
    drop(s);
    assert!(m.remove(id)); // 最后一个引用没了：Drop 发出结束信号并安排强制结束
                           // 进程要真的消失：kill(pid, 0) 失败（ESRCH）
    assert!(
        wait_until(8, || unsafe { libc_kill0(pid) } != 0),
        "会话对象丢弃后，进程 {pid} 仍然活着"
    );
}

/// kill(pid, 0)：不发信号，只探测进程是否存在。
unsafe fn libc_kill0(pid: u32) -> i32 {
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    unsafe { kill(pid as i32, 0) }
}
