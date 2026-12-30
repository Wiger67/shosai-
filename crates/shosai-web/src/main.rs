//! 書齋網站版：把書庫放到自己的伺服器上，用瀏覽器閱讀（唯讀）。

mod library;
mod progress;
mod server;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

const HELP: &str = "\
書齋網站版

用法：shosai-web <書庫資料夾> [選項]

選項：
  --listen <位址:埠>    預設 127.0.0.1:8787（只有這台電腦連得到，再交給 Tailscale）
  --data <資料夾>       閱讀進度存在哪裡，預設 ~/.shosai-web
  --host-name <網域>    用自己的網域連進來時要加（可以重複）
  --no-password         監聽 127.0.0.1 以外的位址時，明確表示不需要密碼

密碼用環境變數 SHOSAI_WEB_PASSWORD 設定，登入帳號是 shosai。
";

struct Args {
    library: PathBuf,
    listen: SocketAddr,
    data: PathBuf,
    hosts: Vec<String>,
    no_password: bool,
}

fn parse(mut args: impl Iterator<Item = std::ffi::OsString>) -> Result<Option<Args>, String> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from);
    let mut library = None;
    let mut listen = SocketAddr::from(([127, 0, 0, 1], 8787));
    let mut data = home.map(|h| h.join(".shosai-web"));
    let (mut hosts, mut no_password) = (Vec::new(), false);
    while let Some(a) = args.next() {
        let name = a.to_string_lossy().into_owned();
        let mut value = || args.next().ok_or(format!("{name} 後面少了值"));
        match name.as_str() {
            "-h" | "--help" => return Ok(None),
            "--listen" => {
                listen = value()?.to_string_lossy().parse().map_err(|_| "--listen 要寫成 127.0.0.1:8787 的形式")?
            }
            "--data" => data = Some(value()?.into()),
            "--host-name" => hosts.push(value()?.to_string_lossy().into_owned()),
            "--no-password" => no_password = true,
            s if s.starts_with("--") => return Err(format!("不認得的選項：{s}")),
            _ if library.is_none() => library = Some(PathBuf::from(a)),
            _ => return Err("只能指定一個書庫資料夾".into()),
        }
    }
    let library = library.ok_or("請指定書庫資料夾")?;
    let data = data.ok_or("找不到家目錄，請用 --data 指定進度存在哪裡")?;
    Ok(Some(Args { library, listen, data, hosts, no_password }))
}

async fn run(args: Args) -> Result<(), String> {
    let password = std::env::var("SHOSAI_WEB_PASSWORD").ok().filter(|p| !p.is_empty());
    if !args.listen.ip().is_loopback() && password.is_none() && !args.no_password {
        return Err("監聽 127.0.0.1 以外的位址時，同一個網路上的人都連得到：\
                    請設定 SHOSAI_WEB_PASSWORD，或加上 --no-password 表示不需要"
            .into());
    }
    let store =
        library::Store::new(&args.library).map_err(|e| format!("打不開書庫 {}：{e}", args.library.display()))?;
    let progress =
        progress::Progress::open(&args.data).map_err(|e| format!("無法讀寫閱讀進度 {}：{e}", args.data.display()))?;
    let app = server::App { store, progress, password, hosts: args.hosts };
    let listener =
        tokio::net::TcpListener::bind(args.listen).await.map_err(|e| format!("無法監聽 {}：{e}", args.listen))?;
    println!("書齋網站：http://{}\n書庫：{}（唯讀）", args.listen, args.library.display());
    axum::serve(listener, server::router(Arc::new(app)))
        .with_graceful_shutdown(shutdown())
        .await
        .map_err(|e| e.to_string())
}

/// Ctrl+C，或 `docker stop` 送來的 SIGTERM。
async fn shutdown() {
    let ctrl_c = async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! { _ = ctrl_c => {}, _ = term.recv() => {} }
            return;
        }
    }
    ctrl_c.await;
}

#[tokio::main]
async fn main() -> ExitCode {
    let result = match parse(std::env::args_os().skip(1)) {
        Ok(Some(args)) => run(args).await,
        Ok(None) => {
            print!("{HELP}");
            Ok(())
        }
        Err(e) => Err(format!("{e}\n\n{HELP}")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
