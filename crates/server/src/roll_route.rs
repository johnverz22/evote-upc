//! The roll pages: the Roll tab, the import preview and result, the reference
//! data, the corrections queue and the enrollments list. The write handlers
//! stay in `lib.rs` and `voter_web.rs`; these only render.

use std::collections::BTreeSet;

use axum::{
    extract::{Path, State},
    response::{IntoResponse, Response},
};
use maud::{Markup, html};
use roll::{PreviewRow, RowStatus};
use store::{ElectionSummary, Store};

use crate::positions_route::election;
use crate::setup_route::reception_card;
use crate::ui::{self, ButtonKind, Field, Section, Shell, Tab, Tone};
use crate::{AppState, operator_error_response};

const LIST: &str = "/operator/elections";
const REFERENCES: &str = "/operator/roll/references";

/// The workbook upload: preview first, commit after.
pub(crate) fn workbook_card(id: i64) -> Markup {
    ui::card(
        Some("Import an Excel workbook"),
        html! {
            div.upload-step {
                strong { "1. Download the template" }
                p.meta { "Use the template columns so names, licenses, districts, and sections match." }
                a.btn.btn-secondary href="/operator/roll/template.xlsx" { "Download Excel template" }
            }
            div.upload-step {
                strong { "2. Upload your workbook" }
                form method="post" enctype="multipart/form-data"
                    action={ "/operator/elections/" (id) "/roll/import-xlsx/preview" } {
                    label.dropzone {
                        span.dropzone-title { "Choose an Excel file (.xlsx)" }
                        span.meta data-file-info { "No file chosen (.xlsx)" }
                        input type="file" name="file" accept=".xlsx" required data-workbook-input;
                    }
                    div.checkbox-help {
                        (ui::checkbox("Update license matches", "update_matches", false))
                        p.hint { "Replace the stored details of voters whose license number is already on the roll." }
                    }
                    div.checkbox-help {
                        (ui::checkbox("Confirm new districts and sections", "confirm_new_references", false))
                        p.hint { "Required when the workbook contains districts or sections the system does not know yet." }
                    }
                    button.btn.btn-primary type="submit" data-preview-btn { "Preview workbook" }
                }
            }
        },
    )
}

pub(crate) async fn roll_page(State(store): State<Store>, Path(id): Path<i64>) -> Response {
    let election = match election(&store, id).await {
        Ok(election) => election,
        Err(response) => return response,
    };
    let voters = match store.roll_voters(id).await {
        Ok(rows) => rows,
        Err(error) => return operator_error_response(error, LIST),
    };
    let districts: BTreeSet<&str> = voters.iter().map(|v| v.district.as_str()).collect();
    let sections: BTreeSet<(&str, &str)> = voters
        .iter()
        .map(|v| (v.district.as_str(), v.section.as_str()))
        .collect();
    let body = html! {
        (ui::definition_list(&[
            ("Voters", html! { (voters.len()) }),
            ("Districts", html! { (districts.len()) }),
            ("Sections", html! { (sections.len()) }),
        ]))
        div.segmented role="tablist" aria-label="Add voters" {
            button.segmented-btn type="button" role="tab" aria-selected="true" data-voter-tab="excel" { "Excel import" }
            button.segmented-btn type="button" role="tab" aria-selected="false" data-voter-tab="single" { "Add one voter" }
        }
        div data-voter-panel="excel" {
            (workbook_card(id))
        }
        div data-voter-panel="single" {
            (reception_card(id, "roll"))
        }
        (ui::card(Some("Export and reference data"), html! {
            ul {
                li { a href={ "/operator/elections/" (id) "/roll.csv" } { "Export CSV" } }
                li { a href={ "/operator/elections/" (id) "/roll.xlsx" } { "Export Excel" } }
                li { a href=(REFERENCES) { "Districts, sections and license levels" } }
            }
        }))
        script src="/assets/voters-upload.js" defer {}
    };
    ui::operator_shell(Shell::for_election("Roll", &election, Tab::Roll), body).into_response()
}

