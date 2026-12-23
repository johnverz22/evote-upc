//! The Positions and Nominees management pages. The write handlers stay in
//! `lib.rs`; these only render.

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use maud::{Markup, html};
use store::{ElectionSummary, PositionRecord, Store};

use crate::console::{state_label, state_tone};
use crate::operator_error_response;
use crate::ui::{self, ButtonKind, Field, Tone};

const LIST: &str = "/operator/elections";

pub(crate) async fn election(store: &Store, id: i64) -> Result<ElectionSummary, Response> {
    store
        .elections()
        .await
        .map_err(|error| operator_error_response(error, LIST))?
        .into_iter()
        .find(|e| e.id == id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, "No such election").into_response())
}

fn shell<'a>(title: &'a str, election: &'a ElectionSummary) -> ui::Shell<'a> {
    let mut shell = ui::Shell::new(title, ui::Section::Elections);
    shell.election = Some(ui::ElectionNav {
        id: election.id,
        name: &election.name,
        date: &election.date,
        status: &election.status,
        current: ui::Tab::Positions,
    });
    shell
}

/// The fields shared by the add and edit forms. `None` means a new position.
fn position_fields(
    position: Option<&PositionRecord>,
    levels: &[String],
    defaults: (i64, i64),
) -> Markup {
    let number = |value: Option<i64>| value.map_or_else(String::new, |v| v.to_string());
    let ranks: Vec<String> = (1..=levels.len()).map(|rank| rank.to_string()).collect();
    let mut level_options = vec![("", "None")];
    level_options.extend(
        ranks
            .iter()
            .map(String::as_str)
            .zip(levels.iter().map(String::as_str)),
    );
    let rank = number(position.and_then(|p| p.min_license_rank));
    let min_age = number(position.and_then(|p| p.min_age));
    let max_age = number(position.and_then(|p| p.max_age));
    let s1 = position.map_or(defaults.0, |p| p.s1_seconds).to_string();
    let s2 = position.map_or(defaults.1, |p| p.s2_seconds).to_string();
    let numeric = |label, name, value, min, required| {
        ui::field(Field {
            label,
            name,
            kind: "number",
            value: Some(value),
            min: Some(min),
            required,
            ..Field::default()
        })
    };
    ui::form_grid(html! {
        (ui::field(Field {
            label: "Position title",
            name: "title",
            value: position.map(|p| p.title.as_str()),
            required: true,
            hint: Some("Include the department, for example Treasurer, Finance."),
            ..Field::default()
        }))
        (ui::select_field(
            "Scope",
            "scope",
            &[("national", "National"), ("district", "District"), ("section", "Section")],
            position.map_or("national", |p| p.scope_kind.as_str()),
            None,
        ))
        (ui::field(Field {
            label: "District",
            name: "district",
            value: position.and_then(|p| p.scope_district.as_deref()),
            ..Field::default()
        }))
        (ui::field(Field {
            label: "Section",
            name: "section",
            value: position.and_then(|p| p.scope_section.as_deref()),
            ..Field::default()
        }))
        (ui::select_field("Minimum license level", "min_license_rank", &level_options, &rank, None))
        (ui::select_field(
            "Sex",
            "sex_rule",
            &[("any", "Any"), ("M", "Male"), ("F", "Female")],
            position.map_or("any", |p| p.sex_rule.as_str()),
            None,
        ))
        (numeric("Minimum age", "min_age", &min_age, 0, false))
        (numeric("Maximum age", "max_age", &max_age, 0, false))
        (numeric("Stage 1 (s)", "s1_seconds", &s1, 1, true))
        (numeric("Stage 2 (s)", "s2_seconds", &s2, 1, true))
    })
}

