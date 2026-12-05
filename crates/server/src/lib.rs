//! `axum` routes, templates, SSE, authentication and the session controller.
//!
//! See `docs/software-plan.md` sections 7 and 10.

use axum::{
    Form, Router,
    extract::{Multipart, Path, State},
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use roll::{ExistingRoll, RowStatus, Voter, preview_import};
use serde::Deserialize;
use store::{ElectionScope, Store};

pub mod operator;
mod web;

/// Builds the application router.
pub fn app() -> Router {
    Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/assets/{*path}", get(asset))
        .layer(middleware::from_fn(web::csrf))
        .layer(middleware::from_fn(security_headers))
}

/// Builds routes that operate on the writer-owned store. These routes are
/// intended for the localhost-only M2 operator workflow before M3 sign-in.
pub fn app_with_store(store: Store) -> Router {
    Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/assets/{*path}", get(asset))
        .route(
            "/operator/elections",
            get(election_page).post(create_election),
        )
        .route(
            "/operator/elections/{id}/registration",
            post(start_registration),
        )
        .route(
            "/operator/elections/{id}/roll",
            get(reception_form).post(add_voter),
        )
        .route("/operator/elections/{id}/roll.csv", get(export_csv))
        .route("/operator/elections/{id}/roll.xlsx", get(export_excel))
        .route("/operator/roll/template.xlsx", get(excel_template))
        .route(
            "/operator/roll/references",
            get(reference_page).post(edit_reference),
        )
        .route(
            "/operator/elections/{id}/roll/import-preview",
            post(import_preview),
        )
        .route(
            "/operator/elections/{id}/roll/import-commit",
            post(import_commit),
        )
        .route(
            "/operator/elections/{id}/roll/import-xlsx/preview",
            post(import_excel_preview),
        )
        .route(
            "/operator/elections/{id}/roll/import-xlsx/commit",
            post(import_excel_commit),
        )
        .layer(middleware::from_fn(web::csrf))
        .layer(middleware::from_fn(security_headers))
        .with_state(store)
}

/// Applies a restrictive same-origin policy to every response, including errors.
async fn security_headers(request: axum::extract::Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
             connect-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; \
             frame-ancestors 'none'",
        ),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[derive(Deserialize)]
struct ReceptionInput {
    first_name: String,
    middle_name: String,
    last_name: String,
    license_number: String,
    birth_date: String,
    sex: String,
    district: String,
    section: String,
    license_level: String,
}

#[derive(Deserialize)]
struct ImportInput {
    csv: String,
    update_matches: Option<String>,
    confirm_new_references: Option<String>,
}

#[derive(Deserialize)]
struct ReferenceInput {
    action: String,
    name: Option<String>,
    district: Option<String>,
    old_name: Option<String>,
    levels: Option<String>,
}

#[derive(Deserialize)]
struct ElectionInput {
    name: String,
    date: String,
    scope: String,
    district: Option<String>,
    section: Option<String>,
}

async fn election_page(State(store): State<Store>) -> Response {
    let elections = match store.elections().await {
        Ok(rows) => rows,
        Err(error) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                escape_html(&error.to_string()),
            )
                .into_response();
        }
    };
    let rows = elections.into_iter().map(|e| format!(
        "<li>{} — {} — {} — {} {}</li>", escape_html(&e.name), escape_html(&e.date), escape_html(&e.scope), escape_html(&e.status),
        if e.status == "draft" { format!("<form method=post action=\"/operator/elections/{}/registration\"><button>Start registration</button></form>", e.id) } else { String::new() }
    )).collect::<String>();
    web::page("Election setup", &format!("<h1>Election setup</h1><ul>{rows}</ul><h2>Create event</h2><form method=post>
        <label>Name <input name=name required></label><label>Date <input name=date type=date required></label>
        <label>Scope <select name=scope><option value=national>National</option><option value=district>District</option><option value=section>Section</option></select></label>
        <label>District <input name=district></label><label>Section <input name=section></label><button>Create draft event</button></form>")).into_response()
}

async fn create_election(State(store): State<Store>, Form(input): Form<ElectionInput>) -> Response {
    let scope = match input.scope.as_str() {
        "national" => ElectionScope::National,
        "district" => ElectionScope::District(input.district.unwrap_or_default()),
        "section" => ElectionScope::Section {
            district: input.district.unwrap_or_default(),
            section: input.section.unwrap_or_default(),
        },
        _ => return (StatusCode::BAD_REQUEST, "Invalid event scope").into_response(),
    };
    match store.create_election(&input.name, &input.date, scope).await {
        Ok(_) => (
            StatusCode::SEE_OTHER,
            [(header::LOCATION, "/operator/elections")],
        )
            .into_response(),
        Err(error) => (
            StatusCode::BAD_REQUEST,
            Html(format!(
                "<p>{}</p><a href=\"/operator/elections\">Back</a>",
                escape_html(&error.to_string())
            )),
        )
            .into_response(),
    }
}

async fn start_registration(State(store): State<Store>, Path(id): Path<i64>) -> Response {
    match store.start_registration(id).await {
        Ok(()) => (
            StatusCode::SEE_OTHER,
            [(header::LOCATION, "/operator/elections")],
        )
            .into_response(),
        Err(error) => (StatusCode::BAD_REQUEST, escape_html(&error.to_string())).into_response(),
    }
}

impl ImportInput {
    fn update_matches(&self) -> bool {
        self.update_matches.as_deref() == Some("true")
    }
    fn confirm_new_references(&self) -> bool {
        self.confirm_new_references.as_deref() == Some("true")
    }
}

impl From<ReceptionInput> for Voter {
    fn from(input: ReceptionInput) -> Self {
        Voter {
            first_name: input.first_name,
            middle_name: (!input.middle_name.trim().is_empty()).then_some(input.middle_name),
            last_name: input.last_name,
            license_number: input.license_number,
            birth_date: input.birth_date,
            sex: input.sex,
            district: input.district,
            section: input.section,
            license_level: (!input.license_level.trim().is_empty()).then_some(input.license_level),
        }
    }
}

async fn reception_form(Path(id): Path<i64>) -> Html<String> {
    Html(format!(
        "<!doctype html><html><meta charset=utf-8><title>Reception roll</title><h1>Reception form</h1><form method=post action=\"/operator/elections/{id}/roll\">\
    <label>First name <input name=first_name required></label><label>Middle name <input name=middle_name></label>\
    <label>Last name <input name=last_name required></label><label>License number <input name=license_number required></label>\
    <label>Birth date <input name=birth_date type=date required></label><label>Sex <select name=sex required><option value=M>M</option><option value=F>F</option></select></label>\
    <label>District <input name=district required></label><label>Section <input name=section required></label>\
    <label>License level <input name=license_level></label><button>Add voter</button></form>\
    <h2>Import CSV</h2><form method=post action=\"/operator/elections/{id}/roll/import-preview\">\
    <label>CSV data<textarea name=csv required></textarea></label>\
    <label><input type=checkbox name=update_matches value=true>Update license matches</label>\
    <label><input type=checkbox name=confirm_new_references value=true>Confirm new districts and sections</label>\
    <button>Preview import</button></form>\
    <h2>Import Excel workbook</h2><form method=post enctype=multipart/form-data action=\"/operator/elections/{id}/roll/import-xlsx/preview\">\
    <label>Workbook <input type=file name=file accept=\".xlsx\" required></label>\
    <label><input type=checkbox name=update_matches value=true>Update license matches</label>\
    <label><input type=checkbox name=confirm_new_references value=true>Confirm new districts and sections</label>\
    <button>Preview workbook</button></form>\
    <p><a href=\"/operator/elections/{id}/roll.csv\">Export CSV</a> · <a href=\"/operator/elections/{id}/roll.xlsx\">Export Excel</a></p></html>"
    ))
}

async fn add_voter(
    State(store): State<Store>,
    Path(id): Path<i64>,
    Form(input): Form<ReceptionInput>,
) -> Response {
    match store.add_roll_voter(id, input.into()).await {
        Ok(()) => (
            StatusCode::SEE_OTHER,
            [(header::LOCATION, format!("/operator/elections/{id}/roll"))],
        )
            .into_response(),
        Err(error) => (
            StatusCode::BAD_REQUEST,
            Html(format!(
                "<p>Could not add voter: {}</p><a href=\"/operator/elections/{id}/roll\">Back</a>",
                escape_html(&error.to_string())
            )),
        )
            .into_response(),
    }
}

async fn export_csv(State(store): State<Store>, Path(id): Path<i64>) -> Response {
    match store.roll_voters(id).await {
        Ok(voters) => (
            [
                (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
                (header::CONTENT_DISPOSITION, "attachment; filename=roll.csv"),
            ],
            roll::export_csv(&voters),
        )
            .into_response(),
        Err(error) => (StatusCode::BAD_REQUEST, error.to_string()).into_response(),
    }
}

async fn export_excel(State(store): State<Store>, Path(id): Path<i64>) -> Response {
    let voters = match store.roll_voters(id).await {
        Ok(value) => value,
        Err(error) => return (StatusCode::BAD_REQUEST, error.to_string()).into_response(),
    };
    match roll::export_excel(&voters) {
        Ok(bytes) => (
            [
                (
                    header::CONTENT_TYPE,
                    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                ),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=roll.xlsx",
                ),
            ],
            bytes,
        )
            .into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "Excel export failed").into_response(),
    }
}

