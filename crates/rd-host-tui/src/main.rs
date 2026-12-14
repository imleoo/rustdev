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
        event::{self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event},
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
    Term(Event),
    Wake,
}

fn restore(mouse: bool) {
    let _ = disable_raw_mode();
    if mouse {
        let _ = execute!(stdout(), DisableMouseCapture);
    }
    let _ = execute!(stdout(), DisableBracketedPaste, LeaveAlternateScreen);
}

/// 终端语言是中文且是 UTF-8 时用中文界面；Linux 的纯字符控制台（tty）显示不了汉字，用英文。
fn want_cjk() -> bool {
    let v = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|k| std::env::var(k).ok().filter(|s| !s.is_empty())).unwrap_or_default().to_lowercase();
    v.starts_with("zh") && (v.contains("utf-8") || v.contains("utf8")) && std::env::var("TERM").map_or(true, |t| t != "linux")
}

fn main() -> Result<()> {
    let (mut server, mut pin, mut mouse) = (None, None, true);
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--server" => server = Some(args.next().context("--server needs a value")?),
            "--pin" => pin = Some(args.next().context("--pin needs a value")?),
            "--no-mouse" => mouse = false,
            "-h" | "--help" => {
                println!("usage: rd-host-tui [--server URL] [--pin HEX] [--no-mouse]\n配置文件：{}", settings::settings_path(&settings::dir()).display());
                return Ok(());
            }
            other => bail!("unknown argument {other}"),
        }
    }
    // 从桌面或服务里启动时 PATH 可能很短，先补全，宿主机才找得到 claude、codex、agy、codebuddy
    #[cfg(unix)]
    rd_workbench::env_path::extend_from_login_shell();
    let dir = settings::dir();
    let mut cfg = settings::Settings::load(&dir).with_context(|| format!("读取配置失败（{}）", settings::settings_path(&dir).display()))?;
    if let Some(s) = server {
        cfg.server = s;
    }
    if let Some(p) = pin {
        cfg.pin = p;
    }
    if cfg.server.is_empty() {
        bail!("还没有服务器地址：用 --server URL 指定，或写进 {}（server = \"wss://…/ws\"）", settings::settings_path(&dir).display());
    }
    cfg.validate()?;

    let (tx, rx) = mpsc::channel::<Msg>();
    let wake_tx = Mutex::new(tx.clone());
    let notify: Notify = Arc::new(move || {
        let _ = wake_tx.lock().unwrap().send(Msg::Wake);
    });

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
    // 读终端事件的线程
    std::thread::spawn(move || {
        while let Ok(ev) = event::read() {
            if tx.send(Msg::Term(ev)).is_err() {
                break;
            }
        }
    });

    let result = run(App::new(dir, cfg, want_cjk(), notify.clone()), notify, rx);
    restore(mouse);
    result
}

fn run(mut app: App, notify: Notify, rx: mpsc::Receiver<Msg>) -> Result<()> {
    let mut terminal = Terminal::new(CrosstermBackend::new(stdout()))?;
    app.start(notify)?;
    loop {
        terminal.draw(|f| ui::draw(&mut app, f))?;
        // 倒计时、会话数没有事件通知：最多等 500ms 就刷新一次
        let first = rx.recv_timeout(Duration::from_millis(if app.wb.wants_fast_tick() { 150 } else { 500 }));
        let mut pending = vec![];
        if let Ok(m) = first {
            pending.push(m);
            while let Ok(m) = rx.try_recv() {
                pending.push(m); // 一次处理完积压的事件再重绘，粘贴大段文字时不会卡
            }
        }
        for m in pending {
            if let Msg::Term(ev) = m {
                match ev {
                    Event::Key(k) => app.on_key(k),
                    Event::Paste(s) => app.on_paste(&s),
                    Event::Mouse(m) => app.on_mouse(m),
                    _ => {} // Resize：下一轮绘制按新尺寸重新布局
                }
            }
        }
        app.wb.tick();
        app.poll_results();
        let host = app.running.as_ref().map(|r| r.state.clone());
        let visible = app.rects.iter().any(|(p, _)| *p == rd_workbench::layout::Pane::Terminal) || matches!(app.popup, Some(app::Popup::External(_)));
        app.terms.poll(host.as_ref(), visible);
        app.terms.sync(app.running.as_ref().map(|r| &*r.state));
        if app.quit {
            app.stop();
            return Ok(());
        }
    }
}
