//! The top-3 review (`docs/implementation-tasks.md` M7.4, decisions 10 and 11).
//!
//! After a stage 1 tally is published without a two-thirds winner, the
//! operator proposes the list that advances. `election-core`
//! (`Stage1Tally::top3_proposal` and `Top3Proposal::finalize`) decides what is
//! a legal list; this file collects the operator's choice, runs those two
//! calls, signs the result with the signing key and hands it to the store. Only
//! the signing key is loaded, on one blocking thread, and dropped at once; the
//! passphrase never leaves a `Zeroizing` buffer. The page is loopback only for
//! the same reason as the tally page.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path as FsPath, PathBuf};
use std::time::{Duration, Instant};

use axum::{
    Form,
    extract::{Path, State},
    http::{StatusCode, header},
    response::{IntoResponse, Redirect, Response},
};
use ed25519_dalek::Signer;
use election_core::domain::NomineeId;
use election_core::rules::{Stage1Tally, TallyError, Top3Error, Top3Review};
use election_core::session::Stage;
use evidence_format::{ApprovalBody, Candidate, Disqualification, SignedApproval};
use maud::{Markup, html};
use store::{ApprovalWrite, Store, StoreError};
use zeroize::Zeroizing;

use crate::keys::{KeyLoadError, load_signing_key, parse_public_key_hex};
use crate::limits::SlidingWindowLimiter;
use crate::publish::parse_counts;
use crate::tally_route::LoopbackPeer;
use crate::{AppState, operator_error_response, operator_message_response, ui};

pub(crate) const PASSPHRASE_LIMIT_KEY: &str = "key-passphrase";

/// What the operator chose on the form.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Selection {
    /// Nominees that advance, in id order.
    pub advance: Vec<NomineeId>,
    /// Disqualified nominees with their typed reasons.
    pub disqualifications: BTreeMap<NomineeId, String>,
    /// The reason for a third-place tie decision.
    pub tie_break_reason: Option<String>,
}

/// Reads the form: `advance_<id>`, `dq_<id>`, `dqreason_<id>`, `tie_reason`.
/// A nominee is disqualified when `dq_<id>` is present; the rule then needs a
/// non-empty `dqreason_<id>`.
#[must_use]
pub fn parse_selection(form: &HashMap<String, String>) -> Selection {
    let mut selection = Selection::default();
    for key in form.keys() {
        if let Some(id) = key.strip_prefix("advance_").and_then(|n| n.parse().ok()) {
            selection.advance.push(NomineeId(id));
        }
        if let Some(id) = key.strip_prefix("dq_").and_then(|n| n.parse::<u64>().ok()) {
            let reason = form
                .get(&format!("dqreason_{id}"))
                .cloned()
                .unwrap_or_default();
            selection.disqualifications.insert(NomineeId(id), reason);
        }
    }
    selection.advance.sort();
    selection.tie_break_reason = form
        .get("tie_reason")
        .map(|reason| reason.trim().to_owned())
        .filter(|reason| !reason.is_empty());
    selection
}

