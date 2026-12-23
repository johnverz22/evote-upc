//! The stage 2 first-place tie decision (`docs/implementation-tasks.md` M7.4,
//! decisions 10 and 11).
//!
//! When the stage 2 count has several leaders, `Stage2Tally::decision` says
//! `Tie` and publishing waits. The operator picks one of the tied candidates
//! and types a reason; `Stage2Tally::resolve_tie` in `election-core` checks the
//! choice, this file signs the record with the signing key (domain
//! `evote/tie-decision/v1`) and hands it to the store. Only the signing key is
//! loaded, on one blocking thread, and dropped at once. The page is loopback
//! only for the same reason as the tally page. Publishing then applies the
//! recorded winner with the rule `stage2_tie_decision`.

use std::collections::HashMap;
use std::path::{Path as FsPath, PathBuf};
use std::time::Instant;

use axum::{
    Form,
    extract::{Path, State},
    http::{StatusCode, header},
    response::{IntoResponse, Redirect, Response},
};
use ed25519_dalek::Signer;
use election_core::domain::NomineeId;
use election_core::rules::{PositionState, Stage2Decision, Stage2Tally, TieResolution};
use election_core::session::Stage;
use evidence_format::{Candidate, SignedTieDecision, TieDecisionBody};
use maud::{Markup, html};
use store::{Store, StoreError, TieDecisionWrite};
use zeroize::Zeroizing;

use crate::approve::{ApproveError, PASSPHRASE_LIMIT_KEY, id_i64, load_imported_signing_key};
use crate::keys::KeyLoadError;
use crate::limits::SlidingWindowLimiter;
use crate::publish::parse_counts;
use crate::tally_route::LoopbackPeer;
use crate::{AppState, operator_error_response, operator_message_response, ui};

/// What the signature covers besides the resolution.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TieFacts {
    pub position_id: i64,
    pub session_id: i64,
    /// `(nominee id, display name)` of the approved candidates.
    pub names: Vec<(i64, String)>,
    /// The candidates tied for first place.
    pub tied: Vec<NomineeId>,
    /// The imported signing public key, 64 hex characters.
    pub imported_signing_key_hex: Option<String>,
}

/// The stage 2 tally of a closed session, rebuilt from the stored counts.
fn stage2_tally(
    counts_json: &str,
    registered_count: u64,
    approved: &[i64],
) -> Result<Stage2Tally, ApproveError> {
    let counts =
        parse_counts(counts_json).map_err(|error| ApproveError::BadTally(error.to_string()))?;
    let ids = approved
        .iter()
        .filter_map(|id| u64::try_from(*id).ok().map(NomineeId));
    Ok(Stage2Tally::new(
        registered_count,
        ids,
        counts.votes,
        counts.abstain,
        counts.invalid,
    )?)
}

/// Runs `resolve_tie` over the stored counts: no key, no store, nothing
/// written. Returns the tied candidates and the resolution.
///
/// # Errors
///
/// The counts are unreadable, there is no tie, the choice is not among the
/// tied candidates or the reason is empty.
pub fn resolution_of(
    counts_json: &str,
    registered_count: u64,
    approved: &[i64],
    winner: NomineeId,
    reason: &str,
) -> Result<(Vec<NomineeId>, TieResolution), ApproveError> {
    let tally = stage2_tally(counts_json, registered_count, approved)?;
    let tied = match tally.decision() {
        Stage2Decision::Tie(tied) => tied,
        _ => Vec::new(),
    };
    let resolution = tally.resolve_tie(winner, reason)?;
    Ok((tied, resolution))
}

