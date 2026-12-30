//! 在线更新（Android）：查清单、验签、下载。安装交给系统安装器（Kotlin 侧）。

use anyhow::{Context, Result};

pub struct DownloadedUpdate {
    pub version: String,
    /// 已校验过的 APK 路径
    pub path: String,
}

/// 有比 `current_version` 新的版本就下载到 `dir` 并返回；已是最新返回 `None`。
/// `server_url` 与 `key_hex` 用构建时写入的值，不用用户在界面里改过的地址。
pub fn update_fetch(
    server_url: String,
    key_hex: String,
    current_version: String,
    dir: String,
) -> Result<Option<DownloadedUpdate>> {
    let source = rd_update::Source::from_relay(&server_url, &key_hex).context(
        if crate::api::simple::zh() {
            "这个版本没有写入更新源"
        } else {
            "This build has no update source"
        },
    )?;
    let Some(update) = source.check("android-arm64", &current_version)? else {
        return Ok(None);
    };
    let path = update.download(std::path::Path::new(&dir))?;
    Ok(Some(DownloadedUpdate {
        version: update.version,
        path: path.to_string_lossy().into_owned(),
    }))
}
