//! 在线更新：先从本包所连中继读签名清单，中继不可用时改读 GitHub Release；
//! 下载、校验，再交给 [`install`] 安装。
//!
//! 清单用离线保存的 Ed25519 私钥签名，服务器上只放签好的文件；公钥在构建时写进客户端。
//! 协议见 docs/Auto-Update.md。

pub mod app;
pub mod install;

use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};

pub const MANIFEST: &str = "manifest.json";
pub const SIGNATURE: &str = "manifest.json.sig";
const MAX_MANIFEST: u64 = 64 * 1024;
static ENGLISH: AtomicBool = AtomicBool::new(false);

/// 之后的错误信息用英文。默认中文；目前只有手机端会改。
pub fn set_english(english: bool) {
    ENGLISH.store(english, Ordering::Relaxed);
}

pub fn english() -> bool {
    ENGLISH.load(Ordering::Relaxed)
}

fn tr(zh: &'static str, en: &'static str) -> &'static str {
    if english() {
        en
    } else {
        zh
    }
}

fn not_published() -> &'static str {
    tr(
        "中继上还没有发布更新清单",
        "No update manifest is published on the relay yet",
    )
}
/// 备用源。
const GITHUB: &str = "https://github.com/imleoo/rustdev/releases/";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub version: String,
    /// 这批安装包内置的中继（`域名[:端口]`）。从备用源更新时必须与本包一致。
    #[serde(default)]
    pub relay: String,
    /// 平台键（见 [`install::InstallKind::key`]，Android 是 `android-arm64`）→ 安装包
    pub artifacts: BTreeMap<String, Artifact>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artifact {
    pub file: String,
    pub size: u64,
    pub sha256: String,
}

/// 更新源：中继上的目录、备用的 Release 地址与验签公钥。
#[derive(Debug, Clone)]
pub struct Source {
    base: String,
    key: Vec<u8>,
    relay: String,
    github: Option<String>,
}

/// 查到的新版本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Update {
    pub version: String,
    pub artifact: Artifact,
    /// 按顺序尝试；内容都要过同一份大小与 SHA-256
    urls: Vec<String>,
}

impl Source {
    /// 由构建时写入的中继地址和公钥得到更新源；缺任一项或中继不是 `wss://` 时返回 `None`。
    pub fn from_relay(server: &str, key_hex: &str) -> Option<Source> {
        let authority = server.strip_prefix("wss://")?.split('/').next()?;
        if authority.is_empty() {
            return None;
        }
        let mut source = Source::new(&format!("https://{authority}/rustdev/update/"), key_hex)?;
        source.relay = authority.to_string();
        source.github = Some(GITHUB.to_string());
        Some(source)
    }

    fn new(base: &str, key_hex: &str) -> Option<Source> {
        let key = hex::decode(key_hex).ok().filter(|k| k.len() == 32)?;
        Some(Source {
            base: base.to_string(),
            key,
            relay: String::new(),
            github: None,
        })
    }

    /// 查 `platform` 有没有比 `current` 新的版本。同步阻塞。
    ///
    /// 中继给出了有效清单就以它为准；取不到或验不过才问备用源，备用源也不行时报中继的错误。
    pub fn check(&self, platform: &str, current: &str) -> Result<Option<Update>> {
        let primary = self.check_at(&self.base, None, platform, current);
        match (primary, &self.github) {
            (Err(e), Some(github)) => self
                .check_at(
                    &format!("{github}latest/download/"),
                    Some(github),
                    platform,
                    current,
                )
                .map_err(|_| e),
            (result, _) => result,
        }
    }

    /// `backup` 有值表示 `dir` 是备用源。
    fn check_at(
        &self,
        dir: &str,
        backup: Option<&str>,
        platform: &str,
        current: &str,
    ) -> Result<Option<Update>> {
        let body = fetch_small(dir, MANIFEST)?;
        let sig = fetch_small(dir, SIGNATURE)?;
        let sig = hex::decode(String::from_utf8_lossy(&sig).trim())
            .context(tr("签名不是十六进制", "The signature is not hexadecimal"))?;
        ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, &self.key)
            .verify(&body, &sig)
            .map_err(|_| {
                anyhow::anyhow!(tr(
                    "更新清单签名不对，已拒绝",
                    "Rejected: bad update manifest signature"
                ))
            })?;
        let manifest: Manifest = serde_json::from_slice(&body)
            .context(tr("更新清单无法解析", "Cannot parse the update manifest"))?;
        // 装了别的中继的包会换掉客户端内置的地址，登录随之失效
        ensure!(
            backup.is_none() || manifest.relay == self.relay,
            tr(
                "备用源的安装包属于另一个中继",
                "The fallback package belongs to another relay"
            )
        );
        if !is_newer(&manifest.version, current)? {
            return Ok(None);
        }
        let Some(artifact) = manifest.artifacts.get(platform) else {
            return Ok(None);
        };
        ensure!(
            is_plain_name(&artifact.file),
            tr("安装包文件名不合法", "Invalid package file name")
        );
        // 按版本 tag 取，不受检查与下载之间发了新版影响
        let tagged =
            |github: &str| format!("{github}download/v{}/{}", manifest.version, artifact.file);
        let urls = match backup {
            Some(github) => vec![tagged(github)],
            None => std::iter::once(format!("{dir}{}", artifact.file))
                .chain(self.github.as_deref().map(tagged))
                .collect(),
        };
        Ok(Some(Update {
            urls,
            version: manifest.version,
            artifact: artifact.clone(),
        }))
    }
}