/// Loads the signing key, checks it is the imported one, signs the decision
/// and drops the key. Synchronous on purpose, like the tally.
///
/// # Errors
///
/// A key that cannot be loaded or is not the imported one.
pub fn compute_tie_decision(
    facts: &TieFacts,
    resolution: &TieResolution,
    key_dir: &FsPath,
    passphrase: &str,
) -> Result<TieDecisionWrite, ApproveError> {
    let signing = load_imported_signing_key(
        facts.imported_signing_key_hex.as_deref(),
        key_dir,
        passphrase,
    )?;
    let name_of = |id: NomineeId| -> Result<Candidate, ApproveError> {
        let wanted = id_i64(id)?;
        facts
            .names
            .iter()
            .find(|(nominee, _)| *nominee == wanted)
            .map(|(_, name)| Candidate {
                nominee_id: id.0,
                display_name: name.clone(),
            })
            .ok_or_else(|| ApproveError::BadTally("a tied candidate has no name".into()))
    };
    let tied = facts
        .tied
        .iter()
        .map(|id| name_of(*id))
        .collect::<Result<Vec<_>, _>>()?;
    let body = TieDecisionBody {
        format_version: evidence_format::FORMAT_VERSION,
        position_id: u64::try_from(facts.position_id)
            .map_err(|_| ApproveError::BadTally("position id out of range".into()))?,
        position_session_id: u64::try_from(facts.session_id)
            .map_err(|_| ApproveError::BadTally("session id out of range".into()))?,
        tied,
        winner: name_of(resolution.winner())?,
        reason: resolution.reason().to_owned(),
    };
    let signature = signing.sign(&body.signing_bytes());
    drop(signing);
    let signed = SignedTieDecision {
        body,
        signature: hex::encode(signature.to_bytes()),
    };
    let signed_json = serde_json::to_string(&signed)
        .map_err(|_| ApproveError::BadTally("the decision could not be encoded".into()))?;
    Ok(TieDecisionWrite {
        tied: facts
            .tied
            .iter()
            .map(|id| id_i64(*id))
            .collect::<Result<_, _>>()?,
        winner: id_i64(resolution.winner())?,
        reason: resolution.reason().to_owned(),
        signed_json,
        signature: signature.to_bytes().to_vec(),
    })
}

/// Records the first-place tie decision of a stage 2 session.
///
/// # Errors
///
/// See [`ApproveError`]. On any error nothing was stored; a choice the rules
/// refuse is refused before the key is loaded, so it costs no passphrase
/// attempt.
pub async fn run_tie_decision(
    store: &Store,
    limiter: &SlidingWindowLimiter,
    key_dir: PathBuf,
    passphrase: Zeroizing<String>,
    session_id: i64,
    winner: NomineeId,
    reason: &str,
) -> Result<(), ApproveError> {
    let not_ready = |error: StoreError| match error {
        StoreError::InvalidReference(reason) => ApproveError::NotReady(reason),
        other => ApproveError::Store(other),
    };
    let facts = store.session_facts(session_id).await.map_err(not_ready)?;
    if facts.stage != Stage::Two || facts.position_state != PositionState::Stage2Closed {
        return Err(ApproveError::NotReady(
            "the position has no closed stage 2 session waiting for a result".into(),
        ));
    }
    let tally = store
        .stored_tally(session_id)
        .await
        .map_err(ApproveError::Store)?
        .filter(|tally| !tally.published)
        .ok_or_else(|| {
            ApproveError::NotReady("the stage 2 tally is missing or already published".into())
        })?;
    let registered = facts
        .registered_count
        .ok_or_else(|| ApproveError::NotReady("the position has no registered count".into()))?;
    let approved = store
        .stage2_candidates(facts.position_id)
        .await
        .map_err(ApproveError::Store)?
        .ok_or_else(|| {
            ApproveError::NotReady("the position has no signed top-3 approval".into())
        })?;
    let (tied, resolution) =
        resolution_of(&tally.counts_json, registered, &approved, winner, reason)?;

    let names = store
        .nominees(facts.position_id)
        .await
        .map_err(ApproveError::Store)?
        .into_iter()
        .map(|nominee| (nominee.id, nominee.display_name))
        .collect();
    let tie_facts = TieFacts {
        position_id: facts.position_id,
        session_id,
        names,
        tied,
        imported_signing_key_hex: store
            .signing_public_key_hex(facts.election_id)
            .await
            .map_err(ApproveError::Store)?,
    };

    limiter
        .check_at(PASSPHRASE_LIMIT_KEY, Instant::now())
        .map_err(ApproveError::Locked)?;
    let computed = tokio::task::spawn_blocking(move || {
        compute_tie_decision(&tie_facts, &resolution, &key_dir, &passphrase)
    })
    .await
    .map_err(|_| ApproveError::TaskFailed)?;
    let write = match computed {
        Ok(write) => write,
        Err(error) => {
            if matches!(error, ApproveError::Key(KeyLoadError::Decrypt)) {
                limiter.record_failure_at(PASSPHRASE_LIMIT_KEY, Instant::now());
            }
            if let Some(reason) = error.key_refusal_reason() {
                store
                    .append_audit(
                        "operator",
                        "key_load_failed",
                        &format!("purpose=tie; session={session_id}; reason={reason}"),
                    )
                    .await
                    .map_err(ApproveError::Store)?;
            }
            return Err(error);
        }
    };
    store.decide_tie(session_id, write).await.map_err(not_ready)
}