/// Why an approval did not happen. None of these carries a passphrase or key.
#[derive(Debug, thiserror::Error)]
pub enum ApproveError {
    #[error("{0}")]
    NotReady(String),
    #[error("the stored tally is not readable: {0}")]
    BadTally(String),
    #[error(transparent)]
    Rule(#[from] TallyError),
    #[error(transparent)]
    Top3(#[from] Top3Error),
    #[error("too many failed passphrase attempts; try again later")]
    Locked(Duration),
    #[error(transparent)]
    Key(#[from] KeyLoadError),
    #[error("no signing public key was imported for this election")]
    SigningKeyNotImported,
    #[error("the signing key on the stick does not match the one imported for this election")]
    SigningKeyMismatch,
    #[error("the approval task did not finish")]
    TaskFailed,
    #[error(transparent)]
    Store(StoreError),
}

impl ApproveError {
    pub(crate) fn key_refusal_reason(&self) -> Option<&'static str> {
        match self {
            Self::Key(error) => Some(error.reason()),
            Self::SigningKeyMismatch => Some("signing_key_mismatch"),
            Self::SigningKeyNotImported => Some("signing_key_not_imported"),
            _ => None,
        }
    }
}

/// Runs the two `election-core` calls over the stored counts: no key, no
/// store, nothing written.
///
/// # Errors
///
/// The counts are unreadable, or `finalize` refuses the list.
pub fn review_of(
    counts_json: &str,
    registered_count: u64,
    nominee_ids: &[i64],
    selection: &Selection,
) -> Result<Top3Review, ApproveError> {
    let counts =
        parse_counts(counts_json).map_err(|error| ApproveError::BadTally(error.to_string()))?;
    let ids: Vec<NomineeId> = nominee_ids
        .iter()
        .filter_map(|id| u64::try_from(*id).ok().map(NomineeId))
        .collect();
    let tally = Stage1Tally::new(
        registered_count,
        ids.iter().copied(),
        counts.votes,
        counts.abstain,
        counts.invalid,
    )?;
    let proposal = tally.top3_proposal(&ids)?;
    Ok(proposal.finalize(
        &selection.advance,
        &selection.disqualifications,
        selection.tie_break_reason.as_deref(),
    )?)
}

/// What the signature covers besides the review.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ApprovalFacts {
    pub position_id: i64,
    pub session_id: i64,
    /// `(nominee id, display name)` of the position's nominees.
    pub names: Vec<(i64, String)>,
    /// The imported signing public key, 64 hex characters.
    pub imported_signing_key_hex: Option<String>,
}

pub(crate) fn id_i64(id: NomineeId) -> Result<i64, ApproveError> {
    i64::try_from(id.0).map_err(|_| ApproveError::BadTally("nominee id out of range".into()))
}

/// Loads the signing key from the stick and checks it is the one imported for
/// the election. Nothing is signed here; a mismatch drops the key.
///
/// # Errors
///
/// A key that cannot be loaded, no imported key, or a different key.
pub(crate) fn load_imported_signing_key(
    imported_hex: Option<&str>,
    key_dir: &FsPath,
    passphrase: &str,
) -> Result<ed25519_dalek::SigningKey, ApproveError> {
    let signing = load_signing_key(key_dir, passphrase)?;
    let imported = imported_hex.ok_or(ApproveError::SigningKeyNotImported)?;
    let imported =
        parse_public_key_hex(imported).map_err(|_| ApproveError::SigningKeyNotImported)?;
    if signing.verifying_key().to_bytes() != imported {
        return Err(ApproveError::SigningKeyMismatch);
    }
    Ok(signing)
}

/// Loads the signing key, checks it is the imported one, signs the approval
/// and drops the key. Synchronous on purpose, like the tally.
///
/// # Errors
///
/// A key that cannot be loaded or is not the imported one.
pub fn compute_approval(
    facts: &ApprovalFacts,
    review: &Top3Review,
    key_dir: &FsPath,
    passphrase: &str,
) -> Result<ApprovalWrite, ApproveError> {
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
            .ok_or_else(|| ApproveError::BadTally("a listed nominee has no name".into()))
    };
    let approved = review
        .advancing()
        .iter()
        .map(|id| name_of(*id))
        .collect::<Result<Vec<_>, _>>()?;
    let body = ApprovalBody {
        format_version: evidence_format::FORMAT_VERSION,
        position_id: u64::try_from(facts.position_id)
            .map_err(|_| ApproveError::BadTally("position id out of range".into()))?,
        position_session_id: u64::try_from(facts.session_id)
            .map_err(|_| ApproveError::BadTally("session id out of range".into()))?,
        approved,
        disqualifications: review
            .disqualifications()
            .iter()
            .map(|(id, reason)| Disqualification {
                nominee_id: id.0,
                reason: reason.clone(),
            })
            .collect(),
        tie_break_reason: review.tie_break_reason().map(str::to_owned),
    };
    let signature = signing.sign(&body.signing_bytes());
    drop(signing);
    let signed = SignedApproval {
        body,
        signature: hex::encode(signature.to_bytes()),
    };
    let signed_json = serde_json::to_string(&signed)
        .map_err(|_| ApproveError::BadTally("the approval could not be encoded".into()))?;
    Ok(ApprovalWrite {
        approved: review
            .advancing()
            .iter()
            .map(|id| id_i64(*id))
            .collect::<Result<_, _>>()?,
        disqualifications: review
            .disqualifications()
            .iter()
            .map(|(id, reason)| Ok((id_i64(*id)?, reason.clone())))
            .collect::<Result<_, ApproveError>>()?,
        tie_break_reason: review.tie_break_reason().map(str::to_owned),
        signed_json,
        signature: signature.to_bytes().to_vec(),
    })
}

