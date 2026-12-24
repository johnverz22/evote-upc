//! The Live screen: the console, running a position and deciding its result.
//! Counting, the counted figures, top 3 and ties stay on the server laptop, as
//! on the pages.

use axum::{
    Extension, Json, Router,
    extract::State,
    http::StatusCode,
    routing::{get, post},
};
use election_core::domain::NomineeId;
use election_core::reconcile::{R1, R2, R3, R4};
use election_core::rules::{PositionState, Stage1Tally, Stage2Decision};
use election_core::session::Stage;
use store::{PublishCheck, SessionRecord};

use crate::AppState;
use crate::api::setup::{election, election_row, position, typed_reason};
use crate::api::types::*;
use crate::api::{ApiError, ApiJson, ApiPath};
use crate::approve::{ApproveError, DISQUALIFIED, Selection, run_approval};
use crate::console::{start_block, state_label};
use crate::controller::{ControllerError, PublicPhase};
use crate::publish::{PublishError, parse_counts, release};
use crate::reconcile_route::{r1_text, r2_text, r3_text, r4_reason_text};
use crate::session::AuthenticatedOperator;
use crate::tally::{TallyError, run_tally};
use crate::tie::{TIE_DECIDED, run_tie_decision, stage2_tally};

const AUDIT_ROWS: u32 = 10;
/// The actor the reconciliation pages record.
const ACTOR: &str = "operator";

macro_rules! session_path {
    ($tail:literal) => {
        concat!("/api/operator/elections/{id}/sessions/{session_id}/", $tail)
    };
}

macro_rules! position_path {
    ($tail:literal) => {
        concat!(
            "/api/operator/elections/{id}/positions/{position_id}/",
            $tail
        )
    };
}

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/api/operator/elections/{id}/console", get(console))
        .route("/api/operator/clock/confirm", post(confirm_clock))
        .route(position_path!("start"), post(start))
        .route(position_path!("void"), post(void))
        .route(position_path!("vacate"), post(vacate))
        .route(position_path!("elect-unopposed"), post(elect_unopposed))
        .route(session_path!("close"), post(close))
        .route(session_path!("extend"), post(extend))
        .route(session_path!("resume"), post(resume))
        .route(session_path!("publish"), post(publish))
        .route(session_path!("reconciliation"), get(reconciliation))
        .route(session_path!("reconciliation/run"), post(reconcile))
        .route(
            session_path!("reconciliation/acknowledge"),
            post(acknowledge),
        )
        .route(session_path!("reconciliation/note"), post(note))
}

/// The routes that open ballots or show unpublished counts.
pub(super) fn laptop_router() -> Router<AppState> {
    Router::new()
        .route(session_path!("count"), post(count))
        .route(session_path!("review"), get(review))
        .route(session_path!("top3"), post(top3))
        .route(session_path!("tie"), post(tie))
}

type Api<T> = Result<Json<T>, ApiError>;

fn done() -> Api<OkBody> {
    Ok(Json(OkBody { ok: true }))
}

fn conflict(code: &'static str, message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, code, message)
}

fn controller_error(error: ControllerError) -> ApiError {
    match error {
        ControllerError::Store(error) => error.into(),
        ControllerError::Gate(refusal) => conflict("clock_unchecked", refusal.to_string()),
        other => conflict("conflict", other.to_string()),
    }
}

/// Refuses a session of another election.
async fn owned(state: &AppState, election_id: i64, session_id: i64) -> Result<(), ApiError> {
    match state.store.session_election_id(session_id).await? {
        Some(id) if id == election_id => Ok(()),
        _ => Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "There is no such session.",
        )),
    }
}

fn phase_word(session: &SessionRecord, phase: PublicPhase) -> &'static str {
    if session.suspended_at.is_some() {
        return "suspended";
    }
    match phase {
        PublicPhase::Open => "open",
        PublicPhase::Closing => "closing",
        PublicPhase::Paused => "paused",
        PublicPhase::Waiting => "starting",
        PublicPhase::Closed => "closed",
    }
}