fn href(election_id: i64, session_id: i64) -> String {
    format!("/operator/elections/{election_id}/sessions/{session_id}/tie")
}

fn console_href(election_id: i64) -> String {
    format!("/operator/elections/{election_id}/console")
}

fn refusal(status: StatusCode, message: &str, back: &str) -> Response {
    operator_message_response(status, message, back)
}

/// `GET .../sessions/{session_id}/tie`.
pub(crate) async fn page(
    _peer: LoopbackPeer,
    State(state): State<AppState>,
    Path((election_id, session_id)): Path<(i64, i64)>,
) -> Response {
    let console = console_href(election_id);
    let election = match state.store.elections().await {
        Ok(rows) => rows.into_iter().find(|e| e.id == election_id),
        Err(error) => return operator_error_response(error, &console),
    };
    let Some(election) = election else {
        return refusal(StatusCode::NOT_FOUND, "Not found.", "/operator/elections");
    };
    match state.store.session_election_id(session_id).await {
        Ok(Some(id)) if id == election_id => {}
        Ok(_) => return refusal(StatusCode::NOT_FOUND, "Not found.", &console),
        Err(error) => return operator_error_response(error, &console),
    }
    let facts = match state.store.session_facts(session_id).await {
        Ok(facts) => facts,
        Err(StoreError::InvalidReference(reason)) => {
            return refusal(StatusCode::CONFLICT, &reason, &console);
        }
        Err(error) => return operator_error_response(error, &console),
    };
    if facts.stage != Stage::Two || facts.position_state != PositionState::Stage2Closed {
        return refusal(
            StatusCode::CONFLICT,
            "This position has no stage 2 result waiting for a decision.",
            &console,
        );
    }
    let tally = match state.store.stored_tally(session_id).await {
        Ok(tally) => tally.filter(|tally| !tally.published),
        Err(error) => return operator_error_response(error, &console),
    };
    let (Some(tally), Some(registered)) = (tally, facts.registered_count) else {
        return refusal(
            StatusCode::CONFLICT,
            "The stage 2 tally is missing or already published.",
            &console,
        );
    };
    let approved = match state.store.stage2_candidates(facts.position_id).await {
        Ok(Some(approved)) => approved,
        Ok(None) => {
            return refusal(
                StatusCode::CONFLICT,
                "The position has no signed top-3 approval.",
                &console,
            );
        }
        Err(error) => return operator_error_response(error, &console),
    };
    let stage2 = match stage2_tally(&tally.counts_json, registered, &approved) {
        Ok(stage2) => stage2,
        Err(error) => return refusal(StatusCode::CONFLICT, &error.to_string(), &console),
    };
    let Stage2Decision::Tie(tied) = stage2.decision() else {
        return refusal(
            StatusCode::CONFLICT,
            "First place is not tied, so there is nothing to decide.",
            &console,
        );
    };
    match state.store.tie_decision(session_id).await {
        Ok(None) => {}
        Ok(Some(_)) => {
            return refusal(
                StatusCode::CONFLICT,
                "The tie is already decided.",
                &console,
            );
        }
        Err(error) => return operator_error_response(error, &console),
    }
    let nominees = match state.store.nominees(facts.position_id).await {
        Ok(nominees) => nominees,
        Err(error) => return operator_error_response(error, &console),
    };
    let table_rows: Vec<Vec<Markup>> = tied
        .iter()
        .map(|id| {
            let name = nominees
                .iter()
                .find(|n| u64::try_from(n.id).ok() == Some(id.0))
                .map_or_else(|| format!("nominee {}", id.0), |n| n.display_name.clone());
            let votes = stage2.votes().get(id).copied().unwrap_or_default();
            vec![
                html! {
                    input type="radio" name="winner" value=(id.0) required
                        aria-label={ "Choose " (name) };
                },
                html! { (name) " (id " (id.0) ")" },
                html! { (votes) },
            ]
        })
        .collect();
    let body = ui::card(
        None,
        html! {
            p {
                "These candidates received the same highest number of votes. Choose the winner \
                 and type the reason. The decision is signed and cannot be changed."
            }
            form method="post" action=(href(election_id, session_id)) {
                (ui::data_table(
                    &["Pick", "Candidate", "Votes"],
                    &table_rows,
                    "No tied candidates.",
                ))
                (ui::field(ui::Field {
                    label: "Reason",
                    name: "reason",
                    required: true,
                    ..ui::Field::default()
                }))
                (ui::field(ui::Field {
                    label: "Key passphrase",
                    name: "passphrase",
                    kind: "password",
                    autocomplete: Some("off"),
                    required: true,
                    ..ui::Field::default()
                }))
                div.actions {
                    (ui::link_button("Cancel", &console))
                    " "
                    (ui::button("Decide and sign", ui::ButtonKind::Primary))
                }
            }
        },
    );
    let crumbs = [("Console", console.as_str())];
    let mut shell = ui::Shell::for_election("Tie for first place", &election, ui::Tab::Results);
    shell.breadcrumbs = &crumbs;
    ui::operator_shell(shell, body).into_response()
}

