//! 桌面界面连接另一台宿主机的整套流程：真实 server、真实宿主机、真实账号，界面逐帧驱动。
//! 登录走 `Remote` 的接口（输入框不好在无头环境里敲），其余——连接、文件树点击、会话、终端适配、切回本机——都经过真实的界面代码。

use super::*;
use rd_workbench::{
    remote::Status,
    terminals::TermSlot,
    testkit::{self, EMAIL, TMO},
};
use std::sync::atomic::Ordering;

fn frame(ctx: &egui::Context, app: &mut App, extra: Vec<egui::Event>) {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1400.0, 900.0),
        )),
        events: extra,
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| app.layout(ui, None));
    out.textures_delta.clear();
}

/// 一直画帧，直到条件成立。
fn frames_until(
    ctx: &egui::Context,
    app: &mut App,
    what: &str,
    mut f: impl FnMut(&mut App) -> bool,
) {
    let end = Instant::now() + TMO;
    loop {
        frame(ctx, app, vec![]);
        if f(app) {
            return;
        }
        assert!(Instant::now() < end, "等待超时：{what}");
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn click(ctx: &egui::Context, app: &mut App, pos: egui::Pos2) {
    let m = egui::Modifiers::NONE;
    let ev = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: m,
    };
    frame(ctx, app, vec![egui::Event::PointerMoved(pos)]);
    frame(ctx, app, vec![ev(true)]);
    frame(ctx, app, vec![ev(false)]);
}

/// 左栏文件树里的行（高度是 `ROW_H`、靠左），按从上到下排序。
fn tree_rows(ctx: &egui::Context, app: &mut App) -> Vec<egui::Rect> {
    let _ = widgets::probe::take();
    frame(ctx, app, vec![]);
    let mut rows: Vec<_> = widgets::probe::take()
        .into_iter()
        .filter(|r| (r.height() - widgets::ROW_H).abs() < 0.5 && r.min.x < 300.0 && r.min.y > 60.0)
        .collect();
    rows.sort_by(|a, b| a.min.y.total_cmp(&b.min.y));
    rows.dedup_by(|a, b| a.min.y == b.min.y);
    rows
}

#[test]
fn a_remote_tab_connects_browses_files_runs_a_session_and_switches_back() {
    exercise_remote_tab(false);
}

#[test]
fn a_remote_tab_with_multiple_projects_opens_the_only_running_session() {
    exercise_remote_tab(true);
}

fn exercise_remote_tab(multiple_projects: bool) {
    let w = testkit::world("gui");
    let cfg = w.dir.join("cfg");
    settings::Settings {
        server: w.url.clone(),
        pin: String::new(),
        auto_start: false,
        ..settings::Settings::default()
    }
    .save(&cfg)
    .unwrap();
    let ctx = egui::Context::default();
    let mut app = App::with_dir(&ctx, cfg);
    app.show_host = false;
    frame(&ctx, &mut app, vec![]);
    assert!(!app.remote_ui.is_active(), "一开始是本机界面");

    // 登录并选宿主机（打开面板会建立客户端并查询账号）
    app.remote_ui.open_picker();
    let r = app.remote_ui.remote().expect("打开面板就该建好客户端");
    testkit::idle(r);
    let entry = testkit::login(&w, r);
    app.remote_ui.open_host(entry.clone());
    assert!(app.remote_ui.is_active());
    assert_eq!(app.remote_ui.strip().len(), 1);
    assert_eq!(app.remote_ui.strip()[0].title, "RK3588");

    // 连上之后界面自己去要项目与根目录
    frames_until(&ctx, &mut app, "项目与根目录", |a| {
        let Some(h) = a.remote_ui.host_mut() else {
            return false;
        };
        h.status == Status::Ready
            && h.projects_loaded
            && a.remote_ui
                .tree_view_rows()
                .iter()
                .any(|r| r.rel == "README.md")
    });
    let pid = app.remote_ui.host_mut().unwrap().projects[0].id.clone();

    // 点文件树：文件夹在前（src），再是文件。展开 src，再点 README.md
    let rows = tree_rows(&ctx, &mut app);
    assert!(rows.len() >= 2, "文件树应有 src 和 README.md：{rows:?}");
    click(&ctx, &mut app, rows[0].center());
    frames_until(&ctx, &mut app, "src 目录列表", |a| {
        a.remote_ui
            .tree_view_rows()
            .iter()
            .any(|r| r.rel == "src/main.rs")
    });
    let rows = tree_rows(&ctx, &mut app);
    assert!(rows.len() >= 3, "展开 src 后多出 main.rs：{rows:?}");
    // 顺序：src / src/main.rs / README.md
    click(&ctx, &mut app, rows[2].center());
    frames_until(&ctx, &mut app, "README 内容", |a| {
        a.remote_ui
            .open_in_tab()
            .is_some_and(|(_, p)| p == "README.md")
            && a.remote_ui.file_loaded("README.md")
    });

    // 会话：新建、终端适配到右栏大小、输入、收到输出
    app.remote_ui
        .host_mut()
        .unwrap()
        .new_session("ai", Some(&pid), 24, 32);
    frames_until(&ctx, &mut app, "终端出现", |a| {
        a.remote_ui.host_mut().unwrap().term(TermSlot::Ai).is_some()
    });
    frames_until(&ctx, &mut app, "提示符", |a| {
        a.remote_ui
            .host_mut()
            .unwrap()
            .term(TermSlot::Ai)
            .unwrap()
            .screen()
            .contents()
            .contains("RD>")
    });
    let sid = app
        .remote_ui
        .host_mut()
        .unwrap()
        .attached_id(TermSlot::Ai)
        .unwrap();
    app.remote_ui
        .host_mut()
        .unwrap()
        .term_mut(TermSlot::Ai)
        .unwrap()
        .send(b"echo gui-$((6*7))\n");
    frames_until(&ctx, &mut app, "命令输出", |a| {
        a.remote_ui
            .host_mut()
            .unwrap()
            .term(TermSlot::Ai)
            .unwrap()
            .screen()
            .contents()
            .lines()
            .any(|l| l.trim() == "gui-42")
    });
    // 终端控件按右栏大小改了对端 PTY 的尺寸（不再是新建时的 24x32）
    let (rows_n, cols_n) = app
        .remote_ui
        .host_mut()
        .unwrap()
        .term(TermSlot::Ai)
        .unwrap()
        .size();
    assert_ne!((rows_n, cols_n), (24, 32));
    app.remote_ui
        .host_mut()
        .unwrap()
        .send(rd_core::proto::ClientMsg::ListSessions);
    frames_until(&ctx, &mut app, "对端尺寸", |a| {
        a.remote_ui
            .host_mut()
            .unwrap()
            .sessions
            .iter()
            .any(|s| s.id == sid && (s.rows, s.cols) == (rows_n, cols_n))
    });

    // 远端有多个项目，但只有一个运行中的会话，新页签无需手动点选。
    if multiple_projects {
        let other = w.dir.join("other");
        std::fs::create_dir(&other).unwrap();
        w.host.projects.open(&other).unwrap();
    }
    app.remote_ui.close_tab(0);
    // 宿主机也在看同一会话，使用比远程默认右栏更宽的输入框。
    let session = w.host.mgr.get(sid).unwrap();
    frames_until(&ctx, &mut app, "前一条连接已摘下", |_| {
        session.info().attached == 0
    });
    let mut local =
        rd_workbench::term::TermCore::attach(session.clone(), std::sync::Arc::new(|| {})).unwrap();
    let shared_cols = if multiple_projects { 58 } else { 120 };
    assert!(cols_n < shared_cols, "初始面板应比共享会话窄");
    local.fit(38, shared_cols);
    app.remote_ui.open_host(entry.clone());
    frames_until(&ctx, &mut app, "新页签自动显示已有会话", |a| {
        let h = a.remote_ui.host_mut().unwrap();
        h.projects.len() == 1 + usize::from(multiple_projects)
            && h.attached_id(TermSlot::Ai) == Some(sid)
            && h.term(TermSlot::Ai)
                .is_some_and(|t| t.screen().contents().contains("gui-42"))
            && a.remote_ui
                .tree_view_rows()
                .iter()
                .any(|r| r.rel == "README.md")
    });
    // 本机收到挂接数变化后会按自己的窗口重新设置 PTY，远程端仍要适配最终能显示的列数。
    frames_until(&ctx, &mut app, "右栏首次适配完成", |a| {
        let h = a.remote_ui.host_mut().unwrap();
        let info = session.info();
        (info.rows, info.cols) == h.term(TermSlot::Ai).unwrap().size() && info.attached == 2
    });
    local.pump();
    local.fit(38, shared_cols);
    assert_eq!(session.info().cols, shared_cols);
    let grid = app
        .remote_ui
        .host_mut()
        .unwrap()
        .term(TermSlot::Ai)
        .unwrap()
        .last_fit()
        .unwrap();
    if multiple_projects {
        assert!(
            grid.1 >= shared_cols,
            "右栏没有展开到 {shared_cols} 列，实际 {grid:?}"
        );
    } else {
        assert!(grid.1 < shared_cols, "不能挤占整个编辑区");
    }
    frames_until(
        &ctx,
        &mut app,
        "共享会话按右栏最终尺寸重绘",
        |a| {
            let info = session.info();
            let t = a.remote_ui.host_mut().unwrap().term(TermSlot::Ai).unwrap();
            t.last_fit() == Some(grid) && (info.rows, info.cols) == grid
        },
    );
    // 输出一条恰好填满远端当前列数的输入框横线，确认本端没有把它折到下一行。
    app.remote_ui
        .host_mut()
        .unwrap()
        .term_mut(TermSlot::Ai)
        .unwrap()
        .send(b"printf '%*s\\n' $(stty size | cut -d' ' -f2) '' | tr ' ' '-'\n");
    frames_until(&ctx, &mut app, "完整的单行输入框边线", |a| {
        let screen = a
            .remote_ui
            .host_mut()
            .unwrap()
            .term(TermSlot::Ai)
            .unwrap()
            .screen();
        (0..grid.0).any(|r| {
            (0..grid.1).all(|c| screen.cell(r, c).is_some_and(|cell| cell.contents() == "-"))
        })
    });
    if multiple_projects {
        // 先有两台桌面，再加入第三个订阅者。手机弹键盘改行数，最后退出。
        let phone = session.attach(24, 42).unwrap();
        local.pump();
        local.fit(38, shared_cols);
        for (rows, cols, viewers) in [(38, shared_cols, 3), (16, 42, 3), (38, shared_cols, 2)] {
            if viewers == 2 {
                session.detach(phone.sub_id);
                local.pump();
                local.fit(38, shared_cols);
            } else if rows == 16 {
                session.resize(rows, cols).unwrap();
            }
            frames_until(
                &ctx,
                &mut app,
                "第三端加入、改尺寸、离开后同步共享屏幕",
                |a| {
                    let h = a.remote_ui.host_mut().unwrap();
                    h.sessions
                        .iter()
                        .any(|s| s.id == sid && s.attached == viewers)
                        && h.term(TermSlot::Ai)
                            .is_some_and(|t| t.size() == (rows, cols) && t.last_fit() == Some(grid))
                },
            );
            assert_eq!((session.info().rows, session.info().cols), (rows, cols));
        }
    }
    // 重新打开文件，后面还要验证切回页签时恢复文件内容。
    let rows = tree_rows(&ctx, &mut app);
    click(&ctx, &mut app, rows[1].center());

    // 右栏顶部是会话标签条：一个会话一个标签。点标签切到那个会话，× 只弹确认、不直接结束、也不切换
    let first = sid;
    app.remote_ui
        .host_mut()
        .unwrap()
        .new_session("ai", Some(&pid), 24, 80);
    frames_until(&ctx, &mut app, "第二个会话挂上", |a| {
        a.remote_ui
            .host_mut()
            .unwrap()
            .attached_id(TermSlot::Ai)
            .is_some_and(|id| id != first)
    });
    let second = app
        .remote_ui
        .host_mut()
        .unwrap()
        .attached_id(TermSlot::Ai)
        .unwrap();
    app.remote_ui
        .host_mut()
        .unwrap()
        .send(rd_core::proto::ClientMsg::ListSessions);
    frames_until(&ctx, &mut app, "两个会话都在列表里", |a| {
        let ids: Vec<u64> = a
            .remote_ui
            .host_mut()
            .unwrap()
            .sessions
            .iter()
            .map(|s| s.id)
            .collect();
        ids.contains(&first) && ids.contains(&second)
    });
    let session_tabs = |ctx: &egui::Context, app: &mut App| {
        let _ = widgets::probe::take();
        frame(ctx, app, vec![]);
        let mut tabs: Vec<_> = widgets::probe::take()
            .into_iter()
            .filter(|r| (r.height() - widgets::SESSION_TAB_H).abs() < 0.5)
            .collect();
        tabs.sort_by(|a, b| a.min.x.total_cmp(&b.min.x));
        tabs
    };
    let tabs = session_tabs(&ctx, &mut app);
    assert_eq!(tabs.len(), 2, "两个会话两个标签：{tabs:?}");
    assert!(
        tabs.iter().all(|t| t.min.x > 700.0),
        "标签在右栏顶部，不在左栏或中栏：{tabs:?}"
    );
    let order: Vec<u64> = app
        .remote_ui
        .host_mut()
        .unwrap()
        .sessions
        .iter()
        .map(|s| s.id)
        .collect();
    let tab_of = |id: u64| tabs[order.iter().position(|x| *x == id).unwrap()];
    click(&ctx, &mut app, tab_of(first).center());
    frames_until(&ctx, &mut app, "点标签切回第一个会话", |a| {
        a.remote_ui.host_mut().unwrap().attached_id(TermSlot::Ai) == Some(first)
    });
    let close_of = |r: egui::Rect| egui::pos2(r.right() - 14.0, r.center().y);
    click(&ctx, &mut app, close_of(tab_of(second)));
    assert_eq!(app.remote_ui.kill_confirm(), Some(second), "点 × 先弹确认");
    assert_eq!(
        app.remote_ui.host_mut().unwrap().attached_id(TermSlot::Ai),
        Some(first),
        "点别的标签的 × 不会顺带切过去"
    );
    assert!(
        app.remote_ui
            .host_mut()
            .unwrap()
            .sessions
            .iter()
            .any(|s| s.id == second),
        "确认之前不结束进程"
    );

    // 切回本机：远程标签不再激活，连接放掉，本机界面照常（对端会话还在）
    let cli = app.remote_ui.strip()[0].cli.clone();
    assert!(cli.is_some(), "激活的远程标签带当前会话的工具名");
    app.remote_ui.deactivate();
    assert_eq!(
        app.remote_ui.strip()[0].cli,
        cli,
        "断开连接后标签保留最后看到的工具"
    );
    frame(&ctx, &mut app, vec![]);
    assert!(!app.remote_ui.is_active());
    assert!(
        app.remote_ui.host_mut().is_none(),
        "切回本机就释放与 server 的连接"
    );

    // 再切回这个远程页签：原来打开的文件自动重新读取，上次激活的 AI 会话自动重新挂接
    app.remote_ui.activate(0);
    assert!(app.remote_ui.is_active());
    frames_until(
        &ctx,
        &mut app,
        "切回远程页签后重新读取 README.md 并挂回会话",
        |a| {
            let Some(h) = a.remote_ui.host_mut() else {
                return false;
            };
            h.status == Status::Ready
                && h.attached_id(TermSlot::Ai) == Some(first)
                && a.remote_ui.file_loaded("README.md")
        },
    );

    // 即使关闭页签再打开，也优先恢复手动选过的第一个会话。
    app.remote_ui.close_tab(0);
    app.remote_ui.open_host(entry);
    frames_until(&ctx, &mut app, "重开后保留手动选择", |a| {
        let h = a.remote_ui.host_mut().unwrap();
        h.attached_id(TermSlot::Ai) == Some(first) && h.term(TermSlot::Ai).is_some()
    });

    assert!(w.dir.join("demo").exists());
    let _ = std::fs::remove_dir_all(&w.dir);
}

#[test]
fn projects_of_one_host_open_side_by_side_in_their_own_tabs() {
    let w = testkit::world("tabs");
    let other = w.dir.join("other");
    std::fs::create_dir(&other).unwrap();
    std::fs::write(other.join("note.md"), "note\n").unwrap();
    w.host.projects.open(&other).unwrap();
    let cfg = w.dir.join("cfg");
    settings::Settings {
        server: w.url.clone(),
        pin: String::new(),
        auto_start: false,
        ..settings::Settings::default()
    }
    .save(&cfg)
    .unwrap();
    let ctx = egui::Context::default();
    let mut app = App::with_dir(&ctx, cfg);
    app.show_host = false;
    frame(&ctx, &mut app, vec![]);
    app.remote_ui.open_picker();
    let r = app.remote_ui.remote().unwrap();
    testkit::idle(r);
    let entry = testkit::login(&w, r);
    app.remote_ui.open_host(entry);

    // 连上后只有一个标签，标题是项目名
    frames_until(&ctx, &mut app, "项目列表", |a| {
        a.remote_ui.active_project().is_some()
            && a.remote_ui
                .host_mut()
                .is_some_and(|h| h.projects.len() == 2)
    });
    let projects = app.remote_ui.host_mut().unwrap().projects.clone();
    let first = app.remote_ui.active_project().unwrap();
    let a_info = projects.iter().find(|p| p.id == first).unwrap().clone();
    let b_info = projects.iter().find(|p| p.id != first).unwrap().clone();
    let (a_file, b_file) = if a_info.name == "other" {
        ("note.md", "README.md")
    } else {
        ("README.md", "note.md")
    };
    assert_eq!(app.remote_ui.strip().len(), 1);
    assert_eq!(app.remote_ui.strip()[0].title, a_info.name);

    // 标签 A：打开文件、起会话
    app.remote_ui.click_file(a_file);
    frames_until(&ctx, &mut app, "A 的文件", |a| {
        a.remote_ui.file_loaded(a_file)
    });
    app.remote_ui.new_session_in_tab("ai");
    frames_until(&ctx, &mut app, "A 的会话", |a| {
        a.remote_ui.host_mut().unwrap().term(TermSlot::Ai).is_some()
    });
    let a_session = app
        .remote_ui
        .host_mut()
        .unwrap()
        .attached_id(TermSlot::Ai)
        .unwrap();

    // 第二个项目开新标签：连接沿用，A 的文件和会话不带过来
    app.remote_ui.show_project(&b_info.id);
    assert_eq!(app.remote_ui.strip().len(), 2);
    assert!(
        app.remote_ui.host_mut().unwrap().projects_loaded,
        "同一台宿主机切标签不重连"
    );
    assert_eq!(app.remote_ui.open_in_tab(), None);
    frames_until(&ctx, &mut app, "B 不显示 A 的会话", |a| {
        a.remote_ui
            .host_mut()
            .unwrap()
            .attached_id(TermSlot::Ai)
            .is_none()
    });
    app.remote_ui.click_file(b_file);
    frames_until(&ctx, &mut app, "B 的文件", |a| {
        a.remote_ui.file_loaded(b_file)
    });
    app.remote_ui.new_session_in_tab("ai");
    frames_until(&ctx, &mut app, "B 的会话", |a| {
        a.remote_ui
            .host_mut()
            .unwrap()
            .attached_id(TermSlot::Ai)
            .is_some_and(|id| id != a_session)
            && a.remote_ui.host_mut().unwrap().term(TermSlot::Ai).is_some()
    });
    let b_session = app
        .remote_ui
        .host_mut()
        .unwrap()
        .attached_id(TermSlot::Ai)
        .unwrap();

    // 来回切：各自的文件和会话都在
    for (i, pid, file, session) in [
        (0, &first, a_file, a_session),
        (1, &b_info.id, b_file, b_session),
    ] {
        app.remote_ui.activate(i);
        assert_eq!(
            app.remote_ui.open_in_tab(),
            Some((pid.clone(), file.to_string()))
        );
        frames_until(&ctx, &mut app, "切标签后挂回自己的会话", |a| {
            let h = a.remote_ui.host_mut().unwrap();
            h.attached_id(TermSlot::Ai) == Some(session) && h.term(TermSlot::Ai).is_some()
        });
    }
    // 已经开着的项目不重复开标签
    app.remote_ui.show_project(&first);
    assert_eq!(app.remote_ui.strip().len(), 2);
    assert_eq!(app.remote_ui.active_project(), Some(first.clone()));

    // 在 A 里保存后立刻切到 B：回执仍要记到 A 上
    app.remote_ui.edit_and_save("changed\n");
    assert!(app.remote_ui.strip()[0].dirty);
    app.remote_ui.activate(1);
    frames_until(&ctx, &mut app, "切走后保存回执仍生效", |a| {
        !a.remote_ui.strip()[0].dirty
    });

    // 关掉当前标签：切到同一宿主机的另一个，连接不断
    app.remote_ui.close_tab(1);
    assert_eq!(app.remote_ui.strip().len(), 1);
    assert_eq!(app.remote_ui.active_project(), Some(first.clone()));
    assert!(app.remote_ui.host_mut().unwrap().projects_loaded);

    // 宿主机上关闭了某个项目：它的标签收起
    app.remote_ui.show_project(&b_info.id);
    app.remote_ui.host_mut().unwrap().close_project(&b_info.id);
    frames_until(&ctx, &mut app, "已关闭项目的标签收起", |a| {
        a.remote_ui.strip().len() == 1
    });
    assert!(app.remote_ui.is_active());
    assert_eq!(app.remote_ui.active_project(), Some(first));
    let _ = std::fs::remove_dir_all(&w.dir);
}

#[test]
fn the_connect_dialog_draws_while_logged_out_and_shows_a_wrong_code_error() {
    let w = testkit::world("dlg");
    let cfg = w.dir.join("cfg");
    settings::Settings {
        server: w.url.clone(),
        pin: String::new(),
        auto_start: false,
        ..settings::Settings::default()
    }
    .save(&cfg)
    .unwrap();
    let ctx = egui::Context::default();
    let mut app = App::with_dir(&ctx, cfg);
    app.show_host = false;
    frame(&ctx, &mut app, vec![]);
    app.remote_ui.open_picker();
    assert!(app.remote_ui.has_dialog());
    // 全新的客户端密钥不属于任何账号：打开面板时自动查询，结束后是未登录
    frames_until(&ctx, &mut app, "查询账号结束", |a| {
        a.remote_ui
            .remote()
            .is_some_and(|r| r.view().busy.is_none() && r.view().hosts_loaded)
    });
    assert_eq!(
        app.remote_ui.remote().unwrap().view().login,
        rd_workbench::remote::Login::LoggedOut
    );
    // 发了验证码但填错：界面显示错误，仍然未登录，面板还开着
    w.clock.0.fetch_add(61, Ordering::SeqCst);
    app.remote_ui.remote().unwrap().send_code(EMAIL.into());
    frames_until(&ctx, &mut app, "验证码已发出", |a| {
        a.remote_ui
            .remote()
            .is_some_and(|r| r.view().code_sent.is_some())
    });
    app.remote_ui
        .remote()
        .unwrap()
        .verify(EMAIL.into(), "000000".into());
    frames_until(&ctx, &mut app, "错误显示在面板里", |a| {
        a.remote_ui.dialog_error().is_some()
    });
    assert!(app.remote_ui.dialog_error().unwrap().contains("验证码"));
    assert!(app.remote_ui.has_dialog());
    assert_eq!(
        app.remote_ui.remote().unwrap().view().login,
        rd_workbench::remote::Login::LoggedOut
    );
    let _ = std::fs::remove_dir_all(&w.dir);
}

/// 远程标签与本机界面共用的部分：忽略项进树、非 Markdown 文件可保存、删除要先过确认框。
#[test]
fn a_remote_tab_shows_ignored_entries_saves_code_and_confirms_deletes() {
    let w = testkit::world("shared");
    let demo = w.dir.join("demo");
    std::fs::write(demo.join(".gitignore"), "*.log\n").unwrap();
    std::fs::write(demo.join("a.log"), "x").unwrap();
    let cfg = w.dir.join("cfg");
    settings::Settings {
        server: w.url.clone(),
        pin: String::new(),
        auto_start: false,
        ..settings::Settings::default()
    }
    .save(&cfg)
    .unwrap();
    let ctx = egui::Context::default();
    let mut app = App::with_dir(&ctx, cfg);
    app.show_host = false;
    frame(&ctx, &mut app, vec![]);
    app.remote_ui.open_picker();
    let r = app.remote_ui.remote().unwrap();
    testkit::idle(r);
    let entry = testkit::login(&w, r);
    app.remote_ui.open_host(entry);

    frames_until(&ctx, &mut app, "忽略项进树", |a| {
        a.remote_ui
            .tree_view_rows()
            .iter()
            .any(|r| r.rel == "a.log" && r.ignored)
    });
    assert!(app
        .remote_ui
        .tree_view_rows()
        .iter()
        .any(|r| r.rel == "README.md" && !r.ignored));

    app.remote_ui.click_file(".gitignore");
    frames_until(&ctx, &mut app, "文件内容", |a| {
        a.remote_ui.file_loaded(".gitignore")
    });
    app.remote_ui.edit_and_save("*.log\n*.tmp\n");
    frames_until(&ctx, &mut app, "保存回执", |a| {
        !a.remote_ui.strip()[0].dirty
    });
    assert_eq!(
        std::fs::read_to_string(demo.join(".gitignore")).unwrap(),
        "*.log\n*.tmp\n"
    );

    app.remote_ui.identify_in_tab("a.log");
    frames_until(&ctx, &mut app, "删除确认框", |a| {
        a.view_ref().1.has_dialog()
    });
    assert!(demo.join("a.log").exists(), "确认之前不能删");
    let esc = egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    frame(&ctx, &mut app, vec![esc]);
    frames_until(&ctx, &mut app, "Esc 取消", |a| {
        !a.view_ref().1.has_dialog()
    });
    assert!(demo.join("a.log").exists());
}

/// 远程项目补齐的三样：底部 Shell、点终端路径跳到文件、应用内的打开 / 另存为对话框。
#[test]
fn a_remote_tab_has_a_bottom_shell_follows_terminal_paths_and_browses_files() {
    let w = testkit::world("shell");
    let other = w.dir.join("other");
    std::fs::create_dir(&other).unwrap();
    w.host.projects.open(&other).unwrap();
    let cfg = w.dir.join("cfg");
    settings::Settings {
        server: w.url.clone(),
        pin: String::new(),
        auto_start: false,
        ..settings::Settings::default()
    }
    .save(&cfg)
    .unwrap();
    let ctx = egui::Context::default();
    let mut app = App::with_dir(&ctx, cfg);
    app.show_host = false;
    frame(&ctx, &mut app, vec![]);
    app.remote_ui.open_picker();
    let r = app.remote_ui.remote().unwrap();
    testkit::idle(r);
    let entry = testkit::login(&w, r);
    app.remote_ui.open_host(entry);
    frames_until(&ctx, &mut app, "文件树", |a| {
        a.remote_ui.active_project().is_some() && !a.remote_ui.tree_view_rows().is_empty()
    });

    let key = |key, modifiers| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    app.pref_bottom_open = false;
    frame(
        &ctx,
        &mut app,
        vec![key(egui::Key::Backtick, egui::Modifiers::CTRL)],
    );
    assert!(app.pref_bottom_open, "Ctrl+` 在远程项目里也打开底部终端");

    app.remote_ui.new_shell();
    frames_until(&ctx, &mut app, "底部 Shell 画出提示符", |a| {
        let h = a.remote_ui.host_mut().unwrap();
        h.term(TermSlot::Shell)
            .is_some_and(|t| t.last_fit().is_some() && t.screen().contents().contains("RD>"))
    });
    let h = app.remote_ui.host_mut().unwrap();
    assert_eq!(h.attached_id(TermSlot::Ai), None, "Shell 不占右侧 AI 栏");

    // 底部终端跟着项目页签走：另一个项目看不到它，切回来还是它
    let first_shell = h.attached_id(TermSlot::Shell).unwrap();
    let ids: Vec<String> = h.projects.iter().map(|p| p.id.clone()).collect();
    let first = app.remote_ui.active_project().unwrap();
    let second = ids.iter().find(|p| **p != first).unwrap().clone();
    let shell_is = |want: Option<u64>| {
        move |a: &mut App| {
            a.remote_ui
                .host_mut()
                .is_some_and(|h| !h.is_switching() && h.attached_id(TermSlot::Shell) == want)
        }
    };
    app.remote_ui.show_project(&second);
    frames_until(&ctx, &mut app, "切到另一个项目后摘下", shell_is(None));
    app.remote_ui.show_project(&first);
    frames_until(
        &ctx,
        &mut app,
        "切回来挂回原终端",
        shell_is(Some(first_shell)),
    );

    app.remote_ui.click_shell_path("src/main.rs");
    frames_until(&ctx, &mut app, "点路径打开文件", |a| {
        a.remote_ui
            .open_in_tab()
            .is_some_and(|(_, p)| p == "src/main.rs")
            && a.remote_ui.file_loaded("src/main.rs")
    });
    app.remote_ui.click_shell_path("/etc/hosts");
    frame(&ctx, &mut app, vec![]);
    assert!(app.link_notice.is_some(), "项目外的路径给提示");
    assert_eq!(app.remote_ui.open_in_tab().unwrap().1, "src/main.rs");

    let esc = || vec![key(egui::Key::Escape, egui::Modifiers::NONE)];
    app.open_file_dialog(&ctx);
    assert!(app.file_dialog.is_some(), "用应用内对话框，不弹系统的");
    frame(&ctx, &mut app, vec![]);
    frame(&ctx, &mut app, esc());
    assert!(app.file_dialog.is_none(), "Esc 关掉打开对话框");

    app.remote_ui.workbench().begin_edit().unwrap();
    app.save_as_dialog(&ctx);
    assert!(app.file_dialog.is_some());
    frame(&ctx, &mut app, vec![]);
    frame(&ctx, &mut app, esc());
    assert!(app.file_dialog.is_none(), "Esc 关掉另存为对话框");
    let _ = std::fs::remove_dir_all(&w.dir);
}

/// 本机在别处被移出账号后，重新打开连接面板要如实显示未登录，不能沿用缓存的列表。
#[test]
fn reopening_the_connect_dialog_notices_a_revoked_login() {
    let w = testkit::world("reopen");
    let cfg = w.dir.join("cfg");
    settings::Settings {
        server: w.url.clone(),
        pin: String::new(),
        auto_start: false,
        ..settings::Settings::default()
    }
    .save(&cfg)
    .unwrap();
    let ctx = egui::Context::default();
    let mut app = App::with_dir(&ctx, cfg.clone());
    app.show_host = false;
    frame(&ctx, &mut app, vec![]);
    app.remote_ui.open_picker();
    let r = app.remote_ui.remote().unwrap();
    testkit::idle(r);
    testkit::login(&w, r);

    let other = rd_workbench::remote::Remote::new(
        rd_workbench::remote::ClientCfg {
            server: w.url.clone(),
            pin: None,
            key_path: cfg.join(rd_workbench::remote::CLIENT_KEY_FILE),
            device_name: "other".into(),
        },
        std::sync::Arc::new(|| {}),
    )
    .unwrap();
    other.logout();
    testkit::idle(&other);

    app.remote_ui.open_picker();
    let r = app.remote_ui.remote().unwrap();
    testkit::idle(r);
    assert_eq!(r.view().login, rd_workbench::remote::Login::LoggedOut);
    assert!(r.view().hosts.is_empty());
    let _ = std::fs::remove_dir_all(&w.dir);
}

/// 在宿主机上直接启动的会话（本客户端没建过，不知道归属）：打开项目时按工作目录认领并挂上。
#[test]
fn opening_a_project_attaches_the_session_running_in_its_folder() {
    let w = testkit::world("by-cwd");
    let other = w.dir.join("other");
    std::fs::create_dir(&other).unwrap();
    w.host.projects.open(&other).unwrap();
    let sessions: std::collections::HashMap<String, u64> = w
        .host
        .projects
        .list()
        .iter()
        .map(|p| {
            let s = w.srv.block_on(async {
                rd_host::handler::create_session(
                    &w.host.mgr,
                    &w.host.tools,
                    "ai",
                    Some(p.dir().to_path_buf()),
                    24,
                    80,
                )
                .unwrap()
            });
            (p.id.clone(), s.id)
        })
        .collect();
    let cfg = w.dir.join("cfg");
    settings::Settings {
        server: w.url.clone(),
        pin: String::new(),
        auto_start: false,
        ..settings::Settings::default()
    }
    .save(&cfg)
    .unwrap();
    let ctx = egui::Context::default();
    let mut app = App::with_dir(&ctx, cfg);
    app.show_host = false;
    frame(&ctx, &mut app, vec![]);
    app.remote_ui.open_picker();
    let r = app.remote_ui.remote().unwrap();
    testkit::idle(r);
    let entry = testkit::login(&w, r);
    app.remote_ui.open_host(entry);

    frames_until(&ctx, &mut app, "项目列表", |a| {
        a.remote_ui.active_project().is_some()
            && a.remote_ui
                .host_mut()
                .is_some_and(|h| h.projects.len() == 2)
    });
    let first = app.remote_ui.active_project().unwrap();
    let second = sessions.keys().find(|p| **p != first).unwrap().clone();
    for pid in [first, second] {
        app.remote_ui.show_project(&pid);
        let want = sessions[&pid];
        frames_until(&ctx, &mut app, "挂上本项目目录里的会话", |a| {
            a.remote_ui
                .host_mut()
                .is_some_and(|h| h.attached_id(TermSlot::Ai) == Some(want))
        });
    }
    let _ = std::fs::remove_dir_all(&w.dir);
}

#[test]
fn closing_a_remote_project_ends_its_sessions_only_when_asked() {
    for end in [false, true] {
        let w = testkit::world(if end { "close-end" } else { "close-keep" });
        let other = w.dir.join("other");
        std::fs::create_dir(&other).unwrap();
        let other = w.host.projects.open(&other).unwrap();
        let session = w.srv.block_on(async {
            rd_host::handler::create_session(
                &w.host.mgr,
                &w.host.tools,
                "ai",
                Some(other.dir().to_path_buf()),
                24,
                80,
            )
            .unwrap()
        });
        let cfg = w.dir.join("cfg");
        settings::Settings {
            server: w.url.clone(),
            pin: String::new(),
            auto_start: false,
            ..settings::Settings::default()
        }
        .save(&cfg)
        .unwrap();
        let ctx = egui::Context::default();
        let mut app = App::with_dir(&ctx, cfg);
        app.show_host = false;
        frame(&ctx, &mut app, vec![]);
        app.remote_ui.open_picker();
        let r = app.remote_ui.remote().unwrap();
        testkit::idle(r);
        let entry = testkit::login(&w, r);
        app.remote_ui.open_host(entry);
        frames_until(&ctx, &mut app, "项目列表", |a| {
            a.remote_ui.active_project().is_some()
                && a.remote_ui
                    .host_mut()
                    .is_some_and(|h| h.projects.len() == 2)
        });
        app.remote_ui.show_project(&other.id);
        // 自动挂接可能早于按目录认领（要等项目根回来），两样都到了才算就绪
        frames_until(&ctx, &mut app, "挂上本项目的会话", |a| {
            a.remote_ui.session_project(session.id) == Some(other.id.as_str())
                && a.remote_ui
                    .host_mut()
                    .is_some_and(|h| h.attached_id(TermSlot::Ai) == Some(session.id))
        });

        app.remote_ui.close_project_ending(&other.id, end);
        let running = || {
            w.host
                .mgr
                .list()
                .iter()
                .any(|s| s.id == session.id && s.running)
        };
        frames_until(&ctx, &mut app, "项目关闭", |a| {
            a.remote_ui
                .host_mut()
                .is_some_and(|h| h.projects.len() == 1)
                && (!end || !running())
        });
        assert_eq!(running(), !end);

        if !end {
            // 重新打开换了项目 ID，原会话要回到它名下
            let dir = other.dir().display().to_string();
            app.remote_ui.host_mut().unwrap().open_project(&dir, false);
            frames_until(&ctx, &mut app, "重开的项目列出", |a| {
                a.remote_ui
                    .host_mut()
                    .is_some_and(|h| h.projects.len() == 2)
            });
            let again = w
                .host
                .projects
                .list()
                .into_iter()
                .find(|p| p.dir() == other.dir())
                .unwrap();
            assert_ne!(again.id, other.id);
            app.remote_ui.show_project(&again.id);
            frames_until(&ctx, &mut app, "重开后挂回原会话", |a| {
                a.remote_ui
                    .host_mut()
                    .is_some_and(|h| h.attached_id(TermSlot::Ai) == Some(session.id))
            });
        }
        let _ = std::fs::remove_dir_all(&w.dir);
    }
}

/// 远程标签上的「克隆仓库…」要克隆到那台宿主机：父目录默认是对端主目录，
/// 完成后新开对端项目的标签，本机项目列表不动。
#[test]
fn cloning_on_a_remote_tab_clones_on_that_host() {
    let w = testkit::world("clone-remote");
    let origin = w.dir.join("origin-repo");
    std::fs::create_dir(&origin).unwrap();
    for args in [
        &["init", "-q"][..],
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "i",
        ],
    ] {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(&origin)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }
    let into = w.dir.join("into");
    std::fs::create_dir(&into).unwrap();
    let cfg = w.dir.join("cfg");
    settings::Settings {
        server: w.url.clone(),
        pin: String::new(),
        auto_start: false,
        ..settings::Settings::default()
    }
    .save(&cfg)
    .unwrap();
    let ctx = egui::Context::default();
    let mut app = App::with_dir(&ctx, cfg);
    app.show_host = false;
    frame(&ctx, &mut app, vec![]);
    app.remote_ui.open_picker();
    let r = app.remote_ui.remote().unwrap();
    testkit::idle(r);
    let entry = testkit::login(&w, r);
    app.remote_ui.open_host(entry);
    frames_until(&ctx, &mut app, "项目列表", |a| {
        a.remote_ui.active_project().is_some()
    });
    let local_projects = app.saved.projects.clone();

    app.run_palette_command(&ctx, 12);
    assert!(
        app.clone_dialog.as_ref().unwrap().remote.is_some(),
        "远程标签上打开的必须是远程克隆"
    );
    frames_until(&ctx, &mut app, "父目录默认为对端主目录", |a| {
        !a.clone_dialog.as_ref().unwrap().parent.is_empty()
    });
    let d = app.clone_dialog.as_mut().unwrap();
    let path = origin.display().to_string().replace('\\', "/");
    d.source = format!("file:///{}", path.trim_start_matches('/'));
    d.parent = into.display().to_string();
    frame(&ctx, &mut app, vec![]);
    frame(
        &ctx,
        &mut app,
        vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    frames_until(&ctx, &mut app, "克隆完成并新开标签", |a| {
        a.clone_dialog.is_none() && a.remote_ui.strip().len() == 2
    });
    assert_eq!(app.remote_ui.strip()[1].title, "origin-repo");
    assert!(into.join("origin-repo").join(".git").is_dir());
    assert_eq!(app.saved.projects, local_projects, "本机项目列表不能变");
    app.stop();
}

/// 远程标签上的 AI 会话干完活，要和本机一样提醒：项目标签亮橙点，窗口不在前台时弹系统通知。
#[cfg(unix)]
#[test]
fn a_remote_session_that_stops_after_working_is_flagged_and_notified() {
    let w = testkit::world("attention");
    let cfg = w.dir.join("cfg");
    settings::Settings {
        server: w.url.clone(),
        pin: String::new(),
        auto_start: false,
        ..settings::Settings::default()
    }
    .save(&cfg)
    .unwrap();
    let ctx = egui::Context::default();
    let mut app = App::with_dir(&ctx, cfg);
    let sent = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = sent.clone();
    app.system_notify = Box::new(move |_, body| log.borrow_mut().push(body.to_string()));
    app.show_host = false;
    frame(&ctx, &mut app, vec![]);
    app.remote_ui.open_picker();
    let r = app.remote_ui.remote().unwrap();
    testkit::idle(r);
    let entry = testkit::login(&w, r);
    app.remote_ui.open_host(entry);
    frames_until(&ctx, &mut app, "项目列表", |a| {
        a.remote_ui.active_project().is_some()
    });
    app.remote_ui.new_session_in_tab("ai");
    frames_until(&ctx, &mut app, "终端出现", |a| {
        a.remote_ui.host_mut().unwrap().term(TermSlot::Ai).is_some()
    });
    // 持续输出约 4 秒后安静下来
    app.remote_ui
        .host_mut()
        .unwrap()
        .term_mut(TermSlot::Ai)
        .unwrap()
        .send(b"i=0; while [ $i -lt 8 ]; do echo working; i=$((i+1)); sleep 0.5; done\n");

    // 切回本机：远程会话不在眼前了
    app.remote_ui.background();
    frames_until(&ctx, &mut app, "远程项目标签亮橙点", |a| {
        a.remote_ui.strip()[0].attention
    });

    // 窗口隐藏时只跑 logic；再干一次活，要弹系统通知
    app.remote_ui
        .host_mut()
        .unwrap()
        .term_mut(TermSlot::Ai)
        .unwrap()
        .send(b"i=0; while [ $i -lt 8 ]; do echo working; i=$((i+1)); sleep 0.5; done\n");
    sent.borrow_mut().clear();
    let end = Instant::now() + TMO;
    while sent.borrow().is_empty() {
        let mut input = egui::RawInput {
            focused: false,
            ..Default::default()
        };
        input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .occluded = Some(true);
        let mut frame = eframe::Frame::_new_kittest();
        let mut out = ctx.run_ui(input, |u| eframe::App::logic(&mut app, u.ctx(), &mut frame));
        out.textures_delta.clear();
        assert!(Instant::now() < end, "窗口隐藏时没有系统通知");
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(sent.borrow()[0].contains("ai"), "{:?}", sent.borrow());

    // 点回那个标签、正看着会话：橙点消失
    app.remote_ui.activate(0);
    frames_until(&ctx, &mut app, "看过之后橙点消失", |a| {
        !a.remote_ui.strip()[0].attention
    });
    app.stop();
}