async fn console(State(state): State<AppState>, ApiPath(id): ApiPath<i64>) -> Api<Console> {
    let election = election(&state, id).await?;
    let positions = state.store.positions(id).await?;
    let names = state.store.stage_names(id).await?.unwrap_or_default();
    let status = state.controller.startup_status().await?;
    let gate = status.blocker();
    let public = state.controller.public_state();

    let session = match state
        .store
        .unfinished_session()
        .await?
        .filter(|s| s.election_id == id)
    {
        Some(s) => {
            let stage = Stage::from_number(s.stage).unwrap_or(Stage::One);
            let registered = positions
                .iter()
                .find(|p| p.id == s.position_id)
                .and_then(|p| p.registered_count)
                .unwrap_or(0);
            Some(LiveSession {
                id: s.id,
                position_id: s.position_id,
                stage: stage.number(),
                stage_label: names.label_for(stage),
                phase: phase_word(&s, public.phase).to_owned(),
                remaining_ms: public.remaining_ms,
                suspended: s.suspended_at.is_some(),
                turnout: state.store.turnout(s.id).await?,
                registered,
            })
        }
        None => None,
    };

    let election_open = election.status == "open";
    let mut rows = Vec::with_capacity(positions.len());
    for p in &positions {
        let waiting = matches!(p.state.as_str(), "s1_closed" | "s2_closed" | "top3_review");
        let closed_session = if waiting {
            state.store.latest_closed_session(p.id).await?
        } else {
            None
        };
        let counted = match closed_session {
            Some(session_id) => state.store.stored_tally(session_id).await?.is_some(),
            None => false,
        };
        rows.push(ConsolePosition {
            id: p.id,
            title: p.title.clone(),
            state: p.state.clone(),
            state_label: state_label(&p.state, &names),
            registered: p.registered_count,
            nominee_count: p.nominee_count,
            unopposed: p.is_unopposed,
            start_block: start_block(election_open, gate, p, &positions)
                .map(|block| block.text().to_owned()),
            closed_session,
            counted,
        });
    }

    let audit = state.store.recent_audit(AUDIT_ROWS).await?;
    Ok(Json(Console {
        election: election_row(election),
        clock: Clock {
            now_utc: status.now_utc,
            ok: status.clock_ok,
            confirmed: status.clock_confirmed,
            jumped: state.controller.clock_jump_seen(),
        },
        session,
        positions: rows,
        audit: audit
            .into_iter()
            .map(|entry| AuditRow {
                at: entry.at,
                actor: entry.actor,
                action: entry.action,
            })
            .collect(),
    }))
}

async fn confirm_clock(
    State(state): State<AppState>,
    Extension(operator): Extension<AuthenticatedOperator>,
) -> Api<OkBody> {
    state
        .controller
        .confirm_clock(&operator.username)
        .await
        .map_err(controller_error)?;
    done()
}

/// Confirms the nominees of a draft position and starts it. A position with one
/// nominee is only marked ready, to be elected unopposed.
async fn start(
    State(state): State<AppState>,
    Extension(operator): Extension<AuthenticatedOperator>,
    ApiPath((id, position_id)): ApiPath<(i64, i64)>,
    ApiJson(body): ApiJson<SecondsBody>,
) -> Api<Started> {
    let record = position(&state, id, position_id).await?;
    let stage = match PositionState::parse(&record.state) {
        Some(PositionState::Draft | PositionState::Ready) => Stage::One,
        Some(PositionState::Stage2Ready) => Stage::Two,
        _ => return Err(ApiError::from(store::StoreError::PositionState)),
    };
    if record.state == "draft" {
        state.store.mark_position_ready(position_id).await?;
        if record.nominee_count == 1 {
            return Ok(Json(Started {
                session_id: None,
                unopposed: true,
            }));
        }
    }
    let started = state
        .controller
        .start(position_id, stage, body.seconds)
        .await
        .map_err(controller_error)?;
    tracing::info!(operator = %operator.username, session = started.session_id, "session started");
    Ok(Json(Started {
        session_id: Some(started.session_id),
        unopposed: false,
    }))
}

