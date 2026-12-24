//! Setup: elections, positions, nominees, the roll, corrections, enrollments,
//! settings, open and close. The store enforces what may change in which state.

use axum::{
    Json, Router,
    extract::{Multipart, Query, State, multipart::MultipartRejection},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use election_core::setup::{COMMON_POSITIONS, StageNames, suggested_title};
use roll::{RowStatus, Voter};
use serde::Deserialize;
use store::{ElectionScope, ElectionSummary, PositionInput, PositionRecord, StoreError};

use crate::api::types::*;
use crate::api::{ApiError, ApiJson, ApiPath};
use crate::setup_route::{event_scope, preset_scope, resolve_scope, scope_label, voter_url};
use crate::{AppState, ElectionInput};

pub(super) fn router() -> Router<AppState> {
    const ELECTION: &str = "/api/operator/elections/{id}";
    let elections = Router::new()
        .route("/api/operator/elections", get(list).post(create))
        .route(ELECTION, get(detail).post(update))
        .route("/api/operator/elections/{id}/stages", post(stages))
        .route(
            "/api/operator/elections/{id}/registration",
            post(registration),
        )
        .route("/api/operator/elections/{id}/open", post(open))
        .route("/api/operator/elections/{id}/close", post(close))
        .route(
            "/api/operator/elections/{id}/print",
            get(crate::printed::print_json),
        )
        .route("/api/operator/elections/{id}/qr", get(qr))
        .route("/api/operator/audit", get(audit))
        .route("/api/operator/audit/chain.json", get(chain_json))
        .route(
            "/api/operator/elections/{id}/sessions/{session_id}/evidence.json",
            get(evidence_json),
        );

    let positions = Router::new()
        .route(
            "/api/operator/elections/{id}/positions",
            post(create_position),
        )
        .route(
            "/api/operator/elections/{id}/positions/preset",
            post(add_preset),
        )
        .route(
            "/api/operator/elections/{id}/positions/order",
            post(reorder),
        )
        .route(
            "/api/operator/elections/{id}/positions/{position_id}",
            post(update_position),
        )
        .route(
            "/api/operator/elections/{id}/positions/{position_id}/remove",
            post(remove_position),
        )
        .route(
            "/api/operator/elections/{id}/positions/{position_id}/nominees",
            get(nominees),
        )
        .route(
            "/api/operator/elections/{id}/positions/{position_id}/nominees/roll",
            post(add_roll_nominee),
        )
        .route(
            "/api/operator/elections/{id}/positions/{position_id}/nominees/outside",
            post(add_outside_nominee),
        )
        .route(
            "/api/operator/elections/{id}/positions/{position_id}/nominees/{nominee_id}/remove",
            post(remove_nominee),
        )
        .route(
            "/api/operator/elections/{id}/positions/{position_id}/ready",
            post(ready),
        );

    let voters = Router::new()
        .route(
            "/api/operator/elections/{id}/roll",
            get(roll_list).post(add_voter),
        )
        .route(
            "/api/operator/elections/{id}/roll.csv",
            get(crate::export_csv),
        )
        .route(
            "/api/operator/elections/{id}/roll.xlsx",
            get(crate::export_excel),
        )
        .route(
            "/api/operator/roll/template.xlsx",
            get(crate::excel_template),
        )
        .route(
            "/api/operator/elections/{id}/roll/import/preview",
            post(import_preview),
        )
        .route(
            "/api/operator/elections/{id}/roll/import/commit",
            post(import_commit),
        )
        .route(
            "/api/operator/references",
            get(references).post(edit_reference),
        )
        .route("/api/operator/elections/{id}/corrections", get(corrections))
        .route(
            "/api/operator/elections/{id}/corrections/{correction_id}/approve",
            post(approve_correction),
        )
        .route(
            "/api/operator/elections/{id}/corrections/{correction_id}/reject",
            post(reject_correction),
        )
        .route("/api/operator/elections/{id}/enrollments", get(enrollments))
        .route(
            "/api/operator/elections/{id}/enrollments/{device_id}/approve",
            post(approve_device),
        )
        .route(
            "/api/operator/elections/{id}/enrollments/{device_id}/revoke",
            post(revoke_device),
        )
        .route(
            "/api/operator/elections/{id}/enrollments/{device_id}/clear-lockout",
            post(clear_lockout),
        )
        .route("/api/operator/settings", get(settings).post(save_settings));

    elections.merge(positions).merge(voters)
}

type Api<T> = Result<Json<T>, ApiError>;

fn done() -> Api<OkBody> {
    Ok(Json(OkBody { ok: true }))
}

fn not_found(what: &str) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "not_found",
        format!("There is no such {what}."),
    )
}