fn row_status(status: &RowStatus) -> (&'static str, Tone) {
    match status {
        RowStatus::New => ("New", Tone::Success),
        RowStatus::Changed => ("Changed", Tone::Info),
        RowStatus::Unchanged => ("Unchanged", Tone::Info),
        RowStatus::Rejected => ("Rejected", Tone::Error),
    }
}

/// The import preview. `commit` is the form that commits the valid rows; it is
/// left out when there is nothing to commit.
pub(crate) fn preview_page(
    election: &ElectionSummary,
    preview: &[PreviewRow],
    commit: Markup,
) -> Response {
    let count = |status: RowStatus| preview.iter().filter(|row| row.status == status).count();
    let (new, changed) = (count(RowStatus::New), count(RowStatus::Changed));
    let rows: Vec<Vec<Markup>> = preview
        .iter()
        .map(|row| {
            let (label, tone) = row_status(&row.status);
            vec![
                html! { (row.source_row) },
                ui::status_badge(label, tone),
                html! { (row.reasons.join("; ")) },
            ]
        })
        .collect();
    let back = format!("/operator/elections/{}/roll", election.id);
    let crumbs = [("Roll", back.as_str())];
    let mut shell = Shell::for_election("Import preview", election, Tab::Roll);
    shell.breadcrumbs = &crumbs;
    let body = html! {
        (ui::definition_list(&[
            ("New", html! { (new) }),
            ("Changed", html! { (changed) }),
            ("Unchanged", html! { (count(RowStatus::Unchanged)) }),
            ("Rejected", html! { (count(RowStatus::Rejected)) }),
        ]))
        (ui::data_table(&["Row", "Status", "Reason"], &rows, "The file has no rows."))
        @if new + changed == 0 {
            (ui::alert(Tone::Warn, "There are no new or changed valid rows to commit."))
        } @else {
            (ui::card(Some("Commit"), commit))
        }
    };
    ui::operator_shell(shell, body).into_response()
}

pub(crate) fn import_done_page(election: &ElectionSummary, new: usize, changed: usize) -> Response {
    let id = election.id;
    let message = format!("Import committed atomically: {new} new, {changed} updated.");
    let body = html! {
        (ui::alert(Tone::Success, &message))
        p {
            a href={ "/operator/elections/" (id) "/roll" } { "Return to the roll" }
            @if matches!(election.status.as_str(), "draft" | "registration") {
                " | "
                a href={ "/operator/elections/" (id) "/setup/voters" } { "Back to setup" }
            }
        }
    };
    ui::operator_shell(
        Shell::for_election("Import result", election, Tab::Roll),
        body,
    )
    .into_response()
}

/// One reference-data action. The field names are what `edit_reference` reads.
fn reference_form(op: &str, submit: &str, kind: ButtonKind, fields: Markup) -> Markup {
    html! {
        form method="post" action=(REFERENCES) {
            input type="hidden" name="action" value=(op);
            (fields)
            (ui::button(submit, kind))
        }
    }
}

fn text_field(label: &'static str, name: &'static str) -> Markup {
    ui::field(Field {
        label,
        name,
        required: true,
        ..Field::default()
    })
}

