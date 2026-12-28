//! RustDev 宿主机的控制台界面：在终端（含 SSH）里用，布局随终端大小变化。
//!
//! 用法：`rd-host-tui [--server URL] [--pin HEX] [--no-mouse]`；其余设置沿用桌面界面的 `host.toml`
//! （位置见启动失败时的提示，`RD_HOST_DIR` 可覆盖）。

mod app;
mod edit;
mod keys;
mod ui;

use anyhow::{bail, Context, Result};
use app::App;
use ratatui::{
    backend::CrosstermBackend,
    crossterm::{
        event::{
            self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste,
            EnableMouseCapture, Event,
        },
        execute,
        terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
    },
    Terminal,
};
use rd_workbench::{settings, Notify};
use std::{
    io::stdout,
    sync::{mpsc, Arc, Mutex},
    time::Duration,
};

enum Msg {
    /// 终端事件，以及读线程采集它时已经完整显示的帧数
    Term(Event, u64),
    Wake,
}

fn restore(mouse: bool) {
    let _ = disable_raw_mode();
    if mouse {
        let _ = execute!(stdout(), DisableMouseCapture);
    }
    let _ = execute!(stdout(), DisableBracketedPaste, LeaveAlternateScreen);
}

/// Windows 用户界面语言的主语言 ID 是否为中文（0x04）。
#[cfg(windows)]
fn windows_ui_is_zh() -> bool {
    // SAFETY: GetUserDefaultUILanguage 无参数、只读系统设置。
    let lang = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
    (lang & 0x03ff) == 0x04
}

/// 终端语言是中文且是 UTF-8 时用中文界面；Linux 的纯字符控制台（tty）显示不了汉字，用英文。
fn want_cjk() -> bool {
    #[cfg(windows)]
    if windows_ui_is_zh() {
        return true;
    }
    let v = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|s| !s.is_empty()))
        .unwrap_or_default()
        .to_lowercase();
    v.starts_with("zh")
        && (v.contains("utf-8") || v.contains("utf8"))
        && std::env::var("TERM").map_or(true, |t| t != "linux")
}

fn main() -> Result<()> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.first().map(String::as_str) == Some("update") {
        return rd_update::app::command(&argv[1..], env!("CARGO_PKG_VERSION"));
    }
    let (mut server, mut pin, mut mouse) = (None, None, true);
    let mut args = argv.into_iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--server" => server = Some(args.next().context("--server needs a value")?),
            "--pin" => pin = Some(args.next().context("--pin needs a value")?),
            "--no-mouse" => mouse = false,
            "-h" | "--help" => {
                println!(
                    "usage: rd-host-tui [--server URL] [--pin HEX] [--no-mouse]\n       rd-host-tui update [--check]\n配置文件：{}",
                    settings::settings_path(&settings::dir()).display()
                );
                return Ok(());
            }
            other => bail!("unknown argument {other}"),
        }
    }
    // 从桌面或服务里启动时 PATH 可能很短，先补全，宿主机才找得到 claude、codex、agy、codebuddy
    #[cfg(unix)]
    rd_workbench::env_path::extend_from_login_shell();
    let dir = settings::dir();
    let mut cfg = settings::Settings::load(&dir).with_context(|| {
        format!(
            "读取配置失败（{}）",
            settings::settings_path(&dir).display()
        )
    })?;
    if let Some(s) = server {
        cfg.server = s;
    }
    if let Some(p) = pin {
        cfg.pin = p;
    }
    if cfg.server.is_empty() {
        bail!(
            "还没有服务器地址：用 --server URL 指定，或写进 {}（server = \"wss://…/ws\"）",
            settings::settings_path(&dir).display()
        );
    }
    cfg.validate()?;

    let (tx, rx) = mpsc::channel::<Msg>();
    let wake_tx = Mutex::new(tx.clone());
    let notify: Notify = Arc::new(move || {
        let _ = wake_tx.lock().unwrap().send(Msg::Wake);
    });

    #[cfg(windows)]
    {
        // 中文界面需要 UTF-8 输入/输出代码页；Windows Terminal 默认即支持，传统控制台补齐
        // SAFETY: SetConsoleCP/SetConsoleOutputCP 只改当前控制台代码页。
        unsafe {
            windows_sys::Win32::System::Console::SetConsoleCP(65001);
            windows_sys::Win32::System::Console::SetConsoleOutputCP(65001);
        }
    }
    enable_raw_mode()?;
    execute!(stdout(), EnterAlternateScreen, EnableBracketedPaste)?;
    if mouse {
        execute!(stdout(), EnableMouseCapture)?;
    }
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore(mouse);
        hook(info);
    }));
    // 读终端事件的线程：每个事件盖上采集时刻已经完整显示的帧数，确认框只认它画出来之后才采集到的按键
    let cjk = want_cjk();
    rd_workbench::lang::set_zh(cjk);
    let app = App::new(dir, cfg, cjk, notify.clone());
    let frames = app.frames.clone();
    std::thread::spawn(move || {
        while let Ok(ev) = event::read() {
            let captured = frames.load(std::sync::atomic::Ordering::SeqCst);
            if tx.send(Msg::Term(ev, captured)).is_err() {
                break;
            }
        }
    });

    let (warning, result) = run(app, notify, rx);
    restore(mouse);
    // 退出时界面不会再重绘：停止时有会话没能结束的告警，要在退回主屏之后打印出来（出错退出也一样）
    if let Some(warning) = warning {
        eprintln!("warning: {warning}");
    }
    result
}

