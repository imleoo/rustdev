//! 桌面客户端连接另一台宿主机：真实 server、真实 host、真实账号流程（邮箱验证码），
//! 经 `rd_workbench::remote` 完成登录、选宿主机、读项目文件、写 Markdown、跑会话。
//! 用到 server 库，只在 Unix 上编译与运行。
#![cfg(unix)]

use rd_workbench::{
    remote::{HostEntry, Login, RemoteHost, Status},
    terminals::TermSlot,
    testkit::*,
    workbench::RemoteEvent,
};
use std::sync::atomic::Ordering;

fn pump_until<T>(
    h: &mut RemoteHost,
    what: &str,
    mut f: impl FnMut(&mut RemoteHost) -> Option<T>,
) -> T {
    wait(what, || {
        h.pump();
        f(h)
    })
}

fn screen_text(h: &mut RemoteHost) -> String {
    h.term(TermSlot::Shell)
        .map(|t| t.screen().contents())
        .unwrap_or_default()
}

#[test]
fn login_lists_hosts_and_a_session_runs_on_the_other_machine() {
    let w = world("full");
    let r = remote(&w, "a");
    let entry = login(&w, &r);

    let mut h = r.connect(&entry);
    pump_until(&mut h, "连接就绪与项目列表", |h| {
        (h.status == Status::Ready && h.projects_loaded).then_some(())
    });
    assert!(h.tools.iter().any(|t| t == "sh"), "{:?}", h.tools);
    assert_eq!(h.projects.len(), 1);
    let pid = h.projects[0].id.clone();
    assert_eq!(h.projects[0].name, "demo");
    // 项目列表是两段式：先骨架（git 信息为空），后台补齐后再推完整的。
    // dirty 要等完整列表到达才为真。
    pump_until(&mut h, "项目 git 信息补齐", |h| {
        h.projects.first().and_then(|p| p.dirty.then_some(()))
    });
    assert!(h.projects[0].dirty);

    // 会话：在项目里新建，输入，收到输出
    h.new_session("sh", Some(&pid), 24, 80);
    pump_until(&mut h, "会话挂接", |h| {
        h.term(TermSlot::Shell).is_some().then_some(())
    });
    let sid = h.attached_id(TermSlot::Shell).unwrap();
    assert!(h.term(TermSlot::Shell).unwrap().is_remote());
    pump_until(&mut h, "出现提示符", |h| {
        screen_text(h).contains("RD>").then_some(())
    });
    h.term_mut(TermSlot::Shell)
        .unwrap()
        // sleep 让 pwd 的输出一定晚于 echo 的输出：只等到第一行就断言会读到半屏画面
        .send(b"echo rd-remote-$((6*7)); sleep 0.4; pwd\n");
    // 两条命令的输出分两次到屏幕：要等到 echo 的结果行之后出现 pwd 的绝对路径行，再断言目录
    let text = pump_until(&mut h, "命令输出", |h| {
        let t = screen_text(h);
        let mut lines = t.lines().map(str::trim);
        let after_echo = lines.by_ref().skip_while(|l| *l != "rd-remote-42").skip(1);
        let has_pwd = after_echo.into_iter().any(|l| l.starts_with('/'));
        has_pwd.then_some(t)
    });
    assert!(text.contains("demo"), "会话应在项目目录里启动：{text}");

    // 连续切换：第一次换会话还在途时，第二次被拒绝；旧终端从发出请求起就不可输入
    h.new_session("sh", Some(&pid), 24, 80);
    h.new_session("sh", Some(&pid), 24, 80);
    assert!(
        h.term(TermSlot::Shell).is_none(),
        "换会话的请求发出后，旧终端不能再接收输入"
    );
    assert!(
        h.take_notices()
            .iter()
            .any(|(m, err)| *err && m.contains("正在切换")),
        "第二次切换应被拒绝并提示"
    );
    pump_until(&mut h, "新会话挂接", |h| {
        h.term(TermSlot::Shell).is_some().then_some(())
    });
    let sid2 = h.attached_id(TermSlot::Shell).unwrap();
    assert_ne!(sid2, sid);
    h.attach(sid, 24, 80);
    pump_until(&mut h, "切回原会话", |h| {
        (h.term(TermSlot::Shell).is_some() && h.attached_id(TermSlot::Shell) == Some(sid))
            .then_some(())
    });
    assert!(
        screen_text(&mut h).contains("rd-remote-42"),
        "切回后看到的是原会话的屏幕"
    );

    // AI 会话与底部 Shell 同时挂着：起一个 AI 会话不影响 Shell，两边各收各的输出
    h.new_session("ai", Some(&pid), 24, 80);
    pump_until(&mut h, "AI 会话挂接", |h| {
        h.term(TermSlot::Ai).is_some().then_some(())
    });
    assert_eq!(h.attached_id(TermSlot::Shell), Some(sid), "Shell 仍挂着");
    let ai = h.attached_id(TermSlot::Ai).unwrap();
    assert_ne!(ai, sid);
    pump_until(&mut h, "会话目录", |h| {
        h.sessions
            .iter()
            .any(|s| s.id == ai && s.cwd.ends_with("demo"))
            .then_some(())
    });
    h.term_mut(TermSlot::Ai)
        .unwrap()
        .send(b"echo ai-side-$((40+2))\n");
    h.term_mut(TermSlot::Shell)
        .unwrap()
        .send(b"echo shell-side-$((40+3))\n");
    let ai_text = |h: &mut RemoteHost| {
        h.term(TermSlot::Ai)
            .map(|t| t.screen().contents())
            .unwrap_or_default()
    };
    pump_until(&mut h, "两边各自的输出", |h| {
        (ai_text(h).contains("ai-side-42") && screen_text(h).contains("shell-side-43"))
            .then_some(())
    });
    assert!(!ai_text(&mut h).contains("shell-side-43"));
    assert!(!screen_text(&mut h).contains("ai-side-42"));

    // 改尺寸：本端窗口变化后，对端会话的尺寸跟着变
    h.term_mut(TermSlot::Shell).unwrap().fit(30, 100);
    h.send(rd_core::proto::ClientMsg::ListSessions);
    pump_until(&mut h, "对端尺寸更新", |h| {
        h.sessions
            .iter()
            .any(|s| s.id == sid && (s.rows, s.cols) == (30, 100))
            .then_some(())
    });
    assert_eq!(h.term(TermSlot::Shell).unwrap().size(), (30, 100));

    // 会话在对端一直活着：丢掉连接再重连，重新挂接能还原屏幕
    drop(h);
    let mut h2 = r.connect(&entry);
    pump_until(&mut h2, "重连后会话仍在", |h| {
        h.sessions
            .iter()
            .any(|s| s.id == sid && s.running)
            .then_some(())
    });
    h2.attach(sid, 24, 80);
    pump_until(&mut h2, "重新挂接", |h| {
        screen_text(h).contains("rd-remote-42").then_some(())
    });

    // 结束会话
    h2.kill_session(sid);
    pump_until(&mut h2, "会话结束", |h| {
        h.term(TermSlot::Shell)
            .is_some_and(|t| t.exited.is_some())
            .then_some(())
    });
    h2.send(rd_core::proto::ClientMsg::ListSessions);
    pump_until(&mut h2, "对端会话已结束", |h| {
        h.sessions
            .iter()
            .all(|s| s.id != sid || !s.running)
            .then_some(())
    });
    let _ = std::fs::remove_dir_all(&w.dir);
}

