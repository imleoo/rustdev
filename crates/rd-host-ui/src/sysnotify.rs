//! 系统通知：AI 会话需要处理、而宿主机窗口不在前台时弹一条。
//! 发不出来（没授权、没有通知服务）只记一行告警，界面上的橙点不受影响。
//!
//! macOS 用 `UNUserNotificationCenter`，只有从 `.app` 包里运行才能用；直接跑二进制时不发。

/// Windows 上通知的应用标识；不登记的话 toast 不会显示。
#[cfg(windows)]
const APP_ID: &str = "dev.rustdev.host";

/// 启动时调一次：macOS 请求通知权限，Windows 登记应用标识。都放在后台线程，不挡界面。
pub fn init() {
    std::thread::spawn(|| {
        #[cfg(target_os = "macos")]
        if notify_rust::check_bundle().is_ok() {
            if let Err(e) = notify_rust::request_auth_blocking() {
                eprintln!("warning: notification permission request failed: {e}");
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let key = format!(r"HKCU\Software\Classes\AppUserModelId\{APP_ID}");
            let registered = std::process::Command::new("reg")
                .args(["add", &key, "/v", "DisplayName", "/d", "RustDev", "/f"])
                .creation_flags(CREATE_NO_WINDOW)
                .output();
            if !registered.is_ok_and(|o| o.status.success()) {
                eprintln!("warning: cannot register the notification app id");
            }
        }
    });
}

/// 弹一条系统通知，立即返回。
pub fn send(title: &str, body: &str) {
    let (title, body) = (title.to_string(), body.to_string());
    std::thread::spawn(move || {
        #[cfg(target_os = "macos")]
        if notify_rust::check_bundle().is_err() {
            return;
        }
        let mut n = notify_rust::Notification::new();
        n.appname("RustDev").summary(&title).body(&body);
        #[cfg(windows)]
        n.app_id(APP_ID);
        if let Err(e) = n.show() {
            eprintln!("warning: system notification failed: {e}");
        }
    });
}