/// Approves the top-3 list of a stage 1 session.
///
/// # Errors
///
/// See [`ApproveError`]. On any error nothing was stored; an invalid list is
/// refused before the key is loaded, so it costs no passphrase attempt.
pub async fn run_approval(
    store: &Store,
    limiter: &SlidingWindowLimiter,
    key_dir: PathBuf,
    passphrase: Zeroizing<String>,
    session_id: i64,
    selection: &Selection,
) -> Result<(), ApproveError> {
    let not_ready = |error: StoreError| match error {
        StoreError::InvalidReference(reason) => ApproveError::NotReady(reason),
        other => ApproveError::Store(other),
    };
    let facts = store.session_facts(session_id).await.map_err(not_ready)?;
    if facts.stage != Stage::One
        || facts.position_state != election_core::rules::PositionState::Top3Review
    {
        return Err(ApproveError::NotReady(
            "the position is not waiting for a top-3 review".into(),
        ));
    }
    let tally = store
        .stored_tally(session_id)
        .await
        .map_err(ApproveError::Store)?
        .filter(|tally| tally.published)
        .ok_or_else(|| ApproveError::NotReady("the stage 1 tally is not published".into()))?;
    let registered = facts
        .registered_count
        .ok_or_else(|| ApproveError::NotReady("the position has no registered count".into()))?;
    let review = review_of(
        &tally.counts_json,
        registered,
        &facts.nominee_ids,
        selection,
    )?;

    let names = store
        .nominees(facts.position_id)
        .await
        .map_err(ApproveError::Store)?
        .into_iter()
        .map(|nominee| (nominee.id, nominee.display_name))
        .collect();
    let approval_facts = ApprovalFacts {
        position_id: facts.position_id,
        session_id,
        names,
        imported_signing_key_hex: store
            .signing_public_key_hex(facts.election_id)
            .await
            .map_err(ApproveError::Store)?,
    };

    limiter
        .check_at(PASSPHRASE_LIMIT_KEY, Instant::now())
        .map_err(ApproveError::Locked)?;
    let computed = tokio::task::spawn_blocking(move || {
        compute_approval(&approval_facts, &review, &key_dir, &passphrase)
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
                        &format!("purpose=top3; session={session_id}; reason={reason}"),
                    )
                    .await
                    .map_err(ApproveError::Store)?;
            }
            return Err(error);
        }
    };
    store
        .approve_top3(session_id, write)
        .await
        .map_err(not_ready)
}

fn href(election_id: i64, session_id: i64) -> String {
    format!("/operator/elections/{election_id}/sessions/{session_id}/top3")
}

fn console_href(election_id: i64) -> String {
    format!("/operator/elections/{election_id}/console")
}

fn refusal(status: StatusCode, message: &str, back: &str) -> Response {
    operator_message_response(status, message, back)
}