/// A store refusal the operator can act on. The voter routes hide these.
fn refused(error: StoreError) -> ApiError {
    let (status, code) = match error {
        StoreError::InvalidRollRow { .. } | StoreError::DuplicateImportLicense(_) => {
            (StatusCode::UNPROCESSABLE_ENTITY, "invalid_record")
        }
        StoreError::DeviceNotFound => (StatusCode::NOT_FOUND, "not_found"),
        StoreError::FrozenRoll
        | StoreError::MatchExists
        | StoreError::DuplicateLicense
        | StoreError::ReferencesUnconfirmed
        | StoreError::LicenseLevelInUse
        | StoreError::DeviceAlreadyLive
        | StoreError::DeviceRevoked
        | StoreError::DeviceLocked
        | StoreError::DeviceState => (StatusCode::CONFLICT, "conflict"),
        other => return other.into(),
    };
    ApiError::new(status, code, error.to_string())
}

pub(super) async fn election(state: &AppState, id: i64) -> Result<ElectionSummary, ApiError> {
    state
        .store
        .elections()
        .await?
        .into_iter()
        .find(|e| e.id == id)
        .ok_or_else(|| not_found("election"))
}

/// The position, only if it belongs to this election.
pub(super) async fn position(
    state: &AppState,
    election_id: i64,
    position_id: i64,
) -> Result<PositionRecord, ApiError> {
    state
        .store
        .positions(election_id)
        .await?
        .into_iter()
        .find(|p| p.id == position_id)
        .ok_or_else(|| not_found("position"))
}

pub(super) fn election_row(election: ElectionSummary) -> ElectionRow {
    ElectionRow {
        id: election.id,
        name: election.name,
        date: election.date,
        scope: election.scope,
        status: election.status,
    }
}

async fn list(State(state): State<AppState>) -> Api<ElectionList> {
    let elections = state.store.elections().await?;
    Ok(Json(ElectionList {
        elections: elections.into_iter().map(election_row).collect(),
    }))
}

async fn scope_of(
    state: &AppState,
    body: ElectionBody,
) -> Result<(String, String, ElectionScope), ApiError> {
    let input = ElectionInput {
        name: body.name,
        date: body.date,
        scope: body.scope,
        district: body.district,
        new_district: body.new_district,
        section: body.section,
        new_section: body.new_section,
    };
    let scope = resolve_scope(&state.store, &input)
        .await
        .map_err(|message| ApiError::new(StatusCode::BAD_REQUEST, "invalid", message))?;
    Ok((input.name, input.date, scope))
}

async fn create(
    State(state): State<AppState>,
    ApiJson(body): ApiJson<ElectionBody>,
) -> Api<Created> {
    let (name, date, scope) = scope_of(&state, body).await?;
    let id = state
        .store
        .create_election(&name, &date, scope)
        .await
        .map_err(refused)?;
    Ok(Json(Created { id }))
}

async fn update(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(body): ApiJson<ElectionBody>,
) -> Api<OkBody> {
    election(&state, id).await?;
    let (name, date, scope) = scope_of(&state, body).await?;
    state
        .store
        .update_election_details(id, &name, &date, scope)
        .await
        .map_err(refused)?;
    done()
}

fn position_view(p: PositionRecord) -> Position {
    Position {
        id: p.id,
        title: p.title,
        scope_kind: p.scope_kind,
        scope_district: p.scope_district,
        scope_section: p.scope_section,
        scope_label: p.scope_label,
        min_license_rank: p.min_license_rank,
        min_age: p.min_age,
        max_age: p.max_age,
        sex_rule: p.sex_rule,
        s1_seconds: p.s1_seconds,
        s2_seconds: p.s2_seconds,
        state: p.state,
        nominee_count: p.nominee_count,
        has_session: p.has_session,
    }
}

