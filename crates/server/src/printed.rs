//! The printed results page (`docs/implementation-tasks.md` M7.5-F).
//!
//! Operator only: the page carries the audit head and the two key
//! fingerprints, so it is never public. [`render_print`] is pure — the store
//! gathers the facts, this file only renders them, escaped, with no script
//! and no inline style.

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{Html, IntoResponse, Response},
};
use election_core::domain::NomineeId;
use election_core::session::Stage;
use maud::{DOCTYPE, html};
use store::PrintPositionFacts;

use crate::publish::parse_counts;
use crate::{AppState, operator_error_response};

/// One published stage of a position on the printed page.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrintStage {
    pub stage: Stage,
    /// Candidate name and votes, most votes first, ties in nominee id order.
    pub rows: Vec<(String, u64)>,
    pub abstain: u64,
    pub invalid: u64,
    /// The winner and the rule that chose it, when the stage decided one.
    pub winner: Option<(String, String)>,
    /// Hex of the session's sealed Merkle root.
    pub merkle_root: String,
    /// Ballots sealed for this session.
    pub ballot_count: u64,
}

/// One position on the printed page.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrintPosition {
    pub title: String,
    /// Published stages, oldest first; empty means "not published".
    pub stages: Vec<PrintStage>,
    /// Vacancy lines, oldest first.
    pub vacancy_history: Vec<String>,
    /// R5 notes of the position's published sessions.
    pub r5_notes: Vec<String>,
}

/// Everything [`render_print`] needs, already plain text.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrintFacts {
    pub election_name: String,
    /// The election's stage names, for the heading of each stage's tally.
    pub stage_names: election_core::setup::StageNames,
    pub positions: Vec<PrintPosition>,
    pub audit_head_hash: String,
    pub election_fingerprint: String,
    pub signing_fingerprint: String,
    pub binary_hash: String,
}

fn shown(value: &str) -> &str {
    if value.is_empty() {
        "(not recorded)"
    } else {
        value
    }
}

/// Renders the whole printed page as HTML. Pure: no I/O, every value
/// escaped, no script, no inline style.
#[must_use]
pub fn render_print(facts: &PrintFacts) -> String {
    html! {
        main.print {
            h1 { (facts.election_name) }
            @for position in &facts.positions {
                section.position {
                    h2 { (position.title) }
                    @if position.stages.is_empty() {
                        p { "Not published." }
                    }
                    @for stage in &position.stages {
                        h3 { (facts.stage_names.label_for(stage.stage)) }
                        @if let Some((name, rule)) = &stage.winner {
                            p.print-winner {
                                strong { "Winner: " (name) }
                                " \u{2014} rule " (rule)
                            }
                        } @else {
                            p.print-winner { "No winner at this stage." }
                        }
                        table.tally {
                            thead {
                                tr {
                                    th { "Candidate" }
                                    th { "Votes" }
                                }
                            }
                            tbody {
                                @for (name, votes) in &stage.rows {
                                    tr {
                                        td { (name) }
                                        td { (votes) }
                                    }
                                }
                                tr {
                                    td { "Abstained" }
                                    td { (stage.abstain) }
                                }
                                tr {
                                    td { "Invalid ballots" }
                                    td { (stage.invalid) }
                                }
                            }
                        }
                        p.print-meta {
                            (stage.ballot_count)
                            " ballots \u{2014} Merkle root: "
                            code { (stage.merkle_root) }
                        }
                    }
                    @for line in &position.vacancy_history {
                        p.vacancy { (line) }
                    }
                    div.r5-box {
                        p { "Receipts issued equals receipts expected: ______________________________" }
                    }
                    @if !position.r5_notes.is_empty() {
                        h3 { "R5 notes" }
                        ul {
                            @for note in &position.r5_notes {
                                li { (note) }
                            }
                        }
                    }
                }
            }
            footer.print-footer {
                p { "Audit head: " code { (shown(&facts.audit_head_hash)) } }
                p { "Election fingerprint: " code { (shown(&facts.election_fingerprint)) } }
                p { "Signing fingerprint: " code { (shown(&facts.signing_fingerprint)) } }
                p { "Binary hash: " code { (shown(&facts.binary_hash)) } }
            }
        }
    }
    .into_string()
}

/// One store position as print data. A tally whose counts cannot be read is
/// left out, as on the public page.
fn print_position(position: &PrintPositionFacts) -> PrintPosition {
    let ballot_count = |session_id: i64| {
        position
            .ballot_counts
            .iter()
            .find(|(id, _)| *id == session_id)
            .map_or(0, |(_, count)| *count)
    };
    let stages = position
        .results
        .iter()
        .filter_map(|result| {
            let counts = parse_counts(&result.counts_json).ok()?;
            let mut rows: Vec<(String, u64)> = Vec::new();
            for (id, name) in &result.nominees {
                let Ok(id) = u64::try_from(*id) else {
                    continue;
                };
                if let Some(votes) = counts.votes.get(&NomineeId(id)) {
                    rows.push((name.clone(), *votes));
                }
            }
            // Stable: equal votes keep nominee id order.
            rows.sort_by_key(|row| std::cmp::Reverse(row.1));
            Some(PrintStage {
                stage: result.stage,
                rows,
                abstain: counts.abstain,
                invalid: counts.invalid,
                winner: result
                    .winner
                    .as_ref()
                    .map(|(_, name, rule)| (name.clone(), rule.clone())),
                merkle_root: result.merkle_root.clone(),
                ballot_count: ballot_count(result.session_id),
            })
        })
        .collect();
    PrintPosition {
        title: position.title.clone(),
        stages,
        vacancy_history: position
            .vacancies
            .iter()
            .map(|v| {
                let holder = v.holder_name.as_deref().unwrap_or("the winner");
                format!(
                    "Holder {holder} vacated: {}. Next round: {}.",
                    v.reason, v.replacement_title
                )
            })
            .collect(),
        r5_notes: position.r5_notes.clone(),
    }
}

