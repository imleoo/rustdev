//! 手机端贴图：把图片放进宿主机剪贴板，再向会话发送 Ctrl+V。
//!
//! 图片本身不经过终端协议写进 PTY：AI CLI 自己支持粘贴剪贴板图片
//! （Claude Code 等的 Ctrl+V）。这里只负责在宿主机侧设置剪贴板并代按 Ctrl+V。
//! 剪贴板对象放在常驻线程里持有，X11 下进程退出才会丢剪贴板内容。

use anyhow::{anyhow, Context, Result};
use std::borrow::Cow;
use std::sync::{mpsc, Arc, Mutex, OnceLock};

use crate::session::Session;

/// 手机端会先压到 3 MB 以内；这里再挡一次，避免异常客户端塞进超大图片。
pub const MAX_IMAGE_BYTES: usize = 3 * 1024 * 1024;
/// Ctrl+V 的字节（终端按键，不是 bracketed paste）。
const CTRL_V: u8 = 0x16;

struct Job {
    data: Vec<u8>,
    reply: mpsc::Sender<Result<()>>,
}

fn worker() -> &'static Mutex<mpsc::Sender<Job>> {
    static WORKER: OnceLock<Mutex<mpsc::Sender<Job>>> = OnceLock::new();
    WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("rd-paste-image".into())
            .spawn(move || {
                // X11/Wayland 的剪贴板内容由持有者进程提供，必须一直留着这个对象。
                let mut clipboard: Option<arboard::Clipboard> = None;
                for job in rx {
                    let result = (|| -> Result<()> {
                        let image = decode(&job.data)?;
                        if clipboard.is_none() {
                            clipboard = Some(
                                arboard::Clipboard::new()
                                    .context("宿主机没有可用的剪贴板（需要图形界面）")?,
                            );
                        }
                        clipboard
                            .as_mut()
                            .expect("clipboard just created")
                            .set_image(image)
                            .context("写入宿主机剪贴板失败")?;
                        Ok(())
                    })();
                    if let Err(e) = &result {
                        tracing::warn!("paste image failed: {e:#}");
                    }
                    let _ = job.reply.send(result);
                }
            })
            .expect("spawn paste image worker");
        Mutex::new(tx)
    })
}

/// 解码手机发来的 PNG/JPEG，转成剪贴板需要的 RGBA。
pub(crate) fn decode(data: &[u8]) -> Result<arboard::ImageData<'static>> {
    if data.is_empty() {
        anyhow::bail!("没有图片数据");
    }
    if data.len() > MAX_IMAGE_BYTES {
        anyhow::bail!("图片太大（最多 3 MB）");
    }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(data))
        .with_guessed_format()
        .context("无法识别图片格式（支持 PNG / JPEG）")?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let img = reader.decode().context("无法解码图片（支持 PNG / JPEG）")?;
    let rgba = img.to_rgba8();
    let (width, height) = rgba.dimensions();
    Ok(arboard::ImageData {
        width: width as usize,
        height: height as usize,
        bytes: Cow::Owned(rgba.into_raw()),
    })
}

/// 把编码后的图片放进宿主机剪贴板，并向会话发送 Ctrl+V，让控制台自己完成粘贴图片。
pub async fn paste_image(session: Arc<Session>, data: &[u8]) -> Result<()> {
    if data.is_empty() {
        anyhow::bail!("没有图片数据");
    }
    if data.len() > MAX_IMAGE_BYTES {
        anyhow::bail!("图片太大（最多 3 MB）");
    }
    let data = data.to_vec();
    let result = tokio::task::spawn_blocking(move || -> Result<()> {
        let tx = worker().lock().unwrap_or_else(|e| e.into_inner());
        let (reply, rx) = mpsc::channel();
        tx.send(Job { data, reply })
            .map_err(|_| anyhow!("图片处理线程不可用"))?;
        drop(tx);
        rx.recv().map_err(|_| anyhow!("图片处理线程没有应答"))?
    })
    .await
    .map_err(|e| anyhow!("图片处理任务失败：{e}"))?;
    result?;
    session.write_input(&[CTRL_V]).context("发送粘贴按键失败")
}

#[cfg(test)]
mod tests {
    use super::*;
    use rd_core::proto::PASTE_IMAGE_PREFIX;

    #[test]
    fn png_decodes_to_rgba() {
        let img = image::RgbaImage::from_pixel(2, 1, image::Rgba([1, 2, 3, 4]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let got = decode(&png).unwrap();
        assert_eq!((got.width, got.height), (2, 1));
        assert_eq!(&got.bytes[..], &[1, 2, 3, 4, 1, 2, 3, 4]);
    }

    #[test]
    fn garbage_and_oversized_are_rejected() {
        assert!(decode(b"not an image").is_err());
        assert!(decode(&vec![0u8; MAX_IMAGE_BYTES + 1]).is_err());
    }

    #[test]
    fn prefix_matches_the_phone_side_constant() {
        // 与 apps/rd_app/lib/remote_terminal.dart 的 pasteImagePrefix 一字不差
        assert_eq!(PASTE_IMAGE_PREFIX, b"\x1b]5522;rd-paste-image\x07");
    }
}