async fn detail(State(state): State<AppState>, ApiPath(id): ApiPath<i64>) -> Api<ElectionDetail> {
    let election = election(&state, id).await?;
    let data = state
        .store
        .launch_data(id)
        .await?
        .ok_or_else(|| not_found("election"))?;
    let names = state
        .store
        .stage_names(id)
        .await?
        .unwrap_or_else(StageNames::defaults);
    let (default_seconds, _) = state.store.default_stage_durations().await?;
    let startup_ok = state.controller.startup_status().await?.blocker().is_none();
    let scope = event_scope(&election.scope);
    let presets = COMMON_POSITIONS
        .iter()
        .filter(|preset| preset.offered_in(preset_scope(&scope)))
        .map(|preset| Preset {
            preset: preset.title.to_owned(),
            title: suggested_title(scope_label(&scope), preset.title),
        })
        .collect();
    let positions = state.store.positions(id).await?;
    Ok(Json(ElectionDetail {
        election: election_row(election),
        stage1_name: names.stage1().to_owned(),
        stage2_name: names.stage2().to_owned(),
        stage_seconds: data
            .common_stage_seconds
            .unwrap_or_else(|| u32::try_from(default_seconds).unwrap_or(60)),
        roll_voters: data.roll_voters,
        enrolled_voters: data.enrolled_voters,
        pending_approvals: data.pending_approvals,
        missing: data
            .missing_items(startup_ok)
            .iter()
            .map(|item| item.description().to_owned())
            .collect(),
        positions: positions.into_iter().map(position_view).collect(),
        presets,
    }))
}

async fn stages(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(body): ApiJson<StagesBody>,
) -> Api<OkBody> {
    election(&state, id).await?;
    state
        .store
        .set_stage_names(id, &body.stage1_name, &body.stage2_name)
        .await
        .map_err(refused)?;
    state
        .store
        .set_all_stage_durations(id, body.seconds)
        .await
        .map_err(refused)?;
    done()
}

async fn registration(State(state): State<AppState>, ApiPath(id): ApiPath<i64>) -> Api<OkBody> {
    state.store.start_registration(id).await.map_err(refused)?;
    done()
}

async fn open(State(state): State<AppState>, ApiPath(id): ApiPath<i64>) -> Api<OkBody> {
    state
        .store
        .open_election(id, "Opened voting")
        .await
        .map_err(refused)?;
    done()
}

async fn close(State(state): State<AppState>, ApiPath(id): ApiPath<i64>) -> Api<OkBody> {
    state
        .store
        .close_election(id, "closed by operator")
        .await
        .map_err(refused)?;
    done()
}

fn position_input(body: PositionBody) -> Result<PositionInput, ApiError> {
    let scope =
        crate::election_scope(&body.scope, body.district, body.section).ok_or_else(|| {
            ApiError::new(StatusCode::BAD_REQUEST, "invalid", "Invalid position scope")
        })?;
    Ok(PositionInput {
        title: body.title,
        scope,
        min_license_rank: body.min_license_rank,
        min_age: body.min_age,
        max_age: body.max_age,
        sex_rule: body.sex_rule,
        s1_seconds: body.s1_seconds,
        s2_seconds: body.s2_seconds,
    })
}

async fn create_position(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(body): ApiJson<PositionBody>,
) -> Api<Created> {
    election(&state, id).await?;
    let id = state
        .store
        .create_position(id, position_input(body)?)
        .await
        .map_err(refused)?;
    Ok(Json(Created { id }))
}

async fn add_preset(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(body): ApiJson<PresetBody>,
) -> Api<OkBody> {
    let election = election(&state, id).await?;
    let scope = event_scope(&election.scope);
    let preset = COMMON_POSITIONS
        .iter()
        .find(|p| p.title == body.preset && p.offered_in(preset_scope(&scope)))
        .ok_or_else(|| not_found("common position"))?;
    let title = suggested_title(scope_label(&scope), preset.title);
    state
        .store
        .create_position_from_preset(id, preset, &title, scope)
        .await
        .map_err(refused)?;
    done()
}

async fn reorder(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(body): ApiJson<OrderBody>,
) -> Api<OkBody> {
    election(&state, id).await?;
    state
        .store
        .reorder_positions(id, body.ids)
        .await
        .map_err(refused)?;
    done()
}

async fn update_position(
    State(state): State<AppState>,
    ApiPath((id, position_id)): ApiPath<(i64, i64)>,
    ApiJson(body): ApiJson<PositionBody>,
) -> Api<OkBody> {
    position(&state, id, position_id).await?;
    state
        .store
        .update_position(position_id, position_input(body)?)
        .await
        .map_err(refused)?;
    done()
}

