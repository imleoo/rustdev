//! Windows 进程身份、Job Object 与少量共享的 Win32 辅助。
//!
//! 只在 Windows 目标编译；协议与判定逻辑留在平台无关模块里，便于在 macOS 上单测。

use anyhow::{anyhow, Context, Result};
use windows_sys::Win32::{
    Foundation::{CloseHandle, FALSE, HANDLE},
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicAccountingInformation,
            JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
            TerminateJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        },
        Threading::{
            GetExitCodeProcess, GetProcessTimes, OpenProcess, TerminateProcess,
            WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA,
            PROCESS_TERMINATE,
        },
    },
};

/// 一个 Job Object：会话首进程与它启动的后代都属于这个 Job。句柄关闭时（或显式
/// [`Job::terminate`]）整棵树一起结束，避免只结束首进程留下孤儿。
pub struct Job {
    handle: HANDLE,
}

// SAFETY: Job 句柄是内核对象，跨线程使用与 CloseHandle 由系统保证安全；本模块只在锁内调用。
unsafe impl Send for Job {}
unsafe impl Sync for Job {}

impl Job {
    pub fn new() -> Result<Self> {
        // SAFETY: 无属性、无名称的 Job Object 创建不涉及内存所有权问题。
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error()).context("CreateJobObjectW");
        }
        Ok(Self { handle })
    }

    /// 设置 `KILL_ON_JOB_CLOSE`：宿主机异常退出或句柄释放时，Job 里的进程一并结束。
    pub fn kill_on_close(&self) -> Result<()> {
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: info 是本模块栈上的合法结构，长度与类型匹配。
        let ok = unsafe {
            SetInformationJobObject(
                self.handle,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == FALSE {
            return Err(std::io::Error::last_os_error())
                .context("SetInformationJobObject(KILL_ON_JOB_CLOSE)");
        }
        Ok(())
    }

    /// 把 PID 对应进程加入 Job。进程启动后会继续派生后代，它们自动继承 Job。
    pub fn assign(&self, pid: u32) -> Result<()> {
        // SAFETY: OpenProcess 只按 PID 和访问权限打开句柄；随后立即关闭。
        let process = unsafe {
            OpenProcess(
                PROCESS_SET_QUOTA | PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
                FALSE,
                pid,
            )
        };
        if process.is_null() {
            return Err(std::io::Error::last_os_error())
                .with_context(|| format!("OpenProcess({pid})"));
        }
        // SAFETY: 两个句柄都有效，assign 不转移所有权。
        let ok = unsafe { AssignProcessToJobObject(self.handle, process) };
        let err = if ok == FALSE {
            Some(std::io::Error::last_os_error())
        } else {
            None
        };
        // SAFETY: process 由上面的 OpenProcess 获得，尚未关闭。
        unsafe { CloseHandle(process) };
        if let Some(e) = err {
            return Err(e).with_context(|| format!("AssignProcessToJobObject({pid})"));
        }
        Ok(())
    }

    /// 强制结束 Job 里的全部进程。
    pub fn terminate(&self, code: u32) -> Result<()> {
        // SAFETY: self.handle 是存活的 Job 句柄。
        let ok = unsafe { TerminateJobObject(self.handle, code) };
        if ok == FALSE {
            return Err(std::io::Error::last_os_error()).context("TerminateJobObject");
        }
        Ok(())
    }

    /// Job 里当前全部 PID（用于排除宿主机自己会话里的外部工具）。
    pub fn process_ids(&self) -> Vec<u32> {
        let mut buf = vec![0u8; 8 + 1024 * std::mem::size_of::<usize>()];
        let mut needed = 0u32;
        // SAFETY: buf 足够容纳头部与最多 1024 个 PID，QueryInformationJobObject 只往缓冲区写。
        let ok = unsafe {
            QueryInformationJobObject(
                self.handle,
                windows_sys::Win32::System::JobObjects::JobObjectBasicProcessIdList,
                buf.as_mut_ptr() as *mut core::ffi::c_void,
                buf.len() as u32,
                &mut needed,
            )
        };
        if ok == FALSE {
            return Vec::new();
        }
        let count = u32::from_ne_bytes([buf[4], buf[5], buf[6], buf[7]]) as usize;
        let width = std::mem::size_of::<usize>();
        (0..count.min((buf.len() - 8) / width))
            .map(|i| {
                let off = 8 + i * width;
                let pid = usize::from_ne_bytes(buf[off..off + width].try_into().unwrap());
                pid as u32
            })
            .collect()
    }

    /// Job 里仍活动的进程数；查询失败返回 `None`（调用方不能把未知当成已清空）。
    pub fn active_processes(&self) -> Option<u32> {
        let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: info 是合法栈结构，大小与信息类匹配。
        let ok = unsafe {
            QueryInformationJobObject(
                self.handle,
                JobObjectBasicAccountingInformation,
                &mut info as *mut _ as *mut core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                std::ptr::null_mut(),
            )
        };
        if ok == FALSE {
            return None;
        }
        Some(info.ActiveProcesses)
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: handle 只在这里关闭一次。
        unsafe { CloseHandle(self.handle) };
    }
}

/// 打开一个进程并返回句柄；`None` 表示进程不存在或打不开。
pub fn open_process(pid: u32, access: u32) -> Option<HANDLE> {
    // SAFETY: OpenProcess 不涉及内存所有权，失败返回空句柄。
    let h = unsafe { OpenProcess(access, FALSE, pid) };
    (!h.is_null()).then_some(h)
}

/// 关闭句柄的小封装，避免遗漏。
pub fn close_handle(handle: HANDLE) {
    // SAFETY: 调用方保证 handle 尚未关闭。
    unsafe { CloseHandle(handle) };
}

const WAIT_OBJECT_0: u32 = 0;
const WAIT_TIMEOUT: u32 = 258;

/// 进程的启动时间（Unix 秒）；查不到返回 `None`（无法区分不存在与拒绝访问，需要区分的调用方用 [`process_started_io`]）。
pub fn process_started(pid: u32) -> Option<i64> {
    process_started_io(pid).ok().flatten()
}

/// 进程的启动时间（Unix 秒）：
/// - `Ok(Some(t))` 查到了；`Ok(None)` 进程不存在；
/// - `Err(PermissionDenied)` 打不开（进程可能还活着，只是无权查询）。
pub fn process_started_io(pid: u32) -> std::io::Result<Option<i64>> {
    let h = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION);
    let Some(h) = h else {
        let e = std::io::Error::last_os_error();
        // ERROR_INVALID_PARAMETER = 87：这个 PID 已经不存在
        return if e.raw_os_error() == Some(87) {
            Ok(None)
        } else {
            Err(e)
        };
    };
    let mut created = windows_sys::Win32::Foundation::FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut exit = created;
    let mut kernel = created;
    let mut user = created;
    // SAFETY: h 有效，四个 FILETIME 都在栈上。
    let ok = unsafe { GetProcessTimes(h, &mut created, &mut exit, &mut kernel, &mut user) };
    let err = std::io::Error::last_os_error();
    close_handle(h);
    if ok == FALSE {
        return Err(err);
    }
    let ticks = ((created.dwHighDateTime as u64) << 32) | created.dwLowDateTime as u64;
    // FILETIME 是 1601 年起的 100ns；转 Unix 秒。
    Ok(Some((ticks / 10_000_000) as i64 - 11_644_473_600))
}