/// 事件循环之外的收尾：宿主机一旦启动成功，不论循环是正常退出、出错（绘制失败）还是 panic，都要同步 shutdown 一次——
/// 只靠析构只会安排异步结束，进程马上退出，忽略 SIGHUP 的程序就留成孤儿，还没有任何告警。
/// 返回没能结束的告警与循环的结果。
fn finish(app: &mut App, looped: Result<()>) -> (Option<String>, Result<()>) {
    (app.stop(), looped)
}

fn run(mut app: App, notify: Notify, rx: mpsc::Receiver<Msg>) -> (Option<String>, Result<()>) {
    let mut terminal = match Terminal::new(CrosstermBackend::new(stdout())) {
        Ok(t) => t,
        Err(e) => return (None, Err(e.into())),
    };
    if let Err(e) = app.start(notify) {
        return (None, Err(e));
    }
    let looped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        event_loop(&mut app, &mut terminal, &rx)
    }));
    match looped {
        Ok(r) => finish(&mut app, r),
        Err(panic) => {
            // 先收尾再把 panic 原样抛出去（panic 钩子已经恢复了终端）
            if let Some(w) = app.stop() {
                eprintln!("warning: {w}");
            }
            std::panic::resume_unwind(panic)
        }
    }
}

fn event_loop(
    app: &mut App,
    terminal: &mut Terminal<CrosstermBackend<std::io::Stdout>>,
    rx: &mpsc::Receiver<Msg>,
) -> Result<()> {
    loop {
        terminal.draw(|f| ui::draw(app, f))?;
        app.frame_flushed(); // 这一帧已经完整送到终端：之后采集到的按键用户才可能是看着它按的
                             // 倒计时、会话数没有事件通知：最多等 500ms 就刷新一次
        let first = rx.recv_timeout(Duration::from_millis(if app.wb.wants_fast_tick() {
            150
        } else {
            500
        }));
        let mut pending = vec![];
        if let Ok(m) = first {
            pending.push(m);
            while let Ok(m) = rx.try_recv() {
                pending.push(m); // 一次处理完积压的事件再重绘，粘贴大段文字时不会卡
            }
        }
        for m in pending {
            if app.quit {
                break; // 已经决定退出：这一批里剩下的按键不再处理
            }
            if let Msg::Term(ev, captured) = m {
                match ev {
                    Event::Key(k) => app.on_key_at(k, captured),
                    Event::Paste(s) => app.on_paste_at(&s, captured),
                    Event::Mouse(m) => app.on_mouse_at(m, captured),
                    Event::Resize(..) => app.on_resize(),
                    _ => {} // Resize：下一轮绘制按新尺寸重新布局
                }
            }
        }
        if app.quit {
            return Ok(()); // 已经决定退出：不再刷新、不再轮询后台结果
        }
        app.tick_workbench(); // 别处关了项目、文件在磁盘上变了：文件树选中项和编辑缓冲跟着校验
        app.validate_popup(); // 提交说明 / 推送确认 / 项目列表同理：项目变了就关
        app.poll_results();
        let host = app.running.as_ref().map(|r| r.state.clone());
        let visible = app
            .rects
            .iter()
            .any(|(p, _)| *p == rd_workbench::layout::Pane::Terminal)
            || matches!(app.popup, Some(app::Popup::External(_)));
        if let Some(why) = app.terms.poll(host.as_ref(), visible) {
            app.message = Some(why);
        }
        app.terms.sync(app.running.as_ref().map(|r| &*r.state));
        if app.quit {
            return Ok(());
        }
    }
}