#[test]
fn a_client_from_another_account_cannot_reach_the_host() {
    let w = world("stranger");
    // 另一个邮箱登录的桌面客户端：能登录，但列表里没有那台宿主机，硬连也被 server 拒绝
    let r = remote(&w, "x");
    r.refresh();
    idle(&r);
    w.clock.0.fetch_add(61, Ordering::SeqCst);
    r.send_code("other@example.com".into());
    idle(&r);
    r.verify("other@example.com".into(), w.sms.code("other@example.com"));
    idle(&r);
    assert!(r.take_error().is_none());
    assert!(r.view().hosts.is_empty());

    let victim = w.host.id.public.clone();
    let mut h = r.connect(&HostEntry {
        id: victim,
        name: "RK3588".into(),
        online: true,
        fingerprint: String::new(),
    });
    let reason = pump_until(&mut h, "被拒绝", |h| match &h.status {
        Status::Closed(r) => Some(r.clone()),
        _ => None,
    });
    assert!(reason.contains("not allowed"), "{reason}");
    let _ = std::fs::remove_dir_all(&w.dir);
}

#[test]
fn a_client_signed_out_elsewhere_is_told_to_sign_in_again() {
    let w = world("revoked");
    let r = remote(&w, "x");
    r.refresh();
    idle(&r);
    w.clock.0.fetch_add(61, Ordering::SeqCst);
    r.send_code(EMAIL.into());
    idle(&r);
    r.verify(EMAIL.into(), w.sms.code(EMAIL));
    idle(&r);
    let entry = r.view().hosts[0].clone();

    // 同一把客户端密钥在别处退出账号；`r` 缓存的还是“已登录”和旧列表
    let other = remote(&w, "x");
    other.logout();
    idle(&other);
    assert!(matches!(r.view().login, Login::LoggedIn { .. }));

    let mut h = r.connect(&entry);
    let reason = pump_until(&mut h, "被拒绝", |h| match &h.status {
        Status::Closed(r) => Some(r.clone()),
        _ => None,
    });
    assert!(reason.contains("重新登录"), "{reason}");
    assert_eq!(r.view().login, Login::LoggedOut);
    assert!(r.view().hosts.is_empty());
    let _ = std::fs::remove_dir_all(&w.dir);
}

