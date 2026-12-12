use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use document_indexer::{
    app::{AppState, router},
    config::private_directory,
    mcp,
};
use fs2::FileExt;
use std::{fs::OpenOptions, net::SocketAddr, path::PathBuf};

#[derive(Parser)]
#[command(
    name = "document-indexer",
    version,
    about = "本地文档全文检索、语义检索与 RAG 对话"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// 启动后台服务与 Web 界面。
    Serve {
        #[arg(
            long,
            default_value = "127.0.0.1:9140",
            env = "DOCUMENT_INDEXER_LISTEN"
        )]
        listen: SocketAddr,
        #[arg(
            long,
            default_value = ".documentindexer",
            env = "DOCUMENT_INDEXER_DATA_DIR"
        )]
        data_dir: PathBuf,
        #[arg(long, env = "DOCUMENT_INDEXER_TOKEN", hide_env_values = true)]
        token: Option<String>,
        /// 额外允许的 Host，格式为 hostname:port。
        #[arg(long)]
        allowed_host: Vec<String>,
        /// 额外允许的浏览器来源，例如 http://localhost:5173。
        #[arg(long)]
        allowed_origin: Vec<String>,
        /// 启动后打开默认浏览器。
        #[arg(long)]
        open: bool,
    },
    /// 通过 stdio 向 MCP 客户端提供已运行服务的检索工具。
    Mcp {
        #[arg(
            long,
            default_value = "http://127.0.0.1:9140",
            env = "DOCUMENT_INDEXER_SERVER_URL"
        )]
        server_url: String,
        #[arg(long, env = "DOCUMENT_INDEXER_TOKEN", hide_env_values = true)]
        token: Option<String>,
    },
}

fn main() -> Result<()> {
    let mut data_lock = None;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(run(&mut data_lock));
    drop(runtime);
    drop(data_lock);
    result
}

async fn run(data_lock: &mut Option<std::fs::File>) -> Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "document_indexer=info".into()),
        )
        .init();
    let command = match Cli::parse().command {
        Some(command) => command,
        None => Command::Serve {
            listen: std::env::var("DOCUMENT_INDEXER_LISTEN")
                .unwrap_or_else(|_| "127.0.0.1:9140".into())
                .parse()
                .context("DOCUMENT_INDEXER_LISTEN 地址格式无效")?,
            data_dir: std::env::var_os("DOCUMENT_INDEXER_DATA_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| ".documentindexer".into()),
            token: std::env::var("DOCUMENT_INDEXER_TOKEN").ok(),
            allowed_host: vec![],
            allowed_origin: vec![],
            open: true,
        },
    };
    match command {
        Command::Mcp { server_url, token } => mcp::run_stdio(server_url, token).await,
        Command::Serve {
            listen,
            data_dir,
            token,
            mut allowed_host,
            mut allowed_origin,
            open,
        } => {
            if !listen.ip().is_loopback() {
                ensure!(
                    token.as_ref().is_some_and(|value| value.len() >= 24),
                    "对外提供服务时，请通过 DOCUMENT_INDEXER_TOKEN 设置至少 24 个字符的访问令牌"
                );
            }
            if let Some(token) = &token {
                ensure!(!token.is_empty(), "访问令牌不能为空");
            }
            let listener = tokio::net::TcpListener::bind(listen)
                .await
                .context("无法监听地址，请检查端口是否已被使用")?;
            let address = listener.local_addr()?;
            std::fs::create_dir_all(&data_dir)?;
            private_directory(&data_dir)?;
            let lock = OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(data_dir.join("documentindexer.lock"))?;
            lock.try_lock_exclusive().context(
                "该数据目录已由另一个 DocumentIndexer 服务使用；MCP 客户端请运行 mcp 子命令",
            )?;
            *data_lock = Some(lock);
            allowed_host.extend([
                format!("127.0.0.1:{}", address.port()),
                format!("localhost:{}", address.port()),
                format!("[::1]:{}", address.port()),
                address.to_string(),
            ]);
            allowed_host.sort();
            allowed_host.dedup();
            for host in &allowed_host {
                allowed_origin.push(format!("http://{host}"));
                allowed_origin.push(format!("https://{host}"));
            }
            allowed_origin.sort();
            allowed_origin.dedup();
            let state = AppState::open(&data_dir, token, allowed_host, allowed_origin)?;
            state.configure_cloud().await?;
            state.start_embedding_worker();
            state.start_layout_maintenance();
            let browser_ip = if address.ip().is_unspecified() {
                "127.0.0.1".to_string()
            } else if address.is_ipv6() {
                format!("[{}]", address.ip())
            } else {
                address.ip().to_string()
            };
            let url = format!("http://{browser_ip}:{}", address.port());
            tracing::info!("DocumentIndexer: {url}");
            if open {
                open_browser(&url);
            }
            let shutdown_state = state.clone();
            let result = axum::serve(listener, router(state.clone()))
                .with_graceful_shutdown(async move {
                    shutdown_signal().await;
                    shutdown_state.shutdown.cancel();
                })
                .await;
            state.shutdown.cancel();
            state.stop_cloud().await;
            result?;
            Ok(())
        }
    }
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        if let Ok(mut terminate) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = terminate.recv() => {} }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

fn open_browser(url: &str) {
    #[cfg(target_os = "windows")]
    let result = std::process::Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", url])
        .spawn();
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("open").arg(url).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let result = std::process::Command::new("xdg-open").arg(url).spawn();
    if let Err(error) = result {
        tracing::info!("请在浏览器中打开 {url}：{error}");
    }
}