/// `GET /operator/elections/{id}/print`: the printed results page. Operator
/// session required (the route sits in the protected router); 404 for an
/// unknown election.
pub(crate) async fn print_page(
    State(state): State<AppState>,
    Path(election_id): Path<i64>,
) -> Response {
    let back = format!("/operator/elections/{election_id}/console");
    let source = match state.store.print_facts(election_id).await {
        Ok(Some(source)) => source,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => return operator_error_response(error, &back),
    };
    let election_key = match state.store.election_public_key(election_id).await {
        Ok(key) => key,
        Err(error) => return operator_error_response(error, &back),
    };
    let signing_hex = match state.store.signing_public_key_hex(election_id).await {
        Ok(hex) => hex,
        Err(error) => return operator_error_response(error, &back),
    };
    let election_fingerprint = election_key
        .as_deref()
        .map_or_else(String::new, election_core::audit::sha256_hex);
    let signing_fingerprint = signing_hex
        .and_then(|hex| hex::decode(hex).ok())
        .map_or_else(String::new, |bytes| {
            election_core::audit::sha256_hex(&bytes)
        });
    let stage_names = match state.store.stage_names(election_id).await {
        Ok(names) => names.unwrap_or_default(),
        Err(error) => return operator_error_response(error, &back),
    };
    let facts = PrintFacts {
        election_name: source.election_name,
        stage_names,
        positions: source.positions.iter().map(print_position).collect(),
        audit_head_hash: source.audit_head_hash,
        election_fingerprint,
        signing_fingerprint,
        binary_hash: state.tally.binary_hash.clone(),
    };
    // A standalone page, not `web::page`: printing needs no script at all,
    // so the htmx tag of the base template stays out.
    let page = html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { "Printed results" }
                link rel="stylesheet" href="/assets/app.css";
                link rel="stylesheet" href="/assets/print.css" media="print";
            }
            body.ui-operator {
                p.print-back { a href=(back) { "Back to the console" } }
                (maud::PreEscaped(render_print(&facts)))
            }
        }
    };
    Html(page.into_string()).into_response()
}

#[cfg(test)]
mod tests {
    use election_core::session::Stage;

    use election_core::setup::StageNames;

    use super::{PrintFacts, PrintPosition, PrintStage, render_print};

    fn facts() -> PrintFacts {
        PrintFacts {
            election_name: "Test election".to_owned(),
            stage_names: StageNames::defaults(),
            positions: vec![PrintPosition {
                title: "President".to_owned(),
                stages: vec![PrintStage {
                    stage: Stage::One,
                    rows: vec![("Ben".to_owned(), 5), ("Ana".to_owned(), 2)],
                    abstain: 1,
                    invalid: 0,
                    winner: Some(("Ben".to_owned(), "stage1_two_thirds".to_owned())),
                    merkle_root: "cd".repeat(32),
                    ballot_count: 8,
                }],
                vacancy_history: vec![],
                r5_notes: vec![],
            }],
            audit_head_hash: "aa".repeat(32),
            election_fingerprint: "bb".repeat(32),
            signing_fingerprint: "cc".repeat(32),
            binary_hash: "dd".repeat(32),
        }
    }

    #[test]
    fn the_footer_holds_the_audit_head_both_fingerprints_and_the_binary_hash() {
        let html = render_print(&facts());
        for value in [
            &"aa".repeat(32),
            &"bb".repeat(32),
            &"cc".repeat(32),
            &"dd".repeat(32),
        ] {
            assert!(html.contains(value), "{value}");
        }
        assert!(html.contains("Audit head"));
        assert!(html.contains("Election fingerprint"));
        assert!(html.contains("Signing fingerprint"));
        assert!(html.contains("Binary hash"));
    }

    #[test]
    fn names_are_escaped() {
        let mut f = facts();
        f.positions[0].title = "Pres\"<script>".to_owned();
        f.positions[0].stages[0].rows[0].0 = "A\"<b>".to_owned();
        let html = render_print(&f);
        assert!(!html.contains("<script>"));
        assert!(html.contains("Pres&quot;&lt;script&gt;"));
        assert!(html.contains("A&quot;&lt;b&gt;"));
    }

