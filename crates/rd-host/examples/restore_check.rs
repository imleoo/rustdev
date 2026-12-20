//! 手动验证：用真实的全屏 CLI（claude / codex 等）检查"断开重连后整屏还原"。
//!
//! 用法：cargo run -p rd-host --example restore_check -- <程序> [参数...]
//! 环境变量：RD_WAIT 启动后观察秒数（默认 8）。
//!
//! 流程：在 PTY 里启动程序 → 参照终端一直在线地吃输出 → 断开 → 重新挂接取快照 →
//! 逐行对比；再以不同尺寸挂接，看程序是否正确重绘。不向程序发送任何输入。

use rd_host::session::{Attachment, SessionEvent, SessionManager, SpawnSpec};
use std::time::Duration;
use tokio::time::{sleep, timeout, Instant};

struct Term(vt100::Parser);

impl Term {
    fn new(rows: u16, cols: u16) -> Self {
        Term(vt100::Parser::new(
            rows.try_into().unwrap(),
            cols.try_into().unwrap(),
            0,
        ))
    }
    fn from_attach(a: &Attachment) -> Self {
        let mut t = Self::new(a.size.0, a.size.1);
        t.0.process(&a.snapshot);
        t
    }
    fn lines(&self) -> Vec<String> {
        self.0
            .screen()
            .contents()
            .lines()
            .map(|l| l.trim_end().to_string())
            .collect()
    }
}

/// 读事件喂给终端，持续 secs 秒；返回收到的字节数。
async fn observe(att: &mut Attachment, term: &mut Term, secs: u64) -> usize {
    let end = Instant::now() + Duration::from_secs(secs);
    let mut bytes = 0;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        match timeout(left, att.events.recv()).await {
            Ok(Some(SessionEvent::Output(b))) => {
                bytes += b.len();
                term.0.process(&b);
            }
            Ok(Some(SessionEvent::Exited(c))) => {
                println!("  ! 程序已退出，退出码 {c:?}");
                return bytes;
            }
            Ok(None) | Err(_) => return bytes,
        }
    }
}

/// 同时读取两个订阅者并分别喂给各自的终端，持续 secs 秒。
async fn observe_both(
    a: &mut Attachment,
    ta: &mut Term,
    b: &mut Attachment,
    tb: &mut Term,
    secs: u64,
) {
    let end = Instant::now() + Duration::from_secs(secs);
    loop {
        let left = end.saturating_duration_since(Instant::now());
        tokio::select! {
            _ = tokio::time::sleep(left) => return,
            e = a.events.recv() => match e { Some(SessionEvent::Output(x)) => ta.0.process(&x), _ => return },
            e = b.events.recv() => match e { Some(SessionEvent::Output(x)) => tb.0.process(&x), _ => return },
        }
    }
}

fn show(title: &str, t: &Term) {
    let lines = t.lines();
    let nonempty: Vec<&String> = lines.iter().filter(|l| !l.is_empty()).collect();
    println!(
        "  [{title}] 备用屏幕={} 光标={:?} 非空行={}",
        t.0.screen().alternate_screen(),
        t.0.screen().cursor_position(),
        nonempty.len()
    );
    for l in nonempty.iter().take(10) {
        println!("      | {}", l.chars().take(100).collect::<String>());
    }
}

