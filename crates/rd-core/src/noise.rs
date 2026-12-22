//! Noise 封装。密码学全部由 `snow` 完成，这里只做类型与分片。

use anyhow::{anyhow, Context, Result};
use std::path::Path;

/// 设备 <-> server 认证，以及双方互不认识时使用。
pub const XX: &str = "Noise_XX_25519_ChaChaPoly_BLAKE2s";
/// 已知对端静态公钥（二维码带入）时使用：App 在第一条消息里就发出自己的身份。
pub const IK: &str = "Noise_IK_25519_ChaChaPoly_BLAKE2s";

pub const MAX_NOISE_MSG: usize = 65535;
pub const TAG_LEN: usize = 16;
pub const MAX_PLAINTEXT: usize = MAX_NOISE_MSG - TAG_LEN;

/// 设备长期身份：X25519 密钥对。
pub struct Identity {
    private: Vec<u8>,
    pub public: Vec<u8>,
}

impl Identity {
    pub fn generate() -> Result<Self> {
        let kp = snow::Builder::new(XX.parse()?).generate_keypair()?;
        Ok(Self {
            private: kp.private,
            public: kp.public,
        })
    }

    /// 从文件读取密钥（两行 hex：私钥、公钥），不存在则生成并以 0600 写入。
    pub fn load_or_create(path: &Path) -> Result<Self> {
        if path.exists() {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("read {}", path.display()))?;
            Self::from_hex(&text).context("device key file is invalid")
        } else {
            let id = Self::generate()?;
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            write_private(path, id.to_text().as_bytes())?;
            Ok(id)
        }
    }

    /// 两行 hex（私钥、公钥），与密钥文件、[`Identity::from_hex`] 的格式一致。
    pub fn to_text(&self) -> String {
        format!("{}\n{}\n", hex::encode(&self.private), self.public_hex())
    }

    /// 从 hex 字符串（两行：私钥、公钥）加载密钥。
    pub fn from_hex(text: &str) -> Result<Self> {
        let mut lines = text.lines();
        let private = hex::decode(lines.next().unwrap_or("").trim())
            .context("private key is not valid hex")?;
        let public = hex::decode(lines.next().unwrap_or("").trim())
            .context("public key is not valid hex")?;
        if private.len() != 32 || public.len() != 32 {
            return Err(anyhow!("device key must hold two 32-byte hex lines"));
        }
        Ok(Self { private, public })
    }

    pub fn private(&self) -> &[u8] {
        &self.private
    }

    pub fn public_hex(&self) -> String {
        hex::encode(&self.public)
    }
}

#[cfg(unix)]
pub fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(data)?;
    Ok(())
}

#[cfg(not(unix))]
pub fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    std::fs::write(path, data)?;
    Ok(())
}

pub struct Handshake {
    st: snow::HandshakeState,
}

impl Handshake {
    pub fn initiator(params: &str, id: &Identity, remote_static: Option<&[u8]>) -> Result<Self> {
        let mut b = snow::Builder::new(params.parse()?).local_private_key(id.private())?;
        if let Some(r) = remote_static {
            b = b.remote_public_key(r)?;
        }
        Ok(Self {
            st: b.build_initiator()?,
        })
    }

    pub fn responder(params: &str, id: &Identity) -> Result<Self> {
        let b = snow::Builder::new(params.parse()?).local_private_key(id.private())?;
        Ok(Self {
            st: b.build_responder()?,
        })
    }

    pub fn my_turn(&self) -> bool {
        self.st.is_my_turn()
    }

    pub fn finished(&self) -> bool {
        self.st.is_handshake_finished()
    }

    pub fn write(&mut self, payload: &[u8]) -> Result<Vec<u8>> {
        let mut buf = vec![0u8; MAX_NOISE_MSG];
        let n = self.st.write_message(payload, &mut buf)?;
        buf.truncate(n);
        Ok(buf)
    }

    pub fn read(&mut self, msg: &[u8]) -> Result<Vec<u8>> {
        let mut buf = vec![0u8; MAX_NOISE_MSG];
        let n = self.st.read_message(msg, &mut buf)?;
        buf.truncate(n);
        Ok(buf)
    }

    pub fn remote_static(&self) -> Option<Vec<u8>> {
        self.st.get_remote_static().map(|s| s.to_vec())
    }

    pub fn into_transport(self) -> Result<Transport> {
        Ok(Transport {
            st: self.st.into_transport_mode()?,
        })
    }
}

pub struct Transport {
    st: snow::TransportState,
}

impl Transport {
    /// 加密并按 Noise 单消息上限分片。空输入返回空列表。
    pub fn seal(&mut self, plaintext: &[u8]) -> Result<Vec<Vec<u8>>> {
        plaintext
            .chunks(MAX_PLAINTEXT)
            .map(|c| {
                let mut buf = vec![0u8; c.len() + TAG_LEN];
                let n = self.st.write_message(c, &mut buf)?;
                buf.truncate(n);
                Ok(buf)
            })
            .collect()
    }

    pub fn open(&mut self, ciphertext: &[u8]) -> Result<Vec<u8>> {
        let mut buf = vec![0u8; ciphertext.len()];
        let n = self.st.read_message(ciphertext, &mut buf)?;
        buf.truncate(n);
        Ok(buf)
    }
}