async fn remove_position(
    State(state): State<AppState>,
    ApiPath((id, position_id)): ApiPath<(i64, i64)>,
) -> Api<OkBody> {
    position(&state, id, position_id).await?;
    state
        .store
        .remove_position(position_id)
        .await
        .map_err(refused)?;
    done()
}

async fn nominees(
    State(state): State<AppState>,
    ApiPath((id, position_id)): ApiPath<(i64, i64)>,
) -> Api<Nominees> {
    position(&state, id, position_id).await?;
    let nominees = state.store.nominees(position_id).await?;
    let voters = state
        .store
        .eligible_roll_voters_for_position(position_id)
        .await?;
    Ok(Json(Nominees {
        nominees: nominees
            .into_iter()
            .map(|n| Nominee {
                id: n.id,
                voter_id: n.voter_id,
                name: n.display_name,
                outside_person: n.outside_person,
                qualified: n.qualified,
                qualification_reason: n.qualification_reason,
                exception_reason: n.exception_reason,
            })
            .collect(),
        voters: voters
            .into_iter()
            .map(|v| EligibleVoter {
                id: v.id,
                name: v.display_name,
                license_number: v.license_number,
                qualified: v.qualified,
                qualification_reason: v.qualification_reason,
            })
            .collect(),
    }))
}

async fn add_roll_nominee(
    State(state): State<AppState>,
    ApiPath((id, position_id)): ApiPath<(i64, i64)>,
    ApiJson(body): ApiJson<RollNomineeBody>,
) -> Api<Created> {
    position(&state, id, position_id).await?;
    let exception = body
        .confirm_exception
        .then_some("added despite the eligibility rules");
    let id = state
        .store
        .add_roll_nominee(position_id, body.voter_id, exception)
        .await
        .map_err(refused)?;
    Ok(Json(Created { id }))
}

async fn add_outside_nominee(
    State(state): State<AppState>,
    ApiPath((id, position_id)): ApiPath<(i64, i64)>,
    ApiJson(body): ApiJson<OutsideNomineeBody>,
) -> Api<Created> {
    position(&state, id, position_id).await?;
    let reason = body
        .note
        .as_deref()
        .map(str::trim)
        .filter(|note| !note.is_empty())
        .unwrap_or("outside nominee added");
    let id = state
        .store
        .add_outside_nominee(position_id, &body.name, body.note.as_deref(), reason)
        .await
        .map_err(refused)?;
    Ok(Json(Created { id }))
}

async fn remove_nominee(
    State(state): State<AppState>,
    ApiPath((id, position_id, nominee_id)): ApiPath<(i64, i64, i64)>,
) -> Api<OkBody> {
    position(&state, id, position_id).await?;
    let nominees = state.store.nominees(position_id).await?;
    if !nominees.iter().any(|n| n.id == nominee_id) {
        return Err(not_found("nominee"));
    }
    state
        .store
        .remove_nominee(nominee_id)
        .await
        .map_err(refused)?;
    done()
}

async fn ready(
    State(state): State<AppState>,
    ApiPath((id, position_id)): ApiPath<(i64, i64)>,
) -> Api<OkBody> {
    position(&state, id, position_id).await?;
    state
        .store
        .mark_position_ready(position_id)
        .await
        .map_err(refused)?;
    done()
}

fn roll_voter(v: Voter) -> RollVoter {
    RollVoter {
        first_name: v.first_name,
        middle_name: v.middle_name,
        last_name: v.last_name,
        license_number: v.license_number,
        birth_date: v.birth_date,
        sex: v.sex,
        district: v.district,
        section: v.section,
        license_level: v.license_level,
    }
}

async fn roll_list(State(state): State<AppState>, ApiPath(id): ApiPath<i64>) -> Api<Roll> {
    election(&state, id).await?;
    let voters = state.store.roll_voters(id).await?;
    Ok(Json(Roll {
        voters: voters.into_iter().map(roll_voter).collect(),
    }))
}

async fn add_voter(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(body): ApiJson<RollVoter>,
) -> Api<OkBody> {
    election(&state, id).await?;
    let present = |value: Option<String>| value.filter(|v| !v.trim().is_empty());
    let voter = Voter {
        first_name: body.first_name,
        middle_name: present(body.middle_name),
        last_name: body.last_name,
        license_number: body.license_number,
        birth_date: body.birth_date,
        sex: body.sex,
        district: body.district,
        section: body.section,
        license_level: present(body.license_level),
    };
    state
        .store
        .add_roll_voter(id, voter)
        .await
        .map_err(refused)?;
    done()
}

