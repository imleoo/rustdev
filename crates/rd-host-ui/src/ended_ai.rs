//! 关项目时结束掉的 AI 对话：记下来，重新打开项目时可以接回。
//! 单独存一个文件：`Settings` 在应用设置草稿时会整体覆盖。

use rd_host::external::Resumable;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ended {
    /// 项目的目录或工作区文件；项目 ID 关掉再打开会变，路径不会
    pub project: String,
    #[serde(flatten)]
    pub conversation: Resumable,
}

const FILE: &str = "ended-ai.json";

/// 文件不存在或读不懂都按没有记录处理。
pub fn load(dir: &Path) -> Vec<Ended> {
    std::fs::read(dir.join(FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub fn save(dir: &Path, list: &[Ended]) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::write(dir.join(FILE), serde_json::to_vec_pretty(list)?)
}
