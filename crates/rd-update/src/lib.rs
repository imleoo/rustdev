//! 在线更新：从本包所连中继读签名清单，下载、校验，再交给 [`install`] 安装。
//!
//! 清单用离线保存的 Ed25519 私钥签名，服务器上只放签好的文件；公钥在构建时写进客户端。
//! 协议见 docs/Auto-Update.md。

pub mod app;
pub mod install;

use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub version: String,
    /// 平台键（见 [`install::InstallKind::key`]，Android 是 `android-arm64`）→ 安装包
    pub artifacts: BTreeMap<String, Artifact>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artifact {
    pub file: String,
    pub size: u64,
    pub sha256: String,
}

/// 一个更新源：目录地址与验签公钥。
#[derive(Debug, Clone)]
pub struct Source {
    base: String,
    key: Vec<u8>,
}

/// 查到的新版本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Update {
    pub version: String,
    pub artifact: Artifact,
    url: String,
}

impl Source {
    /// 由构建时写入的中继地址和公钥得到更新源；缺任一项或中继不是 `wss://` 时返回 `None`。
    pub fn from_relay(server: &str, key_hex: &str) -> Option<Source> {
        let authority = server.strip_prefix("wss://")?.split('/').next()?;
        if authority.is_empty() {
            return None;
        }
        Source::new(&format!("https://{authority}/rustdev/update/"), key_hex)
    }

    fn new(base: &str, key_hex: &str) -> Option<Source> {
        let key = hex::decode(key_hex).ok().filter(|k| k.len() == 32)?;
        Some(Source {
            base: base.to_string(),
            key,
        })
    }

    /// 查 `platform` 有没有比 `current` 新的版本。同步阻塞。
    pub fn check(&self, platform: &str, current: &str) -> Result<Option<Update>> {
        let body = self.fetch_small(MANIFEST)?;
        let sig = self.fetch_small(SIGNATURE)?;
        let sig = hex::decode(String::from_utf8_lossy(&sig).trim()).context("签名不是十六进制")?;
        ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, &self.key)
            .verify(&body, &sig)
            .map_err(|_| anyhow::anyhow!("更新清单签名不对，已拒绝"))?;
        let manifest: Manifest = serde_json::from_slice(&body).context("更新清单无法解析")?;
        if !is_newer(&manifest.version, current)? {
            return Ok(None);
        }
        let Some(artifact) = manifest.artifacts.get(platform) else {
            return Ok(None);
        };
        ensure!(is_plain_name(&artifact.file), "安装包文件名不合法");
        Ok(Some(Update {
            url: format!("{}{}", self.base, artifact.file),
            version: manifest.version,
            artifact: artifact.clone(),
        }))
    }

    fn fetch_small(&self, name: &str) -> Result<Vec<u8>> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(15)))
            .build()
            .into();
        let mut resp = agent
            .get(format!("{}{name}", self.base))
            .call()
            .with_context(|| format!("读取 {name} 失败"))?;
        Ok(resp
            .body_mut()
            .with_config()
            .limit(MAX_MANIFEST)
            .read_to_vec()?)
    }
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
        let done = self.fetch_to(&part).and_then(|()| self.verify(&part));
        if let Err(e) = done {
            let _ = fs::remove_file(&part);
            return Err(e);
        }
        fs::rename(&part, &dest)?;
        Ok(dest)
    }

    fn fetch_to(&self, path: &Path) -> Result<()> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_recv_body(Some(Duration::from_secs(30 * 60)))
            .build()
            .into();
        let mut resp = agent.get(&self.url).call().context("下载安装包失败")?;
        // 多读一个字节就能发现超长内容，又不会被无限长的响应写满磁盘
        let mut body = resp.body_mut().as_reader().take(self.artifact.size + 1);
        std::io::copy(&mut body, &mut fs::File::create(path)?).context("下载中断")?;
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
        ensure!(size == self.artifact.size, "安装包大小不符");
        ensure!(
            hex::encode(hash.finalize()).eq_ignore_ascii_case(&self.artifact.sha256),
            "安装包 SHA-256 不符"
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
