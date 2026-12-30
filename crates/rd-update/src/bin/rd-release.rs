//! 发版工具：生成签名密钥、把一个目录里的安装包写成签名清单。只在发版机器上用。

use anyhow::{bail, ensure, Context, Result};
use rd_update::{Artifact, Manifest, MANIFEST, SIGNATURE};
use ring::signature::{Ed25519KeyPair, KeyPair};
use sha2::{Digest, Sha256};
use std::{fs, io::Write, path::Path};

const USAGE: &str = "usage:
  rd-release keygen <私钥文件>
  rd-release manifest <版本号> <安装包目录> <私钥文件> <中继域名>";

fn load(path: &str) -> Result<Ed25519KeyPair> {
    let text = fs::read_to_string(path).with_context(|| format!("读不到私钥 {path}"))?;
    Ed25519KeyPair::from_pkcs8(&hex::decode(text.trim())?)
        .map_err(|e| anyhow::anyhow!("私钥无效：{e}"))
}

fn keygen(path: &str) -> Result<()> {
    if let Some(dir) = Path::new(path).parent() {
        fs::create_dir_all(dir)?;
    }
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
        .map_err(|_| anyhow::anyhow!("生成密钥失败"))?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options
        .open(path)
        .with_context(|| format!("无法新建 {path}（已存在则不覆盖）"))?;
    file.write_all(hex::encode(pkcs8.as_ref()).as_bytes())?;
    println!("{}", hex::encode(load(path)?.public_key()));
    Ok(())
}

fn manifest(version: &str, dir: &str, key: &str, relay: &str) -> Result<()> {
    let key = load(key)?;
    let dir = Path::new(dir);
    let names = [
        ("android-arm64", format!("RustDev-Android-{version}.apk")),
        ("macos-arm64", "RustDev-Host-macos-arm64.zip".into()),
        ("windows-x86_64-setup", "RustDev-Host-setup.exe".into()),
        ("windows-x86_64-zip", "rd-host-windows-x86_64.zip".into()),
        (
            "linux-x86_64-deb",
            format!("rustdev-host_{version}-1_amd64.deb"),
        ),
        (
            "linux-x86_64-tar",
            "RustDev-Host-linux-x86_64.tar.gz".into(),
        ),
        (
            "linux-arm64-deb",
            format!("rustdev-host_{version}-1_arm64.deb"),
        ),
        (
            "linux-arm64-tar",
            "RustDev-Host-linux-aarch64.tar.gz".into(),
        ),
    ];
    let mut artifacts = std::collections::BTreeMap::new();
    for (platform, file) in names {
        let Ok(bytes) = fs::read(dir.join(&file)) else {
            eprintln!("跳过 {platform}：没有 {file}");
            continue;
        };
        artifacts.insert(
            platform.to_string(),
            Artifact {
                size: bytes.len() as u64,
                sha256: hex::encode(Sha256::digest(&bytes)),
                file,
            },
        );
    }
    ensure!(!artifacts.is_empty(), "目录里没有任何安装包");
    let body = serde_json::to_vec_pretty(&Manifest {
        version: version.into(),
        relay: relay.into(),
        artifacts,
    })?;
    fs::write(dir.join(MANIFEST), &body)?;
    fs::write(dir.join(SIGNATURE), hex::encode(key.sign(&body)))?;
    println!("已写入 {} 与签名", dir.join(MANIFEST).display());
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["keygen", path] => keygen(path),
        ["manifest", version, dir, key, relay] => manifest(version, dir, key, relay),
        _ => bail!("{USAGE}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_lists_the_linux_arm64_packages() {
        let dir = std::env::temp_dir().join(format!("rd-release-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("rustdev-host_9.9.9-1_arm64.deb"), "deb").unwrap();
        fs::write(dir.join("RustDev-Host-linux-aarch64.tar.gz"), "tar").unwrap();
        let (path, key) = (dir.to_str().unwrap(), dir.join("key"));
        let key = key.to_str().unwrap();
        keygen(key).unwrap();
        manifest("9.9.9", path, key, "relay.example").unwrap();
        let written: Manifest =
            serde_json::from_slice(&fs::read(dir.join(MANIFEST)).unwrap()).unwrap();
        assert_eq!(
            written.artifacts.keys().collect::<Vec<_>>(),
            ["linux-arm64-deb", "linux-arm64-tar"]
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