async fn excel_template() -> Response {
    match roll::excel_template() {
        Ok(bytes) => (
            [
                (
                    header::CONTENT_TYPE,
                    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                ),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=roll-template.xlsx",
                ),
            ],
            bytes,
        )
            .into_response(),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Excel template generation failed",
        )
            .into_response(),
    }
}

async fn reference_page(State(store): State<Store>) -> Response {
    match store.roll_reference_data().await {
        Ok(data) => Html(format!("<h1>Roll reference data</h1><p>Districts: {}</p><p>Sections: {}</p><p>License levels: {}</p>\
            <form method=post><input type=hidden name=action value=district><label>District <input name=name required></label><button>Add district</button></form>\
            <form method=post><input type=hidden name=action value=section><label>District <input name=district required></label><label>Section <input name=name required></label><button>Add section</button></form>\
            <form method=post><input type=hidden name=action value=level><label>License level <input name=name required></label><button>Add level</button></form>\
            <form method=post><input type=hidden name=action value=remove_level><label>Remove license level <input name=name required></label><button>Remove level</button></form>\
            <form method=post><input type=hidden name=action value=rename_district><label>Current district <input name=old_name required></label><label>New district <input name=name required></label><button>Rename</button></form>\
            <form method=post><input type=hidden name=action value=rename_section><label>District <input name=district required></label><label>Current section <input name=old_name required></label><label>New section <input name=name required></label><button>Rename</button></form>\
            <form method=post><input type=hidden name=action value=rename_level><label>Current level <input name=old_name required></label><label>New level <input name=name required></label><button>Rename</button></form>\
            <form method=post><input type=hidden name=action value=reorder_levels><label>License levels, lowest to highest (comma-separated) <input name=levels required></label><button>Save order</button></form>\
            <a href=\"/operator/roll/template.xlsx\">Download Excel template</a>",
            escape_html(&data.districts.join(", ")), escape_html(&data.sections.iter().map(|(district, section)| format!("{district}/{section}")).collect::<Vec<_>>().join(", ")),
            escape_html(&data.license_levels.join(", ")))).into_response(),
        Err(error) => (StatusCode::BAD_REQUEST, escape_html(&error.to_string())).into_response(),
    }
}