async fn void(
    State(state): State<AppState>,
    ApiPath((id, position_id)): ApiPath<(i64, i64)>,
    ApiJson(body): ApiJson<ReasonBody>,
) -> Api<OkBody> {
    let reason = typed_reason(&body.reason)?;
    position(&state, id, position_id).await?;
    state
        .controller
        .void(position_id, reason)
        .await
        .map_err(controller_error)?;
    done()
}

async fn vacate(
    State(state): State<AppState>,
    ApiPath((id, position_id)): ApiPath<(i64, i64)>,
    ApiJson(body): ApiJson<VacateBody>,
) -> Api<Created> {
    let reason = typed_reason(&body.reason)?;
    position(&state, id, position_id).await?;
    let id = state
        .controller
        .vacate(position_id, reason, body.allow_previous_holder)
        .await
        .map_err(controller_error)?;
    Ok(Json(Created { id }))
}

async fn elect_unopposed(
    State(state): State<AppState>,
    ApiPath((id, position_id)): ApiPath<(i64, i64)>,
) -> Api<OkBody> {
    position(&state, id, position_id).await?;
    state
        .controller
        .elect_unopposed(position_id)
        .await
        .map_err(controller_error)?;
    done()
}

async fn close(
    State(state): State<AppState>,
    ApiPath((id, session_id)): ApiPath<(i64, i64)>,
) -> Api<OkBody> {
    owned(&state, id, session_id).await?;
    state
        .controller
        .close_now(session_id)
        .await
        .map_err(controller_error)?;
    done()
}

async fn extend(
    State(state): State<AppState>,
    ApiPath((id, session_id)): ApiPath<(i64, i64)>,
    ApiJson(body): ApiJson<SecondsBody>,
) -> Api<OkBody> {
    owned(&state, id, session_id).await?;
    state
        .controller
        .extend(session_id, body.seconds, "operator extended session")
        .await
        .map_err(controller_error)?;
    done()
}

async fn resume(
    State(state): State<AppState>,
    ApiPath((id, session_id)): ApiPath<(i64, i64)>,
    ApiJson(body): ApiJson<SecondsBody>,
) -> Api<OkBody> {
    owned(&state, id, session_id).await?;
    state
        .controller
        .resume(session_id, body.seconds, "operator resumed session")
        .await
        .map_err(controller_error)?;
    done()
}

/// Names the checks that block publishing.
fn blocked(check: &PublishCheck) -> ApiError {
    let result = &check.reconciliation;
    let mut failed = Vec::new();
    if result.r1 != R1::Pass {
        failed.push("R1 (receipts and ballots)");
    }
    if result.r2 != R2::Pass {
        failed.push("R2 (spool)");
    }
    if result.r3 != R3::Pass {
        failed.push("R3 (seal and audit chain)");
    }
    if result.r4 != R4::Pass && !check.r4_acknowledged {
        failed.push("R4 (eligibility, not acknowledged)");
    }
    conflict(
        "reconciliation_blocked",
        format!("Publishing is blocked by: {}.", failed.join(", ")),
    )
}

fn publish_error(error: PublishError) -> ApiError {
    let message = error.to_string();
    match error {
        PublishError::Store(error) => error.into(),
        PublishError::Blocked(check) => blocked(&check),
        PublishError::TieDecisionNeeded => conflict("tie_needed", message),
        PublishError::NothingToRank => conflict("nothing_to_rank", message),
        PublishError::NotReady(_) => conflict("not_ready", message),
        PublishError::BadTally(_) | PublishError::Rule(_) => {
            ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "bad_tally", message)
        }
    }
}

async fn publish(
    State(state): State<AppState>,
    ApiPath((id, session_id)): ApiPath<(i64, i64)>,
) -> Api<OkBody> {
    owned(&state, id, session_id).await?;
    release(&state, session_id, "released after count")
        .await
        .map_err(publish_error)?;
    done()
}

/// Runs the count again after the automatic one failed. It does not publish.
async fn count(
    State(state): State<AppState>,
    ApiPath((id, session_id)): ApiPath<(i64, i64)>,
) -> Api<OkBody> {
    owned(&state, id, session_id).await?;
    match run_tally(&state.store, session_id, state.tally.binary_hash.clone()).await {
        Ok(_) => done(),
        Err(TallyError::Store(error)) => Err(error.into()),
        Err(error @ TallyError::TaskFailed) => Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            error.to_string(),
        )),
        Err(error) => Err(conflict("count_failed", error.to_string())),
    }
}

