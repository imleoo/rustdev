//! 手机端传图：存成宿主机临时目录里的文件，把路径交还给手机，由用户写进提示词。
//! 不依赖宿主机的图形剪贴板，也不写进任何项目目录（避免误提交）。

use anyhow::{Context, Result};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// 上传文件名的前缀；清理时只删带这个前缀的普通文件。
const PREFIX: &str = "img-";
/// 超过这个时间的上传文件在下一次上传时删除。
const KEEP: Duration = Duration::from_secs(7 * 24 * 3600);

fn upload_dir() -> PathBuf {
    // Unix 的临时目录可能是多用户共享的 /tmp：目录名带 uid，归属与权限由 prepare_dir 校验
    #[cfg(unix)]
    // SAFETY: geteuid 没有参数和失败情形
    let name = format!("rustdev-uploads-{}", unsafe { libc::geteuid() });
    #[cfg(not(unix))]
    let name = "rustdev-uploads".to_string();
    std::env::temp_dir().join(name)
}

/// 校验并保存一张图片，返回它在宿主机上的绝对路径。
pub fn save_image(data: &[u8]) -> Result<String> {
    save_in(&upload_dir(), data)
}

fn save_in(dir: &Path, data: &[u8]) -> Result<String> {
    // 只收能完整解码的 PNG / JPEG，大小上限与贴图一致
    crate::paste_image::decode(data)?;
    let ext = match image::guess_format(data).context("无法识别图片格式（支持 PNG / JPEG）")?
    {
        image::ImageFormat::Png => "png",
        image::ImageFormat::Jpeg => "jpg",
        _ => anyhow::bail!("无法识别图片格式（支持 PNG / JPEG）"),
    };
    #[cfg(unix)]
    crate::local::prepare_dir(dir)?;
    #[cfg(not(unix))]
    std::fs::create_dir_all(dir).with_context(|| format!("创建 {} 失败", dir.display()))?;
    prune(dir, SystemTime::now());

    let mut random = [0u8; 8];
    getrandom::fill(&mut random).map_err(|e| anyhow::anyhow!("生成文件名失败：{e}"))?;
    let path = dir.join(format!("{PREFIX}{:016x}.{ext}", u64::from_le_bytes(random)));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&path).context("创建图片文件失败")?;
    if let Err(e) = file.write_all(data) {
        let _ = std::fs::remove_file(&path);
        return Err(e).context("写入图片文件失败");
    }
    path.into_os_string()
        .into_string()
        .map_err(|_| anyhow::anyhow!("图片路径不是合法的 UTF-8"))
}

/// 删除过期的上传文件。清理失败不影响本次上传。
fn prune(dir: &Path, now: SystemTime) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let ours = entry.file_name().to_string_lossy().starts_with(PREFIX);
        // DirEntry::metadata 不跟随符号链接
        let Ok(meta) = entry.metadata() else { continue };
        let expired = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .is_some_and(|age| age > KEEP);
        if ours && meta.is_file() && expired {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png() -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(2, 1, image::Rgba([1, 2, 3, 4]));
        let mut out = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    /// 测试用的独立目录，结束时删掉。
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("rd-upload-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Scratch(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn saves_a_private_file_and_rejects_non_images() {
        let root = Scratch::new("save");
        let dir = root.0.join("up");
        let path = PathBuf::from(save_in(&dir, &png()).unwrap());
        assert_eq!(path.parent(), Some(dir.as_path()));
        assert_eq!(path.extension().unwrap(), "png");
        assert_eq!(std::fs::read(&path).unwrap(), png());
        assert_ne!(save_in(&dir, &png()).unwrap(), path.to_str().unwrap());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!((mode(&dir), mode(&path)), (0o700, 0o600));
        }
        assert!(save_in(&dir, b"#!/bin/sh\n").is_err());
        assert!(save_in(&dir, b"").is_err());
        assert!(save_in(&dir, &vec![0; crate::paste_image::MAX_IMAGE_BYTES + 1]).is_err());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
    }

    #[test]
    fn prune_removes_only_expired_uploads() {
        let root = Scratch::new("prune");
        let dir = root.0.as_path();
        for name in ["img-old.png", "keep.txt"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        prune(dir, SystemTime::now() + KEEP - Duration::from_secs(60));
        assert!(dir.join("img-old.png").exists());
        prune(dir, SystemTime::now() + KEEP + Duration::from_secs(60));
        assert!(!dir.join("img-old.png").exists());
        assert!(dir.join("keep.txt").exists(), "别人的文件不动");
    }
}