pub(crate) async fn reference_page(State(store): State<Store>) -> Response {
    let data = match store.roll_reference_data().await {
        Ok(data) => data,
        Err(error) => return operator_error_response(error, LIST),
    };
    let district_rows: Vec<Vec<Markup>> = data
        .districts
        .iter()
        .map(|district| {
            vec![
                html! { (district) },
                html! {
                    details.inline-confirm {
                        summary { "Rename" }
                        (reference_form("rename_district", "Save", ButtonKind::Secondary, html! {
                            input type="hidden" name="old_name" value=(district);
                            (text_field("New name", "name"))
                        }))
                    }
                },
            ]
        })
        .collect();
    let section_rows: Vec<Vec<Markup>> = data
        .sections
        .iter()
        .map(|(district, section)| {
            vec![
                html! { (district) },
                html! { (section) },
                html! {
                    details.inline-confirm {
                        summary { "Rename" }
                        (reference_form("rename_section", "Save", ButtonKind::Secondary, html! {
                            input type="hidden" name="district" value=(district);
                            input type="hidden" name="old_name" value=(section);
                            (text_field("New name", "name"))
                        }))
                    }
                },
            ]
        })
        .collect();
    let level_rows: Vec<Vec<Markup>> = data
        .license_levels
        .iter()
        .enumerate()
        .map(|(index, level)| {
            vec![
                html! { (index + 1) },
                html! { (level) },
                html! {
                    details.inline-confirm {
                        summary { "Rename" }
                        (reference_form("rename_level", "Save", ButtonKind::Secondary, html! {
                            input type="hidden" name="old_name" value=(level);
                            (text_field("New name", "name"))
                        }))
                    }
                    " "
                    details.inline-confirm {
                        summary { "Remove" }
                        (reference_form("remove_level", "Confirm remove", ButtonKind::Danger, html! {
                            input type="hidden" name="name" value=(level);
                        }))
                    }
                },
            ]
        })
        .collect();
    let levels_csv = data.license_levels.join(", ");
    let district_options: Vec<(&str, &str)> = data
        .districts
        .iter()
        .map(|d| (d.as_str(), d.as_str()))
        .collect();
    let body = html! {
        p { a href="/operator/roll/template.xlsx" { "Download the Excel template" } }
        (ui::card(Some("Districts"), html! {
            (ui::data_table(
                &["District", "Actions"],
                &district_rows,
                "No districts yet.",
            ))
            (reference_form("district", "Add district", ButtonKind::Secondary,
                text_field("New district", "name")))
        }))
        (ui::card(Some("Sections"), html! {
            (ui::data_table(
                &["District", "Section", "Actions"],
                &section_rows,
                "No sections yet.",
            ))
            (reference_form("section", "Add section", ButtonKind::Secondary, html! {
                @if district_options.is_empty() {
                    (text_field("District", "district"))
                } @else {
                    (ui::select_field("District", "district", &district_options, district_options[0].0, None))
                }
                (text_field("New section", "name"))
            }))
        }))
        (ui::card(Some("License levels, lowest to highest"), html! {
            (ui::data_table(
                &["Order", "Level", "Actions"],
                &level_rows,
                "No license levels yet.",
            ))
            (reference_form("level", "Add level", ButtonKind::Secondary,
                text_field("New license level", "name")))
            @if data.license_levels.len() > 1 {
                (reference_form("reorder_levels", "Save order", ButtonKind::Secondary,
                    ui::field(Field {
                        label: "Order, lowest to highest (comma-separated)",
                        name: "levels",
                        value: Some(&levels_csv),
                        required: true,
                        ..Field::default()
                    })))
            }
        }))
    };
    ui::operator_shell(Shell::new("Roll reference data", Section::References), body).into_response()
}