#[test]
fn a_wrong_code_is_reported_and_leaves_the_client_logged_out() {
    let w = world("badcode");
    let r = remote(&w, "b");
    r.refresh();
    idle(&r);
    w.clock.0.fetch_add(61, Ordering::SeqCst);
    r.send_code(EMAIL.into());
    idle(&r);
    r.verify(EMAIL.into(), "000000".into());
    idle(&r);
    let err = r.take_error().expect("验证码错误必须有提示");
    assert!(err.contains("验证码"), "{err}");
    assert_eq!(r.view().login, Login::LoggedOut);
    let _ = std::fs::remove_dir_all(&w.dir);
}

#[test]
fn a_directory_can_be_browsed_created_opened_as_a_project_with_git_init_and_closed() {
    let w = world("browse");
    let r = remote(&w, "c");
    let entry = login(&w, &r);
    let mut h = r.connect(&entry);
    pump_until(&mut h, "连接就绪", |h| {
        (h.status == Status::Ready && h.projects_loaded).then_some(())
    });
    assert_eq!(h.projects.len(), 1);

    // 空路径是宿主机的主目录；绝对路径列出子目录（只有目录）
    let base = w.dir.canonicalize().unwrap();
    h.browse_dir(base.to_str().unwrap(), false);
    let l = pump_until(&mut h, "目录列表", |h| {
        h.browse
            .clone()
            .filter(|l| l.path == base.to_str().unwrap())
    });
    assert!(
        l.dirs.iter().any(|d| d.name == "demo" && d.is_git),
        "{:?}",
        l.dirs
    );
    assert!(
        l.dirs.iter().all(|d| d.name != "accounts.redb"),
        "文件不该出现"
    );
    assert!(!l.home.is_empty());

    // 新建目录：应答是父目录的新内容
    h.create_dir(base.to_str().unwrap(), "brand-new");
    let l = pump_until(&mut h, "新建后的列表", |h| {
        h.browse
            .clone()
            .filter(|l| l.dirs.iter().any(|d| d.name == "brand-new"))
    });
    assert_eq!(l.path, base.to_str().unwrap());
    h.create_dir(base.to_str().unwrap(), "../escape");
    pump_until(&mut h, "拒绝非法目录名", |h| {
        h.take_notices().into_iter().find(|(_, e)| *e)
    });
    assert!(!base.parent().unwrap().join("escape").exists());

    // 作为项目打开并初始化 git：项目列表多一个，目录里有 .git
    let fresh = base.join("brand-new");
    h.open_project(fresh.to_str().unwrap(), true);
    let id = pump_until(&mut h, "项目已打开", |h| h.opened.take());
    pump_until(&mut h, "项目列表更新", |h| {
        (h.projects.len() == 2).then_some(())
    });
    assert!(h
        .projects
        .iter()
        .any(|p| p.id == id && p.name == "brand-new"));
    assert!(fresh.join(".git").exists());
    // 新项目立刻可以浏览和起会话
    h.list_dir(&id, "");
    pump_until(&mut h, "新项目根目录", |h| {
        h.take_events(&id)
            .iter()
            .any(|e| matches!(e, RemoteEvent::Dir { path, .. } if path.is_empty()))
            .then_some(())
    });

    // 相对路径与不存在的路径被拒绝
    h.browse_dir("relative", false);
    pump_until(&mut h, "拒绝相对路径", |h| {
        h.take_notices()
            .into_iter()
            .find(|(m, e)| *e && m.contains("绝对路径"))
    });

    // 关闭项目：只是不再列出，目录还在
    h.close_project(&id);
    pump_until(&mut h, "项目已关闭", |h| {
        (h.projects.len() == 1).then_some(())
    });
    assert!(fresh.exists());
    let _ = std::fs::remove_dir_all(&w.dir);
}