/// A one-button form that posts the whole order with two neighbours swapped.
fn move_form(
    election_id: i64,
    ids: &[i64],
    a: usize,
    b: usize,
    label: &str,
    symbol: ui::Icon,
) -> Markup {
    let mut order = ids.to_vec();
    order.swap(a, b);
    let order = order
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(",");
    html! {
        form method="post" action={ "/operator/elections/" (election_id) "/positions/reorder" } {
            input type="hidden" name="order" value=(order);
            (ui::icon_submit(label, symbol, ButtonKind::Secondary))
        }
    }
}

pub(crate) async fn positions_page(
    State(store): State<Store>,
    Path(election_id): Path<i64>,
) -> Response {
    let election = match election(&store, election_id).await {
        Ok(election) => election,
        Err(response) => return response,
    };
    let positions = match store.positions(election_id).await {
        Ok(rows) => rows,
        Err(error) => return operator_error_response(error, LIST),
    };
    let levels = match store.roll_reference_data().await {
        Ok(refs) => refs.license_levels,
        Err(error) => return operator_error_response(error, LIST),
    };
    let defaults = match store.default_stage_durations().await {
        Ok(defaults) => defaults,
        Err(error) => return operator_error_response(error, LIST),
    };
    let names = match store.stage_names(election_id).await {
        Ok(names) => names.unwrap_or_default(),
        Err(error) => return operator_error_response(error, LIST),
    };
    let ids: Vec<i64> = positions.iter().map(|p| p.id).collect();
    let base = format!("/operator/elections/{election_id}/positions");
    let rows: Vec<Vec<Markup>> = positions
        .iter()
        .enumerate()
        .map(|(index, p)| {
            let up = (index > 0).then(|| {
                move_form(
                    election_id,
                    &ids,
                    index,
                    index - 1,
                    "Move up",
                    ui::Icon::ArrowUp,
                )
            });
            let down = (index + 1 < ids.len()).then(|| {
                move_form(
                    election_id,
                    &ids,
                    index,
                    index + 1,
                    "Move down",
                    ui::Icon::ArrowDown,
                )
            });
            let edit = if p.has_session {
                html! { span.meta { "Editing locked after the first session." } }
            } else {
                html! {
                    details.pos-edit {
                        summary { "Edit" }
                        form method="post" action={ (base) "/" (p.id) } {
                            (position_fields(Some(p), &levels, defaults))
                            (ui::button("Update", ButtonKind::Primary))
                        }
                    }
                }
            };
            vec![
                html! {
                    div.pos-order-cell {
                        span.pos-order { (index + 1) }
                        div.pos-move {
                            @if let Some(up) = up { (up) }
                            @if let Some(down) = down { (down) }
                        }
                    }
                },
                html! {
                    strong { (p.title) }
                    @if p.is_unopposed {
                        " " (ui::status_badge("Unopposed", Tone::Warn))
                    }
                },
                html! { (p.scope_label) },
                html! { "Stage 1: " (p.s1_seconds) " s · Stage 2: " (p.s2_seconds) " s" },
                html! { a href={ (base) "/" (p.id) "/nominees" } { (p.nominee_count) } },
                ui::status_badge(&state_label(&p.state, &names), state_tone(&p.state)),
                edit,
            ]
        })
        .collect();
    let body = html! {
        @if positions.is_empty() {
            (ui::empty_state(
                ui::Icon::List,
                "No positions yet",
                "Add the offices to be voted on.",
                Some(ui::link_button("Add a position", "#add-position")),
            ))
        } @else {
            (ui::data_table(
                &["Order", "Position", "Scope", "Stages", "Nominees", "State", "Actions"],
                &rows,
                "No positions yet.",
            ))
        }
        div id="add-position" {
            (ui::card(Some("Add position"), html! {
                form method="post" action=(base) {
                    (position_fields(None, &levels, defaults))
                    (ui::button("Add position", ButtonKind::Primary))
                }
            }))
        }
    };
    ui::operator_shell(shell("Positions", &election), body).into_response()
}

