//! 本地接管：宿主机进程监听命名管道，`rd-spawn` 通过它把程序放进宿主机会话里启动，
//! 手机端立刻就能列出并挂接。电脑普通终端里已跑的程序无法事后附加（ConPTY 不支持），
//! “放进会话里启动”是唯一的接管方式。
//!
//! 安全边界：管道名含配置目录哈希（多实例互不冲突）；`first_pipe_instance` 防抢注；
//! `reject_remote_clients` 拒绝来自网络的连接；DACL 收紧到当前用户；请求与手机协议走
//! 同一套校验（工具必须在注册表里、会话数上限、cwd 规范化）——最坏情况也只是
//! “以本用户身份启动已登记的工具”。
//!
//! 管道传输部分 `#[cfg(windows)]`；消息与管道名规则不限定平台，便于测试与 Mac 编译检查。

use crate::handler;
use crate::session::SessionManager;
use crate::config::ToolRegistry;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// `rd-spawn` → 宿主机的创建请求。`cwd` 是发起目录，宿主机端做规范化校验。
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SpawnRequest {
    pub tool: String,
    pub cwd: Option<String>,
    pub rows: u16,
    pub cols: u16,
}

/// 宿主机 → `rd-spawn` 的应答。
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum SpawnReply {
    Ok { session_id: u64, name: String },
    Err { message: String },
}

/// 帧上限：请求和应答都远小于这个值，超限一律拒绝，防止恶意超长帧。
pub const MAX_FRAME: u32 = 64 * 1024;

/// 管道名 = `\\.\pipe\rustdev-` + sha256(宿主机目录) 前 8 个 hex 字符。
/// `RD_HOST_DIR` 支持跑多个宿主机实例，目录不同管道就不同，天然隔离。
pub fn pipe_name(host_dir: &Path) -> String {
    use sha2::{Digest, Sha256};
    let h = Sha256::digest(host_dir.to_string_lossy().as_bytes());
    format!(r"\\.\pipe\rustdev-{}", hex::encode(&h[..4]))
}

/// 宿主机配置目录：`RD_HOST_DIR` 优先，否则按平台默认
/// （Windows `%APPDATA%\RustDev` / macOS `~/Library/Application Support/RustDev` / Linux `~/.config/rustdev`）。
/// 与 rd-host-ui 的 `settings::dir()` 同一解析规则，两边默认落在同一根目录，管道名即一致。
pub fn default_host_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("RD_HOST_DIR") {
        return PathBuf::from(d);
    }
    let home = crate::home_dir().unwrap_or_else(|| PathBuf::from("."));
    if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| home.join("AppData").join("Roaming")).join("RustDev")
    } else if cfg!(target_os = "macos") {
        home.join("Library/Application Support/RustDev")
    } else {
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| home.join(".config")).join("rustdev")
    }
}

/// 启动常驻管道服务。失败只告警不致命（`run_forever` 的调用方负责打印），宿主机退出时任务随运行时一并结束。
#[cfg(windows)]
pub fn spawn(state: Arc<crate::HostState>) -> Result<String> {
    let name = pipe_name(&default_host_dir());
    let (mgr, tools) = (state.mgr.clone(), state.tools.clone());
    tokio::spawn(serve_loop(name.clone(), mgr, tools));
    Ok(name)
}

#[cfg(windows)]
async fn serve_loop(name: String, mgr: Arc<SessionManager>, tools: Arc<ToolRegistry>) -> Result<()> {
    use tokio::net::windows::named_pipe::ServerOptions;
    let mut server = ServerOptions::new().first_pipe_instance(true).reject_remote_clients(true).create(&name)?;
    if let Err(e) = restrict_dacl_to_current_user(&server) {
        tracing::warn!("pipe {name}: could not restrict DACL to the current user: {e}");
    }
    loop {
        server.connect().await?;
        // 立刻建下一个实例接客，手上这个交给会话处理
        let next = ServerOptions::new().reject_remote_clients(true).create(&name)?;
        let old = std::mem::replace(&mut server, next);
        tokio::spawn(serve_one(old, mgr.clone(), tools.clone()));
    }
}

