use super::*;
use ring::signature::{Ed25519KeyPair, KeyPair};
use std::{
    io::{BufRead, Write},
    net::TcpListener,
};

fn keypair() -> Ed25519KeyPair {
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).unwrap();
    Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap()
}

/// 起一个只回固定内容的本地 HTTP 服务。
fn serve(files: Vec<(&'static str, Vec<u8>)>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 2 {
                line.clear();
            }
            let path = request
                .split(' ')
                .nth(1)
                .unwrap_or("/")
                .trim_start_matches('/');
            let (status, body) = match files.iter().find(|(name, _)| *name == path) {
                Some((_, body)) => ("200 OK", body.clone()),
                None => ("404 Not Found", vec![]),
            };
            let kind = if body.starts_with(b"<") {
                "text/html; charset=utf-8"
            } else {
                "application/octet-stream"
            };
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        }
    });
    base
}

fn published(version: &str, file: &str, listed: &[u8], served: &[u8]) -> (Source, String) {
    let manifest = Manifest {
        version: version.into(),
        relay: String::new(),
        artifacts: [(
            "test".to_string(),
            Artifact {
                file: file.into(),
                size: listed.len() as u64,
                sha256: hex::encode(Sha256::digest(listed)),
            },
        )]
        .into(),
    };
    let body = serde_json::to_vec(&manifest).unwrap();
    let key = keypair();
    let sig = hex::encode(key.sign(&body)).into_bytes();
    let base = serve(vec![
        (MANIFEST, body),
        (SIGNATURE, sig),
        ("app.zip", served.to_vec()),
    ]);
    let public = hex::encode(key.public_key());
    (Source::new(&base, &public).unwrap(), base)
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rd-update-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

#[test]
fn newer_version_is_downloaded_and_verified() {
    let (source, _) = published("1.2.0", "app.zip", b"new build", b"new build");
    let update = source.check("test", "1.1.9").unwrap().unwrap();
    assert_eq!(update.version, "1.2.0");
    let dir = scratch("ok");
    let path = update.download(&dir).unwrap();
    assert_eq!(fs::read(path).unwrap(), b"new build");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn same_or_older_version_is_not_offered() {
    let (source, _) = published("1.2.0", "app.zip", b"x", b"x");
    assert!(source.check("test", "1.2.0").unwrap().is_none());
    assert!(source.check("test", "1.10.0").unwrap().is_none());
    assert!(source.check("other-platform", "1.0.0").unwrap().is_none());
}

#[test]
fn relay_without_a_manifest_says_nothing_is_published() {
    let key = hex::encode(keypair().public_key());
    // 一种回 404，一种像单页应用那样对任何路径都回首页
    let page = [
        b"<!doctype html>".to_vec(),
        vec![b' '; MAX_MANIFEST as usize],
    ]
    .concat();
    for files in [vec![], vec![(MANIFEST, page)]] {
        let source = Source::new(&serve(files), &key).unwrap();
        let err = source.check("test", "1.0.0").unwrap_err();
        assert!(err.to_string().contains("还没有发布"), "{err}");
    }
}

/// 一个 GitHub Release 布局的备用源：清单在 latest/download，安装包按版本 tag 取。
fn github(key: &Ed25519KeyPair, version: &str, relay: &str, package: &[u8]) -> String {
    let manifest = Manifest {
        version: version.into(),
        relay: relay.into(),
        artifacts: [(
            "test".to_string(),
            Artifact {
                file: "app.zip".into(),
                size: package.len() as u64,
                sha256: hex::encode(Sha256::digest(package)),
            },
        )]
        .into(),
    };
    let body = serde_json::to_vec(&manifest).unwrap();
    let sig = hex::encode(key.sign(&body)).into_bytes();
    let tagged = format!("download/v{version}/app.zip").leak();
    serve(vec![
        ("latest/download/manifest.json", body),
        ("latest/download/manifest.json.sig", sig),
        (tagged, package.to_vec()),
    ])
}

/// 中继地址上只有 `files`，备用源是 `github`。
fn with_fallback(
    key: &Ed25519KeyPair,
    files: Vec<(&'static str, Vec<u8>)>,
    github: String,
) -> Source {
    let mut source = Source::new(&serve(files), &hex::encode(key.public_key())).unwrap();
    source.relay = "relay.example".into();
    source.github = Some(github);
    source
}

#[test]
fn github_is_used_when_the_relay_fails() {
    let key = keypair();
    let backup = github(&key, "2.0.0", "relay.example", b"from github");
    let source = with_fallback(&key, vec![], backup);
    let update = source.check("test", "1.0.0").unwrap().unwrap();
    let dir = scratch("fallback");
    assert_eq!(
        fs::read(update.download(&dir).unwrap()).unwrap(),
        b"from github"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn github_package_built_for_another_relay_is_not_offered() {
    let key = keypair();
    let backup = github(&key, "2.0.0", "other.example", b"x");
    let source = with_fallback(&key, vec![], backup);
    let err = source.check("test", "1.0.0").unwrap_err();
    assert!(err.to_string().contains("还没有发布"), "{err}");
}

#[test]
fn github_is_not_asked_when_the_relay_answers() {
    let key = keypair();
    let body = serde_json::to_vec(&Manifest {
        version: "1.0.0".into(),
        relay: "relay.example".into(),
        artifacts: Default::default(),
    })
    .unwrap();
    let sig = hex::encode(key.sign(&body)).into_bytes();
    let backup = github(&key, "2.0.0", "relay.example", b"x");
    let source = with_fallback(&key, vec![(MANIFEST, body), (SIGNATURE, sig)], backup);
    assert!(source.check("test", "1.0.0").unwrap().is_none());
}

#[test]
fn package_missing_on_the_relay_is_downloaded_from_github() {
    let key = keypair();
    let body = serde_json::to_vec(&Manifest {
        version: "2.0.0".into(),
        relay: "relay.example".into(),
        artifacts: [(
            "test".to_string(),
            Artifact {
                file: "app.zip".into(),
                size: 5,
                sha256: hex::encode(Sha256::digest(b"build")),
            },
        )]
        .into(),
    })
    .unwrap();
    let sig = hex::encode(key.sign(&body)).into_bytes();
    let backup = github(&key, "2.0.0", "relay.example", b"build");
    let source = with_fallback(&key, vec![(MANIFEST, body), (SIGNATURE, sig)], backup);
    let update = source.check("test", "1.0.0").unwrap().unwrap();
    let dir = scratch("mirror");
    assert_eq!(fs::read(update.download(&dir).unwrap()).unwrap(), b"build");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn manifest_signed_by_another_key_is_rejected() {
    let (_, base) = published("9.0.0", "app.zip", b"x", b"x");
    let other = hex::encode(keypair().public_key());
    let source = Source::new(&base, &other).unwrap();
    let err = source.check("test", "1.0.0").unwrap_err();
    assert!(err.to_string().contains("签名"), "{err}");
}

#[test]
fn tampered_or_oversized_download_leaves_no_file() {
    for served in [&b"evil bits"[..], b"new build plus more", b"new"] {
        let (source, _) = published("2.0.0", "app.zip", b"new build", served);
        let update = source.check("test", "1.0.0").unwrap().unwrap();
        let dir = scratch("bad");
        assert!(update.download(&dir).is_err());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn file_names_that_escape_the_cache_are_rejected() {
    for name in ["../app.zip", "a/b", "a\\b", ".hidden", ""] {
        let (source, _) = published("2.0.0", name, b"x", b"x");
        assert!(source.check("test", "1.0.0").is_err(), "{name}");
    }
}

#[test]
fn source_is_derived_from_the_relay_address() {
    let key = "11".repeat(32);
    let source = Source::from_relay("wss://relay.example:8443/rustdev/ws", &key).unwrap();
    assert_eq!(source.base, "https://relay.example:8443/rustdev/update/");
    assert!(Source::from_relay("ws://127.0.0.1:1/ws", &key).is_none());
    assert!(Source::from_relay("wss://relay.example/ws", "").is_none());
}