/// `POST .../sessions/{session_id}/tie`.
pub(crate) async fn submit(
    _peer: LoopbackPeer,
    State(state): State<AppState>,
    Path((election_id, session_id)): Path<(i64, i64)>,
    Form(mut form): Form<HashMap<String, String>>,
) -> Response {
    let passphrase = Zeroizing::new(form.remove("passphrase").unwrap_or_default());
    let back = href(election_id, session_id);
    let console = console_href(election_id);
    match state.store.session_election_id(session_id).await {
        Ok(Some(id)) if id == election_id => {}
        Ok(_) => return refusal(StatusCode::NOT_FOUND, "Not found.", &console),
        Err(error) => return operator_error_response(error, &console),
    }
    if passphrase.is_empty() {
        return refusal(StatusCode::BAD_REQUEST, "Type the key passphrase.", &back);
    }
    let Some(winner) = form.get("winner").and_then(|raw| raw.trim().parse().ok()) else {
        return refusal(StatusCode::BAD_REQUEST, "Choose the winner.", &back);
    };
    let reason = form.get("reason").cloned().unwrap_or_default();
    let Some(key_dir) = state.tally.key_dir.clone() else {
        return refusal(
            StatusCode::CONFLICT,
            "The server was started without EVOTE_KEY_DIR, so no key stick is mounted.",
            &back,
        );
    };
    match run_tie_decision(
        &state.store,
        &state.key_limiter,
        key_dir,
        passphrase,
        session_id,
        NomineeId(winner),
        &reason,
    )
    .await
    {
        Ok(()) => {
            match crate::publish::release(&state, session_id, "released after tie decision").await {
                Ok(()) => Redirect::to(&console).into_response(),
                Err(error) => {
                    operator_message_response(StatusCode::CONFLICT, &error.to_string(), &console)
                }
            }
        }
        Err(ApproveError::Store(error)) => operator_error_response(error, &console),
        Err(ApproveError::Locked(wait)) => {
            let mut response = refusal(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many failed passphrase attempts; try again later.",
                &back,
            );
            if let Ok(value) = wait.as_secs().saturating_add(1).to_string().parse() {
                response.headers_mut().insert(header::RETRY_AFTER, value);
            }
            response
        }
        Err(error @ ApproveError::Key(KeyLoadError::Decrypt)) => {
            refusal(StatusCode::FORBIDDEN, &error.to_string(), &back)
        }
        Err(error @ ApproveError::TaskFailed) => {
            refusal(StatusCode::INTERNAL_SERVER_ERROR, &error.to_string(), &back)
        }
        Err(error @ ApproveError::Rule(_)) => {
            refusal(StatusCode::BAD_REQUEST, &error.to_string(), &back)
        }
        Err(error) => refusal(StatusCode::CONFLICT, &error.to_string(), &back),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use ed25519_dalek::{Signature, Verifier, VerifyingKey};
    use election_core::rules::TallyError;

    use super::*;
    use crate::keys::parse_public_key_hex;

    const PASSPHRASE: &str = "test-invented-passphrase";
    const TIED: &str = r#"{"1":4,"2":4,"3":1,"abstain":0,"invalid":0}"#;
    const APPROVED: [i64; 3] = [1, 2, 3];

    fn key_dir() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
    }

    fn signing_hex() -> String {
        std::fs::read_to_string(key_dir().join("signing.pub"))
            .unwrap()
            .trim()
            .to_owned()
    }

    fn resolve(counts: &str, winner: u64, reason: &str) -> Result<TieResolution, ApproveError> {
        resolution_of(counts, 20, &APPROVED, NomineeId(winner), reason).map(|(_, r)| r)
    }

    fn facts(imported: Option<String>) -> TieFacts {
        TieFacts {
            position_id: 7,
            session_id: 21,
            names: APPROVED
                .iter()
                .map(|id| (*id, format!("Candidate {id}")))
                .collect(),
            tied: vec![NomineeId(1), NomineeId(2)],
            imported_signing_key_hex: imported,
        }
    }

    #[test]
    fn the_rule_picks_among_the_tied_and_needs_a_reason() {
        let (tied, got) =
            resolution_of(TIED, 20, &APPROVED, NomineeId(2), "  drew lots  ").unwrap();
        assert_eq!(tied, vec![NomineeId(1), NomineeId(2)]);
        assert_eq!(got.winner(), NomineeId(2));
        assert_eq!(got.reason(), "drew lots");
        assert!(matches!(
            resolve(TIED, 3, "drew lots"),
            Err(ApproveError::Rule(TallyError::TieChoiceNotTied))
        ));
        assert!(matches!(
            resolve(TIED, 1, "   "),
            Err(ApproveError::Rule(TallyError::MissingTieReason))
        ));
    }

    #[test]
    fn a_clear_winner_or_an_empty_count_has_no_tie_to_decide() {
        assert!(matches!(
            resolve(r#"{"1":4,"2":2,"3":1}"#, 1, "x"),
            Err(ApproveError::Rule(TallyError::NoTieToResolve))
        ));
        assert!(matches!(
            resolve(r#"{"abstain":3}"#, 1, "x"),
            Err(ApproveError::Rule(TallyError::NoTieToResolve))
        ));
        assert!(matches!(
            resolve("[]", 1, "x"),
            Err(ApproveError::BadTally(_))
        ));
    }

    #[test]
    fn the_decision_is_signed_by_the_imported_key_over_its_exact_bytes() {
        let resolution = resolve(TIED, 2, "drew lots").unwrap();
        let write = compute_tie_decision(
            &facts(Some(signing_hex())),
            &resolution,
            &key_dir(),
            PASSPHRASE,
        )
        .unwrap();
        assert_eq!(write.tied, vec![1, 2]);
        assert_eq!(write.winner, 2);
        assert_eq!(write.reason, "drew lots");
        assert_eq!(write.signature.len(), 64);

        let signed: SignedTieDecision = serde_json::from_str(&write.signed_json).unwrap();
        assert_eq!(signed.body.position_id, 7);
        assert_eq!(signed.body.position_session_id, 21);
        assert_eq!(signed.body.winner.nominee_id, 2);
        assert_eq!(signed.body.winner.display_name, "Candidate 2");
        assert_eq!(
            signed
                .body
                .tied
                .iter()
                .map(|c| c.nominee_id)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );
        assert_eq!(hex::encode(&write.signature), signed.signature);

        let key = VerifyingKey::from_bytes(&parse_public_key_hex(&signing_hex()).unwrap()).unwrap();
        let signature = Signature::from_slice(&write.signature).unwrap();
        assert!(key.verify(&signed.body.signing_bytes(), &signature).is_ok());
        // A different winner or reason breaks it.
        let mut other = signed.body.clone();
        other.winner = other.tied[0].clone();
        assert!(key.verify(&other.signing_bytes(), &signature).is_err());
        let mut other = signed.body.clone();
        other.reason.push('!');
        assert!(key.verify(&other.signing_bytes(), &signature).is_err());
    }

    #[test]
    fn a_wrong_passphrase_a_different_key_or_no_stick_signs_nothing() {
        let resolution = resolve(TIED, 1, "drew lots").unwrap();
        assert!(matches!(
            compute_tie_decision(
                &facts(Some(signing_hex())),
                &resolution,
                &key_dir(),
                "wrong"
            ),
            Err(ApproveError::Key(KeyLoadError::Decrypt))
        ));
        assert!(matches!(
            compute_tie_decision(
                &facts(Some(hex::encode([9_u8; 32]))),
                &resolution,
                &key_dir(),
                PASSPHRASE
            ),
            Err(ApproveError::SigningKeyMismatch)
        ));
        assert!(matches!(
            compute_tie_decision(&facts(None), &resolution, &key_dir(), PASSPHRASE),
            Err(ApproveError::SigningKeyNotImported)
        ));
        assert!(matches!(
            compute_tie_decision(
                &facts(Some(signing_hex())),
                &resolution,
                Path::new("/nonexistent"),
                PASSPHRASE
            ),
            Err(ApproveError::Key(KeyLoadError::FileUnreadable(_)))
        ));
    }
}