async fn edit_reference(State(store): State<Store>, Form(input): Form<ReferenceInput>) -> Response {
    let name = input.name.as_deref().unwrap_or_default();
    let old_name = input.old_name.as_deref().unwrap_or_default();
    let result = match input.action.as_str() {
        "district" => store.create_district(name).await,
        "section" => {
            store
                .create_section(input.district.as_deref().unwrap_or_default(), name)
                .await
        }
        "level" => store.create_license_level(name).await,
        "remove_level" => store.remove_license_level(name).await,
        "rename_district" => store.rename_district(old_name, name).await,
        "rename_section" => {
            store
                .rename_section(
                    input.district.as_deref().unwrap_or_default(),
                    old_name,
                    name,
                )
                .await
        }
        "rename_level" => store.rename_license_level(old_name, name).await,
        "reorder_levels" => {
            store
                .reorder_license_levels(
                    input
                        .levels
                        .as_deref()
                        .unwrap_or_default()
                        .split(',')
                        .map(str::trim)
                        .filter(|name| !name.is_empty())
                        .map(str::to_owned)
                        .collect(),
                )
                .await
        }
        _ => return (StatusCode::BAD_REQUEST, "unknown reference action").into_response(),
    };
    match result {
        Ok(()) => (
            StatusCode::SEE_OTHER,
            [(header::LOCATION, "/operator/roll/references")],
        )
            .into_response(),
        Err(error) => (
            StatusCode::BAD_REQUEST,
            Html(format!(
                "<p>{}</p><a href=\"/operator/roll/references\">Back</a>",
                escape_html(&error.to_string())
            )),
        )
            .into_response(),
    }
}

