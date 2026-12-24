use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context;
use election_core::audit::sha256_hex;
use server::clock::Clocks;
use server::controller::SessionController;
use store::Store;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();

    let data_dir =
        PathBuf::from(std::env::var("EVOTE_DATA_DIR").unwrap_or_else(|_| "data".to_owned()));
    // Refuse to run on a damaged database or a tampered audit log. The error
    // names the failed check.
    let (store, report) = Store::open_checked(&data_dir)
        .await
        .with_context(|| format!("cannot start from the databases in {}", data_dir.display()))?;
    tracing::info!(entries = report.audit_entries, "start-up checks passed");

    match std::env::args().nth(1).as_deref() {
        None => {}
        Some("operator-init") => return operator_init(&store).await,
        Some(other) => {
            anyhow::bail!("unknown command {other:?}; the only command is operator-init")
        }
    }

    // A fresh install gets the common license levels; a list that already has
    // entries is left alone (docs/ui-revision-plan.md, decision 16).
    let seeded = store
        .seed_common_license_levels()
        .await
        .context("cannot load the common license levels")?;
    if seeded > 0 {
        tracing::info!(levels = seeded, "loaded the common license levels");
    }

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

    store
        .append_audit(
            "system",
            "startup_checks",
            &format!(
                "integrity_main=ok; foreign_keys_main=ok; integrity_ballots=ok; audit_chain=ok; audit_entries={}",
                report.audit_entries
            ),
        )
        .await
        .context("cannot record the start-up checks in the audit log")?;

    let controller = SessionController::configured(store, Clocks::system(), Some(report));

    // Recovery runs before the listener binds: a session that was running when
    // the process stopped is suspended, and nobody can reach it until then.
    let recovery = controller
        .recover()
        .await
        .context("cannot recover the running session")?;
    if let Some(session_id) = recovery.waiting_session {
        tracing::warn!(
            session_id,
            newly_suspended = recovery.newly_suspended,
            "a session is suspended; resume or void it from the operator console"
        );
    }

    // The venue serves on port 80; development defaults to an unprivileged local port.
    let addr = std::env::var("EVOTE_ADDR").unwrap_or_else(|_| "127.0.0.1:8080".to_owned());
    let _socket_addr: SocketAddr = addr
        .parse()
        .context("EVOTE_ADDR must be a socket address")?;
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .with_context(|| format!("cannot listen on {addr}"))?;
    tracing::info!(%addr, "listening");

    drive(controller.clone(), binary_hash.clone());

    let tally = server::tally::TallyConfig { binary_hash };

    // Operator sign-in over the API is for this machine unless switched on.
    let operator_lan = std::env::var("EVOTE_OPERATOR_LAN").is_ok_and(|v| v == "1");
    if operator_lan {
        tracing::warn!("the operator API accepts other machines on the network");
    }

    axum::serve(
        listener,
        server::app_for_server(controller, tally, operator_lan)
            .into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await?;
    Ok(())
}

/// Runs the time-driven session work for as long as the server lives.
fn drive(controller: SessionController, binary_hash: String) {
    let ticker = controller.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_millis(250));
        loop {
            interval.tick().await;
            if let Err(error) = ticker.tick().await {
                tracing::warn!(%error, "session tick failed; retrying");
            }
            ticker.count_closed(&binary_hash).await;
        }
    });
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(1));
        loop {
            interval.tick().await;
            if let Err(error) = controller.watchdog().await {
                tracing::warn!(%error, "clock watchdog failed");
            }
        }
    });
}

fn binary_hash() -> std::io::Result<String> {
    let bytes = std::fs::read(std::env::current_exe()?)?;
    Ok(sha256_hex(&bytes))
}

/// One-time offline command that creates the only operator account
/// (docs/software-plan.md section 2.1). Run it on the host before the first start.
/// `EVOTE_OPERATOR_USERNAME` and `EVOTE_OPERATOR_PASSWORD` skip the prompts for
/// unattended runs; they are for invented test credentials, never real ones.
async fn operator_init(store: &Store) -> anyhow::Result<()> {
    use std::io::Write;

    let username = match std::env::var("EVOTE_OPERATOR_USERNAME") {
        Ok(username) if !username.trim().is_empty() => username,
        _ => {
            print!("Operator username: ");
            std::io::stdout().flush()?;
            let mut username = String::new();
            std::io::stdin().read_line(&mut username)?;
            username
        }
    };
    let password = match std::env::var("EVOTE_OPERATOR_PASSWORD") {
        Ok(password) if !password.is_empty() => password,
        _ => {
            let password = rpassword::prompt_password(format!(
                "Password (at least {} characters): ",
                server::operator::MIN_PASSWORD_CHARS
            ))?;
            let repeat = rpassword::prompt_password("Repeat the password: ")?;
            anyhow::ensure!(password == repeat, "the passwords do not match");
            password
        }
    };

    let operator = server::operator::NewOperator::generate(&username, &password)?;
    match store
        .create_operator(&operator.username, &operator.password_hash)
        .await
    {
        Ok(_) => println!("Operator \"{}\" created.", operator.username),
        Err(store::StoreError::OperatorExists) => {
            // Re-running init overwrites the credentials; useful for the
            // throwaway manual-test instance, audited as operator_reset.
            store
                .reset_operator(&operator.username, &operator.password_hash)
                .await
                .context("cannot reset the operator account")?;
            println!("Operator \"{}\" credentials reset.", operator.username);
        }
        Err(error) => return Err(error).context("cannot create the operator account"),
    }
    Ok(())
}
