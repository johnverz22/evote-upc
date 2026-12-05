//! The single writer task. Handlers send typed commands and await a reply; they
//! never hold a write connection or open a transaction themselves.

use election_core::audit::{self, AuditRecord, GENESIS_HASH};
use roll::{ReferenceData, Voter, normalize_license, validate_voter};
use sqlx::{Connection, SqliteConnection};
use tokio::sync::{mpsc, oneshot};

use crate::{ElectionScope, StoreError, StoredVoter};

const QUEUE_CAPACITY: usize = 256;

enum Command {
    CreateElection {
        name: String,
        date: String,
        scope: ElectionScope,
        reply: oneshot::Sender<Result<i64, StoreError>>,
    },
    StartRegistration {
        election_id: i64,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    CreateOperator {
        username: String,
        password_hash: String,
        totp_secret: Vec<u8>,
        reply: oneshot::Sender<Result<i64, StoreError>>,
    },
    AppendAudit {
        actor: String,
        action: String,
        detail: String,
        reply: oneshot::Sender<Result<AuditRecord, StoreError>>,
    },
    CommitRoll {
        election_id: i64,
        rows: Vec<Voter>,
        update_matches: bool,
        confirm_new_references: bool,
        reply: oneshot::Sender<Result<(usize, usize), StoreError>>,
    },
    FreezeRoll {
        election_id: i64,
        reply: oneshot::Sender<Result<String, StoreError>>,
    },
    RemoveLicenseLevel {
        name: String,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    CreateDistrict {
        name: String,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    CreateSection {
        district: String,
        name: String,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    CreateLicenseLevel {
        name: String,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    RenameDistrict {
        old_name: String,
        new_name: String,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    RenameSection {
        district: String,
        old_name: String,
        new_name: String,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    RenameLicenseLevel {
        old_name: String,
        new_name: String,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    ReorderLicenseLevels {
        names: Vec<String>,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
}

#[derive(Clone)]
pub(crate) struct WriterHandle {
    tx: mpsc::Sender<Command>,
}

impl WriterHandle {
    /// Starts the writer task, which owns `conn` until every handle is dropped.
    pub(crate) fn spawn(conn: SqliteConnection) -> Self {
        let (tx, rx) = mpsc::channel(QUEUE_CAPACITY);
        tokio::spawn(run(conn, rx));
        Self { tx }
    }

    pub(crate) async fn append_audit(
        &self,
        actor: &str,
        action: &str,
        detail: &str,
    ) -> Result<AuditRecord, StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::AppendAudit {
                actor: actor.to_owned(),
                action: action.to_owned(),
                detail: detail.to_owned(),
                reply,
            })
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => StoreError::Busy,
                mpsc::error::TrySendError::Closed(_) => StoreError::WriterStopped,
            })?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }

    pub(crate) async fn create_election(
        &self,
        name: &str,
        date: &str,
        scope: ElectionScope,
    ) -> Result<i64, StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::CreateElection {
                name: name.to_owned(),
                date: date.to_owned(),
                scope,
                reply,
            })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }

    pub(crate) async fn start_registration(&self, election_id: i64) -> Result<(), StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::StartRegistration { election_id, reply })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }

    pub(crate) async fn create_operator(
        &self,
        username: &str,
        password_hash: &str,
        totp_secret: &[u8],
    ) -> Result<i64, StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::CreateOperator {
                username: username.to_owned(),
                password_hash: password_hash.to_owned(),
                totp_secret: totp_secret.to_vec(),
                reply,
            })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }

    pub(crate) async fn commit_roll(
        &self,
        election_id: i64,
        rows: Vec<Voter>,
        update_matches: bool,
        confirm_new_references: bool,
    ) -> Result<(usize, usize), StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::CommitRoll {
                election_id,
                rows,
                update_matches,
                confirm_new_references,
                reply,
            })
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => StoreError::Busy,
                mpsc::error::TrySendError::Closed(_) => StoreError::WriterStopped,
            })?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }

    pub(crate) async fn freeze_roll(&self, election_id: i64) -> Result<String, StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::FreezeRoll { election_id, reply })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }

    pub(crate) async fn remove_license_level(&self, name: &str) -> Result<(), StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::RemoveLicenseLevel {
                name: name.to_owned(),
                reply,
            })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }

    pub(crate) async fn create_district(&self, name: &str) -> Result<(), StoreError> {
        self.reference_command(|reply| Command::CreateDistrict {
            name: name.to_owned(),
            reply,
        })
        .await
    }
    pub(crate) async fn create_section(
        &self,
        district: &str,
        name: &str,
    ) -> Result<(), StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::CreateSection {
                district: district.to_owned(),
                name: name.to_owned(),
                reply,
            })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }
    pub(crate) async fn create_license_level(&self, name: &str) -> Result<(), StoreError> {
        self.reference_command(|reply| Command::CreateLicenseLevel {
            name: name.to_owned(),
            reply,
        })
        .await
    }
    pub(crate) async fn rename_district(
        &self,
        old_name: &str,
        new_name: &str,
    ) -> Result<(), StoreError> {
        self.reference_command(|reply| Command::RenameDistrict {
            old_name: old_name.to_owned(),
            new_name: new_name.to_owned(),
            reply,
        })
        .await
    }
    pub(crate) async fn rename_section(
        &self,
        district: &str,
        old_name: &str,
        new_name: &str,
    ) -> Result<(), StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::RenameSection {
                district: district.to_owned(),
                old_name: old_name.to_owned(),
                new_name: new_name.to_owned(),
                reply,
            })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }
    pub(crate) async fn rename_license_level(
        &self,
        old_name: &str,
        new_name: &str,
    ) -> Result<(), StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::RenameLicenseLevel {
                old_name: old_name.to_owned(),
                new_name: new_name.to_owned(),
                reply,
            })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }
    pub(crate) async fn reorder_license_levels(
        &self,
        names: Vec<String>,
    ) -> Result<(), StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::ReorderLicenseLevels { names, reply })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }
    async fn reference_command(
        &self,
        command: impl FnOnce(oneshot::Sender<Result<(), StoreError>>) -> Command,
    ) -> Result<(), StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx.try_send(command(reply)).map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }
}