/// 走桌面界面实际用的那条路（`Workbench` + `sync`）：树与忽略项、增改删、任意文本保存、
/// 保存冲突、暂存提交推送、快速打开、全文搜索、预览资源下载。
#[test]
fn a_remote_workbench_covers_files_text_and_git_on_a_remote_host() {
    use rd_workbench::{
        remote::sync,
        workbench::{FormatOutcome, PathResolution, PlanState, SaveResult, Workbench},
    };
    let w = world("ops");
    let demo = w.dir.join("demo");
    std::fs::write(demo.join(".gitignore"), "*.log\n").unwrap();
    std::fs::write(demo.join("x.log"), "x").unwrap();
    // 超过一个分块的二进制资源
    let blob: Vec<u8> = (0..(rd_core::proto::BYTES_CHUNK + 1234))
        .map(|i| (i % 251) as u8)
        .collect();
    std::fs::write(demo.join("pic.png"), &blob).unwrap();
    let remote_git = w.dir.join("origin.git");
    let git = |dir: &std::path::Path, args: &[&str]| {
        let o = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(o.status.success(), "git {args:?}: {o:?}");
    };
    git(&w.dir, &["init", "-q", "--bare", "origin.git"]);
    git(&demo, &["config", "user.name", "t"]);
    git(&demo, &["config", "user.email", "t@t"]);
    git(&demo, &["config", "commit.gpgsign", "false"]);
    git(
        &demo,
        &["remote", "add", "origin", remote_git.to_str().unwrap()],
    );

    let r = remote(&w, "c");
    let entry = login(&w, &r);
    let mut h = r.connect(&entry);
    let pid = pump_until(&mut h, "连接就绪", |h| {
        (h.status == Status::Ready && h.projects_loaded).then(|| h.projects[0].id.clone())
    });
    let mut wb = Workbench::remote(&pid, "demo", false, std::sync::Arc::new(|| {}));
    assert!(wb.project_dir().is_none(), "远程路径不能当本机路径用");

    let mut drive = |wb: &mut Workbench, what: &str, f: &mut dyn FnMut(&mut Workbench) -> bool| {
        wait(what, || {
            h.pump();
            wb.tick();
            sync(wb, &mut h);
            f(wb).then_some(())
        });
    };
    let row = |wb: &mut Workbench, rel: &str| wb.tree_rows().into_iter().find(|r| r.rel == rel);

    // 树、忽略项、根路径、改动
    drive(&mut wb, "树与元数据", &mut |wb| {
        row(wb, "x.log").is_some_and(|r| r.ignored) && wb.root_display().is_some()
    });
    assert!(wb.root_display().unwrap().ends_with("demo"));

    // 新建（建好后自动打开）→ 保存非 Markdown → 改名（标签跟着走）
    wb.expand_dir("src");
    let made = wb.create_file("src", "new.rs").unwrap();
    wb.open_file(&made);
    drive(&mut wb, "新建并打开", &mut |wb| {
        wb.active_tab()
            .is_some_and(|t| t.rel == made && t.editable())
    });
    wb.begin_edit().unwrap();
    wb.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "fn a() {}\n".into();
    assert_eq!(wb.save_edit(false), SaveResult::Pending);
    drive(&mut wb, "保存回执", &mut |wb| !wb.has_unsaved());
    assert_eq!(
        std::fs::read_to_string(demo.join("src/new.rs")).unwrap(),
        "fn a() {}\n"
    );
    // 格式化在宿主机上跑（真实的 rustfmt），只改缓冲，不落盘
    wb.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "fn  a( ) {}\n".into();
    wb.start_format();
    drive(&mut wb, "远程格式化", &mut |wb| !wb.formatting());
    let outcome = wb.take_format_outcome();
    assert!(
        matches!(outcome, Some(FormatOutcome::Applied { .. })),
        "{outcome:?}"
    );
    assert!(!wb.has_unsaved(), "格式化后应与磁盘上的内容一致");
    wb.rename_entry("src/new.rs", "renamed.rs").unwrap();
    drive(&mut wb, "改名", &mut |wb| {
        wb.active_tab().is_some_and(|t| t.rel == "src/renamed.rs")
    });

    // 冲突：对端先改了文件，保存被拒；覆盖以用户看到的那个版本为基准
    std::fs::write(demo.join("src/renamed.rs"), "theirs\n").unwrap();
    wb.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "mine\n".into();
    wb.save_edit(false);
    drive(&mut wb, "冲突", &mut |wb| {
        wb.take_remote_conflict().is_some()
    });
    assert!(wb.has_unsaved());
    assert_eq!(
        std::fs::read_to_string(demo.join("src/renamed.rs")).unwrap(),
        "theirs\n"
    );
    wb.save_edit(true);
    drive(&mut wb, "覆盖", &mut |wb| !wb.has_unsaved());
    assert_eq!(
        std::fs::read_to_string(demo.join("src/renamed.rs")).unwrap(),
        "mine\n"
    );

    // 快速打开与全文搜索
    drive(&mut wb, "文件清单", &mut |wb| {
        wb.search_files("main", 10)
            .0
            .contains(&"src/main.rs".to_string())
    });
    drive(&mut wb, "全文搜索", &mut |wb| {
        wb.search_in_project("hello", 10)
            .iter()
            .any(|h| h.rel == "src/main.rs")
    });

    // 终端里点路径：清单里还没有的新文件会先刷新清单再解析；项目外的不打开
    std::fs::write(demo.join("src/late.rs"), "late\n").unwrap();
    let root = wb.root_display().unwrap();
    assert_eq!(
        wb.click_terminal_path(&root, "src/main.rs", None),
        Some(PathResolution::Open("src/main.rs".into()))
    );
    assert_eq!(
        wb.click_terminal_path(&root, "/etc/hosts", None),
        Some(PathResolution::Outside)
    );
    assert_eq!(
        wb.click_terminal_path(&format!("{root}/src"), "late.rs", Some(1)),
        None
    );
    let mut resolved = None;
    drive(&mut wb, "刷新清单后解析", &mut |wb| {
        resolved = wb.take_resolved_path();
        resolved.is_some()
    });
    assert_eq!(
        resolved.unwrap(),
        (
            PathResolution::Open("src/late.rs".into()),
            "late.rs".to_string(),
            Some(1)
        )
    );

    // 预览资源：分块下载到只读缓存目录
    drive(&mut wb, "下载图片", &mut |wb| wb.want_asset("pic.png"));
    let cache = wb.preview_root().unwrap();
    assert_eq!(std::fs::read(cache.join("pic.png")).unwrap(), blob);

    // 删除要带身份
    assert!(wb.entry_identity("src/renamed.rs").is_err());
    drive(&mut wb, "删除", &mut |wb| {
        let _ = wb.delete_entry("src/renamed.rs", None);
        !demo.join("src/renamed.rs").exists()
    });
    drive(&mut wb, "标签收起", &mut |wb| wb.tabs().is_empty());

    // 单文件差异、全部改动
    wb.open_diff("src/main.rs", false);
    drive(&mut wb, "差异", &mut |wb| {
        wb.active_tab()
            .is_some_and(|t| t.lines.iter().any(|l| l.contains("hello")))
    });
    wb.open_all_diff();
    drive(&mut wb, "全部改动", &mut |wb| {
        wb.active_tab()
            .is_some_and(|t| t.rel.is_empty() && t.lines.iter().any(|l| l.contains("hello")))
    });

    // 暂存、提交、推送
    let finished = |wb: &mut Workbench, title: &str| {
        wb.busy_op().is_none()
            && wb
                .last_op
                .as_ref()
                .is_some_and(|o| o.title == title && o.ok)
    };
    assert!(wb.git_stage_all());
    drive(&mut wb, "暂存", &mut |wb| finished(wb, "stage"));
    assert!(wb.git_commit("remote commit".into()));
    drive(&mut wb, "提交", &mut |wb| finished(wb, "commit"));
    assert_eq!(wb.commits_made, 1);
    wb.request_push_plan();
    drive(&mut wb, "推送计划", &mut |wb| match wb.push_plan() {
        PlanState::Ready(p) => p.new_upstream && p.ahead >= 1,
        PlanState::Failed(e) => panic!("{e}"),
        _ => false,
    });
    assert!(wb.confirm_push());
    drive(&mut wb, "推送", &mut |wb| finished(wb, "push"));
}