/// The rows of an uploaded workbook, classified against the roll.
struct Upload {
    rows: Vec<roll::PreviewRow>,
    update_matches: bool,
    confirm_new_references: bool,
}

async fn upload(
    state: &AppState,
    election_id: i64,
    multipart: Result<Multipart, MultipartRejection>,
) -> Result<Upload, ApiError> {
    let invalid =
        |message: String| ApiError::new(StatusCode::BAD_REQUEST, "invalid_workbook", message);
    election(state, election_id).await?;
    let mut multipart = multipart.map_err(|_| invalid("invalid multipart form".to_owned()))?;
    let (bytes, update_matches, confirm_new_references) = crate::read_excel_upload(&mut multipart)
        .await
        .map_err(invalid)?;
    let rows = roll::read_excel(&bytes)
        .map_err(|error| invalid(format!("Workbook could not be read: {error:?}")))?;
    let rows = crate::classify_rows(
        &state.store,
        election_id,
        rows,
        update_matches,
        confirm_new_references,
    )
    .await
    .map_err(invalid)?;
    Ok(Upload {
        rows,
        update_matches,
        confirm_new_references,
    })
}

async fn import_preview(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    multipart: Result<Multipart, MultipartRejection>,
) -> Api<ImportPreview> {
    let upload = upload(&state, id, multipart).await?;
    let rows = upload
        .rows
        .into_iter()
        .map(|row| ImportRow {
            row: row.source_row,
            status: match row.status {
                RowStatus::New => "new",
                RowStatus::Changed => "changed",
                RowStatus::Unchanged => "unchanged",
                RowStatus::Rejected => "rejected",
            }
            .to_owned(),
            reasons: row.reasons,
            voter: roll_voter(row.voter),
        })
        .collect();
    Ok(Json(ImportPreview { rows }))
}

/// Takes the same workbook again and commits its new and changed rows together.
async fn import_commit(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    multipart: Result<Multipart, MultipartRejection>,
) -> Api<ImportDone> {
    let upload = upload(&state, id, multipart).await?;
    let valid: Vec<Voter> = upload
        .rows
        .into_iter()
        .filter(|row| matches!(row.status, RowStatus::New | RowStatus::Changed))
        .map(|row| row.voter)
        .collect();
    if valid.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "nothing_to_import",
            "There are no new or changed valid rows to commit.",
        ));
    }
    let (new, changed) = state
        .store
        .commit_roll(
            id,
            valid,
            upload.update_matches,
            upload.confirm_new_references,
        )
        .await
        .map_err(refused)?;
    Ok(Json(ImportDone { new, changed }))
}

/// The address phones open, and its QR code.
async fn qr(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    headers: HeaderMap,
) -> Api<serde_json::Value> {
    election(&state, id).await?;
    let url = voter_url(&state.store, &headers).await?;
    let svg = crate::voter_web::receipt_qr_svg(&url);
    Ok(Json(serde_json::json!({ "url": url, "svg": svg })))
}

async fn references(State(state): State<AppState>) -> Api<References> {
    let data = state.store.roll_reference_data().await?;
    Ok(Json(References {
        districts: data.districts,
        sections: data
            .sections
            .into_iter()
            .map(|(district, section)| SectionRef { district, section })
            .collect(),
        license_levels: data.license_levels,
    }))
}

async fn edit_reference(
    State(state): State<AppState>,
    ApiJson(body): ApiJson<ReferenceBody>,
) -> Api<OkBody> {
    let store = &state.store;
    let name = body.name.as_deref().unwrap_or_default();
    let old_name = body.old_name.as_deref().unwrap_or_default();
    let district = body.district.as_deref().unwrap_or_default();
    let result = match body.action.as_str() {
        "district" => store.create_district(name).await,
        "section" => store.create_section(district, name).await,
        "level" => store.create_license_level(name).await,
        "remove_level" => store.remove_license_level(name).await,
        "rename_district" => store.rename_district(old_name, name).await,
        "rename_section" => store.rename_section(district, old_name, name).await,
        "rename_level" => store.rename_license_level(old_name, name).await,
        "reorder_levels" => {
            store
                .reorder_license_levels(body.levels.unwrap_or_default())
                .await
        }
        _ => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid",
                "Unknown reference action.",
            ));
        }
    };
    result.map_err(refused)?;
    done()
}