fn map_send_error(error: mpsc::error::TrySendError<Command>) -> StoreError {
    match error {
        mpsc::error::TrySendError::Full(_) => StoreError::Busy,
        mpsc::error::TrySendError::Closed(_) => StoreError::WriterStopped,
    }
}

async fn run(mut conn: SqliteConnection, mut rx: mpsc::Receiver<Command>) {
    while let Some(command) = rx.recv().await {
        match command {
            Command::CreateElection {
                name,
                date,
                scope,
                reply,
            } => {
                let result = create_election(&mut conn, &name, &date, scope).await;
                let _ = reply.send(result);
            }
            Command::StartRegistration { election_id, reply } => {
                let result = start_registration(&mut conn, election_id).await;
                let _ = reply.send(result);
            }
            Command::CreateOperator {
                username,
                password_hash,
                totp_secret,
                reply,
            } => {
                let result =
                    create_operator(&mut conn, &username, &password_hash, &totp_secret).await;
                let _ = reply.send(result);
            }
            Command::AppendAudit {
                actor,
                action,
                detail,
                reply,
            } => {
                let result = append_audit(&mut conn, &actor, &action, &detail).await;
                // The caller may have gone away; the write has already happened.
                let _ = reply.send(result);
            }
            Command::CommitRoll {
                election_id,
                rows,
                update_matches,
                confirm_new_references,
                reply,
            } => {
                let result = commit_roll(
                    &mut conn,
                    election_id,
                    &rows,
                    update_matches,
                    confirm_new_references,
                )
                .await;
                let _ = reply.send(result);
            }
            Command::FreezeRoll { election_id, reply } => {
                let result = freeze_roll(&mut conn, election_id).await;
                let _ = reply.send(result);
            }
            Command::RemoveLicenseLevel { name, reply } => {
                let result = remove_license_level(&mut conn, &name).await;
                let _ = reply.send(result);
            }
            Command::CreateDistrict { name, reply } => {
                let result = create_reference(&mut conn, "districts", &name).await;
                let _ = reply.send(result);
            }
            Command::CreateSection {
                district,
                name,
                reply,
            } => {
                let result = create_section(&mut conn, &district, &name).await;
                let _ = reply.send(result);
            }
            Command::CreateLicenseLevel { name, reply } => {
                let result = create_license_level(&mut conn, &name).await;
                let _ = reply.send(result);
            }
            Command::RenameDistrict {
                old_name,
                new_name,
                reply,
            } => {
                let result = rename_name(&mut conn, "districts", &old_name, &new_name).await;
                let _ = reply.send(result);
            }
            Command::RenameSection {
                district,
                old_name,
                new_name,
                reply,
            } => {
                let result = rename_section(&mut conn, &district, &old_name, &new_name).await;
                let _ = reply.send(result);
            }
            Command::RenameLicenseLevel {
                old_name,
                new_name,
                reply,
            } => {
                let result = rename_name(&mut conn, "license_levels", &old_name, &new_name).await;
                let _ = reply.send(result);
            }
            Command::ReorderLicenseLevels { names, reply } => {
                let result = reorder_license_levels(&mut conn, &names).await;
                let _ = reply.send(result);
            }
        }
    }
}