async fn import_preview(
    State(store): State<Store>,
    Path(id): Path<i64>,
    Form(input): Form<ImportInput>,
) -> Response {
    let rows = match roll::read_csv(&input.csv) {
        Ok(rows) => rows,
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                Html(format!("<p>CSV could not be read: {error:?}</p>")),
            )
                .into_response();
        }
    };
    let current = match store.roll_voters(id).await {
        Ok(rows) => rows,
        Err(error) => return (StatusCode::BAD_REQUEST, error.to_string()).into_response(),
    };
    let existing = ExistingRoll::from_iter(
        current
            .into_iter()
            .map(|v| (roll::normalize_license(&v.license_number), v)),
    );
    let mut references = match store.roll_reference_data().await {
        Ok(data) => data,
        Err(error) => return (StatusCode::BAD_REQUEST, error.to_string()).into_response(),
    };
    add_confirmed_references(&mut references, &rows, input.confirm_new_references());
    let preview = preview_import(rows, &existing, &references, input.update_matches());
    let counts = [
        RowStatus::New,
        RowStatus::Changed,
        RowStatus::Unchanged,
        RowStatus::Rejected,
    ]
    .map(|status| preview.iter().filter(|row| row.status == status).count());
    let mut html = format!(
        "<h1>Import preview</h1><p>New: {}; changed: {}; unchanged: {}; rejected: {}</p><table><tr><th>Row</th><th>Status</th><th>Reason</th></tr>",
        counts[0], counts[1], counts[2], counts[3]
    );
    for row in preview {
        html.push_str(&format!(
            "<tr><td>{}</td><td>{:?}</td><td>{}</td></tr>",
            row.source_row,
            row.status,
            escape_html(&row.reasons.join("; "))
        ));
    }
    html.push_str(&format!("</table><form method=post action=\"/operator/elections/{id}/roll/import-commit\"><textarea hidden name=csv>{}</textarea><input type=hidden name=update_matches value={}><input type=hidden name=confirm_new_references value={}><button>Commit valid rows atomically</button></form>", escape_html(&input.csv), input.update_matches(), input.confirm_new_references()));
    Html(html).into_response()
}

async fn import_commit(
    State(store): State<Store>,
    Path(id): Path<i64>,
    Form(input): Form<ImportInput>,
) -> Response {
    let rows = match roll::read_csv(&input.csv) {
        Ok(rows) => rows,
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                format!("CSV could not be read: {error:?}"),
            )
                .into_response();
        }
    };
    let current = match store.roll_voters(id).await {
        Ok(rows) => rows,
        Err(error) => return (StatusCode::BAD_REQUEST, error.to_string()).into_response(),
    };
    let existing = ExistingRoll::from_iter(
        current
            .into_iter()
            .map(|v| (roll::normalize_license(&v.license_number), v)),
    );
    let mut references = match store.roll_reference_data().await {
        Ok(data) => data,
        Err(error) => return (StatusCode::BAD_REQUEST, error.to_string()).into_response(),
    };
    add_confirmed_references(&mut references, &rows, input.confirm_new_references());
    let preview = preview_import(rows, &existing, &references, input.update_matches());
    let valid: Vec<Voter> = preview
        .into_iter()
        .filter(|row| matches!(row.status, RowStatus::New | RowStatus::Changed))
        .map(|row| row.voter)
        .collect();
    if valid.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            "There are no new or changed valid rows to commit.",
        )
            .into_response();
    }
    match store.commit_roll(id, valid, input.update_matches(), input.confirm_new_references()).await {
        Ok((new, changed)) => Html(format!("<p>Import committed atomically: {new} new, {changed} updated.</p><a href=\"/operator/elections/{id}/roll\">Return</a>")).into_response(),
        Err(error) => (StatusCode::BAD_REQUEST, escape_html(&error.to_string())).into_response(),
    }
}