fn fetch_small(dir: &str, name: &str) -> Result<Vec<u8>> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
        .into();
    let mut resp = match agent.get(format!("{dir}{name}")).call() {
        Err(ureq::Error::StatusCode(404)) => bail!(not_published()),
        resp => resp.with_context(|| format!("{} {name}", tr("读取失败", "Could not read")))?,
    };
    // 很多站点对不存在的路径回 200 和首页
    ensure!(
        resp.body().mime_type() != Some("text/html"),
        not_published()
    );
    Ok(resp
        .body_mut()
        .with_config()
        .limit(MAX_MANIFEST)
        .read_to_vec()?)
}

impl Update {
    /// 下载到 `dir`，大小与 SHA-256 都对得上才落成正式文件名；已经下好的直接复用。
    pub fn download(&self, dir: &Path) -> Result<PathBuf> {
        create_private_dir(dir)?;
        let dest = dir.join(&self.artifact.file);
        if self.verify(&dest).is_ok() {
            return Ok(dest);
        }
        // 目录是更新专用的：旧版本的安装包在这里清掉，不让缓存越积越大
        for old in fs::read_dir(dir)?.flatten() {
            if old.file_type().is_ok_and(|t| t.is_file()) {
                let _ = fs::remove_file(old.path());
            }
        }
        let part = dir.join(format!("{}.part", self.artifact.file));
        let mut first_error = None;
        for url in &self.urls {
            match self.fetch_to(url, &part).and_then(|()| self.verify(&part)) {
                Ok(()) => {
                    fs::rename(&part, &dest)?;
                    return Ok(dest);
                }
                Err(e) => {
                    let _ = fs::remove_file(&part);
                    first_error.get_or_insert(e);
                }
            }
        }
        Err(first_error.context(tr("没有下载地址", "No download address"))?)
    }

    fn fetch_to(&self, url: &str, path: &Path) -> Result<()> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_recv_body(Some(Duration::from_secs(30 * 60)))
            .build()
            .into();
        let mut resp = agent
            .get(url)
            .call()
            .context(tr("下载安装包失败", "Could not download the package"))?;
        // 多读一个字节就能发现超长内容，又不会被无限长的响应写满磁盘
        let mut body = resp.body_mut().as_reader().take(self.artifact.size + 1);
        std::io::copy(&mut body, &mut fs::File::create(path)?)
            .context(tr("下载中断", "Download interrupted"))?;
        Ok(())
    }

    /// 安装前再核对一次：文件在缓存目录里可能放了很久。
    pub fn verify(&self, path: &Path) -> Result<()> {
        let mut file = fs::File::open(path)?;
        let mut hash = Sha256::new();
        let mut buf = vec![0u8; 64 * 1024];
        let mut size = 0u64;
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            size += n as u64;
            hash.update(&buf[..n]);
        }
        ensure!(
            size == self.artifact.size,
            tr("安装包大小不符", "Package size does not match")
        );
        ensure!(
            hex::encode(hash.finalize()).eq_ignore_ascii_case(&self.artifact.sha256),
            tr("安装包 SHA-256 不符", "Package SHA-256 does not match")
        );
        Ok(())
    }
}

/// `candidate` 是否严格新于 `current`。两边都必须是点分数字。
pub fn is_newer(candidate: &str, current: &str) -> Result<bool> {
    fn parse(v: &str) -> Result<[u32; 3]> {
        let mut out = [0u32; 3];
        let parts: Vec<&str> = v.split('.').collect();
        if parts.len() > 3 {
            bail!("版本号无法解析：{v}");
        }
        for (slot, part) in out.iter_mut().zip(parts) {
            *slot = part
                .parse()
                .with_context(|| format!("版本号无法解析：{v}"))?;
        }
        Ok(out)
    }
    Ok(parse(candidate)? > parse(current)?)
}

fn is_plain_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && !name.contains("..")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

fn create_private_dir(dir: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)?;
    Ok(())
}

#[cfg(test)]
mod tests;
