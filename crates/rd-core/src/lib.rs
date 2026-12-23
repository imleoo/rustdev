pub mod account;
pub mod client;
pub mod e2e;
pub mod link;
pub mod msg;
pub mod noise;
pub mod proto;
pub mod wire;

#[cfg(test)]
mod noise_tests {
    use crate::noise::*;

    fn pair(params: &str, known: bool) -> (Transport, Transport, Vec<u8>) {
        let a = Identity::generate().unwrap();
        let b = Identity::generate().unwrap();
        let mut init =
            Handshake::initiator(params, &a, known.then_some(b.public.as_slice())).unwrap();
        let mut resp = Handshake::responder(params, &b).unwrap();
        while !init.finished() || !resp.finished() {
            if init.my_turn() {
                let m = init.write(&[]).unwrap();
                resp.read(&m).unwrap();
            } else {
                let m = resp.write(&[]).unwrap();
                init.read(&m).unwrap();
            }
        }
        // 响应方必须得到发起方的真实公钥
        assert_eq!(resp.remote_static().unwrap(), a.public);
        (
            init.into_transport().unwrap(),
            resp.into_transport().unwrap(),
            a.public,
        )
    }

    #[test]
    fn xx_and_ik_handshake() {
        pair(XX, false);
        pair(IK, true);
    }

    #[test]
    fn large_payload_is_chunked_and_roundtrips() {
        let (mut a, mut b, _) = pair(IK, true);
        let data: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let chunks = a.seal(&data).unwrap();
        assert_eq!(chunks.len(), 4, "200000 / 65519 向上取整");
        assert!(chunks.iter().all(|c| c.len() <= MAX_NOISE_MSG));
        let out: Vec<u8> = chunks.iter().flat_map(|c| b.open(c).unwrap()).collect();
        assert_eq!(out, data);
    }

    #[test]
    fn tampered_or_reordered_ciphertext_is_rejected() {
        let (mut a, mut b, _) = pair(IK, true);
        let mut c = a.seal(b"hello").unwrap().remove(0);
        *c.last_mut().unwrap() ^= 1;
        assert!(b.open(&c).is_err());

        let (mut a, mut b, _) = pair(IK, true);
        let c1 = a.seal(b"one").unwrap().remove(0);
        let c2 = a.seal(b"two").unwrap().remove(0);
        assert!(b.open(&c2).is_err(), "乱序（先收第二条）必须失败");
        let _ = c1;
    }

    #[test]
    fn ik_with_wrong_host_key_fails() {
        let a = Identity::generate().unwrap();
        let host = Identity::generate().unwrap();
        let other = Identity::generate().unwrap();
        let mut init = Handshake::initiator(IK, &a, Some(&other.public)).unwrap();
        let mut resp = Handshake::responder(IK, &host).unwrap();
        let m1 = init.write(&[]).unwrap();
        assert!(resp.read(&m1).is_err());
    }

    #[test]
    fn key_file_roundtrip_and_permissions() {
        let dir = std::env::temp_dir().join(format!("rd-key-test-{}", std::process::id()));
        let path = dir.join("k");
        let a = Identity::load_or_create(&path).unwrap();
        let b = Identity::load_or_create(&path).unwrap();
        assert_eq!(a.public, b.public);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