#[cfg(windows)]
async fn serve_one(pipe: tokio::net::windows::named_pipe::NamedPipeServer, mgr: Arc<SessionManager>, tools: Arc<ToolRegistry>) -> Result<()> {
    let mut pipe = pipe;
    let reply: SpawnReply = match read_frame(&mut pipe).await.and_then(|bytes| serde_json::from_slice::<SpawnRequest>(&bytes).map_err(|e| anyhow::anyhow!("bad request: {e}"))) {
        Err(e) => SpawnReply::Err { message: format!("{e:#}") },
        Ok(req) => match handler::validate_cwd(req.cwd.as_deref()) {
            Err(e) => SpawnReply::Err { message: format!("{e:#}") },
            Ok(cwd) => match handler::create_session(&mgr, &tools, &req.tool, cwd, req.rows, req.cols) {
                Ok(s) => SpawnReply::Ok { session_id: s.id, name: s.name.clone() },
                Err(e) => SpawnReply::Err { message: format!("{e:#}") },
            },
        },
    };
    write_frame(&mut pipe, &serde_json::to_vec(&reply)?).await?;
    Ok(())
}

/// 读一帧：4 字节小端长度 + JSON。
pub async fn read_frame<R: tokio::io::AsyncRead + Unpin>(r: &mut R) -> Result<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    let mut len = [0u8; 4];
    r.read_exact(&mut len).await?;
    let len = u32::from_le_bytes(len);
    if len > MAX_FRAME {
        anyhow::bail!("frame too large: {len}");
    }
    let mut buf = vec![0u8; len as usize];
    r.read_exact(&mut buf).await?;
    Ok(buf)
}

/// 写一帧。
pub async fn write_frame<W: tokio::io::AsyncWrite + Unpin>(w: &mut W, json: &[u8]) -> Result<()> {
    use tokio::io::AsyncWriteExt;
    if json.len() as u32 > MAX_FRAME {
        anyhow::bail!("frame too large: {}", json.len());
    }
    let mut out = (json.len() as u32).to_le_bytes().to_vec();
    out.extend_from_slice(json);
    w.write_all(&out).await?;
    w.flush().await?;
    Ok(())
}

#[cfg(windows)]
mod dacl {
    //! 把管道的 DACL 收紧到“当前用户 + SYSTEM + 管理员”。tokio 的 `ServerOptions` 不接受
    //! 自定义安全属性，所以在句柄创建之后用 `SetSecurityInfo` 补一次。

    use std::io;
    use std::os::windows::io::AsRawHandle;
    use tokio::net::windows::named_pipe::NamedPipeServer;
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SetSecurityInfo, SE_KERNEL_OBJECT,
        SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{GetSecurityDescriptorDacl, GetTokenInformation, TokenUser, DACL_SECURITY_INFORMATION, ACL, TOKEN_QUERY};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    pub fn restrict_dacl_to_current_user(pipe: &NamedPipeServer) -> io::Result<()> {
        unsafe {
            let mut token = std::ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(io::Error::last_os_error());
            }
            // SID 字符串：TOKEN_USER → ConvertSidToStringSidW
            let sid = (|| -> io::Result<String> {
                let mut len = 0u32;
                let _ = GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut len);
                let mut buf = vec![0u8; len as usize];
                if GetTokenInformation(token, TokenUser, buf.as_mut_ptr() as *mut _, len, &mut len) == 0 {
                    return Err(io::Error::last_os_error());
                }
                let user = &*(buf.as_ptr() as *const windows_sys::Win32::Security::SID_AND_ATTRIBUTES);
                let mut sid_str: *mut u16 = std::ptr::null_mut();
                if ConvertSidToStringSidW(user.Sid, &mut sid_str) == 0 {
                    return Err(io::Error::last_os_error());
                }
                let mut end = 0usize;
                while *sid_str.add(end) != 0 {
                    end += 1;
                }
                let s = String::from_utf16_lossy(std::slice::from_raw_parts(sid_str, end));
                LocalFree(sid_str as *mut _);
                Ok(s)
            })();
            CloseHandle(token);
            let sid = sid?;

            let sddl = format!("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{sid})");
            let mut wide: Vec<u16> = sddl.encode_utf16().collect();
            wide.push(0);
            let mut sd: *mut std::ffi::c_void = std::ptr::null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(wide.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()) == 0 {
                return Err(io::Error::last_os_error());
            }
            let (mut present, mut defaulted): (i32, i32) = (0, 0);
            let mut dacl: *mut ACL = std::ptr::null_mut();
            let ok = GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted) != 0 && present != 0 && !dacl.is_null();
            let ret = if ok {
                let r = SetSecurityInfo(pipe.as_raw_handle(), SE_KERNEL_OBJECT, DACL_SECURITY_INFORMATION, std::ptr::null_mut(), std::ptr::null_mut(), dacl, std::ptr::null_mut());
                if r == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
            } else {
                Err(io::Error::other("GetSecurityDescriptorDacl failed"))
            };
            LocalFree(sd);
            ret
        }
    }
}

