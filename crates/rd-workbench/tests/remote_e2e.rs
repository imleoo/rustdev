//! 桌面客户端连接另一台宿主机：真实 server、真实 host、真实账号流程（邮箱验证码），
//! 经 `rd_workbench::remote` 完成登录、选宿主机、读项目文件、写 Markdown、跑会话。
//! 用到 server 库，只在 Unix 上编译与运行。
#![cfg(unix)]

use rd_workbench::{
    remote::{HostEntry, Login, RemoteHost, Status},
    testkit::*,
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
    h.term
        .as_ref()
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

    // 文件树与文件
    h.list_dir(&pid, "");
    let names = pump_until(&mut h, "根目录列表", |h| {
        h.dirs
            .get(&(pid.clone(), String::new()))
            .map(|e| e.iter().map(|d| d.name.clone()).collect::<Vec<_>>())
    });
    assert!(
        names.contains(&"README.md".to_string()) && names.contains(&"src".to_string()),
        "{names:?}"
    );
    h.read_file(&pid, "src/main.rs");
    let f = pump_until(&mut h, "读文件", |h| {
        h.files.get(&(pid.clone(), "src/main.rs".into())).cloned()
    });
    assert!(f.text.contains("hello") && !f.binary, "{f:?}");

    // git
    h.refresh_git(&pid);
    let st = pump_until(&mut h, "git status", |h| h.git_status.get(&pid).cloned());
    assert!(st.contains("main.rs"), "{st}");
    h.read_diff(&pid, Some("src/main.rs"));
    let d = pump_until(&mut h, "git diff", |h| {
        h.diffs
            .get(&(pid.clone(), Some("src/main.rs".into())))
            .cloned()
    });
    assert!(
        d.text.contains("-    println!(\"hi\");") && d.text.contains("+    println!(\"hello\");"),
        "{}",
        d.text
    );

    // 写 Markdown：版本对得上就成功，旧版本号被拒
    h.read_file(&pid, "README.md");
    let md = pump_until(&mut h, "读 README", |h| {
        h.files.get(&(pid.clone(), "README.md".into())).cloned()
    });
    assert!(!md.rev.is_empty());
    h.write_file(&pid, "README.md", "# demo\n\n第二版\n", &md.rev);
    pump_until(&mut h, "写入成功", |h| h.last_written.clone());
    assert_eq!(
        std::fs::read_to_string(w.dir.join("demo/README.md")).unwrap(),
        "# demo\n\n第二版\n"
    );
    assert!(h
        .take_notices()
        .iter()
        .any(|(m, err)| m.contains("README.md") && !*err));
    h.write_file(&pid, "README.md", "# 覆盖\n", &md.rev); // 还是旧版本号
    let notes = pump_until(&mut h, "冲突提示", |h| {
        let n = h.take_notices();
        (!n.is_empty()).then_some(n)
    });
    assert!(
        notes.iter().any(|(m, err)| *err && m.contains("conflict")),
        "{notes:?}"
    );
    assert_eq!(
        std::fs::read_to_string(w.dir.join("demo/README.md")).unwrap(),
        "# demo\n\n第二版\n",
        "冲突时文件不动"
    );
    // 非 Markdown 不能写
    h.write_file(&pid, "src/main.rs", "x", "whatever");
    pump_until(&mut h, "拒绝写源码", |h| {
        h.take_notices().into_iter().find(|(_, e)| *e)
    });
    assert!(std::fs::read_to_string(w.dir.join("demo/src/main.rs"))
        .unwrap()
        .contains("hello"));

    // 会话：在项目里新建，输入，收到输出
    h.new_session("sh", Some(&pid), 24, 80);
    pump_until(&mut h, "会话挂接", |h| h.term.is_some().then_some(()));
    let sid = h.attached_id().unwrap();
    assert!(h.term.as_ref().unwrap().is_remote());
    pump_until(&mut h, "出现提示符", |h| {
        screen_text(h).contains("RD>").then_some(())
    });
    h.term
        .as_mut()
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
    assert!(h.term.is_none(), "换会话的请求发出后，旧终端不能再接收输入");
    assert!(
        h.take_notices()
            .iter()
            .any(|(m, err)| *err && m.contains("正在切换")),
        "第二次切换应被拒绝并提示"
    );
    pump_until(&mut h, "新会话挂接", |h| {
        h.term.is_some().then_some(())
    });
    let sid2 = h.attached_id().unwrap();
    assert_ne!(sid2, sid);
    h.attach(sid, 24, 80);
    pump_until(&mut h, "切回原会话", |h| {
        (h.term.is_some() && h.attached_id() == Some(sid)).then_some(())
    });
    assert!(
        screen_text(&mut h).contains("rd-remote-42"),
        "切回后看到的是原会话的屏幕"
    );

    // 改尺寸：本端窗口变化后，对端会话的尺寸跟着变
    h.term.as_mut().unwrap().fit(30, 100);
    h.send(rd_core::proto::ClientMsg::ListSessions);
    pump_until(&mut h, "对端尺寸更新", |h| {
        h.sessions
            .iter()
            .any(|s| s.id == sid && (s.rows, s.cols) == (30, 100))
            .then_some(())
    });
    assert_eq!(h.term.as_ref().unwrap().size(), (30, 100));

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
        h.term
            .as_ref()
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
        h.dirs.get(&(id.clone(), String::new())).map(|_| ())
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

/// 协议 8：元数据（根路径、忽略项、改动）、文件增改删、任意文本保存、暂存提交推送。
#[test]
fn project_requests_cover_files_text_and_git_on_a_remote_host() {
    use rd_workbench::remote::RemotePush;
    let w = world("ops");
    let demo = w.dir.join("demo");
    std::fs::write(demo.join(".gitignore"), "*.log\n").unwrap();
    std::fs::write(demo.join("x.log"), "x").unwrap();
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
    assert!(h.supports_project_requests());
    h.refresh_meta(&pid);
    let meta = pump_until(&mut h, "元数据", |h| {
        h.project_state(&pid).and_then(|s| s.meta.clone())
    });
    assert_eq!(meta.ignored, ["x.log"]);
    assert!(meta.root.ends_with("demo"), "{}", meta.root);
    assert!(meta.changes.iter().any(|c| c.path == "src/main.rs"));

    // 新建 → 改名 → 删除
    h.create_entry(&pid, "src", "new.rs", false);
    pump_until(&mut h, "新建", |h| {
        h.project_state_mut(&pid).created.take()
    });
    h.rename_entry(&pid, "src/new.rs", "renamed.rs");
    pump_until(&mut h, "改名", |h| {
        h.project_state_mut(&pid).created.take()
    });
    assert!(demo.join("src/renamed.rs").exists());

    // 非 Markdown 文件的保存
    h.read_file(&pid, "src/renamed.rs");
    let rev = pump_until(&mut h, "读取", |h| {
        h.files
            .get(&(pid.clone(), "src/renamed.rs".into()))
            .map(|f| f.rev.clone())
    });
    h.save_file(&pid, "src/renamed.rs", "fn a() {}\n", &rev);
    pump_until(&mut h, "保存回执", |h| {
        (!h.written.is_empty()).then_some(())
    });
    assert_eq!(
        std::fs::read_to_string(demo.join("src/renamed.rs")).unwrap(),
        "fn a() {}\n"
    );

    h.identify_entry(&pid, "src/renamed.rs");
    let (path, token) = pump_until(&mut h, "条目身份", |h| {
        h.project_state_mut(&pid).identity.take()
    });
    h.delete_entry(&pid, &path, token);
    pump_until(&mut h, "删除", |_| {
        (!demo.join("src/renamed.rs").exists()).then_some(())
    });

    // 单文件差异、暂存、提交、推送
    h.request_file_diff(&pid, "src/main.rs", false);
    let diff = pump_until(&mut h, "差异", |h| {
        h.file_diffs
            .get(&(pid.clone(), "src/main.rs".into(), false))
            .cloned()
    });
    assert!(diff.text.contains("hello"), "{}", diff.text);
    let finished = |h: &mut RemoteHost, pid: &str| {
        h.project_state(pid)
            .filter(|s| s.busy.is_none())
            .and_then(|s| s.last_op.clone())
    };
    h.git_stage_all(&pid);
    let op = pump_until(&mut h, "暂存", |h| finished(h, &pid));
    assert!(op.ok, "{op:?}");
    h.git_commit(&pid, "remote commit".into());
    let op = pump_until(&mut h, "提交", |h| {
        finished(h, &pid).filter(|o| o.title == "commit")
    });
    assert!(op.ok, "{op:?}");
    assert_eq!(h.project_state(&pid).unwrap().commits_made, 1);
    h.request_push_plan(&pid);
    let plan = pump_until(&mut h, "推送计划", |h| {
        match &h.project_state(&pid)?.push {
            RemotePush::Ready(p) => Some(p.clone()),
            RemotePush::Failed(e) => panic!("{e}"),
            _ => None,
        }
    });
    assert!(plan.new_upstream && plan.ahead >= 1, "{plan:?}");
    h.confirm_push(&pid);
    let op = pump_until(&mut h, "推送", |h| {
        finished(h, &pid).filter(|o| o.title == "push")
    });
    assert!(op.ok, "{op:?}");
}