/// 逐单元格对比：内容（空单元格与空格视为相同）、前景色、背景色、各种样式。
/// 返回差异单元格的描述，空表示视觉上完全一致。
fn cell_diff(a: &Term, b: &Term) -> Vec<String> {
    let (sa, sb) = (a.0.screen(), b.0.screen());
    let (rows, cols) = (
        sa.size().0.get().min(sb.size().0.get()),
        sa.size().1.get().min(sb.size().1.get()),
    );
    let norm = |s: &str| {
        if s.is_empty() {
            " ".to_string()
        } else {
            s.to_string()
        }
    };
    let mut out = Vec::new();
    for r in 0..rows {
        for c in 0..cols {
            let (x, y) = (sa.cell(r, c).unwrap(), sb.cell(r, c).unwrap());
            let same = norm(x.contents()) == norm(y.contents())
                && x.fgcolor() == y.fgcolor()
                && x.bgcolor() == y.bgcolor()
                && (x.bold(), x.dim(), x.italic(), x.underline(), x.inverse())
                    == (y.bold(), y.dim(), y.italic(), y.underline(), y.inverse());
            if !same {
                out.push(format!(
                    "({r},{c}) 参照 {:?} fg={:?} bg={:?} 还原 {:?} fg={:?} bg={:?}",
                    x.contents(),
                    x.fgcolor(),
                    x.bgcolor(),
                    y.contents(),
                    y.fgcolor(),
                    y.bgcolor()
                ));
            }
        }
    }
    out
}

fn report(label: &str, a: &Term, b: &Term) {
    let d = cell_diff(a, b);
    println!(
        "  {label}：单元格级差异 {} 个 → {}",
        d.len(),
        if d.is_empty() {
            "MATCH ✅"
        } else {
            "DIFF ⚠️"
        }
    );
    for line in d.iter().take(8) {
        println!("      {line}");
    }
}

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let program = args.next().expect("用法: restore_check <程序> [参数...]");
    let rest: Vec<String> = args.collect();
    let wait: u64 = std::env::var("RD_WAIT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(8);

    let dir = std::env::temp_dir().join(format!("rd-restore-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    println!("== {program} {rest:?}（工作目录 {}）", dir.display());

    let m = SessionManager::new();
    let s = match m.create(
        &program,
        SpawnSpec {
            program: program.clone(),
            args: rest,
            cwd: Some(dir.clone()),
            env: vec![],
            rows: 40,
            cols: 120,
        },
    ) {
        Ok(s) => s,
        Err(e) => {
            println!("  启动失败: {e:#}");
            return;
        }
    };

    let mut a = s.attach(40, 120).unwrap();
    let mut reference = Term::from_attach(&a);
    let n = observe(&mut a, &mut reference, wait).await;
    println!(
        "  观察 {wait}s，收到 {n} 字节，程序运行中={}",
        s.is_running()
    );
    show("参照终端(一直在线)", &reference);

    // 无间隙对照：参照终端保持在线，同时新挂接一个订阅者。
    // 快照与后续实时输出之间由同一把锁保证无缺口无重复，因此两边必须逐单元格一致。
    let mut live_att = s.attach(40, 120).unwrap();
    let mut live = Term::from_attach(&live_att);
    observe_both(&mut a, &mut reference, &mut live_att, &mut live, 3).await;
    report(
        "无间隙对照（快照+后续实时输出 vs 完整输出流）",
        &reference,
        &live,
    );
    s.detach(live_att.sub_id);

    // 断开一段时间再重连：差异只可能来自程序在无人连接期间的真实更新
    s.detach(a.sub_id);
    println!("  —— 以下为断开 2 秒后重连，程序在此期间可能自行更新界面 ——");
    sleep(Duration::from_secs(2)).await;
    let b = s.attach(40, 120).unwrap();
    let restored = Term::from_attach(&b);
    report("断开后重连与断开前的参照终端对比", &reference, &restored);
    s.detach(b.sub_id);

    // 换尺寸挂接：程序应收到 SIGWINCH 并重绘
    let mut c = s.attach(30, 90).unwrap();
    let mut t2 = Term::from_attach(&c);
    let n = observe(&mut c, &mut t2, 4).await;
    println!("  换尺寸 30x90 后收到 {n} 字节重绘输出");
    show("30x90 重绘后", &t2);
    s.detach(c.sub_id);
    let again = Term::from_attach(&s.attach(30, 90).unwrap());
    report("再次重连（30x90）后与重绘后的终端对比", &t2, &again);

    let _ = s.kill();
    sleep(Duration::from_millis(300)).await;
    let _ = std::fs::remove_dir_all(&dir);
}