async fn corrections(State(state): State<AppState>, ApiPath(id): ApiPath<i64>) -> Api<Corrections> {
    election(&state, id).await?;
    let rows = state.store.corrections(id).await?;
    Ok(Json(Corrections {
        corrections: rows
            .into_iter()
            .map(|c| Correction {
                id: c.id,
                voter_name: c.voter_name,
                field: c.field,
                old_value: c.old_value,
                new_value: c.new_value,
                status: c.status,
                decided_at: c.decided_at,
                high_risk: c.high_risk,
                post_opening_r_warning: c.post_opening_r_warning,
            })
            .collect(),
    }))
}

pub(super) fn typed_reason(raw: &str) -> Result<&str, ApiError> {
    crate::require_reason(raw).map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "reason_required",
            "A typed reason is required.",
        )
    })
}

async fn decide_correction(
    state: &AppState,
    election_id: i64,
    correction_id: i64,
    approve: bool,
    reason: &str,
) -> Api<OkBody> {
    let reason = typed_reason(reason)?;
    let rows = state.store.corrections(election_id).await?;
    if !rows.iter().any(|c| c.id == correction_id) {
        return Err(not_found("correction"));
    }
    state
        .store
        .decide_correction(correction_id, approve, reason)
        .await
        .map_err(refused)?;
    done()
}

async fn approve_correction(
    State(state): State<AppState>,
    ApiPath((id, correction_id)): ApiPath<(i64, i64)>,
    ApiJson(body): ApiJson<ReasonBody>,
) -> Api<OkBody> {
    decide_correction(&state, id, correction_id, true, &body.reason).await
}

async fn reject_correction(
    State(state): State<AppState>,
    ApiPath((id, correction_id)): ApiPath<(i64, i64)>,
    ApiJson(body): ApiJson<ReasonBody>,
) -> Api<OkBody> {
    decide_correction(&state, id, correction_id, false, &body.reason).await
}

async fn enrollments(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    headers: HeaderMap,
) -> Api<Enrollments> {
    election(&state, id).await?;
    let summary = state.store.list_enrollments(id).await?;
    Ok(Json(Enrollments {
        enrolled: summary.enrolled_count,
        roll: summary.roll_count,
        voter_url: voter_url(&state.store, &headers).await?,
        rows: summary
            .rows
            .into_iter()
            .map(|row| Enrollment {
                device_id: row.device_id,
                voter_name: row.voter_name,
                section: row.section,
                enrolled_at: row.enrolled_at,
                label: row.label,
                status: row.status,
                locked: row.locked_at.is_some(),
                revoked_reason: row.revoked_reason,
            })
            .collect(),
    }))
}

async fn device(state: &AppState, election_id: i64, device_id: i64) -> Result<(), ApiError> {
    let summary = state.store.list_enrollments(election_id).await?;
    if summary.rows.iter().any(|row| row.device_id == device_id) {
        Ok(())
    } else {
        Err(not_found("enrollment"))
    }
}

async fn approve_device(
    State(state): State<AppState>,
    ApiPath((id, device_id)): ApiPath<(i64, i64)>,
) -> Api<OkBody> {
    device(&state, id, device_id).await?;
    state
        .store
        .approve_device(device_id)
        .await
        .map_err(refused)?;
    done()
}

async fn revoke_device(
    State(state): State<AppState>,
    ApiPath((id, device_id)): ApiPath<(i64, i64)>,
) -> Api<OkBody> {
    device(&state, id, device_id).await?;
    state
        .store
        .revoke_device(device_id, "revoked by operator")
        .await
        .map_err(refused)?;
    done()
}

async fn clear_lockout(
    State(state): State<AppState>,
    ApiPath((id, device_id)): ApiPath<(i64, i64)>,
) -> Api<OkBody> {
    device(&state, id, device_id).await?;
    state
        .store
        .clear_device_lockout(device_id)
        .await
        .map_err(refused)?;
    done()
}

async fn settings(State(state): State<AppState>) -> Api<Settings> {
    let s = state.store.admin_settings().await?;
    Ok(Json(Settings {
        s1_default_seconds: s.s1_default_seconds,
        s2_default_seconds: s.s2_default_seconds,
        approve_enrollments: s.approve_enrollments,
        voter_address: state.store.voter_address().await?.unwrap_or_default(),
    }))
}