#[cfg(windows)]
use dacl::restrict_dacl_to_current_user;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipe_name_is_stable_per_directory_and_differs_across_directories() {
        let a = pipe_name(Path::new("C:\\Users\\u\\AppData\\Roaming\\RustDev"));
        assert_eq!(a, pipe_name(Path::new("C:\\Users\\u\\AppData\\Roaming\\RustDev")), "同一目录管道名稳定");
        assert!(a.starts_with(r"\\.\pipe\rustdev-"));
        assert_eq!(a.len(), r"\\.\pipe\rustdev-".len() + 8, "取 sha256 前 4 字节 = 8 个 hex");
        assert_ne!(a, pipe_name(Path::new("D:\\other-host")), "不同目录不同管道名");
    }

    #[test]
    fn frames_roundtrip_and_reject_oversize() {
        let bytes = b"hello".to_vec();
        let mut framed = (bytes.len() as u32).to_le_bytes().to_vec();
        framed.extend_from_slice(&bytes);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let mut cursor = std::io::Cursor::new(framed);
            assert_eq!(read_frame(&mut cursor).await.unwrap(), b"hello");
            // 超长帧直接拒绝
            let big = 0xFFFFFFFFu32.to_le_bytes().to_vec();
            let mut cursor = std::io::Cursor::new(big);
            assert!(read_frame(&mut cursor).await.is_err());
        });
    }

    #[test]
    fn messages_roundtrip_through_json() {
        let req = SpawnRequest { tool: "claude".into(), cwd: Some("C:\\x".into()), rows: 24, cols: 100 };
        let json = serde_json::to_vec(&req).unwrap();
        assert_eq!(serde_json::from_slice::<SpawnRequest>(&json).unwrap(), req);
        for reply in [SpawnReply::Ok { session_id: 7, name: "claude".into() }, SpawnReply::Err { message: "unknown tool".into() }] {
            let json = serde_json::to_vec(&reply).unwrap();
            assert_eq!(serde_json::from_slice::<SpawnReply>(&json).unwrap(), reply);
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn pipe_server_spawns_sessions_and_reports_errors() {
        use std::collections::HashMap;
        use tokio::net::windows::named_pipe::ClientOptions;

        let mgr = Arc::new(SessionManager::new());
        let tools = Arc::new(ToolRegistry::from_tools([(
            "cmd".into(),
            crate::config::Tool { program: std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".into()), args: vec![], env: HashMap::new() },
        )]));
        let name = pipe_name(&std::env::temp_dir().join(format!("rd-ipc-test-{}", std::process::id())));
        tokio::spawn(serve_loop(name.clone(), mgr.clone(), tools.clone()));
        tokio::time::sleep(std::time::Duration::from_millis(300)).await; // 等 serve_loop 建好第一个实例

        async fn ask(name: &str, tool: &str, cwd: Option<String>) -> anyhow::Result<SpawnReply> {
            use anyhow::Context;
            let mut c = ClientOptions::new().open(name).with_context(|| format!("connect {name}"))?;
            let req = SpawnRequest { tool: tool.into(), cwd, rows: 24, cols: 80 };
            write_frame(&mut c, &serde_json::to_vec(&req)?).await?;
            let b = read_frame(&mut c).await?;
            Ok(serde_json::from_slice(&b)?)
        }

        // 成功创建：会话进了管理器且在运行
        let tmp = std::env::temp_dir();
        match ask(&name, "cmd", Some(tmp.to_string_lossy().into_owned())).await.unwrap() {
            SpawnReply::Ok { session_id, name: n } => {
                assert_eq!(n, "cmd");
                let s = mgr.get(session_id).expect("session registered");
                assert!(s.is_running());
                s.kill().unwrap();
                mgr.remove(session_id);
            }
            SpawnReply::Err { message } => panic!("expected ok, got: {message}"),
        }

        // 未知工具 / 坏 cwd：报错而不是崩溃
        match ask(&name, "nope", None).await.unwrap() {
            SpawnReply::Err { message } => assert_eq!(message, "unknown tool"),
            SpawnReply::Ok { .. } => panic!("expected err"),
        }
        match ask(&name, "cmd", Some("Z:\\definitely-missing-xyz".into())).await.unwrap() {
            SpawnReply::Err { message } => assert!(message.contains("cwd"), "{message}"),
            SpawnReply::Ok { .. } => panic!("expected err"),
        }

        // 宿主机不在：客户端 open 报 OS 错（管道不存在），经 context 包装
        let e = ask(r"\\.\pipe\rustdev-no-such-host-xyz", "cmd", None).await.unwrap_err();
        assert!(e.to_string().contains("connect"), "{e:#}");
    }
}