async fn reconciliation(
    State(state): State<AppState>,
    ApiPath((id, session_id)): ApiPath<(i64, i64)>,
) -> Api<Reconciliation> {
    owned(&state, id, session_id).await?;
    let spool = state.store.spool_state(session_id, false).await?;
    let report = state.store.reconciliation_report(session_id, spool).await?;
    let result = &report.result;
    let flag_count = result.audit_counts().1;
    let acknowledged =
        flag_count > 0 && state.store.r4_acknowledged(session_id, flag_count).await?;
    let flags = match &result.r4 {
        R4::Pass => Vec::new(),
        R4::Flagged(list) => list
            .iter()
            .map(|flag| Flag {
                voter_id: flag.voter.0,
                reason: r4_reason_text(flag.reason).to_owned(),
            })
            .collect(),
    };
    Ok(Json(Reconciliation {
        r1: Check {
            pass: result.r1 == R1::Pass,
            detail: r1_text(&report),
        },
        r2: Check {
            pass: result.r2 == R2::Pass,
            detail: r2_text(result.r2),
        },
        r3: Check {
            pass: result.r3 == R3::Pass,
            detail: r3_text(&result.r3),
        },
        flags,
        acknowledged,
        allows_tally: result.allows_tally(),
        allows_publish: result.allows_publish(acknowledged),
        notes: state.store.r5_notes(session_id).await?,
    }))
}

async fn reconcile(
    State(state): State<AppState>,
    ApiPath((id, session_id)): ApiPath<(i64, i64)>,
) -> Api<OkBody> {
    owned(&state, id, session_id).await?;
    let spool = state.store.spool_state(session_id, true).await?;
    state.store.reconcile_session(session_id, spool).await?;
    done()
}

/// Acknowledges the R4 flags and, as on the page, publishes a waiting count.
async fn acknowledge(
    State(state): State<AppState>,
    ApiPath((id, session_id)): ApiPath<(i64, i64)>,
) -> Api<Acknowledged> {
    owned(&state, id, session_id).await?;
    let spool = state.store.spool_state(session_id, true).await?;
    state
        .store
        .acknowledge_r4(session_id, ACTOR, "acknowledged by operator", spool)
        .await?;
    let waiting = state
        .store
        .stored_tally(session_id)
        .await?
        .is_some_and(|t| !t.published);
    if waiting {
        release(&state, session_id, "released after R4 acknowledgement")
            .await
            .map_err(publish_error)?;
    }
    Ok(Json(Acknowledged { published: waiting }))
}

async fn note(
    State(state): State<AppState>,
    ApiPath((id, session_id)): ApiPath<(i64, i64)>,
    ApiJson(body): ApiJson<NoteBody>,
) -> Api<OkBody> {
    owned(&state, id, session_id).await?;
    state
        .store
        .record_r5_note(session_id, ACTOR, &body.note)
        .await?;
    done()
}

fn approve_error(error: ApproveError) -> ApiError {
    let message = error.to_string();
    match error {
        ApproveError::Store(error) => error.into(),
        ApproveError::Rule(_) | ApproveError::Top3(_) => {
            ApiError::new(StatusCode::BAD_REQUEST, "invalid", message)
        }
        ApproveError::NotReady(_) | ApproveError::BadTally(_) => conflict("not_ready", message),
    }
}

