//! `rd-cli account …`：账号操作的命令行入口（登录、设备管理、宿主机设备码）。

use anyhow::{bail, Context, Result};
use rd_core::{
    account::{ctl_call, describe_error, CtlReply, CtlRequest, DeviceKind},
    link::Link,
    noise::Identity,
};
use std::{path::PathBuf, time::Duration};

pub const USAGE: &str = "  rd-cli account <命令> --server URL [--key FILE] [--pin HEX] [选项]
    send-code  --target 手机号或邮箱
    login      --target 手机号或邮箱 [--name 设备名] [--code 验证码]   （不给 --code 则从标准输入读取）
    whoami | devices | logout
    rename     --id 公钥十六进制前缀 --name 新名称
    remove     --id 公钥十六进制前缀
    enroll     [--name 设备名]          宿主机申请设备码并等待被认领
    claim      --code 设备码            已登录的手机认领宿主机";

const T: Duration = Duration::from_secs(20);

fn show(r: &CtlReply) -> Result<()> {
    match r {
        CtlReply::Error {
            code,
            retry_after_secs,
            ..
        } => bail!("{}", describe_error(*code, *retry_after_secs)),
        other => {
            println!("{other:#?}");
            Ok(())
        }
    }
}

pub async fn run(mut it: impl Iterator<Item = String>) -> Result<()> {
    let cmd = it.next().unwrap_or_default();
    let (mut server, mut key, mut pin) = (String::new(), PathBuf::from("cli.key"), None);
    let (mut target, mut code, mut name, mut id) = (None, None, "rd-cli".to_string(), None);
    while let Some(k) = it.next() {
        let mut val = || it.next().with_context(|| format!("{k} needs a value"));
        match k.as_str() {
            "--server" => server = val()?,
            "--key" => key = val()?.into(),
            "--pin" => pin = Some(hex::decode(val()?).context("--pin must be hex")?),
            "--target" => target = Some(val()?),
            "--code" => code = Some(val()?),
            "--name" => name = val()?,
            "--id" => id = Some(val()?.to_lowercase()),
            other => bail!("unknown argument {other}\n{USAGE}"),
        }
    }
    if server.is_empty() {
        bail!("--server is required\n{USAGE}");
    }
    let me = Identity::load_or_create(&key)?;
    let mut link = Link::connect(&server, &me, pin.as_deref()).await?;
    let need = |v: Option<String>, n: &str| v.with_context(|| format!("--{n} is required"));

    match cmd.as_str() {
        "send-code" => show(
            &ctl_call(
                &mut link,
                &CtlRequest::SendCode {
                    target: need(target, "target")?,
                },
                T,
            )
            .await?,
        )?,
        "login" => {
            let target = need(target, "target")?;
            let code = match code {
                Some(c) => c,
                None => {
                    let r = ctl_call(
                        &mut link,
                        &CtlRequest::SendCode {
                            target: target.clone(),
                        },
                        T,
                    )
                    .await?;
                    show(&r)?;
                    eprintln!("请输入收到的验证码：");
                    let mut line = String::new();
                    std::io::stdin().read_line(&mut line)?;
                    line.trim().to_string()
                }
            };
            show(
                &ctl_call(
                    &mut link,
                    &CtlRequest::Verify {
                        target,
                        code,
                        device_name: name,
                        kind: DeviceKind::Phone,
                    },
                    T,
                )
                .await?,
            )?
        }
        "whoami" => show(&ctl_call(&mut link, &CtlRequest::Whoami, T).await?)?,
        "devices" => match ctl_call(&mut link, &CtlRequest::ListDevices, T).await? {
            CtlReply::Devices(d) => {
                for v in d {
                    println!(
                        "{} {:<6} {:<8} {} {}  {}",
                        &hex::encode(&v.id)[..16],
                        format!("{:?}", v.kind),
                        if v.online { "在线" } else { "离线" },
                        v.fingerprint,
                        if v.is_self { "(本机)" } else { "" },
                        v.name
                    );
                }
            }
            other => show(&other)?,
        },
        "logout" => show(&ctl_call(&mut link, &CtlRequest::Logout, T).await?)?,
        "rename" | "remove" => {
            let prefix = need(id, "id")?;
            let CtlReply::Devices(d) = ctl_call(&mut link, &CtlRequest::ListDevices, T).await?
            else {
                bail!("无法列出设备（尚未登录？）")
            };
            let hits: Vec<_> = d
                .iter()
                .filter(|v| hex::encode(&v.id).starts_with(&prefix))
                .collect();
            let [one] = hits.as_slice() else {
                bail!("前缀 {prefix} 匹配到 {} 台设备，需要恰好 1 台", hits.len())
            };
            let req = if cmd == "rename" {
                CtlRequest::RenameDevice {
                    id: one.id.clone(),
                    name,
                }
            } else {
                CtlRequest::RemoveDevice { id: one.id.clone() }
            };
            show(&ctl_call(&mut link, &req, T).await?)?
        }
        "enroll" => {
            let r = ctl_call(&mut link, &CtlRequest::HostEnroll { name }, T).await?;
            let CtlReply::HostCode { code, ttl_secs } = &r else {
                return show(&r);
            };
            println!("设备码：{code}（{} 分钟内有效）\n请在已登录的 App 里选择“添加宿主机”并输入该码。等待认领……", ttl_secs / 60);
            let wait = Duration::from_secs(*ttl_secs as u64 + 5);
            let reply = tokio::time::timeout(wait, async {
                loop {
                    let f = link.rx.recv().await.context("link closed")?;
                    if f.ftype == rd_core::wire::FrameType::CtlReply {
                        return CtlReply::decode(&f.payload);
                    }
                }
            })
            .await
            .context("设备码已过期，没有被认领")??;
            match reply {
                CtlReply::HostEnrolled { account } => println!("已加入账号 {}", account.contact),
                other => show(&other)?,
            }
        }
        "claim" => show(
            &ctl_call(
                &mut link,
                &CtlRequest::ClaimHost {
                    code: need(code, "code")?,
                },
                T,
            )
            .await?,
        )?,
        _ => bail!("{USAGE}"),
    }
    Ok(())
}