pub(crate) async fn corrections_page(State(store): State<Store>, Path(id): Path<i64>) -> Response {
    let election = match election(&store, id).await {
        Ok(election) => election,
        Err(response) => return response,
    };
    let corrections = match store.corrections(id).await {
        Ok(rows) => rows,
        Err(error) => return operator_error_response(error, LIST),
    };
    let base = format!("/operator/elections/{id}/corrections");
    let shown = |value: &Option<String>| match value.as_deref() {
        Some(text) if !text.is_empty() => text.to_owned(),
        _ => "(empty)".to_owned(),
    };
    let rows: Vec<Vec<Markup>> = corrections
        .iter()
        .map(|c| {
            let change = html! {
                (shown(&c.old_value)) " \u{2192} " (shown(&c.new_value))
                @if c.high_risk {
                    " " (ui::status_badge("High risk", Tone::Error))
                }
                @if c.post_opening_r_warning {
                    br;
                    span.hint {
                        "Approving a district or section change updates the voter record \
                         but does not change R."
                    }
                }
            };
            let decision = if c.status == "pending" {
                html! {
                    form method="post" action={ (base) "/" (c.id) "/approve" } {
                        input name="reason" placeholder="Reason" required
                            aria-label={ "Reason to approve the correction for " (c.voter_name) };
                        " "
                        (ui::button("Approve", ButtonKind::Primary))
                    }
                    form method="post" action={ (base) "/" (c.id) "/reject" } {
                        input name="reason" placeholder="Reason" required
                            aria-label={ "Reason to reject the correction for " (c.voter_name) };
                        " "
                        (ui::button("Reject", ButtonKind::Secondary))
                    }
                }
            } else {
                let tone = if c.status == "approved" {
                    Tone::Success
                } else {
                    Tone::Error
                };
                html! {
                    (ui::status_badge(&c.status, tone))
                    @if let Some(at) = &c.decided_at {
                        " " (at)
                    }
                }
            };
            vec![
                html! { (c.voter_name) },
                html! { (c.field) },
                change,
                decision,
            ]
        })
        .collect();
    let body = ui::data_table(
        &["Voter", "Field", "Change", "Decision"],
        &rows,
        "No corrections have been reported.",
    );
    ui::operator_shell(
        Shell::for_election("Corrections queue", &election, Tab::Roll),
        body,
    )
    .into_response()
}

pub(crate) async fn enrollments_page(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Response {
    let election = match election(&state.store, id).await {
        Ok(election) => election,
        Err(response) => return response,
    };
    let summary = match state.store.list_enrollments(id).await {
        Ok(summary) => summary,
        Err(error) => return operator_error_response(error, LIST),
    };
    let base = format!("/operator/elections/{id}/enrollments");
    let rows: Vec<Vec<Markup>> = summary
        .rows
        .iter()
        .map(|row| {
            let locked = row.status != "revoked" && row.locked_at.is_some();
            let status = if locked {
                ui::status_badge("Locked", Tone::Warn)
            } else {
                match row.status.as_str() {
                    "active" => ui::status_badge("Active", Tone::Success),
                    "pending_approval" => ui::status_badge("Waiting for approval", Tone::Warn),
                    "revoked" => ui::status_badge("Revoked", Tone::Error),
                    other => ui::status_badge(other, Tone::Info),
                }
            };
            let actions = html! {
                @if row.status == "pending_approval" {
                    form method="post" action={ (base) "/" (row.device_id) "/approve" } {
                        (ui::button("Approve", ButtonKind::Primary))
                    }
                }
                @if locked {
                    form method="post" action={ (base) "/" (row.device_id) "/clear-lockout" } {
                        (ui::button("Clear lockout", ButtonKind::Secondary))
                    }
                }
                @if row.status != "revoked" {
                    details.inline-confirm {
                        summary { "Revoke" }
                        p { "The voter must enroll this device again before voting." }
                        form method="post" action={ (base) "/" (row.device_id) "/revoke" } {
                            (ui::button("Confirm revoke", ButtonKind::Danger))
                        }
                    }
                } @else if let Some(reason) = &row.revoked_reason {
                    "Revoked: " (reason)
                }
            };
            vec![
                html! { (row.enrolled_at) },
                html! { (row.label) },
                html! { (row.voter_name) },
                html! { (row.section) },
                status,
                html! { (row.failed_attempts) },
                actions,
            ]
        })
        .collect();
    let body = html! {
        (ui::definition_list(&[(
            "Enrolled",
            html! { (summary.enrolled_count) " of " (summary.roll_count) " on the roll" },
        )]))
        (ui::data_table(
            &["Enrolled", "Device", "Voter", "Section", "Status", "Failed PINs", "Actions"],
            &rows,
            "No voter has enrolled a device yet.",
        ))
    };
    ui::operator_shell(
        Shell::for_election("Enrollments", &election, Tab::Roll),
        body,
    )
    .into_response()
}
