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

    if std::env::args().nth(1).as_deref() == Some("backup-keygen") {
        let output_dir = std::env::args()
            .nth(2)
            .map(PathBuf::from)
            .context("usage: server backup-keygen <output-dir>")?;
        return backup_keygen(&output_dir);
    }
    if std::env::args().nth(1).as_deref() == Some("keygen") {
        let output_dir = std::env::args()
            .nth(2)
            .map(PathBuf::from)
            .context("usage: server keygen <output-dir>")?;
        return keygen(&output_dir);
    }
    if std::env::args().nth(1).as_deref() == Some("restore") {
        let argv: Vec<String> = std::env::args().skip(1).collect();
        return server::restore::command(&argv).await;
    }

    let data_dir =
        PathBuf::from(std::env::var("EVOTE_DATA_DIR").unwrap_or_else(|_| "data".to_owned()));
    // Refuse to run on a damaged database or a tampered audit log. The error
    // names the failed check; the operator then uses the cold spare.
    let (store, report) = Store::open_checked(&data_dir)
        .await
        .with_context(|| format!("cannot start from the databases in {}", data_dir.display()))?;
    tracing::info!(entries = report.audit_entries, "start-up checks passed");

    match std::env::args().nth(1).as_deref() {
        None => {}
        Some("operator-init") => return operator_init(&store).await,
        Some(other) => {
            anyhow::bail!(
                "unknown command {other:?}; valid commands are operator-init, keygen, backup-keygen and restore"
            )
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

    let backup_dir = std::env::var_os("EVOTE_BACKUP_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let backup = backup_dir.map(|dir| server::controller::BackupConfig {
        dir,
        binary_hash: binary_hash.clone(),
    });
    let controller = SessionController::configured(store, Clocks::system(), backup, Some(report));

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

    drive(controller.clone());

    // The key stick's mount point. Only a path: no key is read until the
    // operator types the passphrase for a tally (M7 decision 3).
    let key_dir = std::env::var_os("EVOTE_KEY_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let tally = server::tally::TallyConfig {
        key_dir,
        binary_hash,
    };

    axum::serve(
        listener,
        server::app_with_tally(controller, tally)
            .into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await?;
    Ok(())
}

/// Runs the time-driven session work for as long as the server lives.
fn drive(controller: SessionController) {
    let ticker = controller.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_millis(250));
        loop {
            interval.tick().await;
            if let Err(error) = ticker.tick().await {
                tracing::warn!(%error, "session tick failed; retrying");
            }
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

/// The key passphrase, from `EVOTE_KEY_PASSPHRASE` when set (unattended runs)
/// or two matching terminal prompts otherwise.
fn key_passphrase() -> anyhow::Result<String> {
    if let Ok(passphrase) = std::env::var("EVOTE_KEY_PASSPHRASE")
        && !passphrase.is_empty()
    {
        anyhow::ensure!(
            passphrase.chars().count() >= 12,
            "passphrase must be at least 12 characters"
        );
        return Ok(passphrase);
    }
    let passphrase = rpassword::prompt_password("Key passphrase (at least 12 characters): ")?;
    anyhow::ensure!(
        passphrase.chars().count() >= 12,
        "passphrase must be at least 12 characters"
    );
    let confirm = rpassword::prompt_password("Repeat the passphrase: ")?;
    anyhow::ensure!(passphrase == confirm, "the two passphrases do not match");
    Ok(passphrase)
}

/// Offline command that generates the X25519 election key pair and Ed25519
/// signing key pair, encrypting private keys with a passphrase
/// (docs/software-plan.md section 9.1).
fn keygen(output_dir: &std::path::Path) -> anyhow::Result<()> {
    let passphrase = key_passphrase()?;

    let summary = server::keys::generate_and_write_keys(output_dir, &passphrase)?;
    println!("Keys written to {}", output_dir.display());
    println!(
        "  Election public key fingerprint: {}",
        summary.election_fingerprint
    );
    println!(
        "  Signing public key fingerprint:  {}",
        summary.signing_fingerprint
    );
    println!(
        "  Backup recipient fingerprint:    {}",
        summary.backup_fingerprint
    );
    Ok(())
}

/// Offline command that adds the `age` backup key pair to a key set that was
/// generated before backups existed (M7 decision 6). Use the same passphrase
/// as the other keys on the stick.
fn backup_keygen(output_dir: &std::path::Path) -> anyhow::Result<()> {
    let passphrase = key_passphrase()?;

    let fingerprint = server::keys::write_backup_key(output_dir, &passphrase)?;
    println!("Backup key written to {}", output_dir.display());
    println!("  Backup recipient fingerprint:    {fingerprint}");
    Ok(())
}