async fn rename_name(
    conn: &mut SqliteConnection,
    table: &str,
    old: &str,
    new: &str,
) -> Result<(), StoreError> {
    if new.trim().is_empty() {
        return Err(StoreError::InvalidReference("name is required".into()));
    }
    let (matches,): (i64,) = match table {
        "districts" => sqlx::query_as("SELECT count(*) FROM districts WHERE name=? COLLATE NOCASE AND name<>? COLLATE NOCASE").bind(new.trim()).bind(old.trim()).fetch_one(&mut *conn).await?,
        "license_levels" => sqlx::query_as("SELECT count(*) FROM license_levels WHERE name=? COLLATE NOCASE AND name<>? COLLATE NOCASE").bind(new.trim()).bind(old.trim()).fetch_one(&mut *conn).await?,
        _ => unreachable!(),
    };
    if matches > 0 {
        return Err(StoreError::InvalidReference("name already exists".into()));
    }
    let query = match table {
        "districts" => "UPDATE districts SET name=? WHERE name=? COLLATE NOCASE",
        "license_levels" => "UPDATE license_levels SET name=? WHERE name=? COLLATE NOCASE",
        _ => unreachable!(),
    };
    let result = sqlx::query(query)
        .bind(new.trim())
        .bind(old.trim())
        .execute(&mut *conn)
        .await
        .map_err(map_unique)?;
    if result.rows_affected() == 0 {
        return Err(StoreError::InvalidReference("entry does not exist".into()));
    }
    Ok(())
}

async fn rename_section(
    conn: &mut SqliteConnection,
    district: &str,
    old: &str,
    new: &str,
) -> Result<(), StoreError> {
    if new.trim().is_empty() {
        return Err(StoreError::InvalidReference("name is required".into()));
    }
    let (matches,): (i64,) = sqlx::query_as("SELECT count(*) FROM sections WHERE district_id=(SELECT id FROM districts WHERE name=? COLLATE NOCASE) AND name=? COLLATE NOCASE AND name<>? COLLATE NOCASE")
        .bind(district.trim()).bind(new.trim()).bind(old.trim()).fetch_one(&mut *conn).await?;
    if matches > 0 {
        return Err(StoreError::InvalidReference(
            "section already exists in that district".into(),
        ));
    }
    let result = sqlx::query("UPDATE sections SET name=? WHERE district_id=(SELECT id FROM districts WHERE name=? COLLATE NOCASE) AND name=? COLLATE NOCASE")
        .bind(new.trim()).bind(district.trim()).bind(old.trim()).execute(&mut *conn).await.map_err(map_unique)?;
    if result.rows_affected() == 0 {
        return Err(StoreError::InvalidReference(
            "section does not exist".into(),
        ));
    }
    Ok(())
}