async fn save_settings(
    State(state): State<AppState>,
    ApiJson(body): ApiJson<Settings>,
) -> Api<OkBody> {
    state
        .store
        .update_admin_settings(store::AdminSettings {
            s1_default_seconds: body.s1_default_seconds,
            s2_default_seconds: body.s2_default_seconds,
            approve_enrollments: body.approve_enrollments,
        })
        .await
        .map_err(refused)?;
    state
        .store
        .set_voter_address(&body.voter_address)
        .await
        .map_err(refused)?;
    done()
}

// Audit log, exports and evidence (the old `/operator/audit` and download
// routes, as JSON API endpoints).

const AUDIT_PAGE: u32 = 50;

#[derive(Deserialize)]
struct AuditQuery {
    action: Option<String>,
    before: Option<i64>,
}

async fn audit(State(state): State<AppState>, Query(query): Query<AuditQuery>) -> Api<AuditView> {
    let action = query
        .action
        .as_deref()
        .map(str::trim)
        .filter(|a| !a.is_empty());
    let (status, rows, actions) = tokio::try_join!(
        state.store.audit_status(),
        state.store.audit_page(action, query.before, AUDIT_PAGE),
        state.store.audit_actions(),
    )?;
    let (chain, entries, head_hash, broken_at) = match status {
        store::AuditStatus::Verified { entries, head_hash } => {
            ("verified".to_owned(), entries, head_hash, None)
        }
        store::AuditStatus::Broken { first_bad_id } => {
            ("broken".to_owned(), 0, String::new(), Some(first_bad_id))
        }
    };
    Ok(Json(AuditView {
        chain,
        entries,
        head_hash,
        broken_at,
        actions,
        has_older: rows.len() as u32 == AUDIT_PAGE,
        rows: rows
            .into_iter()
            .map(|r| AuditEntry {
                id: r.id,
                at: r.at,
                actor: r.actor,
                action: r.action,
                detail: r.detail,
            })
            .collect(),
    }))
}

fn attachment(name: &str, body: Vec<u8>) -> Response {
    let mut response = body.into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json"),
    );
    if let Ok(value) = header::HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    headers.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

/// `GET /api/operator/audit/chain.json`: the whole audit chain as a JSON
/// array. The `audit_exported` entry is written first and names the head
/// from before it.
async fn chain_json(State(state): State<AppState>) -> Result<Response, ApiError> {
    let before = state.store.audit_entries().await?;
    let head = before.last().map_or_else(
        || election_core::audit::GENESIS_HASH.to_owned(),
        |e| e.hash.clone(),
    );
    let entries_in_file = before.len() as u64 + 1;
    state
        .store
        .record_export(
            "operator",
            "audit_exported",
            &format!("entries={entries_in_file}; head={head}"),
        )
        .await?;
    let entries = state.store.audit_entries().await?;
    let mut out = String::from("[");
    for (index, entry) in entries.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"id\":{},\"at\":{},\"actor\":{},\"action\":{},\"detail\":{},\
             \"prev_hash\":{},\"hash\":{}}}",
            entry.id,
            crate::live::json_string(&entry.at),
            crate::live::json_string(&entry.actor),
            crate::live::json_string(&entry.action),
            crate::live::json_string(&entry.detail),
            crate::live::json_string(&entry.prev_hash),
            crate::live::json_string(&entry.hash),
        ));
    }
    out.push(']');
    Ok(attachment("audit-chain.json", out.into_bytes()))
}

/// `GET .../evidence.json`: the stored package, byte for byte. 404 unless
/// the session is tallied and belongs to the election.
async fn evidence_json(
    State(state): State<AppState>,
    ApiPath((id, session_id)): ApiPath<(i64, i64)>,
) -> Result<Response, ApiError> {
    match state.store.session_election_id(session_id).await? {
        Some(election_id) if election_id == id => {}
        _ => return Err(not_found("session")),
    }
    let tally = state
        .store
        .stored_tally(session_id)
        .await?
        .ok_or_else(|| not_found("tally"))?;
    state
        .store
        .record_export(
            "operator",
            "evidence_exported",
            &format!("session={session_id}"),
        )
        .await?;
    Ok(attachment(
        &format!("evidence-session-{session_id}.json"),
        tally.package,
    ))
}
