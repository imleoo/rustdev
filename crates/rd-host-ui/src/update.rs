//! 检查新版本。带更新公钥构建的版本从中继下载签名安装包（见 rd-update），用户点了才安装；
//! 其余版本读 GitHub Release 的最新 tag，只提示。

use std::time::Duration;

/// 本机版本，编译时从 Cargo 注入（`env!("CARGO_PKG_VERSION")`）。
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

const LATEST_RELEASE_URL: &str = "https://api.github.com/repos/imleoo/rustdev/releases/latest";

/// 检查结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckResult {
    /// 已是最新（或 GitHub 上的版本号解析不了，不敢说旧）
    UpToDate,
    /// 有更新：最新 tag（如 `v0.1.1`）与它的 Release 页面
    Available { tag: String, url: String },
    /// 新版本已下载并校验，等用户点安装
    Ready(rd_update::app::Ready),
    /// 检查失败的原因
    Failed(String),
}

/// 从 `v0.1.1` 这样的 tag 取出 `0.1.1`；没有 `v` 前缀也接受。
fn strip_tag(tag: &str) -> &str {
    tag.strip_prefix('v').unwrap_or(tag)
}

/// 比较两个版本号：按点分段，逐段比数字；段数不同按 0 补齐。
/// 返回 `Ordering`：`Greater` 表示 `a` 新。
fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let pa: Vec<u32> = a.split('.').filter_map(|s| s.parse().ok()).collect();
    let pb: Vec<u32> = b.split('.').filter_map(|s| s.parse().ok()).collect();
    let n = pa.len().max(pb.len());
    for i in 0..n {
        let x = pa.get(i).copied().unwrap_or(0);
        let y = pb.get(i).copied().unwrap_or(0);
        match x.cmp(&y) {
            std::cmp::Ordering::Equal => continue,
            other => return other,
        }
    }
    std::cmp::Ordering::Equal
}

/// 检查最新版本。同步阻塞（ureq），调用方放到后台线程。
pub fn check_latest() -> CheckResult {
    if let Some(source) = rd_update::app::built_in() {
        return match rd_update::app::fetch(&source, CURRENT_VERSION) {
            Ok(Some(ready)) => CheckResult::Ready(ready),
            Ok(None) => CheckResult::UpToDate,
            Err(e) => CheckResult::Failed(format!("{e:#}")),
        };
    }
    check_github()
}

fn check_github() -> CheckResult {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
        .into();
    let mut resp = match agent
        .get(LATEST_RELEASE_URL)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", &format!("rustdev-host/{CURRENT_VERSION}"))
        .call()
    {
        Ok(r) => r,
        Err(ureq::Error::StatusCode(403)) => {
            return CheckResult::Failed(
                rd_workbench::lang::t(
                    "GitHub API 限流（未认证每小时 60 次），稍后再试",
                    "GitHub API rate limit (60/hour unauthenticated); try again later",
                )
                .into(),
            )
        }
        // 404 是仓库还没有任何正式 Release，不是网络问题
        Err(ureq::Error::StatusCode(code)) => {
            return CheckResult::Failed(rd_workbench::tf!(
                "GitHub 返回 {code}",
                "GitHub returned {code}"
            ))
        }
        Err(e) => {
            return CheckResult::Failed(rd_workbench::tf!(
                "GitHub 不可达：{e}",
                "GitHub unreachable: {e}"
            ))
        }
    };
    let body = match resp.body_mut().read_to_string() {
        Ok(b) => b,
        Err(_) => {
            return CheckResult::Failed(
                rd_workbench::lang::t("读取 GitHub 返回失败", "Failed to read the GitHub response")
                    .into(),
            )
        }
    };
    let v: serde_json::Value = match serde_json::from_str(&body) {
        Ok(v) => v,
        Err(e) => {
            return CheckResult::Failed(rd_workbench::tf!(
                "GitHub 返回无法解析：{e}",
                "Cannot parse the GitHub response: {e}"
            ))
        }
    };
    let tag = v.get("tag_name").and_then(|t| t.as_str()).unwrap_or("");
    let url = v
        .get("html_url")
        .and_then(|u| u.as_str())
        .unwrap_or("https://github.com/imleoo/rustdev/releases")
        .to_string();
    if tag.is_empty() {
        return CheckResult::Failed(
            rd_workbench::lang::t(
                "GitHub 返回里没有 tag_name",
                "No tag_name in the GitHub response",
            )
            .into(),
        );
    }
    let latest = strip_tag(tag);
    if compare_versions(latest, CURRENT_VERSION) == std::cmp::Ordering::Greater {
        CheckResult::Available {
            tag: tag.to_string(),
            url,
        }
    } else {
        CheckResult::UpToDate
    }
}

/// 装完要启动的新版本：等界面和宿主机都退出（密钥锁、单实例锁放开）后才启动。
pub static RELAUNCH: std::sync::Mutex<Option<std::process::Command>> = std::sync::Mutex::new(None);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_tag_removes_v_prefix() {
        assert_eq!(strip_tag("v0.1.1"), "0.1.1");
        assert_eq!(strip_tag("0.1.1"), "0.1.1");
    }

    #[test]
    fn compare_versions_orders_numerically() {
        assert_eq!(
            compare_versions("0.1.1", "0.1.0"),
            std::cmp::Ordering::Greater
        );
        assert_eq!(compare_versions("0.1.0", "0.1.1"), std::cmp::Ordering::Less);
        assert_eq!(
            compare_versions("0.2.0", "0.10.0"),
            std::cmp::Ordering::Less,
            "按数字比，不是字典序"
        );
        assert_eq!(
            compare_versions("1.0", "1.0.0"),
            std::cmp::Ordering::Equal,
            "段数不同按 0 补齐"
        );
    }
}