async fn review(
    State(state): State<AppState>,
    ApiPath((id, session_id)): ApiPath<(i64, i64)>,
) -> Api<Review> {
    owned(&state, id, session_id).await?;
    let facts = state.store.session_facts(session_id).await?;
    let tally = state
        .store
        .stored_tally(session_id)
        .await?
        .ok_or_else(|| conflict("not_ready", "The session has not been counted."))?;
    let nominees = state.store.nominees(facts.position_id).await?;
    let counts = parse_counts(&tally.counts_json).map_err(publish_error)?;
    let row = |nominee: NomineeId, votes: u64| CountRow {
        nominee_id: nominee.0,
        name: nominees
            .iter()
            .find(|n| u64::try_from(n.id).ok() == Some(nominee.0))
            .map_or_else(
                || format!("nominee {}", nominee.0),
                |n| n.display_name.clone(),
            ),
        votes,
    };
    let mut rows: Vec<CountRow> = counts.votes.iter().map(|(n, v)| row(*n, *v)).collect();
    rows.sort_by(|a, b| b.votes.cmp(&a.votes).then(a.nominee_id.cmp(&b.nominee_id)));

    let top3 = match facts.registered_count {
        Some(registered)
            if facts.stage == Stage::One
                && facts.position_state == PositionState::Top3Review
                && tally.published =>
        {
            let ids: Vec<NomineeId> = facts
                .nominee_ids
                .iter()
                .filter_map(|id| u64::try_from(*id).ok().map(NomineeId))
                .collect();
            let proposal = Stage1Tally::new(
                registered,
                ids.iter().copied(),
                counts.votes.clone(),
                counts.abstain,
                counts.invalid,
            )
            .and_then(|tally| tally.top3_proposal(&ids))
            .map_err(|error| conflict("not_ready", error.to_string()))?;
            let precheck = if proposal.boundary_tie().is_empty() {
                proposal.ranked().len().min(3)
            } else {
                3 - proposal.initial_slots()
            };
            Some(Top3 {
                ranked: proposal.ranked().iter().map(|(n, v)| row(*n, *v)).collect(),
                tied: proposal.boundary_tie().iter().map(|n| n.0).collect(),
                preselected: proposal
                    .ranked()
                    .iter()
                    .take(precheck)
                    .map(|(n, _)| n.0)
                    .collect(),
            })
        }
        _ => None,
    };

    let tie = match facts.registered_count {
        Some(registered)
            if facts.stage == Stage::Two
                && facts.position_state == PositionState::Stage2Closed
                && !tally.published
                && state.store.tie_decision(session_id).await?.is_none() =>
        {
            let approved = state
                .store
                .stage2_candidates(facts.position_id)
                .await?
                .ok_or_else(|| conflict("not_ready", "The position has no top-3 approval."))?;
            let stage2 =
                stage2_tally(&tally.counts_json, registered, &approved).map_err(approve_error)?;
            match stage2.decision() {
                Stage2Decision::Tie(tied) => Some(
                    tied.iter()
                        .map(|n| row(*n, stage2.votes().get(n).copied().unwrap_or_default()))
                        .collect(),
                ),
                _ => None,
            }
        }
        _ => None,
    };

    Ok(Json(Review {
        stage: facts.stage.number(),
        published: tally.published,
        registered: facts.registered_count,
        counts: rows,
        abstain: counts.abstain,
        invalid: counts.invalid,
        top3,
        tie,
    }))
}

async fn top3(
    State(state): State<AppState>,
    ApiPath((id, session_id)): ApiPath<(i64, i64)>,
    ApiJson(body): ApiJson<Top3Body>,
) -> Api<OkBody> {
    owned(&state, id, session_id).await?;
    let mut advance: Vec<NomineeId> = body.advance.into_iter().map(NomineeId).collect();
    advance.sort();
    advance.dedup();
    let selection = Selection {
        advance,
        disqualifications: body
            .disqualify
            .into_iter()
            .map(|n| (NomineeId(n), DISQUALIFIED.to_owned()))
            .collect(),
        tie_break_reason: None,
    };
    run_approval(&state.store, session_id, &selection)
        .await
        .map_err(approve_error)?;
    done()
}

/// Records the winner of a tie and publishes the result.
async fn tie(
    State(state): State<AppState>,
    ApiPath((id, session_id)): ApiPath<(i64, i64)>,
    ApiJson(body): ApiJson<TieBody>,
) -> Api<OkBody> {
    owned(&state, id, session_id).await?;
    run_tie_decision(
        &state.store,
        session_id,
        NomineeId(body.winner),
        TIE_DECIDED,
    )
    .await
    .map_err(approve_error)?;
    release(&state, session_id, "released after tie decision")
        .await
        .map_err(publish_error)?;
    done()
}