async fn import_excel_preview(
    State(store): State<Store>,
    Path(id): Path<i64>,
    mut multipart: Multipart,
) -> Response {
    let (bytes, update_matches, confirm_new_references) =
        match read_excel_upload(&mut multipart).await {
            Ok(value) => value,
            Err(error) => return (StatusCode::BAD_REQUEST, escape_html(&error)).into_response(),
        };
    let rows = match roll::read_excel(&bytes) {
        Ok(rows) => rows,
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                format!("Workbook could not be read: {error:?}"),
            )
                .into_response();
        }
    };
    let preview =
        match classify_rows(&store, id, rows, update_matches, confirm_new_references).await {
            Ok(preview) => preview,
            Err(error) => return (StatusCode::BAD_REQUEST, escape_html(&error)).into_response(),
        };
    let mut html = render_preview_rows(&preview);
    html.push_str(&format!("<p>Select the same workbook again to commit the previewed valid rows.</p><form method=post enctype=multipart/form-data action=\"/operator/elections/{id}/roll/import-xlsx/commit\"><input type=file name=file accept=\".xlsx\" required><input type=hidden name=update_matches value={update_matches}><input type=hidden name=confirm_new_references value={confirm_new_references}><button>Commit valid rows atomically</button></form>"));
    Html(html).into_response()
}

async fn import_excel_commit(
    State(store): State<Store>,
    Path(id): Path<i64>,
    mut multipart: Multipart,
) -> Response {
    let (bytes, update_matches, confirm_new_references) =
        match read_excel_upload(&mut multipart).await {
            Ok(value) => value,
            Err(error) => return (StatusCode::BAD_REQUEST, escape_html(&error)).into_response(),
        };
    let rows = match roll::read_excel(&bytes) {
        Ok(rows) => rows,
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                format!("Workbook could not be read: {error:?}"),
            )
                .into_response();
        }
    };
    let preview =
        match classify_rows(&store, id, rows, update_matches, confirm_new_references).await {
            Ok(preview) => preview,
            Err(error) => return (StatusCode::BAD_REQUEST, escape_html(&error)).into_response(),
        };
    commit_preview(&store, id, preview, update_matches, confirm_new_references).await
}

async fn read_excel_upload(multipart: &mut Multipart) -> Result<(Vec<u8>, bool, bool), String> {
    let mut file = None;
    let mut update_matches = false;
    let mut confirm_new_references = false;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| "invalid multipart form".to_owned())?
    {
        let name = field.name().unwrap_or_default().to_owned();
        match name.as_str() {
            "file" => {
                file = Some(
                    field
                        .bytes()
                        .await
                        .map_err(|_| "could not read workbook upload".to_owned())?
                        .to_vec(),
                )
            }
            "update_matches" => {
                update_matches = field
                    .text()
                    .await
                    .map_err(|_| "invalid update-matches option".to_owned())?
                    == "true"
            }
            "confirm_new_references" => {
                confirm_new_references = field
                    .text()
                    .await
                    .map_err(|_| "invalid reference-confirmation option".to_owned())?
                    == "true"
            }
            _ => {}
        }
    }
    let file = file
        .filter(|bytes| !bytes.is_empty())
        .ok_or_else(|| "select an Excel workbook".to_owned())?;
    Ok((file, update_matches, confirm_new_references))
}

async fn classify_rows(
    store: &Store,
    election_id: i64,
    rows: Vec<(usize, Voter)>,
    update_matches: bool,
    confirm_new_references: bool,
) -> Result<Vec<roll::PreviewRow>, String> {
    let current = store
        .roll_voters(election_id)
        .await
        .map_err(|error| error.to_string())?;
    let existing = ExistingRoll::from_iter(
        current
            .into_iter()
            .map(|voter| (roll::normalize_license(&voter.license_number), voter)),
    );
    let mut references = store
        .roll_reference_data()
        .await
        .map_err(|error| error.to_string())?;
    add_confirmed_references(&mut references, &rows, confirm_new_references);
    Ok(preview_import(rows, &existing, &references, update_matches))
}

