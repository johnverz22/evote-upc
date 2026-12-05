use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::Context;
use election_core::audit::sha256_hex;
use store::Store;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();

    let data_dir =
        PathBuf::from(std::env::var("EVOTE_DATA_DIR").unwrap_or_else(|_| "data".to_owned()));
    let store = Store::open(&data_dir)
        .await
        .with_context(|| format!("cannot open the databases in {}", data_dir.display()))?;

    // Refuse to run on a tampered audit log.
    let verified = store
        .verify_audit_chain()
        .await
        .context("the audit log failed verification")?;
    tracing::info!(entries = verified, "audit chain verified");

    // The app prints its binary hash at start and records it in the audit log
    // (docs/software-plan.md sections 8 and 11.3).
    let binary_hash = binary_hash().context("cannot hash the running binary")?;
    tracing::info!(%binary_hash, "binary hash");
    store
        .append_audit(
            "system",
            "app_start",
            &format!("binary_sha256={binary_hash}"),
        )
        .await
        .context("cannot record the start in the audit log")?;

    // The venue serves on port 80; development defaults to an unprivileged local port.
    let addr = std::env::var("EVOTE_ADDR").unwrap_or_else(|_| "127.0.0.1:8080".to_owned());
    let socket_addr: SocketAddr = addr
        .parse()
        .context("EVOTE_ADDR must be a socket address")?;
    anyhow::ensure!(
        socket_addr.ip().is_loopback(),
        "M2 operator routes are localhost-only; set EVOTE_ADDR to a loopback address"
    );
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .with_context(|| format!("cannot listen on {addr}"))?;
    tracing::info!(%addr, "listening");

    axum::serve(listener, server::app_with_store(store))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}

fn binary_hash() -> std::io::Result<String> {
    let bytes = std::fs::read(std::env::current_exe()?)?;
    Ok(sha256_hex(&bytes))
}