/// 进程是否仍在运行；句柄打开被拒返回 `Unknown`，不能当作退出。
pub fn process_running(pid: u32) -> Option<bool> {
    // SYNCHRONIZE = 0x0010_0000：WaitForSingleObject 需要它；不加 PROCESS_TERMINATE，避免只读进程无权导致误判 Unknown
    let h = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION | 0x0010_0000)?;
    // SAFETY: h 有效。
    let wait = unsafe { WaitForSingleObject(h, 0) };
    let result = if wait == WAIT_TIMEOUT {
        // 再确认一次退出码：有些情况下对象已 signaled 但等待结果语义不同。
        let mut code = 0u32;
        let ok = unsafe { GetExitCodeProcess(h, &mut code) };
        Some(ok == FALSE || code == 259) // STILL_ACTIVE
    } else if wait == WAIT_OBJECT_0 {
        Some(false)
    } else {
        None
    };
    close_handle(h);
    result
}

/// 带创建时间复核的结束进程：防止 PID 被复用后误杀别的进程。
pub fn terminate_checked(pid: u32, started: i64) -> std::io::Result<()> {
    let Some(actual) = process_started(pid) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "process not found or access denied",
        ));
    };
    if actual != started {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "process identity changed",
        ));
    }
    let h = open_process(pid, PROCESS_TERMINATE).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::PermissionDenied, "cannot open process")
    })?;
    // SAFETY: h 有效；TerminateProcess 接受任意退出码。
    let ok = unsafe { TerminateProcess(h, 1) };
    let err = std::io::Error::last_os_error();
    close_handle(h);
    if ok == FALSE {
        Err(err)
    } else {
        Ok(())
    }
}

/// 判断进程是否属于当前用户：比较进程令牌 User SID 与当前进程 User SID。
///
/// 进程打不开或令牌不可读时返回 `false`（外部发现只列出当前用户可管理的进程）。
pub fn same_user(pid: u32) -> bool {
    use windows_sys::Win32::{
        Security::{EqualSid, GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER},
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };
    fn token_sid(process: HANDLE) -> Option<Vec<u8>> {
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: process 有效；token 由系统写入。
        if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == FALSE {
            return None;
        }
        let mut needed = 0u32;
        // SAFETY: 第一次调用只查长度。
        unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed) };
        if needed == 0 {
            close_handle(token);
            return None;
        }
        let mut buf = vec![0u8; needed as usize];
        // SAFETY: buf 足够大，GetTokenInformation 写入 TOKEN_USER。
        let ok = unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                buf.as_mut_ptr() as *mut _,
                needed,
                &mut needed,
            )
        };
        close_handle(token);
        if ok == FALSE {
            return None;
        }
        let tu = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
        // 复制 SID 到独立内存，避免依赖 TOKEN_USER 缓冲区的对齐与生命周期。
        let sid = tu.User.Sid;
        if sid.is_null() {
            return None;
        }
        let len = unsafe { windows_sys::Win32::Security::GetLengthSid(sid) };
        if len == 0 {
            return None;
        }
        let mut out = vec![0u8; len as usize];
        // SAFETY: len 来自 GetLengthSid，out 与 sid 都指向 len 字节。
        unsafe { std::ptr::copy_nonoverlapping(sid as *const u8, out.as_mut_ptr(), len as usize) };
        Some(out)
    }

    let current = token_sid(unsafe { GetCurrentProcess() });
    let Some(current) = current else { return false };
    let Some(proc) = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION) else {
        return false;
    };
    let other = token_sid(proc);
    close_handle(proc);
    let Some(other) = other else { return false };
    // SAFETY: 两个缓冲区都是合法 SID 字节。
    unsafe {
        EqualSid(
            current.as_ptr() as *mut core::ffi::c_void,
            other.as_ptr() as *mut core::ffi::c_void,
        ) != FALSE
    }
}

/// 供外部模块使用的小型错误构造。
pub fn last_error(what: &str) -> anyhow::Error {
    anyhow!("{what}: {}", std::io::Error::last_os_error())
}