fn render_preview_rows(preview: &[roll::PreviewRow]) -> String {
    let counts = [
        RowStatus::New,
        RowStatus::Changed,
        RowStatus::Unchanged,
        RowStatus::Rejected,
    ]
    .map(|status| preview.iter().filter(|row| row.status == status).count());
    let mut html = format!(
        "<h1>Import preview</h1><p>New: {}; changed: {}; unchanged: {}; rejected: {}</p><table><tr><th>Row</th><th>Status</th><th>Reason</th></tr>",
        counts[0], counts[1], counts[2], counts[3]
    );
    for row in preview {
        html.push_str(&format!(
            "<tr><td>{}</td><td>{:?}</td><td>{}</td></tr>",
            row.source_row,
            row.status,
            escape_html(&row.reasons.join("; "))
        ));
    }
    html.push_str("</table>");
    html
}

async fn commit_preview(
    store: &Store,
    election_id: i64,
    preview: Vec<roll::PreviewRow>,
    update_matches: bool,
    confirm_new_references: bool,
) -> Response {
    let valid: Vec<Voter> = preview
        .into_iter()
        .filter(|row| matches!(row.status, RowStatus::New | RowStatus::Changed))
        .map(|row| row.voter)
        .collect();
    if valid.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            "There are no new or changed valid rows to commit.",
        )
            .into_response();
    }
    match store.commit_roll(election_id, valid, update_matches, confirm_new_references).await {
        Ok((new, changed)) => Html(format!("<p>Import committed atomically: {new} new, {changed} updated.</p><a href=\"/operator/elections/{election_id}/roll\">Return</a>")).into_response(),
        Err(error) => (StatusCode::BAD_REQUEST, escape_html(&error.to_string())).into_response(),
    }
}

fn add_confirmed_references(
    references: &mut roll::ReferenceData,
    rows: &[(usize, Voter)],
    confirmed: bool,
) {
    if !confirmed {
        return;
    }
    for (_, voter) in rows {
        if !references
            .districts
            .iter()
            .any(|name| name.eq_ignore_ascii_case(&voter.district))
        {
            references.districts.push(voter.district.clone());
        }
        if !references.sections.iter().any(|(district, section)| {
            district.eq_ignore_ascii_case(&voter.district)
                && section.eq_ignore_ascii_case(&voter.section)
        }) {
            references
                .sections
                .push((voter.district.clone(), voter.section.clone()));
        }
    }
}

pub(crate) fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

async fn asset(Path(path): Path<String>) -> Response {
    match web_assets::asset(&path) {
        Some(asset) => ([(header::CONTENT_TYPE, asset.content_type)], asset.body).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use axum::{body::Body, http::Request, http::StatusCode, http::header};
    use tower::ServiceExt;

    async fn get(uri: &str) -> axum::response::Response {
        let request = Request::get(uri).body(Body::empty()).unwrap();
        super::app().oneshot(request).await.unwrap()
    }

    #[tokio::test]
    async fn health_responds_ok() {
        assert_eq!(get("/health").await.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn embedded_css_is_served() {
        let response = get("/assets/app.css").await;
        assert_eq!(response.status(), StatusCode::OK);
        let content_type = response.headers().get(header::CONTENT_TYPE).unwrap();
        assert!(content_type.to_str().unwrap().starts_with("text/css"));
    }

    #[tokio::test]
    async fn unknown_asset_is_not_found() {
        assert_eq!(get("/assets/nope.js").await.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn responses_include_restrictive_security_headers() {
        let response = get("/health").await;
        let headers = response.headers();
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(headers[header::X_FRAME_OPTIONS], "DENY");
        assert_eq!(headers[header::REFERRER_POLICY], "no-referrer");
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        let csp = headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
        assert!(csp.contains("default-src 'self'"));
        assert!(csp.contains("frame-ancestors 'none'"));
    }
}