fn map_unique(error: sqlx::Error) -> StoreError {
    if error.to_string().contains("UNIQUE") {
        StoreError::InvalidReference("name already exists".into())
    } else {
        StoreError::Database(error)
    }
}

async fn reorder_license_levels(
    conn: &mut SqliteConnection,
    names: &[String],
) -> Result<(), StoreError> {
    let mut tx = conn.begin().await?;
    let levels: Vec<(i64, String, i64)> =
        sqlx::query_as("SELECT id, name, rank FROM license_levels ORDER BY rank")
            .fetch_all(&mut *tx)
            .await?;
    if names.len() != levels.len()
        || names.iter().any(|name| {
            names
                .iter()
                .filter(|other| other.eq_ignore_ascii_case(name))
                .count()
                != 1
        })
        || levels
            .iter()
            .any(|(_, name, _)| !names.iter().any(|item| item.eq_ignore_ascii_case(name)))
    {
        return Err(StoreError::InvalidReference(
            "reorder must list every license level exactly once".into(),
        ));
    }
    sqlx::query("UPDATE license_levels SET rank = -rank")
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE positions SET min_license_rank = -min_license_rank WHERE min_license_rank IS NOT NULL").execute(&mut *tx).await?;
    for (index, name) in names.iter().enumerate() {
        let (id, old_rank): (i64, i64) = levels
            .iter()
            .find(|(_, current, _)| current.eq_ignore_ascii_case(name))
            .map(|(id, _, rank)| (*id, *rank))
            .unwrap();
        let new_rank = i64::try_from(index + 1)
            .map_err(|_| StoreError::InvalidReference("too many levels".into()))?;
        sqlx::query("UPDATE license_levels SET rank=? WHERE id=?")
            .bind(new_rank)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE positions SET min_license_rank=? WHERE min_license_rank=?")
            .bind(new_rank)
            .bind(-old_rank)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

async fn create_reference(
    conn: &mut SqliteConnection,
    table: &str,
    name: &str,
) -> Result<(), StoreError> {
    if name.trim().is_empty() {
        return Err(StoreError::InvalidReference("name is required".into()));
    }
    let (matches,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM districts WHERE name=? COLLATE NOCASE")
            .bind(name.trim())
            .fetch_one(&mut *conn)
            .await?;
    if matches > 0 {
        return Err(StoreError::InvalidReference("name already exists".into()));
    }
    // Table names are selected only by the internal enum-like call sites above.
    let query = match table {
        "districts" => "INSERT INTO districts (name) VALUES (?)",
        _ => unreachable!(),
    };
    sqlx::query(query)
        .bind(name.trim())
        .execute(&mut *conn)
        .await
        .map(|_| ())
        .map_err(|error| {
            if error.to_string().contains("UNIQUE") {
                StoreError::InvalidReference("name already exists".into())
            } else {
                StoreError::Database(error)
            }
        })
}

async fn create_section(
    conn: &mut SqliteConnection,
    district: &str,
    name: &str,
) -> Result<(), StoreError> {
    if name.trim().is_empty() {
        return Err(StoreError::InvalidReference("name is required".into()));
    }
    let (matches,): (i64,) = sqlx::query_as("SELECT count(*) FROM sections WHERE district_id=(SELECT id FROM districts WHERE name=? COLLATE NOCASE) AND name=? COLLATE NOCASE")
        .bind(district.trim()).bind(name.trim()).fetch_one(&mut *conn).await?;
    if matches > 0 {
        return Err(StoreError::InvalidReference(
            "section already exists in that district".into(),
        ));
    }
    let (district_id,): (i64,) =
        sqlx::query_as("SELECT id FROM districts WHERE name=? COLLATE NOCASE")
            .bind(district.trim())
            .fetch_optional(&mut *conn)
            .await?
            .ok_or_else(|| StoreError::InvalidReference("district does not exist".into()))?;
    sqlx::query("INSERT INTO sections (district_id, name) VALUES (?, ?)")
        .bind(district_id)
        .bind(name.trim())
        .execute(&mut *conn)
        .await
        .map(|_| ())
        .map_err(|error| {
            if error.to_string().contains("UNIQUE") {
                StoreError::InvalidReference("section already exists in that district".into())
            } else {
                StoreError::Database(error)
            }
        })
}

async fn create_license_level(conn: &mut SqliteConnection, name: &str) -> Result<(), StoreError> {
    if name.trim().is_empty() {
        return Err(StoreError::InvalidReference("name is required".into()));
    }
    let (matches,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM license_levels WHERE name=? COLLATE NOCASE")
            .bind(name.trim())
            .fetch_one(&mut *conn)
            .await?;
    if matches > 0 {
        return Err(StoreError::InvalidReference("name already exists".into()));
    }
    let (rank,): (i64,) = sqlx::query_as("SELECT coalesce(max(rank), 0) + 1 FROM license_levels")
        .fetch_one(&mut *conn)
        .await?;
    sqlx::query("INSERT INTO license_levels (name, rank) VALUES (?, ?)")
        .bind(name.trim())
        .bind(rank)
        .execute(&mut *conn)
        .await
        .map(|_| ())
        .map_err(|error| {
            if error.to_string().contains("UNIQUE") {
                StoreError::InvalidReference("name already exists".into())
            } else {
                StoreError::Database(error)
            }
        })
}

async fn freeze_roll(conn: &mut SqliteConnection, election_id: i64) -> Result<String, StoreError> {
    let mut tx = conn.begin().await?;
    let status: Option<(String,)> = sqlx::query_as("SELECT status FROM elections WHERE id = ?")
        .bind(election_id)
        .fetch_optional(&mut *tx)
        .await?;
    if status.as_ref().map(|row| row.0.as_str()) != Some("registration") {
        return Err(StoreError::FrozenRoll);
    }
    let rows: Vec<StoredVoter> =
        sqlx::query_as("SELECT v.first_name, v.middle_name, v.last_name, v.license_number, v.birth_date, v.sex, d.name, s.name, l.name FROM voters v JOIN districts d ON d.id=v.district_id JOIN sections s ON s.id=v.section_id LEFT JOIN license_levels l ON l.id=v.license_level_id WHERE v.election_id=? ORDER BY v.id")
            .bind(election_id).fetch_all(&mut *tx).await?;
    let voters: Vec<Voter> = rows
        .into_iter()
        .map(|row| Voter {
            first_name: row.0,
            middle_name: row.1,
            last_name: row.2,
            license_number: row.3,
            birth_date: row.4,
            sex: row.5,
            district: row.6,
            section: row.7,
            license_level: row.8,
        })
        .collect();
    let hash = roll::roll_hash(&voters);
    let result = sqlx::query(
        "UPDATE elections SET status='open', roll_hash=? WHERE id=? AND status='registration'",
    )
    .bind(&hash)
    .bind(election_id)
    .execute(&mut *tx)
    .await?;
    if result.rows_affected() != 1 {
        return Err(StoreError::FrozenRoll);
    }
    tx.commit().await?;
    append_audit(
        conn,
        "operator",
        "election_opened",
        &format!("election_id={election_id}; roll_hash={hash}"),
    )
    .await?;
    Ok(hash)
}

async fn create_election(
    conn: &mut SqliteConnection,
    name: &str,
    date: &str,
    scope: ElectionScope,
) -> Result<i64, StoreError> {
    let name = name.trim();
    if name.is_empty()
        || date.len() != 10
        || date.as_bytes().get(4) != Some(&b'-')
        || date.as_bytes().get(7) != Some(&b'-')
    {
        return Err(StoreError::InvalidReference(
            "enter an event name and a valid YYYY-MM-DD date".into(),
        ));
    }
    let date_valid: (Option<String>,) = sqlx::query_as("SELECT date(?)")
        .bind(date)
        .fetch_one(&mut *conn)
        .await?;
    if date_valid.0.as_deref() != Some(date) {
        return Err(StoreError::InvalidReference(
            "enter a valid YYYY-MM-DD date".into(),
        ));
    }
    let (kind, district_id, section_id) = match scope {
        ElectionScope::National => ("national", None, None),
        ElectionScope::District(district) => {
            let id: Option<(i64,)> =
                sqlx::query_as("SELECT id FROM districts WHERE name=? COLLATE NOCASE")
                    .bind(district.trim())
                    .fetch_optional(&mut *conn)
                    .await?;
            (
                "district",
                Some(
                    id.ok_or_else(|| {
                        StoreError::InvalidReference("select a managed district".into())
                    })?
                    .0,
                ),
                None,
            )
        }
        ElectionScope::Section { district, section } => {
            let ids: Option<(i64, i64)> = sqlx::query_as("SELECT d.id, s.id FROM districts d JOIN sections s ON s.district_id=d.id WHERE d.name=? COLLATE NOCASE AND s.name=? COLLATE NOCASE")
                .bind(district.trim()).bind(section.trim()).fetch_optional(&mut *conn).await?;
            let (district_id, section_id) = ids.ok_or_else(|| {
                StoreError::InvalidReference("select a managed section and its district".into())
            })?;
            ("section", Some(district_id), Some(section_id))
        }
    };
    let id: (i64,) = sqlx::query_as("INSERT INTO elections (name, date, scope_kind, scope_district_id, scope_section_id) VALUES (?, ?, ?, ?, ?) RETURNING id")
        .bind(name).bind(date).bind(kind).bind(district_id).bind(section_id).fetch_one(&mut *conn).await?;
    append_audit(
        conn,
        "operator",
        "election_created",
        &format!("election_id={}; scope={kind}", id.0),
    )
    .await?;
    Ok(id.0)
}

async fn start_registration(
    conn: &mut SqliteConnection,
    election_id: i64,
) -> Result<(), StoreError> {
    let result =
        sqlx::query("UPDATE elections SET status='registration' WHERE id=? AND status='draft'")
            .bind(election_id)
            .execute(&mut *conn)
            .await?;
    if result.rows_affected() != 1 {
        return Err(StoreError::ElectionState);
    }
    append_audit(
        conn,
        "operator",
        "registration_started",
        &format!("election_id={election_id}"),
    )
    .await?;
    Ok(())
}

async fn create_operator(
    conn: &mut SqliteConnection,
    username: &str,
    password_hash: &str,
    totp_secret: &[u8],
) -> Result<i64, StoreError> {
    let mut tx = conn.begin().await?;
    let (existing,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM operator")
        .fetch_one(&mut *tx)
        .await?;
    if existing != 0 {
        return Err(StoreError::OperatorExists);
    }
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO operator (username, password_hash, totp_secret) VALUES (?, ?, ?) RETURNING id",
    )
    .bind(username.trim())
    .bind(password_hash)
    .bind(totp_secret)
    .fetch_one(&mut *tx)
    .await?;
    append_audit(
        &mut tx,
        "system",
        "operator_created",
        &format!("operator_id={id}"),
    )
    .await?;
    tx.commit().await?;
    Ok(id)
}

async fn remove_license_level(conn: &mut SqliteConnection, name: &str) -> Result<(), StoreError> {
    let mut tx = conn.begin().await?;
    let level: Option<(i64, i64)> =
        sqlx::query_as("SELECT id, rank FROM license_levels WHERE name=? COLLATE NOCASE")
            .bind(name.trim())
            .fetch_optional(&mut *tx)
            .await?;
    if let Some((id, rank)) = level {
        let (voter_count, position_count): (i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM voters WHERE license_level_id=?), (SELECT count(*) FROM positions WHERE min_license_rank=?)")
            .bind(id).bind(rank).fetch_one(&mut *tx).await?;
        if voter_count + position_count > 0 {
            return Err(StoreError::LicenseLevelInUse);
        }
        sqlx::query("DELETE FROM license_levels WHERE id=?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

async fn commit_roll(
    conn: &mut SqliteConnection,
    election_id: i64,
    rows: &[Voter],
    update_matches: bool,
    confirm_new_references: bool,
) -> Result<(usize, usize), StoreError> {
    let mut tx = conn.begin().await?;
    let status: Option<(String,)> = sqlx::query_as("SELECT status FROM elections WHERE id = ?")
        .bind(election_id)
        .fetch_optional(&mut *tx)
        .await?;
    if !matches!(
        status.as_ref().map(|row| row.0.as_str()),
        Some("draft" | "registration")
    ) {
        return Err(StoreError::FrozenRoll);
    }

    let mut seen = std::collections::HashSet::new();
    let mut inserted = 0;
    let mut updated = 0;
    let district_names: Vec<(String,)> = sqlx::query_as("SELECT name FROM districts")
        .fetch_all(&mut *tx)
        .await?;
    let section_names: Vec<(String, String)> = sqlx::query_as(
        "SELECT d.name, s.name FROM sections s JOIN districts d ON d.id=s.district_id",
    )
    .fetch_all(&mut *tx)
    .await?;
    let level_names: Vec<(String,)> = sqlx::query_as("SELECT name FROM license_levels")
        .fetch_all(&mut *tx)
        .await?;
    let mut references = ReferenceData {
        districts: district_names.into_iter().map(|row| row.0).collect(),
        sections: section_names,
        license_levels: level_names.into_iter().map(|row| row.0).collect(),
    };
    for (offset, voter) in rows.iter().enumerate() {
        let row_number = offset + 2;
        let key = normalize_license(&voter.license_number);
        if !seen.insert(key.clone()) {
            return Err(StoreError::DuplicateImportLicense(key));
        }

        let district_missing = !references
            .districts
            .iter()
            .any(|name| name.eq_ignore_ascii_case(voter.district.trim()));
        let (district_id,): (i64,) = match sqlx::query_as::<_, (i64,)>(
            "SELECT id FROM districts WHERE name = ? COLLATE NOCASE",
        )
        .bind(voter.district.trim())
        .fetch_optional(&mut *tx)
        .await?
        {
            Some(value) => value,
            None if confirm_new_references => {
                sqlx::query_as::<_, (i64,)>("INSERT INTO districts (name) VALUES (?) RETURNING id")
                    .bind(voter.district.trim())
                    .fetch_one(&mut *tx)
                    .await?
            }
            None => return Err(StoreError::ReferencesUnconfirmed),
        };
        if district_missing {
            references.districts.push(voter.district.trim().to_owned());
        }

        let section_missing = !references.sections.iter().any(|(district, section)| {
            district.eq_ignore_ascii_case(voter.district.trim())
                && section.eq_ignore_ascii_case(voter.section.trim())
        });
        let (section_id,): (i64,) = match sqlx::query_as::<_, (i64,)>(
            "SELECT id FROM sections WHERE district_id = ? AND name = ? COLLATE NOCASE",
        )
        .bind(district_id)
        .bind(voter.section.trim())
        .fetch_optional(&mut *tx)
        .await?
        {
            Some(value) => value,
            None if confirm_new_references => {
                sqlx::query_as::<_, (i64,)>(
                    "INSERT INTO sections (district_id, name) VALUES (?, ?) RETURNING id",
                )
                .bind(district_id)
                .bind(voter.section.trim())
                .fetch_one(&mut *tx)
                .await?
            }
            None => return Err(StoreError::ReferencesUnconfirmed),
        };
        if section_missing {
            references.sections.push((
                voter.district.trim().to_owned(),
                voter.section.trim().to_owned(),
            ));
        }
        let errors = validate_voter(voter, &references);
        if !errors.is_empty() {
            let reason = errors
                .into_iter()
                .map(|error| format!("{}: {}", error.field, error.reason))
                .collect::<Vec<_>>()
                .join("; ");
            return Err(StoreError::InvalidRollRow {
                row: row_number,
                reason,
            });
        }

        let license_level_id: Option<i64> = match voter
            .license_level
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            Some(name) => Some(
                sqlx::query_as::<_, (i64,)>(
                    "SELECT id FROM license_levels WHERE name = ? COLLATE NOCASE",
                )
                .bind(name.trim())
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| StoreError::InvalidRollRow {
                    row: row_number,
                    reason: "unknown license level".into(),
                })?
                .0,
            ),
            None => None,
        };

        let matching: Option<(i64,)> = sqlx::query_as(
            "SELECT id FROM voters WHERE election_id = ? AND lower(trim(license_number)) = lower(trim(?))")
            .bind(election_id).bind(&voter.license_number).fetch_optional(&mut *tx).await?;
        if matching.is_some() && !update_matches {
            return Err(StoreError::MatchExists);
        }
        if let Some((voter_id,)) = matching {
            sqlx::query("UPDATE voters SET first_name=?, middle_name=?, last_name=?, license_number=?, birth_date=?, sex=?, district_id=?, section_id=?, license_level_id=? WHERE id=?")
                .bind(voter.first_name.trim()).bind(voter.middle_name.as_deref().map(str::trim))
                .bind(voter.last_name.trim()).bind(voter.license_number.trim()).bind(voter.birth_date.trim())
                .bind(voter.sex.trim()).bind(district_id).bind(section_id).bind(license_level_id).bind(voter_id)
                .execute(&mut *tx).await?;
            updated += 1;
        } else {
            sqlx::query("INSERT INTO voters (election_id, first_name, middle_name, last_name, license_number, birth_date, sex, district_id, section_id, license_level_id) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")
                .bind(election_id).bind(voter.first_name.trim()).bind(voter.middle_name.as_deref().map(str::trim))
                .bind(voter.last_name.trim()).bind(voter.license_number.trim()).bind(voter.birth_date.trim())
                .bind(voter.sex.trim()).bind(district_id).bind(section_id).bind(license_level_id)
                .execute(&mut *tx).await?;
            inserted += 1;
        }
    }
    tx.commit().await?;
    Ok((inserted, updated))
}

async fn append_audit(
    conn: &mut SqliteConnection,
    actor: &str,
    action: &str,
    detail: &str,
) -> Result<AuditRecord, StoreError> {
    let mut tx = conn.begin().await?;
    let prev_hash: Option<(String,)> =
        sqlx::query_as("SELECT hash FROM audit_log ORDER BY id DESC LIMIT 1")
            .fetch_optional(&mut *tx)
            .await?;
    let prev_hash = prev_hash.map_or_else(|| GENESIS_HASH.to_owned(), |(hash,)| hash);
    // The time comes from SQLite inside the same transaction, so entries are
    // stamped in chain order with one clock.
    let (at,): (String,) = sqlx::query_as("SELECT strftime('%Y-%m-%dT%H:%M:%fZ', 'now')")
        .fetch_one(&mut *tx)
        .await?;
    let hash = audit::entry_hash(&prev_hash, &at, actor, action, detail);
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO audit_log (at, actor, action, detail, prev_hash, hash) VALUES (?, ?, ?, ?, ?, ?) RETURNING id",
    )
    .bind(&at)
    .bind(actor)
    .bind(action)
    .bind(detail)
    .bind(&prev_hash)
    .bind(&hash)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(AuditRecord {
        id,
        at,
        actor: actor.to_owned(),
        action: action.to_owned(),
        detail: detail.to_owned(),
        prev_hash,
        hash,
    })
}