/// `GET .../sessions/{session_id}/top3`.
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
    if facts.stage != Stage::One
        || facts.position_state != election_core::rules::PositionState::Top3Review
    {
        return refusal(
            StatusCode::CONFLICT,
            "This position is not waiting for a top-3 review.",
            &console,
        );
    }
    let (Some(tally), Some(registered)) = (
        match state.store.stored_tally(session_id).await {
            Ok(tally) => tally.filter(|tally| tally.published),
            Err(error) => return operator_error_response(error, &console),
        },
        facts.registered_count,
    ) else {
        return refusal(
            StatusCode::CONFLICT,
            "The stage 1 tally is not published.",
            &console,
        );
    };
    let nominees = match state.store.nominees(facts.position_id).await {
        Ok(nominees) => nominees,
        Err(error) => return operator_error_response(error, &console),
    };
    let proposal = match parse_counts(&tally.counts_json)
        .map_err(|error| ApproveError::BadTally(error.to_string()))
        .and_then(|counts| {
            let ids: Vec<NomineeId> = facts
                .nominee_ids
                .iter()
                .filter_map(|id| u64::try_from(*id).ok().map(NomineeId))
                .collect();
            let tally = Stage1Tally::new(
                registered,
                ids.iter().copied(),
                counts.votes,
                counts.abstain,
                counts.invalid,
            )?;
            Ok(tally.top3_proposal(&ids)?)
        }) {
        Ok(proposal) => proposal,
        Err(error) => return refusal(StatusCode::CONFLICT, &error.to_string(), &console),
    };
    let precheck = if proposal.boundary_tie().is_empty() {
        proposal.ranked().len().min(3)
    } else {
        3 - proposal.initial_slots()
    };
    let name = |id: NomineeId| {
        nominees
            .iter()
            .find(|n| u64::try_from(n.id).ok() == Some(id.0))
            .map_or_else(|| format!("nominee {}", id.0), |n| n.display_name.clone())
    };
    let table_rows: Vec<Vec<Markup>> = proposal
        .ranked()
        .iter()
        .enumerate()
        .map(|(rank, (id, votes))| {
            let tied = proposal.boundary_tie().contains(id);
            let nominee_name = name(*id);
            let adv_name = format!("advance_{}", id.0);
            let dq_name = format!("dq_{}", id.0);
            let dq_reason_name = format!("dqreason_{}", id.0);
            vec![
                html! { (rank + 1) },
                html! { (nominee_name) " (id " (id.0) ")" },
                html! { (votes) },
                html! {
                    @if tied {
                        (ui::status_badge("Tied at cutoff", ui::Tone::Warn))
                    }
                },
                html! {
                    input type="checkbox" name=(adv_name) checked[rank < precheck]
                        aria-label={ "Advance " (nominee_name) };
                },
                html! {
                    div {
                        input type="checkbox" name=(dq_name)
                            aria-label={ "Disqualify " (nominee_name) };
                        " "
                        input name=(dq_reason_name) placeholder="reason"
                            aria-label={ "Disqualification reason for " (nominee_name) };
                    }
                },
            ]
        })
        .collect();
    let body = ui::card(
        None,
        html! {
            p {
                "No nominee reached two thirds of the roll. Choose the nominees that advance to \
                 stage 2 (at most three). A disqualification needs a typed reason; the next rank \
                 then takes the seat. A tie at the third-place cutoff is your decision and needs \
                 a reason."
            }
            form method="post" action=(href(election_id, session_id)) {
                (ui::data_table(
                    &["Rank", "Nominee", "Votes", "Cutoff", "Advance", "Disqualify"],
                    &table_rows,
                    "No nominees.",
                ))
                (ui::field(ui::Field {
                    label: "Tie decision reason",
                    name: "tie_reason",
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
                    (ui::button("Approve and sign", ui::ButtonKind::Primary))
                }
            }
        },
    );
    let crumbs = [("Console", console.as_str())];
    let mut shell = ui::Shell::for_election("Top-3 review", &election, ui::Tab::Results);
    shell.breadcrumbs = &crumbs;
    ui::operator_shell(shell, body).into_response()
}

/// `POST .../sessions/{session_id}/top3`.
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
    let Some(key_dir) = state.tally.key_dir.clone() else {
        return refusal(
            StatusCode::CONFLICT,
            "The server was started without EVOTE_KEY_DIR, so no key stick is mounted.",
            &back,
        );
    };
    let selection = parse_selection(&form);
    match run_approval(
        &state.store,
        &state.key_limiter,
        key_dir,
        passphrase,
        session_id,
        &selection,
    )
    .await
    {
        Ok(()) => Redirect::to(&console).into_response(),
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
        Err(error @ (ApproveError::Rule(_) | ApproveError::Top3(_))) => {
            refusal(StatusCode::BAD_REQUEST, &error.to_string(), &back)
        }
        Err(error) => refusal(StatusCode::CONFLICT, &error.to_string(), &back),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use ed25519_dalek::{Signature, Verifier, VerifyingKey};

    use super::*;

    const PASSPHRASE: &str = "test-invented-passphrase";

    fn key_dir() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
    }

    fn signing_hex() -> String {
        std::fs::read_to_string(key_dir().join("signing.pub"))
            .unwrap()
            .trim()
            .to_owned()
    }

    fn selection(advance: &[u64], dq: &[(u64, &str)], tie: Option<&str>) -> Selection {
        Selection {
            advance: advance.iter().map(|id| NomineeId(*id)).collect(),
            disqualifications: dq
                .iter()
                .map(|(id, reason)| (NomineeId(*id), (*reason).to_owned()))
                .collect(),
            tie_break_reason: tie.map(str::to_owned),
        }
    }

    fn review(
        counts: &str,
        nominees: &[i64],
        pick: &Selection,
    ) -> Result<Top3Review, ApproveError> {
        review_of(counts, 20, nominees, pick)
    }

    const FOUR: [i64; 4] = [1, 2, 3, 4];

    #[test]
    fn the_form_is_read_into_a_selection() {
        let form: HashMap<String, String> = [
            ("advance_3", "on"),
            ("advance_1", "on"),
            ("dq_2", "on"),
            ("dqreason_2", "left the college"),
            ("dq_4", "on"),
            ("tie_reason", "  drew lots  "),
            ("unrelated", "x"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        let got = parse_selection(&form);
        assert_eq!(got.advance, vec![NomineeId(1), NomineeId(3)]);
        assert_eq!(
            got.disqualifications.get(&NomineeId(2)).unwrap(),
            "left the college"
        );
        assert_eq!(got.disqualifications.get(&NomineeId(4)).unwrap(), "");
        assert_eq!(got.tie_break_reason.as_deref(), Some("drew lots"));
        assert_eq!(parse_selection(&HashMap::new()), Selection::default());
    }

    #[test]
    fn the_top_three_advance_when_nothing_is_tied() {
        let counts = r#"{"1":4,"2":3,"3":2,"4":1,"abstain":0,"invalid":0}"#;
        let got = review(counts, &FOUR, &selection(&[1, 2, 3], &[], None)).unwrap();
        assert_eq!(got.advancing(), &[NomineeId(1), NomineeId(2), NomineeId(3)]);
        // Skipping a higher rank without disqualifying it is refused.
        assert!(matches!(
            review(counts, &FOUR, &selection(&[1, 2, 4], &[], None)),
            Err(ApproveError::Top3(Top3Error::LowerRankSelected))
        ));
        assert!(matches!(
            review(counts, &FOUR, &selection(&[1, 2], &[], None)),
            Err(ApproveError::Top3(Top3Error::WrongAdvancingCount { .. }))
        ));
    }

    #[test]
    fn a_third_place_tie_needs_the_operators_reason() {
        let counts = r#"{"1":4,"2":3,"3":2,"4":2,"abstain":0,"invalid":0}"#;
        assert!(matches!(
            review(counts, &FOUR, &selection(&[1, 2, 3], &[], None)),
            Err(ApproveError::Top3(Top3Error::MissingTieBreakReason))
        ));
        let got = review(
            counts,
            &FOUR,
            &selection(&[1, 2, 4], &[], Some("drew lots")),
        )
        .unwrap();
        assert_eq!(got.tie_break_reason(), Some("drew lots"));
    }

    #[test]
    fn a_disqualification_needs_a_reason_and_the_next_rank_takes_the_seat() {
        let counts = r#"{"1":4,"2":3,"3":2,"4":1,"abstain":0,"invalid":0}"#;
        let got = review(
            counts,
            &FOUR,
            &selection(&[1, 3, 4], &[(2, "not a member")], None),
        )
        .unwrap();
        assert_eq!(got.advancing(), &[NomineeId(1), NomineeId(3), NomineeId(4)]);
        assert_eq!(got.disqualifications().len(), 1);
        assert!(matches!(
            review(counts, &FOUR, &selection(&[1, 3, 4], &[(2, "  ")], None)),
            Err(ApproveError::Top3(Top3Error::MissingDisqualificationReason))
        ));
        assert!(matches!(
            review(counts, &FOUR, &selection(&[1, 2, 3], &[(2, "x")], None)),
            Err(ApproveError::Top3(Top3Error::DisqualifiedNomineeSelected))
        ));
    }

    #[test]
    fn fewer_than_three_nominees_all_advance_and_no_votes_cannot_be_ranked() {
        let counts = r#"{"1":2,"2":1,"abstain":0,"invalid":0}"#;
        let got = review(counts, &[1, 2], &selection(&[1, 2], &[], None)).unwrap();
        assert_eq!(got.advancing().len(), 2);
        assert!(matches!(
            review(counts, &[1, 2], &selection(&[1], &[], None)),
            Err(ApproveError::Top3(Top3Error::WrongAdvancingCount { .. }))
        ));
        assert!(matches!(
            review(r#"{"abstain":3}"#, &[1, 2], &selection(&[1, 2], &[], None)),
            Err(ApproveError::Rule(TallyError::NoVotesToRank))
        ));
    }

    fn facts(imported: Option<String>) -> ApprovalFacts {
        ApprovalFacts {
            position_id: 7,
            session_id: 11,
            names: FOUR
                .iter()
                .map(|id| (*id, format!("Nominee {id}")))
                .collect(),
            imported_signing_key_hex: imported,
        }
    }

    fn sample_review() -> Top3Review {
        review(
            r#"{"1":4,"2":3,"3":2,"4":1,"abstain":0,"invalid":0}"#,
            &FOUR,
            &selection(&[1, 3, 4], &[(2, "not a member")], None),
        )
        .unwrap()
    }

    #[test]
    fn the_approval_is_signed_by_the_imported_key_over_its_exact_bytes() {
        let write = compute_approval(
            &facts(Some(signing_hex())),
            &sample_review(),
            &key_dir(),
            PASSPHRASE,
        )
        .unwrap();
        assert_eq!(write.approved, vec![1, 3, 4]);
        assert_eq!(
            write.disqualifications,
            vec![(2, "not a member".to_owned())]
        );
        assert_eq!(write.signature.len(), 64);

        let signed: SignedApproval = serde_json::from_str(&write.signed_json).unwrap();
        assert_eq!(signed.body.position_id, 7);
        assert_eq!(signed.body.position_session_id, 11);
        assert_eq!(
            signed
                .body
                .approved
                .iter()
                .map(|c| c.nominee_id)
                .collect::<Vec<_>>(),
            vec![1, 3, 4]
        );
        assert_eq!(signed.body.approved[0].display_name, "Nominee 1");
        assert_eq!(hex::encode(&write.signature), signed.signature);

        let key = VerifyingKey::from_bytes(&parse_public_key_hex(&signing_hex()).unwrap()).unwrap();
        let signature = Signature::from_slice(&write.signature).unwrap();
        assert!(key.verify(&signed.body.signing_bytes(), &signature).is_ok());
        // Any change to the body breaks it.
        let mut changed = signed.body.clone();
        changed.approved.reverse();
        assert!(key.verify(&changed.signing_bytes(), &signature).is_err());
    }

    #[test]
    fn a_wrong_passphrase_or_a_different_signing_key_signs_nothing() {
        assert!(matches!(
            compute_approval(
                &facts(Some(signing_hex())),
                &sample_review(),
                &key_dir(),
                "wrong"
            ),
            Err(ApproveError::Key(KeyLoadError::Decrypt))
        ));
        let other = hex::encode([9_u8; 32]);
        assert!(matches!(
            compute_approval(
                &facts(Some(other)),
                &sample_review(),
                &key_dir(),
                PASSPHRASE
            ),
            Err(ApproveError::SigningKeyMismatch)
        ));
        assert!(matches!(
            compute_approval(&facts(None), &sample_review(), &key_dir(), PASSPHRASE),
            Err(ApproveError::SigningKeyNotImported)
        ));
        assert!(matches!(
            compute_approval(
                &facts(Some(signing_hex())),
                &sample_review(),
                Path::new("/nonexistent"),
                PASSPHRASE
            ),
            Err(ApproveError::Key(KeyLoadError::FileUnreadable(_)))
        ));
    }
}