pub(crate) async fn nominees_page(
    State(store): State<Store>,
    Path((election_id, position_id)): Path<(i64, i64)>,
) -> Response {
    let back = format!("/operator/elections/{election_id}/positions");
    let election = match election(&store, election_id).await {
        Ok(election) => election,
        Err(response) => return response,
    };
    let nominees = match store.nominees(position_id).await {
        Ok(rows) => rows,
        Err(error) => return operator_error_response(error, &back),
    };
    let voters = match store.eligible_roll_voters_for_position(position_id).await {
        Ok(rows) => rows,
        Err(error) => return operator_error_response(error, &back),
    };
    let base = format!("{back}/{position_id}");
    let rows: Vec<Vec<Markup>> = nominees
        .iter()
        .map(|n| {
            let (status, tone) = if n.outside_person {
                ("Outside person", Tone::Info)
            } else if n.auto {
                ("Auto-picked", Tone::Info)
            } else if n.qualified {
                ("Qualified", Tone::Success)
            } else {
                ("Exception", Tone::Warn)
            };
            vec![
                html! { (n.display_name) },
                ui::status_badge(status, tone),
                html! {
                    @if let Some(reason) = &n.qualification_reason {
                        (reason) " "
                    }
                    @if let Some(reason) = &n.exception_reason {
                        "Reason: " (reason)
                    }
                },
                html! {
                    form method="post" action={ (base) "/nominees/" (n.id) "/remove" } {
                        (ui::button("Remove", ButtonKind::Danger))
                    }
                },
            ]
        })
        .collect();
    let nominated: std::collections::HashSet<i64> =
        nominees.iter().filter_map(|n| n.voter_id).collect();
    let options: Vec<(String, String)> = voters
        .iter()
        .filter(|v| !nominated.contains(&v.id))
        .map(|v| {
            let tag = if v.qualified {
                "qualified".to_owned()
            } else {
                format!(
                    "not qualified: {}",
                    v.qualification_reason.as_deref().unwrap_or("")
                )
            };
            (
                v.id.to_string(),
                format!("{} ({}), {tag}", v.display_name, v.license_number),
            )
        })
        .collect();
    let options: Vec<(&str, &str)> = options
        .iter()
        .map(|(value, text)| (value.as_str(), text.as_str()))
        .collect();
    let crumbs = [("Positions", back.as_str())];
    let mut shell = shell("Nominees", &election);
    shell.breadcrumbs = &crumbs;
    let body = html! {
        @if nominees.len() == 1 {
            (ui::alert(Tone::Info, "Unopposed (single nominee)"))
        }
        p.hint {
            "Every roll voter who meets this position's rules is picked automatically when the \
             voters list or the requirements are saved. Remove anyone who should not stand; \
             they will not be picked again."
        }
        (ui::data_table(&["Name", "Status", "Notes", "Actions"], &rows, "No nominees yet."))
        form method="post" action={ (base) "/ready" } {
            (ui::button("Mark position ready", ButtonKind::Primary))
        }
        (ui::card(Some("Add roll voter"), html! {
            form method="post" action={ (base) "/nominees/roll" } {
                (ui::select_field("Voter", "voter_id", &options, "", None))
                (ui::field(Field {
                    label: "Exception reason (required if not qualified)",
                    name: "exception_reason",
                    ..Field::default()
                }))
                (ui::button("Add nominee", ButtonKind::Secondary))
            }
        }))
        (ui::card(Some("Add outside person"), html! {
            form method="post" action={ (base) "/nominees/outside" } {
                (ui::field(Field { label: "Name", name: "name", required: true, ..Field::default() }))
                (ui::field(Field { label: "Note (optional)", name: "note", ..Field::default() }))
                (ui::field(Field {
                    label: "Reason",
                    name: "exception_reason",
                    required: true,
                    ..Field::default()
                }))
                (ui::button("Add outside nominee", ButtonKind::Secondary))
            }
        }))
    };
    ui::operator_shell(shell, body).into_response()
}