    #[test]
    fn a_position_with_two_stages_prints_two_tally_tables() {
        let mut f = facts();
        f.positions[0].stages.push(PrintStage {
            stage: Stage::Two,
            rows: vec![("Cy".to_owned(), 4)],
            abstain: 0,
            invalid: 1,
            winner: Some(("Cy".to_owned(), "stage2_plurality".to_owned())),
            merkle_root: "ef".repeat(32),
            ballot_count: 5,
        });
        let html = render_print(&f);
        assert_eq!(html.matches("class=\"tally\"").count(), 2);
        assert!(html.contains("<h3>Stage 1: Nomination</h3>"));
        assert!(html.contains("<h3>Stage 2: Election</h3>"));
    }

    #[test]
    fn stage_names_in_the_headings_are_the_elections_and_are_escaped() {
        let mut f = facts();
        f.stage_names = StageNames::new("Nominate <b>", "Final vote").unwrap();
        f.positions[0].stages.push(PrintStage {
            stage: Stage::Two,
            rows: vec![("Cy".to_owned(), 4)],
            abstain: 0,
            invalid: 0,
            winner: None,
            merkle_root: "ef".repeat(32),
            ballot_count: 4,
        });
        let html = render_print(&f);
        assert!(html.contains("<h3>Stage 1: Nominate &lt;b&gt;</h3>"));
        assert!(html.contains("<h3>Stage 2: Final vote</h3>"));
        assert!(!html.contains("<b>"));
    }

    #[test]
    fn the_r5_block_is_present_even_with_no_notes() {
        let html = render_print(&facts());
        assert!(html.contains("r5-box"));
        assert!(html.contains("Receipts issued equals receipts expected"));
        assert!(!html.contains("R5 notes"));
        let mut f = facts();
        f.positions[0]
            .r5_notes
            .push("one receipt reissued".to_owned());
        let html = render_print(&f);
        assert!(html.contains("R5 notes"));
        assert!(html.contains("one receipt reissued"));
    }

    #[test]
    fn a_position_without_a_published_tally_says_not_published() {
        let mut f = facts();
        f.positions[0].stages.clear();
        let html = render_print(&f);
        assert!(html.contains("Not published."));
        assert!(!html.contains("class=\"tally\""));
    }

    #[test]
    fn vacancy_lines_and_the_merkle_root_are_printed() {
        let mut f = facts();
        f.positions[0]
            .vacancy_history
            .push("Holder Ben vacated: moved away. Next round: Fixture Two.".to_owned());
        let html = render_print(&f);
        assert!(html.contains("vacancy"));
        assert!(html.contains("Holder Ben vacated"));
        assert!(html.contains(&"cd".repeat(32)));
        assert!(html.contains("8 ballots"));
    }

    #[test]
    fn missing_fingerprints_show_as_not_recorded() {
        let mut f = facts();
        f.election_fingerprint.clear();
        f.signing_fingerprint.clear();
        f.binary_hash.clear();
        f.audit_head_hash.clear();
        let html = render_print(&f);
        assert_eq!(html.matches("(not recorded)").count(), 4);
    }

    // ---- through the router -------------------------------------------------

    #[tokio::test]
    async fn the_print_page_needs_the_operator_and_shows_the_fingerprints() {
        use axum::{
            body::Body,
            http::{Request, StatusCode, header},
        };
        use election_core::ballot::Choice;
        use tower::ServiceExt;

        use crate::test_fixtures::closed_voted_session;

        let voted = closed_voted_session(&[Choice::Nominee(1)]).await;
        let uri = format!("/operator/elections/{}/print", voted.election);

        // No operator session: not served.
        let response = voted
            .app
            .clone()
            .oneshot(Request::get(&uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert!(response.status().is_redirection());

        let (cookies, _) = voted.operator_login().await;
        let response = voted
            .app
            .clone()
            .oneshot(
                Request::get(&uri)
                    .header(header::COOKIE, &cookies)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 1024 * 256)
            .await
            .unwrap();
        let body = String::from_utf8_lossy(&body);

        // The two fingerprints come from the stored public keys; the binary
        // hash is the one TallyConfig carries.
        let election_key = voted
            .store
            .election_public_key(voted.election)
            .await
            .unwrap()
            .unwrap();
        let election_fp = election_core::audit::sha256_hex(&election_key);
        let signing_hex = voted
            .store
            .signing_public_key_hex(voted.election)
            .await
            .unwrap()
            .unwrap();
        let signing_fp = election_core::audit::sha256_hex(&hex::decode(signing_hex).unwrap());
        for value in [election_fp, signing_fp, "b1".repeat(32)] {
            assert!(body.contains(&value), "missing {value}");
        }
        // The position has no published tally yet.
        assert!(body.contains("Not published."));
        assert!(body.contains("/assets/print.css"));
        assert!(body.contains("media=\"print\""));
        // Nothing dynamic: no script, no inline style.
        assert!(!body.contains("<script"));
        assert!(!body.contains("style="));

        // An unknown election is a plain 404.
        let response = voted
            .app
            .clone()
            .oneshot(
                Request::get("/operator/elections/9999/print")
                    .header(header::COOKIE, &cookies)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
}
